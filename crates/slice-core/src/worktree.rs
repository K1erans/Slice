use super::command::git_slow;
use super::{Action, Result, Target, git, read};
use std::collections::HashSet;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

// Even literal Git pathspecs select descendants when the path is a directory.
// Reject file/directory swaps so that selecting one row cannot stage another.
// Submodule gitlinks (mode 160000) are single entries with no tracked descendants:
// staging allows a directory only when the index holds it as a gitlink and it is
// still a submodule checkout on disk; unstaging allows index or HEAD gitlinks;
// discard and ignore refuse submodules.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DirRule {
    Forbid,
    StageGitlink,
    UnstageGitlink,
}

fn exact_files(t: &Target, files: &[String], rule: DirRule) -> Result<()> {
    let selected: HashSet<_> = files.iter().map(String::as_str).collect();
    let parents: HashSet<_> = files
        .iter()
        .flat_map(|file| file.match_indices('/').map(|(i, _)| &file[..i]))
        .collect();
    let overlaps = |file: &str| {
        parents.contains(file)
            || file
                .match_indices('/')
                .any(|(i, _)| selected.contains(&file[..i]))
    };
    let dirs: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|file| fs::symlink_metadata(t.root.join(file)).is_ok_and(|m| m.is_dir()))
        .collect();
    if !dirs.is_empty() {
        let index_links = index_gitlinks(t)?;
        let allowed = match rule {
            DirRule::StageGitlink => dirs
                .iter()
                .all(|dir| index_links.contains(*dir) && t.root.join(dir).join(".git").exists()),
            DirRule::UnstageGitlink => {
                let head_links = head_gitlinks(t)?;
                dirs.iter()
                    .all(|dir| index_links.contains(*dir) || head_links.contains(*dir))
            }
            DirRule::Forbid => {
                let head_links = head_gitlinks(t)?;
                if dirs
                    .iter()
                    .all(|dir| index_links.contains(*dir) || head_links.contains(*dir))
                {
                    return Err(
                        "Submodules cannot be discarded or ignored here. Update them in Git, then refresh."
                            .into(),
                    );
                }
                false
            }
        };
        if !allowed {
            return Err("This path is a directory in one version. Resolve the file and directory change in Git, then refresh.".into());
        }
    }
    if git(&t.root, &["ls-files", "-z"])?
        .split_terminator('\0')
        .any(overlaps)
        || !t.head.is_empty()
            && git(&t.root, &["ls-tree", "-r", "--name-only", "-z", &t.head])?
                .split_terminator('\0')
                .any(overlaps)
    {
        return Err("This path is a directory in one version. Resolve the file and directory change in Git, then refresh.".into());
    }
    Ok(())
}

fn index_gitlinks(t: &Target) -> Result<HashSet<String>> {
    let mut links = HashSet::new();
    for entry in git(&t.root, &["ls-files", "-s", "-z"])?.split_terminator('\0') {
        if let Some((meta, path)) = entry.split_once('\t')
            && meta.starts_with("160000 ")
        {
            links.insert(path.to_owned());
        }
    }
    Ok(links)
}

fn head_gitlinks(t: &Target) -> Result<HashSet<String>> {
    let mut links = HashSet::new();
    if !t.head.is_empty() {
        for entry in git(&t.root, &["ls-tree", "-r", "-z", &t.head])?.split_terminator('\0') {
            if let Some((meta, path)) = entry.split_once('\t')
                && meta.starts_with("160000 ")
            {
                links.insert(path.to_owned());
            }
        }
    }
    Ok(links)
}

// A named remote can fan out to multiple push URLs. The confirmation
// represents one destination only, so refuse ambiguous publication.
pub(super) fn push_destination(path: &Path, remote: &str) -> Result<()> {
    if remote == "."
        || remote.starts_with('-')
        || !git(path, &["remote"])?.lines().any(|r| r == remote)
    {
        return Err("Choose a named remote before pushing.".into());
    }
    if git(path, &["remote", "get-url", "--push", "--all", remote])?
        .lines()
        .count()
        != 1
    {
        return Err(
            "This remote has multiple push destinations. Use Git to review them before pushing."
                .into(),
        );
    }
    Ok(())
}

pub fn apply(t: &Target, op: &Action) -> Result<()> {
    let path = &t.root;
    let current = read::target(path)?;
    let unchanged = match op {
        // Fetch updates only remote-tracking refs and never modifies HEAD, the index or working files.
        Action::Fetch => current.root == t.root && current.remote == t.remote,
        _ => current == *t,
    };
    if !unchanged {
        return Err(
            "The repository changed outside Slice. Review the refreshed changes and try again."
                .into(),
        );
    }
    if t.detached
        && matches!(
            op,
            Action::Commit(_) | Action::Push | Action::Pull | Action::Publish
        )
    {
        return Err("HEAD is detached. Create or switch to a branch first.".into());
    }
    match op {
        Action::Stage(paths) | Action::Unstage(paths) => {
            if paths.is_empty() {
                return Err("Select at least one file.".into());
            }
            exact_files(
                t,
                paths,
                if matches!(op, Action::Stage(_)) {
                    DirRule::StageGitlink
                } else {
                    DirRule::UnstageGitlink
                },
            )?;
            let mut args = if matches!(op, Action::Stage(_)) {
                vec!["add", "--"]
            } else if t.head.is_empty() {
                // No HEAD to restore from. The UI asks before replacing any
                // partial selection. Remove only index entries, keeping edits.
                vec!["rm", "--cached", "-f", "--"]
            } else {
                vec!["restore", "--staged", "--"]
            };
            args.extend(paths.iter().map(String::as_str));
            git(path, &args)?;
        }
        Action::Commit(message) => {
            git_slow(path, &["commit", "-m", message])?;
        }
        Action::Identity(name, email) => {
            if name.trim().is_empty()
                || !email.contains('@')
                || name.contains(['\n', '\r'])
                || email.contains(['\n', '\r'])
            {
                return Err("Enter your Git name and email address.".into());
            }
            git(path, &["config", "--local", "user.name", name])?;
            git(path, &["config", "--local", "user.email", email])?;
        }
        Action::Discard(file) | Action::Ignore(file) => {
            exact_files(t, std::slice::from_ref(file), DirRule::Forbid)?;
            let entry = read::snapshot(path)?
                .changes
                .into_iter()
                .find(|e| e.path == *file)
                .ok_or("Refresh before changing this file.")?;
            if entry.staged.is_some() || entry.conflict || entry.original.is_some() {
                return Err(
                    "Resolve conflicts or unstage this file before discarding or ignoring it."
                        .into(),
                );
            }
            let untracked = git(
                path,
                &[
                    "ls-files",
                    "--others",
                    "--exclude-standard",
                    "-z",
                    "--",
                    file,
                ],
            )? == format!("{file}\0");
            if read::target(path)? != *t {
                return Err("The file changed. Review it and try again.".into());
            }
            if matches!(op, Action::Ignore(_)) {
                if !untracked || file.contains(['\n', '\r']) {
                    return Err(
                        "Only untracked files with single-line names can be ignored.".into(),
                    );
                }
                let ignore = path.join(".gitignore");
                if ignore.is_symlink() || ignore.exists() && !ignore.is_file() {
                    return Err("The repository .gitignore is not a regular file.".into());
                }
                let mut line = String::from("\n/");
                for c in file.chars() {
                    if "\\*?[] ".contains(c) {
                        line.push('\\');
                    }
                    line.push(c);
                }
                line.push('\n');
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(ignore)
                    .and_then(|mut f| f.write_all(line.as_bytes()))
                    .map_err(|e| e.to_string())?;
            } else if untracked {
                let full = path.join(file);
                if !full
                    .parent()
                    .and_then(|p| p.canonicalize().ok())
                    .is_some_and(|parent| parent.starts_with(path))
                {
                    return Err("File outside the repository.".into());
                }
                fs::remove_file(full).map_err(|e| e.to_string())?;
            } else {
                git(path, &["restore", "--worktree", "--", file])?;
            }
        }
        Action::Fetch | Action::Push | Action::Publish | Action::Pull => {
            let remote = t
                .remote
                .as_deref()
                .ok_or("No remote selected. Configure a remote for this branch in Git.")?;
            if remote.starts_with('-') || remote == "." {
                return Err("Select a named remote first.".into());
            }
            match op {
                Action::Fetch => {
                    git_slow(
                        path,
                        &[
                            "fetch",
                            "--no-prune",
                            "--no-prune-tags",
                            "--no-recurse-submodules",
                            "--",
                            remote,
                        ],
                    )?;
                }
                Action::Pull => {
                    let upstream = t
                        .upstream
                        .as_deref()
                        .ok_or("Publish this branch before pulling.")?;
                    git_slow(
                        path,
                        &[
                            "fetch",
                            "--no-prune",
                            "--no-prune-tags",
                            "--no-recurse-submodules",
                            "--",
                            remote,
                            &format!("refs/heads/{upstream}"),
                        ],
                    )?;
                    if git(path, &["symbolic-ref", "--short", "HEAD"])?.trim_end() != t.branch
                        || git(path, &["rev-parse", "HEAD"])?.trim_end() != t.head
                    {
                        return Err(
                            "Branch changed during fetch. Review changes before pulling.".into(),
                        );
                    }
                    // FETCH_HEAD is shared with every other Git client. Only
                    // merge the pinned commit if the named upstream agrees.
                    let fetched = git(path, &["rev-parse", "--verify", "FETCH_HEAD^{commit}"])?;
                    if fetched != git(path, &["rev-parse", "--verify", "@{upstream}^{commit}"])? {
                        return Err(
                            "The fetched branch changed. Refresh and retry the pull.".into()
                        );
                    }
                    git_slow(
                        path,
                        &[
                            "merge",
                            "--ff-only",
                            "--no-autostash",
                            "--no-overwrite-ignore",
                            "--",
                            fetched.trim_end(),
                        ],
                    )
                    .map_err(|e| format!("{e} Review the branches before an explicit merge."))?;
                }
                _ => {
                    push_destination(path, remote)?;
                    let dest = t.upstream.as_ref().unwrap_or(&t.branch);
                    let spec = format!("refs/heads/{}:refs/heads/{dest}", t.branch);
                    let mut args = vec!["push", "--no-follow-tags", "--recurse-submodules=no"];
                    if matches!(op, Action::Publish) {
                        args.push("--set-upstream");
                    }
                    args.extend(["--", remote, &spec]);
                    git_slow(path, &args)?;
                }
            }
        }
        _ => return super::actions::apply(t, op),
    }
    Ok(())
}

pub fn expand(path: &str) -> PathBuf {
    let p = Path::new(path.trim());
    if let Ok(rest) = p.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    p.to_owned()
}

// Check before computing any preview or saved path, as well as at execution.
pub fn safe_clone_url(url: &str) -> bool {
    if url.starts_with('-') || url.contains("::") || url.contains(['\n', '\r', '?', '#', '\0']) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return true;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    match scheme {
        "https" | "file" => !authority.contains('@'),
        "ssh" => authority
            .rsplit_once('@')
            .is_none_or(|(user, _)| !user.contains([':', '@', '%'])),
        _ => false,
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Open {
    Existing(PathBuf),
    Clone {
        url: String,
        dest: PathBuf,
    },
    Create {
        dest: PathBuf,
        branch: String,
        readme: Option<String>,
        ignore: String,
        license: String,
    },
}

impl Open {
    pub fn prepare(self) -> Result<PathBuf> {
        let dest = match &self {
            Self::Existing(root) => return Ok(root.clone()),
            Self::Clone { dest, .. } | Self::Create { dest, .. } => dest.clone(),
        };
        // A relative path or `~` would resolve against wherever this process runs.
        if !dest.is_absolute() {
            return Err("Enter an absolute path that starts with “/”.".into());
        }
        let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
            return Err("Choose a destination folder.".into());
        };
        // Check everything that can be checked before anything is made on disk.
        match &self {
            Self::Clone { url, .. } => {
                if !safe_clone_url(url) {
                    return Err("Use a Git URL without credentials, a query or a fragment.".into());
                }
                if name.to_str().is_none() {
                    return Err("Invalid clone destination.".into());
                }
            }
            Self::Create { branch, .. } => new_branch(branch)?,
            Self::Existing(_) => unreachable!(),
        }
        const EXISTS: &str =
            "Destination already exists. Pick another name or open the existing folder.";
        if dest.try_exists().map_err(|e| e.to_string())? || dest.is_symlink() {
            return Err(EXISTS.into());
        }
        let parents = make_parents(parent)?;
        // Claiming the folder is the one atomic step: of two Prepares into one destination,
        // only one gets it, and only the one that made it ever removes it.
        if let Err(e) = fs::create_dir(&dest) {
            remove_parents(&parents);
            return Err(if e.kind() == std::io::ErrorKind::AlreadyExists {
                EXISTS.into()
            } else {
                e.to_string()
            });
        }
        let made = self.fill(&dest, parent, name);
        if let Err(e) = &made
            && !e.starts_with(KEPT)
        {
            let _ = fs::remove_dir_all(&dest);
            remove_parents(&parents);
        }
        made.map(|()| dest)
    }

    /// Clones or creates the repository in `dest`, an empty folder this request made.
    fn fill(self, dest: &Path, parent: &Path, name: &std::ffi::OsStr) -> Result<()> {
        match self {
            Self::Clone { url, .. } => {
                let destination = name.to_str().ok_or("Invalid clone destination.")?;
                git_slow(parent, &["clone", "--", &url, destination])?;
            }
            Self::Create {
                branch,
                readme,
                ignore,
                license,
                ..
            } => {
                git(dest, &["init", "-b", &branch])?;
                let mut files = Vec::new();
                let mut write = |file: &'static str, data: &str| -> Result<()> {
                    fs::File::create_new(dest.join(file))
                        .and_then(|mut f| f.write_all(data.as_bytes()))
                        .map_err(|e| e.to_string())?;
                    files.push(file);
                    Ok(())
                };
                if let Some(body) = readme {
                    write("README.md", &body)?;
                }
                let pattern = match ignore.as_str() {
                    "Rust" => "/target/\n",
                    "Node" => "node_modules/\ndist/\n.env\n",
                    "Python" => "__pycache__/\n*.pyc\n.venv/\n",
                    "Go" => "/bin/\n*.test\n",
                    "C++" => "build/\n*.o\n",
                    _ => "",
                };
                if !pattern.is_empty() {
                    write(".gitignore", pattern)?;
                }
                if !license.is_empty() && license != "None" {
                    write("LICENSE", &format!("SPDX-License-Identifier: {license}\n"))?;
                }
                if !files.is_empty() {
                    let mut add = vec!["add", "--"];
                    add.extend(files);
                    git(dest, &add)?;
                    if git(
                        dest,
                        &["-c", "user.useConfigOnly=true", "var", "GIT_AUTHOR_IDENT"],
                    )
                    .is_ok()
                        && git(
                            dest,
                            &[
                                "-c",
                                "user.useConfigOnly=true",
                                "var",
                                "GIT_COMMITTER_IDENT",
                            ],
                        )
                        .is_ok()
                    {
                        git_slow(dest, &["commit", "-m", "Initial commit"]).map_err(|e| {
                            format!("{KEPT} Open it locally to retry the first commit. {e}")
                        })?;
                    }
                }
            }
            Self::Existing(_) => unreachable!(),
        }
        Ok(())
    }
}

/// How a Create that made the repository but not its first commit begins its error. Only then
/// does a failed Prepare keep its folder, so the person can open it and commit.
const KEPT: &str = "Repository created.";

/// Refuses a name `git init -b` can't use or would read as something else, before any folder
/// is made. Matches the branch name checks for an existing repository.
fn new_branch(name: &str) -> Result<()> {
    // `--branch` alone accepts `@{-1}` and substitutes a previous checkout.
    if name == "@"
        || name.starts_with('-')
        || !git(Path::new("/"), &["check-ref-format", "--branch", name])
            .is_ok_and(|out| out.trim_end() == name)
    {
        return Err("Choose a valid default branch name in Settings → Git.".into());
    }
    Ok(())
}

/// Makes `dir` and every missing folder above it. Returns the ones it made, outermost first.
fn make_parents(dir: &Path) -> Result<Vec<PathBuf>> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|a| fs::symlink_metadata(a).is_err())
        .collect();
    let mut made = Vec::new();
    for folder in missing.into_iter().rev() {
        match fs::create_dir(folder) {
            Ok(()) => made.push(folder.to_owned()),
            // Another Prepare made it first, or `..` named one that is already there.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && folder.is_dir() => {}
            Err(e) => {
                remove_parents(&made);
                return Err(e.to_string());
            }
        }
    }
    Ok(made)
}

/// Removes the folders [`make_parents`] made, innermost first, leaving any that are no
/// longer empty.
fn remove_parents(made: &[PathBuf]) {
    for folder in made.iter().rev() {
        let _ = fs::remove_dir(folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Repo;
    use std::sync::{Arc, Barrier};

    fn create(dest: PathBuf, branch: &str) -> Open {
        Open::Create {
            dest,
            branch: branch.into(),
            readme: Some("hello\n".into()),
            ignore: "Rust".into(),
            license: "MIT".into(),
        }
    }

    /// A repository with one commit to clone, inside a folder for destinations.
    fn origin() -> (Repo, String) {
        let place = Repo::new();
        let seed = place.root.join("seed");
        fs::create_dir(&seed).unwrap();
        git(&seed, &["init", "-b", "main"]).unwrap();
        fs::write(seed.join("f"), "f\n").unwrap();
        git(&seed, &["add", "f"]).unwrap();
        git(
            &seed,
            &["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-m", "one"],
        )
        .unwrap();
        let url = seed.display().to_string();
        (place, url)
    }

    /// Whether `dir` is the top of its own repository.
    fn repository(dir: &Path) -> bool {
        git(dir, &["rev-parse", "--show-toplevel"])
            .is_ok_and(|top| Path::new(top.trim_end()) == dir)
    }

    #[test]
    fn two_prepares_into_one_folder_never_both_succeed_or_leave_a_failure_behind() {
        let (place, url) = origin();
        let clone = |dest: &Path| Open::Clone {
            url: url.clone(),
            dest: dest.to_owned(),
        };
        let failing = |dest: &Path| Open::Clone {
            url: place.root.join("missing").display().to_string(),
            dest: dest.to_owned(),
        };
        for round in 0..30 {
            let dest = place.root.join(format!("race{round}"));
            let pair = match round % 3 {
                0 => [create(dest.clone(), "main"), create(dest.clone(), "main")],
                1 => [clone(&dest), create(dest.clone(), "main")],
                _ => [create(dest.clone(), "main"), failing(&dest)],
            };
            let start = Arc::new(Barrier::new(2));
            let results: Vec<_> = pair
                .map(|open| {
                    let start = start.clone();
                    std::thread::spawn(move || {
                        start.wait();
                        open.prepare()
                    })
                })
                .into_iter()
                .map(|t| t.join().unwrap())
                .collect();
            let won = results.iter().filter(|r| r.is_ok()).count();
            assert!(won <= 1, "round {round}: {results:?}");
            if won == 1 {
                assert!(repository(&dest), "round {round}: {results:?}");
            } else {
                assert!(!dest.exists(), "round {round}: {results:?}");
            }
        }
    }

    #[test]
    fn a_relative_or_tilde_destination_is_refused_and_makes_nothing() {
        let (place, url) = origin();
        // These would land in the test's working directory. Never delete what's there.
        let present = || -> Vec<&str> {
            ["~", "slice-test-rel", "slice-test-rel1"]
                .into_iter()
                .filter(|path| fs::symlink_metadata(path).is_ok())
                .collect()
        };
        assert_eq!(present(), Vec::<&str>::new(), "these must not exist before the test");
        let mut results = Vec::new();
        for dest in ["~/slice-test-tilde", "slice-test-rel/x", "slice-test-rel1"] {
            let opens = [
                Open::Clone {
                    url: url.clone(),
                    dest: dest.into(),
                },
                create(dest.into(), "main"),
            ];
            results.extend(opens.map(|open| open.prepare()));
        }
        assert_eq!(present(), Vec::<&str>::new());
        for result in results {
            assert_eq!(
                result.unwrap_err(),
                "Enter an absolute path that starts with “/”."
            );
        }
        drop(place);
    }

    #[test]
    fn a_create_with_an_invalid_branch_makes_no_folder_and_can_be_retried() {
        let place = Repo::new();
        let parent = place.root.join("new");
        let dest = parent.join("repo");
        for branch in ["a..b", "", "a@{b", "@", "x.lock", "-x", "x\ny", "@{-1}"] {
            assert_eq!(
                create(dest.clone(), branch).prepare().unwrap_err(),
                "Choose a valid default branch name in Settings → Git.",
                "{branch:?}"
            );
            assert!(!parent.exists(), "{branch:?}");
        }
        assert_eq!(create(dest.clone(), "feat/x").prepare().unwrap(), dest);
        assert_eq!(git(&dest, &["symbolic-ref", "HEAD"]).unwrap(), "refs/heads/feat/x\n");
    }

    #[test]
    fn a_failed_prepare_leaves_no_folder_and_no_new_parents() {
        let place = Repo::new();
        let missing = place.root.join("missing").display().to_string();
        let nested = place.root.join("a/b/c");
        let failing = Open::Clone {
            url: missing.clone(),
            dest: nested.clone(),
        };
        assert!(failing.prepare().is_err());
        assert!(!place.root.join("a").exists());

        // `n/..` names `place` itself, which exists, so nothing is made.
        for open in [
            Open::Clone {
                url: missing,
                dest: place.root.join("n/.."),
            },
            create(place.root.join("n/.."), "main"),
        ] {
            assert!(open.prepare().is_err());
            assert!(!place.root.join("n").exists());
        }

        // The folder is claimed before Git runs, so a clone that fails leaves it empty: it's
        // removed, and the retry can run.
        let dest = place.root.join("fresh");
        let failing = Open::Clone {
            url: place.root.join("missing").display().to_string(),
            dest: dest.clone(),
        };
        assert!(failing.prepare().is_err());
        assert!(!dest.exists());
    }

    #[test]
    fn a_moved_submodule_can_be_staged_and_unstaged() {
        use crate::fixture::Repo;
        let r = Repo::new();
        fs::write(r.root.join("file"), "one\n").unwrap();
        r.git(&["init", "-b", "main", "lib"]);
        let sub = |m: &str| {
            r.git(&[
                "-C",
                "lib",
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.test",
                "commit",
                "--allow-empty",
                "-m",
                m,
            ]);
            r.git(&["-C", "lib", "rev-parse", "HEAD"])
        };
        sub("lib 1");
        r.git(&["add", "file", "lib"]);
        r.git(&["commit", "-m", "base"]);
        let moved = sub("lib 2");
        fs::write(r.root.join("file"), "two\n").unwrap();
        let changes: Vec<_> = read::snapshot(&r.root)
            .unwrap()
            .changes
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(changes, ["file", "lib"]);
        let act = |op| apply(&read::target(&r.root).unwrap(), &op);
        assert_eq!(act(Action::Stage(vec!["lib".into()])), Ok(()));
        assert_eq!(r.git(&["rev-parse", ":lib"]), moved);
        assert_eq!(act(Action::Unstage(vec!["lib".into()])), Ok(()));
        assert_eq!(act(Action::Stage(changes)), Ok(()));
        assert_eq!(r.git(&["rev-parse", ":lib"]), moved);
        assert_eq!(act(Action::Unstage(vec!["lib".into()])), Ok(()));
        assert!(
            act(Action::Discard("lib".into()))
                .unwrap_err()
                .contains("Submodules")
        );
    }

    #[test]
    fn staging_refuses_an_ordinary_directory_that_replaced_a_submodule() {
        use crate::fixture::Repo;
        let r = Repo::new();
        r.git(&["init", "-b", "main", "lib"]);
        r.git(&[
            "-C",
            "lib",
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.test",
            "commit",
            "--allow-empty",
            "-m",
            "lib 1",
        ]);
        r.git(&["add", "lib"]);
        r.git(&["commit", "-m", "base"]);

        // Remove the submodule from the index and replace it on disk with an ordinary folder.
        r.git(&["rm", "--cached", "lib"]);
        fs::remove_dir_all(r.root.join("lib")).unwrap();
        fs::create_dir(r.root.join("lib")).unwrap();
        fs::write(r.root.join("lib/unselected.txt"), "secret\n").unwrap();

        let target = read::target(&r.root).unwrap();
        assert!(apply(&target, &Action::Stage(vec!["lib".into()])).is_err());
        assert_eq!(r.git(&["ls-files", "lib"]), "");
        // Unstaging the deleted gitlink from the index is still allowed.
        assert_eq!(apply(&target, &Action::Unstage(vec!["lib".into()])), Ok(()));
    }
}
