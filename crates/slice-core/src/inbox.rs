//! The connected inbox's Git reads and its push, run on the machine that holds the checkout:
//! in process for a local repository, in the Slice server for a remote one. GitHub API calls
//! stay with the client; only Git runs here.
use crate::command::git_slow;
use crate::{Result, git, run};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What the inbox knows about a checkout. Each value is read fresh before a push, and the push
/// goes ahead only when all of them still match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The checkout's canonical folder on its own machine.
    pub path: PathBuf,
    /// `git remote get-url origin`.
    pub origin: String,
    /// `git remote get-url --push --all origin`, empty when it can't be read.
    pub push: String,
    /// The current branch, empty when HEAD is detached.
    pub branch: String,
    /// The HEAD commit, empty on an unborn branch.
    pub head: String,
}

fn trimmed(path: &Path, args: &[&str]) -> Result<String> {
    git(path, args).map(|s| s.trim_end().to_owned())
}

/// Git's output without its final newline, so a URL's own trailing tab or line break stays
/// for the control-character check to find.
fn url(path: &Path, args: &[&str]) -> Result<String> {
    git(path, args).map(|mut s| {
        if s.ends_with('\n') {
            s.pop();
        }
        s
    })
}

/// Every value is one line of text, so it crosses to Slice and compares exactly.
pub fn read(path: &Path) -> Result<Checkout> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("Check the repository folder. {e}"))?;
    if path.to_str().is_none() {
        return Err(
            "The repository's folder path has characters Slice can't read. Rename the folder, then try again."
                .into(),
        );
    }
    const CONTROL: &str = "The origin remote's URL has a line break or other control character. Fix it in Git, then refresh.";
    let origin = url(&path, &["remote", "get-url", "origin"])?;
    if origin.contains(char::is_control) {
        return Err(CONTROL.into());
    }
    // The push confirmation names one destination, as `worktree::push_destination` requires.
    let push = url(&path, &["remote", "get-url", "--push", "--all", "origin"])
        .unwrap_or_default();
    if push.lines().count() > 1 {
        return Err(
            "The origin remote has more than one push URL. Use Git to review them, then refresh."
                .into(),
        );
    }
    if push.contains(char::is_control) {
        return Err(CONTROL.into());
    }
    Ok(Checkout {
        origin,
        push,
        branch: trimmed(&path, &["branch", "--show-current"])?,
        head: trimmed(&path, &["rev-parse", "--verify", "HEAD"]).unwrap_or_default(),
        path,
    })
}

/// Pushes `expected.head` to `expected.branch` at `expected.push`, only when a fresh read of
/// the checkout still matches `expected` in every field.
pub fn push(expected: &Checkout) -> Result<()> {
    if expected.branch.is_empty()
        || expected.head.is_empty()
        || expected.push.is_empty()
        || read(&expected.path)? != *expected
    {
        return Err("The checkout changed. Refresh before continuing.".into());
    }
    let spec = format!("{}:refs/heads/{}", expected.head, expected.branch);
    git_slow(
        &expected.path,
        &[
            "push",
            "--no-force",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--",
            &expected.push,
            &spec,
        ],
    )?;
    Ok(())
}

/// The head of a pull request, as GitHub reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrHead {
    pub number: u32,
    /// The head branch's name alone (`headRefName`).
    pub branch: String,
    /// The head lives in another repository, so only `pull/<number>/head` reaches it.
    pub fork: bool,
    pub sha: String,
}

/// How many paths have uncommitted changes: staged, unstaged or untracked.
pub fn dirty(path: &Path) -> Result<usize> {
    let status = git(
        path,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let mut fields = status.split('\0').filter(|f| !f.is_empty());
    let mut count = 0;
    while let Some(entry) = fields.next() {
        // A rename or copy writes its source path as the next field.
        if entry.starts_with(['R', 'C']) {
            fields.next();
        }
        count += 1;
    }
    Ok(count)
}

/// Switches the checkout at `path` to the PR's branch and answers with its name. A
/// same-repository PR uses the head branch's own name, a fork PR `pr/<number>`; a local
/// branch behind the PR fast-forwards to it. Git carries uncommitted changes along or
/// refuses; nothing is stashed, reset or forced, and a local branch that has diverged from
/// the PR is left where it is. When the fetched head isn't `head.sha` (the one the reviewer
/// loaded), the checkout stops before it moves.
pub fn check_out_pr(path: &Path, head: &PrHead) -> Result<String> {
    if head.number == 0 {
        return Err("This pull request has no number.".into());
    }
    if head.fork {
        check_out_fork(path, head.number, &head.sha)
    } else {
        check_out_branch(path, &head.branch, &head.sha)
    }
}

/// Stops unless the fetched `rev` is the commit `sha`. GitHub always sends a full object
/// name; anything shorter (or nothing) isn't one Slice can compare, so it isn't checked.
fn expect_head(path: &Path, rev: &str, sha: &str) -> Result<()> {
    let full = matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if full && trimmed(path, &["rev-parse", "--verify", rev])? != sha.to_ascii_lowercase() {
        return Err("The pull request changed. Refresh and try again.".into());
    }
    Ok(())
}

fn check_out_branch(path: &Path, branch: &str, sha: &str) -> Result<String> {
    let valid = !branch.starts_with('-')
        && run(path, &["check-ref-format", "--branch", branch], None).is_ok_and(|out| {
            out.status.success() && out.stdout.trim_ascii_end() == branch.as_bytes()
        });
    if !valid {
        return Err(format!(
            "“{branch}” isn't a branch name Slice can check out."
        ));
    }
    let local = format!("refs/heads/{branch}");
    let tracking = format!("refs/remotes/origin/{branch}");
    // Remote-tracking refs follow origin even after a force-push, as a plain fetch does.
    git_slow(
        path,
        &[
            "fetch",
            "--no-tags",
            "origin",
            &format!("+{local}:{tracking}"),
        ],
    )?;
    expect_head(path, &tracking, sha)?;
    let exists = run(path, &["rev-parse", "--verify", "--quiet", &local], None)?
        .status
        .success();
    if !exists {
        git_slow(path, &["switch", "--create", branch, "--track", &tracking])?;
        return Ok(branch.to_owned());
    }
    let behind = run(
        path,
        &["merge-base", "--is-ancestor", &local, &tracking],
        None,
    )?;
    if !behind.status.success() {
        return Err(format!(
            "The local branch {branch} has diverged from the pull request. Slice left it as it is."
        ));
    }
    git_slow(path, &["switch", branch])?;
    // The ancestry check above makes this a fast-forward; Git refuses a conflicting change.
    git_slow(path, &["merge", "--ff-only", &tracking])?;
    Ok(branch.to_owned())
}

fn check_out_fork(path: &Path, number: u32, sha: &str) -> Result<String> {
    let branch = format!("pr/{number}");
    let pull = format!("refs/pull/{number}/head");
    if trimmed(path, &["branch", "--show-current"])? == branch {
        // Git won't fetch into the checked-out branch, so fetch and fast-forward it.
        git_slow(path, &["fetch", "--no-tags", "origin", &pull])?;
        expect_head(path, "FETCH_HEAD", sha)?;
        git_slow(path, &["merge", "--ff-only", "FETCH_HEAD"])?;
    } else {
        // No `+`: Git refuses to move a `pr/<number>` that has diverged.
        git_slow(
            path,
            &[
                "fetch",
                "--no-tags",
                "origin",
                &format!("{pull}:refs/heads/{branch}"),
            ],
        )?;
        expect_head(path, &format!("refs/heads/{branch}"), sha)?;
        git_slow(path, &["switch", &branch])?;
    }
    Ok(branch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Repo;

    #[test]
    fn a_push_whose_checkout_moved_since_its_read_is_refused_and_pushes_nothing() {
        let remote = Repo::new();
        remote.git(&["commit", "--allow-empty", "-m", "base"]);
        let local = Repo::new();
        let url = format!("file://{}", remote.root.display());
        local.git(&["remote", "add", "origin", &url]);
        local.git(&["checkout", "-b", "topic"]);
        local.git(&["commit", "--allow-empty", "-m", "first"]);
        let stale = read(&local.root).unwrap();
        local.git(&["commit", "--allow-empty", "-m", "second"]);

        assert_eq!(
            push(&stale).unwrap_err(),
            "The checkout changed. Refresh before continuing."
        );
        assert_eq!(remote.git(&["branch", "--list", "topic"]), "");

        // The same checkout read afresh pushes its current head.
        let fresh = read(&local.root).unwrap();
        push(&fresh).unwrap();
        assert_eq!(remote.git(&["rev-parse", "topic"]), fresh.head);
    }

    /// An `origin` with `main`, a branch `feature` one commit ahead, and a fork PR's head at
    /// `refs/pull/7/head`; and a clone of it on `main`.
    struct Pair {
        origin: Repo,
        local: Repo,
    }

    impl Pair {
        fn new() -> Pair {
            let origin = Repo::new();
            std::fs::write(origin.root.join("a.txt"), "one\n").unwrap();
            origin.git(&["add", "a.txt"]);
            origin.git(&["commit", "-m", "base"]);
            origin.git(&["switch", "-c", "feature"]);
            origin.git(&["commit", "--allow-empty", "-m", "feature 1"]);
            origin.git(&["switch", "-c", "fork", "main"]);
            std::fs::write(origin.root.join("a.txt"), "fork\n").unwrap();
            origin.git(&["commit", "-am", "fork 1"]);
            origin.git(&["update-ref", "refs/pull/7/head", "fork"]);
            origin.git(&["switch", "main"]);
            let local = Repo::new();
            let url = format!("file://{}", origin.root.display());
            local.git(&["remote", "add", "origin", &url]);
            local.git(&["fetch", "origin"]);
            local.git(&["reset", "--hard", "origin/main"]);
            Pair { origin, local }
        }

        fn head(&self, branch: &str) -> PrHead {
            PrHead {
                number: 7,
                branch: branch.into(),
                fork: false,
                sha: self.origin.git(&["rev-parse", branch]),
            }
        }

        fn fork(&self) -> PrHead {
            PrHead {
                number: 7,
                branch: "main".into(),
                fork: true,
                sha: self.origin.git(&["rev-parse", "refs/pull/7/head"]),
            }
        }

        fn current(&self) -> String {
            self.local.git(&["branch", "--show-current"])
        }

        fn tip(&self) -> String {
            self.local.git(&["rev-parse", "HEAD"])
        }
    }

    #[test]
    fn a_same_repository_pr_creates_a_branch_tracking_origin() {
        let pair = Pair::new();
        let head = pair.head("feature");
        assert_eq!(check_out_pr(&pair.local.root, &head).unwrap(), "feature");
        assert_eq!(pair.current(), "feature");
        assert_eq!(pair.tip(), head.sha);
        assert_eq!(
            pair.local
                .git(&["rev-parse", "--abbrev-ref", "feature@{upstream}"]),
            "origin/feature"
        );
    }

    #[test]
    fn an_existing_branch_behind_the_pr_fast_forwards_to_its_head() {
        let pair = Pair::new();
        pair.local.git(&["branch", "feature", "main"]);
        let head = pair.head("feature");
        assert_eq!(check_out_pr(&pair.local.root, &head).unwrap(), "feature");
        assert_eq!(pair.current(), "feature");
        assert_eq!(pair.tip(), head.sha);
    }

    #[test]
    fn a_pr_whose_head_moved_since_it_loaded_stops_before_the_checkout_moves() {
        let pair = Pair::new();
        let before = pair.tip();
        let loaded = pair.origin.git(&["rev-parse", "main"]);
        for head in [pair.head("feature"), pair.fork()] {
            let stale = PrHead {
                sha: loaded.clone(),
                ..head
            };
            assert_eq!(
                check_out_pr(&pair.local.root, &stale).unwrap_err(),
                "The pull request changed. Refresh and try again."
            );
            assert_eq!(pair.current(), "main");
            assert_eq!(pair.tip(), before);
        }
        // The same-repository branch was never created; a fork's `pr/7` may already hold
        // the newer head, but nothing was switched to it.
        assert_eq!(pair.local.git(&["branch", "--list", "feature"]), "");
    }

    #[test]
    fn a_diverged_local_branch_is_refused_and_nothing_moves() {
        let pair = Pair::new();
        pair.local.git(&["switch", "-c", "feature"]);
        pair.local.git(&["commit", "--allow-empty", "-m", "mine"]);
        let mine = pair.tip();
        pair.local.git(&["switch", "main"]);
        let before = pair.tip();

        let error = check_out_pr(&pair.local.root, &pair.head("feature")).unwrap_err();
        assert!(
            error.contains("feature") && error.contains("diverged"),
            "{error}"
        );
        assert_eq!(pair.current(), "main");
        assert_eq!(pair.tip(), before);
        assert_eq!(pair.local.git(&["rev-parse", "feature"]), mine);
    }

    #[test]
    fn a_fork_pr_lands_on_its_own_branch_and_fast_forwards_on_the_next_checkout() {
        let pair = Pair::new();
        let head = pair.fork();
        assert_eq!(check_out_pr(&pair.local.root, &head).unwrap(), "pr/7");
        assert_eq!(pair.current(), "pr/7");
        assert_eq!(pair.tip(), head.sha);

        // A new push to the PR, checked out again while `pr/7` is the current branch.
        pair.origin.git(&["switch", "fork"]);
        pair.origin
            .git(&["commit", "--allow-empty", "-m", "fork 2"]);
        pair.origin.git(&["update-ref", "refs/pull/7/head", "fork"]);
        pair.origin.git(&["switch", "main"]);
        let head = pair.fork();
        assert_eq!(check_out_pr(&pair.local.root, &head).unwrap(), "pr/7");
        assert_eq!(pair.tip(), head.sha);

        // And again from another branch.
        pair.origin.git(&["switch", "fork"]);
        pair.origin
            .git(&["commit", "--allow-empty", "-m", "fork 3"]);
        pair.origin.git(&["update-ref", "refs/pull/7/head", "fork"]);
        pair.origin.git(&["switch", "main"]);
        pair.local.git(&["switch", "main"]);
        let head = pair.fork();
        assert_eq!(check_out_pr(&pair.local.root, &head).unwrap(), "pr/7");
        assert_eq!(pair.current(), "pr/7");
        assert_eq!(pair.tip(), head.sha);
    }

    #[test]
    fn a_diverged_fork_branch_is_refused_by_git() {
        let pair = Pair::new();
        check_out_pr(&pair.local.root, &pair.fork()).unwrap();
        pair.local.git(&["commit", "--allow-empty", "-m", "mine"]);
        let mine = pair.tip();
        pair.local.git(&["switch", "main"]);
        assert!(check_out_pr(&pair.local.root, &pair.fork()).is_err());
        assert_eq!(pair.current(), "main");
        assert_eq!(pair.local.git(&["rev-parse", "pr/7"]), mine);
    }

    #[test]
    fn uncommitted_changes_that_do_not_conflict_come_along() {
        let pair = Pair::new();
        std::fs::write(pair.local.root.join("notes.txt"), "mine\n").unwrap();
        std::fs::write(pair.local.root.join("a.txt"), "edited\n").unwrap();
        check_out_pr(&pair.local.root, &pair.head("feature")).unwrap();
        assert_eq!(pair.current(), "feature");
        let read = |f: &str| std::fs::read_to_string(pair.local.root.join(f)).unwrap();
        assert_eq!(read("notes.txt"), "mine\n");
        assert_eq!(read("a.txt"), "edited\n");
    }

    #[test]
    fn a_conflicting_change_makes_git_refuse_and_nothing_moves() {
        let pair = Pair::new();
        std::fs::write(pair.local.root.join("a.txt"), "edited\n").unwrap();
        let before = pair.tip();
        let error = check_out_pr(&pair.local.root, &pair.fork()).unwrap_err();
        assert!(error.contains("a.txt"), "{error}");
        assert_eq!(pair.current(), "main");
        assert_eq!(pair.tip(), before);
        let edited = std::fs::read_to_string(pair.local.root.join("a.txt")).unwrap();
        assert_eq!(edited, "edited\n");
    }

    #[test]
    fn dirty_counts_staged_unstaged_and_untracked_paths() {
        let pair = Pair::new();
        let root = &pair.local.root;
        assert_eq!(dirty(root).unwrap(), 0);
        std::fs::write(root.join("a.txt"), "edited\n").unwrap();
        std::fs::write(root.join("staged.txt"), "new\n").unwrap();
        pair.local.git(&["add", "staged.txt"]);
        std::fs::create_dir(root.join("dir")).unwrap();
        std::fs::write(root.join("dir/one"), "").unwrap();
        std::fs::write(root.join("dir/two"), "").unwrap();
        assert_eq!(dirty(root).unwrap(), 4);
        // A staged rename is one path, though `-z` writes both names.
        pair.local.git(&["mv", "staged.txt", "renamed.txt"]);
        assert_eq!(dirty(root).unwrap(), 4);
    }

    #[test]
    fn invalid_branches_and_numbers_are_rejected_before_git_runs() {
        let pair = Pair::new();
        let before = pair.local.git(&["for-each-ref"]);
        for branch in ["", "-f", "a..b", "@{-1}", "has space", "x.lock", "HEAD"] {
            let head = pair.head("main");
            let head = PrHead {
                branch: branch.into(),
                ..head
            };
            assert!(check_out_pr(&pair.local.root, &head).is_err(), "{branch:?}");
        }
        let zero = PrHead {
            number: 0,
            ..pair.fork()
        };
        assert!(check_out_pr(&pair.local.root, &zero).is_err());
        assert_eq!(pair.local.git(&["for-each-ref"]), before);
        assert_eq!(pair.current(), "main");
    }

    #[test]
    fn a_checkout_with_two_push_urls_or_a_line_break_in_its_url_is_refused() {
        let local = Repo::new();
        local.git(&["remote", "add", "origin", "/srv/one.git"]);
        assert_eq!(read(&local.root).unwrap().push, "/srv/one.git");

        local.git(&["config", "--add", "remote.origin.pushurl", "/srv/one.git"]);
        local.git(&["config", "--add", "remote.origin.pushurl", "/srv/two.git"]);
        assert_eq!(
            read(&local.root).unwrap_err(),
            "The origin remote has more than one push URL. Use Git to review them, then refresh."
        );

        local.git(&["config", "--unset-all", "remote.origin.pushurl"]);
        let control = "The origin remote's URL has a line break or other control character. Fix it in Git, then refresh.";
        for odd in ["/srv/one.git\nsecond", "/srv/one.git\t", "/srv/one.git\n"] {
            local.git(&["config", "remote.origin.url", odd]);
            assert_eq!(read(&local.root).unwrap_err(), control, "{odd:?}");
        }
        local.git(&["config", "remote.origin.url", "/srv/one.git"]);
        for odd in ["/srv/one.git\t", "/srv/one.git\n"] {
            local.git(&["config", "remote.origin.pushurl", odd]);
            assert_eq!(read(&local.root).unwrap_err(), control, "{odd:?}");
        }
    }

    #[test]
    fn a_checkout_whose_folder_path_isnt_utf8_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let place = Repo::new();
        let odd = place.root.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        std::fs::create_dir(&odd).unwrap();
        git(&odd, &["init", "-q", "-b", "main"]).unwrap();
        git(&odd, &["remote", "add", "origin", "/srv/one.git"]).unwrap();
        let link = place.root.join("link");
        std::os::unix::fs::symlink(&odd, &link).unwrap();
        assert_eq!(
            read(&link).unwrap_err(),
            "The repository's folder path has characters Slice can't read. Rename the folder, then try again."
        );
    }

    #[test]
    fn an_origin_that_looks_like_an_option_is_pushed_to_as_a_url() {
        let local = Repo::new();
        let pwned = local.root.join("PWNED");
        let origin = format!("--receive-pack=touch {}", pwned.display());
        local.git(&["remote", "add", "origin", "placeholder"]);
        local.git(&["config", "remote.origin.url", &origin]);
        local.git(&["commit", "--allow-empty", "-m", "first"]);
        let checkout = read(&local.root).unwrap();
        assert_eq!(checkout.push, origin);
        // Read as options, the URL sets the receive-pack command and the refspec becomes an
        // ssh destination; read as a URL, Git refuses a path that starts with a dash.
        let error = push(&checkout).unwrap_err();
        assert!(error.contains("strange pathname"), "{error}");
        assert!(!pwned.exists());
    }

    #[test]
    fn a_push_never_pushes_a_submodule_too() {
        let lib = Repo::new();
        lib.git(&["commit", "--allow-empty", "-m", "lib base"]);
        lib.git(&["config", "receive.denyCurrentBranch", "ignore"]);
        let remote = Repo::new();
        remote.git(&["commit", "--allow-empty", "-m", "base"]);
        let local = Repo::new();
        let url = |r: &Repo| format!("file://{}", r.root.display());
        local.git(&["remote", "add", "origin", &url(&remote)]);
        local.git(&["switch", "-c", "topic"]);
        local.git(&["submodule", "add", &url(&lib), "lib"]);
        local.git(&["commit", "-m", "add lib"]);
        let published = lib.git(&["rev-parse", "main"]);
        let sub = |args: &[&str]| {
            let all = [&["-C", "lib", "-c", "user.name=T", "-c", "user.email=t@example.test"], args].concat();
            local.git(&all)
        };
        sub(&["commit", "--allow-empty", "-m", "private lib work"]);
        local.git(&["commit", "-am", "move lib"]);
        local.git(&["config", "push.recurseSubmodules", "on-demand"]);

        let checkout = read(&local.root).unwrap();
        push(&checkout).unwrap();
        assert_eq!(remote.git(&["rev-parse", "topic"]), checkout.head);
        assert_eq!(
            lib.git(&["log", "-1", "--format=%s", "main"]),
            "lib base",
            "the submodule's own remote moved from {published}"
        );
    }
}
