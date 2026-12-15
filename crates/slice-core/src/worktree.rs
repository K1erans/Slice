use super::{Action, Result, Target, git, read};
use std::collections::HashSet;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

// Even literal Git pathspecs select descendants when the path is a directory.
// Reject file/directory swaps so that selecting one row cannot stage another.
fn exact_files(t: &Target, files: &[String]) -> Result<()> {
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
    let directory =
        |file: &String| fs::symlink_metadata(t.root.join(file)).is_ok_and(|m| m.is_dir());
    if files.iter().any(directory)
        || git(&t.root, &["ls-files", "-z"])?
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
    if read::target(path)? != *t {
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
            exact_files(t, paths)?;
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
            git(path, &["commit", "-m", message])?;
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
            exact_files(t, std::slice::from_ref(file))?;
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
                    git(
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
                    git(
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
                    git(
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
                    git(path, &args)?;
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
        let parent = dest.parent().ok_or("Choose a destination folder.")?;
        if dest.try_exists().map_err(|e| e.to_string())? || dest.is_symlink() {
            return Err(
                "Destination already exists. Pick another name or open the existing folder.".into(),
            );
        }
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        match self {
            Self::Clone { url, .. } => {
                if !safe_clone_url(&url) {
                    return Err("Use a Git URL without credentials, a query or a fragment.".into());
                }
                let destination = dest
                    .file_name()
                    .and_then(|p| p.to_str())
                    .ok_or("Invalid clone destination.")?;
                git(parent, &["clone", "--", &url, destination])?;
            }
            Self::Create {
                branch,
                readme,
                ignore,
                license,
                ..
            } => {
                fs::create_dir(&dest).map_err(|e| e.to_string())?;
                git(&dest, &["init", "-b", &branch])?;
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
                    git(&dest, &add)?;
                    if git(
                        &dest,
                        &["-c", "user.useConfigOnly=true", "var", "GIT_AUTHOR_IDENT"],
                    )
                    .is_ok()
                        && git(
                            &dest,
                            &[
                                "-c",
                                "user.useConfigOnly=true",
                                "var",
                                "GIT_COMMITTER_IDENT",
                            ],
                        )
                        .is_ok()
                    {
                        git(&dest, &["commit", "-m", "Initial commit"]).map_err(|e| {
                            format!(
                                "Repository created. Open it locally to retry the first commit. {e}"
                            )
                        })?;
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(dest)
    }
}
