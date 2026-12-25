use super::*;
use crate::command::{git, run};
use crate::fixture::Repo;
use std::collections::BTreeMap;
use std::process::Command;

/// A cache folder of one test, deleted after it.
struct Cache(PathBuf);

impl Cache {
    fn new() -> Cache {
        let dir = std::env::temp_dir().join(format!("slice-copy-test-{}", fresh_id()));
        fs::create_dir(&dir).unwrap();
        Cache(dir.canonicalize().unwrap())
    }

    /// The folders of the copies in it.
    fn copies(&self) -> Vec<PathBuf> {
        let Ok(list) = fs::read_dir(self.0.join("wiki")) else {
            return Vec::new();
        };
        let paths = list.map(|e| e.unwrap().path());
        paths.filter(|p| p.is_dir()).collect()
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write(repo: &Repo, path: &str, text: &str) {
    fs::write(repo.root.join(path), text).unwrap();
}

fn commit(repo: &Repo, path: &str, text: &str) -> String {
    write(repo, path, text);
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", path]);
    repo.git(&["rev-parse", "HEAD"])
}

fn url(repo: &Repo) -> String {
    repo.root.to_str().unwrap().to_owned()
}

/// A clone of `origin` that is one commit behind it. Returns the newest commit too.
fn behind() -> (Repo, Repo, String) {
    let origin = Repo::new();
    commit(&origin, "a.txt", "one\n");
    let repo = clone(&origin, &[]);
    let newest = commit(&origin, "a.txt", "two\n");
    (origin, repo, newest)
}

fn clone(origin: &Repo, args: &[&str]) -> Repo {
    let repo = Repo::new();
    fs::remove_dir_all(&repo.root).unwrap();
    let from = format!("file://{}", url(origin));
    let to = url(&repo);
    origin.git(&[&["clone"], args, &[&from, &to]].concat());
    repo.git(&["config", "user.name", "Slice Test"]);
    repo.git(&["config", "user.email", "slice@example.test"]);
    repo
}

/// Every file under `root` and its bytes, `.git` included. Not Git's objects or its list of worktrees.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let kind = fs::symlink_metadata(&path).unwrap();
            if kind.is_symlink() {
                let to = fs::read_link(&path).unwrap();
                found.insert(path, to.into_os_string().into_encoded_bytes());
            } else if kind.is_file() {
                let bytes = fs::read(&path).unwrap();
                found.insert(path, bytes);
            } else if !path.ends_with(".git/objects") && !path.ends_with(".git/worktrees") {
                folders.push(path);
            }
        }
    }
    found
}

fn assert_same(before: &BTreeMap<PathBuf, Vec<u8>>, root: &Path) {
    let after = snapshot(root);
    let changed: Vec<_> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(changed.is_empty(), "changed: {changed:?}");
}

/// No private ref and no worktree entry of Slice is left in `repo`.
fn assert_clean(repo: &Repo) {
    assert_eq!(repo.git(&["for-each-ref", "refs/slice"]), "");
    let list = repo.git(&["worktree", "list"]);
    assert!(!list.contains("slice-wiki"), "{list}");
    let entries = repo.root.join(".git/worktrees");
    if let Ok(entries) = fs::read_dir(entries) {
        for entry in entries {
            let name = entry.unwrap().file_name();
            assert!(!name.to_str().unwrap().starts_with("slice-wiki"));
        }
    }
}

/// A checkout with everything a careless fetch or checkout would disturb. Returns its remote and newest commit.
fn busy() -> (Repo, Repo, String) {
    let (origin, repo, _) = behind();
    origin.git(&["tag", "v1"]);
    origin.git(&["branch", "extra"]);
    let newest = commit(&origin, "b.txt", "b\n");
    repo.git(&["branch", "side"]);
    repo.git(&["update-ref", "refs/remotes/origin/gone", "HEAD"]);
    repo.git(&["remote", "set-head", "origin", "--delete"]);
    for (key, value) in [
        ("fetch.prune", "true"),
        ("fetch.pruneTags", "true"),
        ("fetch.writeCommitGraph", "true"),
        ("remote.origin.tagOpt", "--tags"),
        ("remote.origin.followRemoteHEAD", "always"),
        ("core.logAllRefUpdates", "always"),
        ("worktree.useRelativePaths", "true"),
    ] {
        repo.git(&["config", key, value]);
    }
    let extra = "+refs/heads/*:refs/mirror/*";
    repo.git(&["config", "--add", "remote.origin.fetch", extra]);
    write(&repo, "a.txt", "stashed\n");
    repo.git(&["stash"]);
    write(&repo, "staged.txt", "staged\n");
    repo.git(&["add", "staged.txt"]);
    write(&repo, "a.txt", "edited\n");
    write(&repo, ".env", "SECRET\n");
    write(&repo, ".git/FETCH_HEAD", "kept\n");
    write(&repo, ".git/ORIG_HEAD", "kept\n");
    (origin, repo, newest)
}

#[test]
fn a_copy_holds_the_newest_default_branch_and_leaves_the_checkout_as_it_was() {
    let (_origin, repo, newest) = busy();
    let cache = Cache::new();
    let before = snapshot(&repo.root);

    let copy = make(&repo.root, &cache.0, None).unwrap();
    assert_eq!((copy.branch.as_str(), &copy.commit), ("main", &newest));
    assert_eq!(copy.repo, repo.root);
    assert_eq!(
        fs::read_to_string(copy.root.join("a.txt")).unwrap(),
        "two\n"
    );
    assert!(copy.root.join("b.txt").exists());
    for absent in [".env", "staged.txt"] {
        assert!(!copy.root.join(absent).exists(), "{absent}");
    }
    assert_eq!(git(&copy.root, &["status", "--porcelain"]).unwrap(), "");
    assert_eq!(git(&copy.root, &["branch", "--show-current"]).unwrap(), "");
    let refs = repo.git(&["for-each-ref", "--format=%(refname)", "refs/slice"]);
    assert!(refs.starts_with("refs/slice/wiki/") && !refs.contains('\n'));

    remove(&copy, &cache.0).unwrap();
    assert!(!copy.root.exists());
    assert_same(&before, &repo.root);
    assert_clean(&repo);
    assert!(cache.copies().is_empty());
    remove(&copy, &cache.0).unwrap();
}

#[test]
fn a_killed_process_leaves_a_copy_the_next_sweep_removes() {
    const TEST: &str = "wiki::copy::tests::a_killed_process_leaves_a_copy_the_next_sweep_removes";
    if let Some(repo) = std::env::var_os("SLICE_COPY_TEST_REPO") {
        let cache = std::env::var_os("SLICE_COPY_TEST_CACHE").unwrap();
        make(Path::new(&repo), Path::new(&cache), None).unwrap();
        std::process::abort();
    }
    let (_origin, repo, _) = busy();
    let cache = Cache::new();
    let before = snapshot(&repo.root);
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
        .env("SLICE_COPY_TEST_REPO", &repo.root)
        .env("SLICE_COPY_TEST_CACHE", &cache.0)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(cache.copies().len(), 1, "{out:?}");
    assert!(repo.git(&["worktree", "list"]).contains("slice-wiki"));

    sweep(&cache.0);
    assert!(cache.copies().is_empty());
    assert_same(&before, &repo.root);
    assert_clean(&repo);
    sweep(&cache.0);
}

#[test]
fn a_sweep_leaves_a_copy_in_use_and_every_other_worktree() {
    let (_origin, repo, _) = behind();
    let cache = Cache::new();
    let other = cache.0.join("other");
    repo.git(&["worktree", "add", other.to_str().unwrap()]);
    let first = make(&repo.root, &cache.0, None).unwrap();
    let second = make(&repo.root, &cache.0, None).unwrap();
    // A worktree on a drive that isn't there now: `git worktree prune` would drop it.
    fs::rename(&other, cache.0.join("away")).unwrap();
    sweep(&cache.0);
    assert!(first.root.join("a.txt").exists() && second.root.join("a.txt").exists());
    remove(&first, &cache.0).unwrap();
    assert!(second.root.join("a.txt").exists());
    remove(&second, &cache.0).unwrap();
    assert_clean(&repo);
    assert!(repo.git(&["worktree", "list"]).contains("other"));
}

#[test]
fn the_default_branch_is_what_the_remote_says_it_is() {
    let cache = Cache::new();
    let made = |repo: &Repo| {
        let copy = make(&repo.root, &cache.0, None)?;
        remove(&copy, &cache.0).unwrap();
        assert_clean(repo);
        Ok::<_, String>((copy.branch, copy.commit))
    };
    let (origin, repo, main) = behind();
    origin.git(&["switch", "-c", "trunk/new"]);
    let trunk = commit(&origin, "t.txt", "t\n");
    // The clone's origin/HEAD still says main, which is still there.
    assert_eq!(made(&repo).unwrap(), ("trunk/new".into(), trunk.clone()));
    // A remote with a detached HEAD says nothing: what the clone remembers, else main.
    origin.git(&["branch", "old", "main"]);
    origin.git(&["switch", "--detach"]);
    repo.git(&["fetch"]);
    repo.git(&["remote", "set-head", "origin", "old"]);
    assert_eq!(made(&repo).unwrap(), ("old".into(), main.clone()));
    repo.git(&["remote", "set-head", "origin", "--delete"]);
    assert_eq!(made(&repo).unwrap(), ("main".into(), main));
    // The remembered branch was renamed on the remote.
    origin.git(&["switch", "trunk/new"]);
    origin.git(&["branch", "-D", "main"]);
    repo.git(&["remote", "set-head", "origin", "main"]);
    assert_eq!(made(&repo).unwrap(), ("trunk/new".into(), trunk.clone()));
    // One remote by another name.
    repo.git(&["remote", "rename", "origin", "upstream"]);
    assert_eq!(made(&repo).unwrap().1, trunk);
    // Two, and neither is origin.
    repo.git(&["remote", "add", "fork", &url(&origin)]);
    assert!(made(&repo).unwrap_err().contains("origin"));
}

#[test]
fn a_repository_without_a_remote_uses_its_local_default_branch() {
    let cache = Cache::new();
    let repo = Repo::new();
    let branch = || {
        let copy = make(&repo.root, &cache.0, None)?;
        remove(&copy, &cache.0).unwrap();
        Ok::<_, String>(copy.branch)
    };
    assert!(branch().unwrap_err().contains("commit"));
    assert!(cache.copies().is_empty());
    commit(&repo, "a.txt", "a\n");
    repo.git(&["switch", "-c", "work"]);
    assert_eq!(branch().unwrap(), "main");
    repo.git(&["branch", "master"]);
    repo.git(&["branch", "-D", "main"]);
    assert_eq!(branch().unwrap(), "master");
    repo.git(&["config", "init.defaultBranch", "work"]);
    assert_eq!(branch().unwrap(), "work");
    repo.git(&["config", "init.defaultBranch", "missing"]);
    repo.git(&["branch", "-m", "master", "other"]);
    assert!(branch().unwrap_err().contains("init.defaultBranch"));
    repo.git(&["branch", "-D", "other"]);
    assert_eq!(branch().unwrap(), "work");
}

#[test]
fn a_failed_copy_says_why_and_leaves_nothing() {
    let (origin, repo, _) = behind();
    let cache = Cache::new();
    assert!(make(&cache.0, &cache.0, None).is_err());
    assert!(make(&repo.root, &cache.0, Some("HEAD")).is_err());
    assert!(make(&repo.root, &cache.0, Some(" ")).is_err());
    let before = snapshot(&repo.root);
    fs::rename(origin.root.join(".git"), origin.root.join("off")).unwrap();
    let error = make(&repo.root, &cache.0, None).unwrap_err();
    assert!(
        error.contains("origin") && error.contains("connection"),
        "{error}"
    );
    fs::rename(origin.root.join("off"), origin.root.join(".git")).unwrap();
    assert!(cache.copies().is_empty());
    assert_same(&before, &repo.root);
    assert_clean(&repo);

    // A remote with no commits.
    let empty = Repo::new();
    repo.git(&["remote", "set-url", "origin", &url(&empty)]);
    repo.git(&["update-ref", "--no-deref", "-d", "refs/remotes/origin/HEAD"]);
    repo.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    let error = make(&repo.root, &cache.0, None).unwrap_err();
    assert!(error.contains("no default branch"), "{error}");
}

#[test]
fn hooks_filters_and_links_do_nothing() {
    let origin = Repo::new();
    let out = Cache::new();
    let ran = out.0.join("ran");
    let command = format!("touch '{}'; cat", ran.display());
    std::os::unix::fs::symlink("/etc/passwd", origin.root.join("link")).unwrap();
    write(
        &origin,
        ".gitattributes",
        "*.big filter=l.f s\n*.key filter=proc\n",
    );
    write(&origin, "x.key", "encrypted\n");
    write(&origin, "crlf.txt", "a\r\nb\n");
    let commit_id = commit(&origin, "x.big", "pointer\n");
    let repo = clone(&origin, &[]);
    for (key, value) in [
        ("filter.l.smudge", command.as_str()),
        ("filter.l.required", "true"),
        ("filter.proc.process", &command),
        ("filter.proc.required", "true"),
        ("core.fsmonitor", &command),
        ("core.autocrlf", "true"),
        ("hook.watch.command", &command),
        ("core.sparseCheckout", "true"),
    ] {
        repo.git(&["config", key, value]);
    }
    for event in [
        "reference-transaction",
        "post-checkout",
        "post-index-change",
    ] {
        repo.git(&["config", "--add", "hook.watch.event", event]);
        let hook = repo.root.join(".git/hooks").join(event);
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, format!("#!/bin/sh\n{command}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::create_dir_all(repo.root.join(".git/info")).unwrap();
    write(&repo, ".git/info/sparse-checkout", "/crlf.txt\n");
    let _ = fs::remove_file(&ran);
    let before = snapshot(&repo.root);

    let copy = make(&repo.root, &out.0, None).unwrap();
    assert_eq!(copy.commit, commit_id);
    for (path, text) in [
        ("x.big", "pointer\n"),
        ("x.key", "encrypted\n"),
        ("crlf.txt", "a\r\nb\n"),
        ("link", "/etc/passwd"),
    ] {
        assert_eq!(fs::read_to_string(copy.root.join(path)).unwrap(), text);
    }
    assert!(!copy.root.join("link").is_symlink());
    remove(&copy, &out.0).unwrap();
    assert!(!ran.exists(), "something of the repository ran");
    assert_same(&before, &repo.root);
}

#[test]
fn a_named_commit_is_copied_without_a_fetch_and_a_lost_one_gives_the_newest() {
    let (origin, repo, newest) = behind();
    let cache = Cache::new();
    let old = repo.git(&["rev-parse", "HEAD"]);
    let copied = |at: &str| {
        let copy = make(&repo.root, &cache.0, Some(at)).unwrap();
        remove(&copy, &cache.0).unwrap();
        assert_eq!(copy.branch, "main");
        copy.commit
    };
    assert_eq!(copied(&"1".repeat(40)), newest);
    fs::rename(origin.root.join(".git"), origin.root.join("off")).unwrap();
    assert_eq!(copied(&old), old);
}

#[test]
fn linked_shallow_and_rebasing_checkouts_can_be_copied() {
    let (origin, repo, newest) = behind();
    let cache = Cache::new();
    let check = |root: &Path| {
        let before = snapshot(root);
        let copy = make(root, &cache.0, None).unwrap();
        assert_eq!(copy.commit, newest);
        remove(&copy, &cache.0).unwrap();
        assert_same(&before, root);
    };
    let linked = cache.0.join("linked");
    repo.git(&["worktree", "add", linked.to_str().unwrap()]);
    check(&linked);

    // The linked checkout goes away while a copy made from it is in use.
    let copy = make(&linked, &cache.0, None).unwrap();
    fs::remove_dir_all(&linked).unwrap();
    remove(&copy, &cache.0).unwrap();
    assert_clean(&repo);

    commit(&repo, "a.txt", "mine\n");
    repo.git(&["switch", "-c", "topic", "HEAD~1"]);
    commit(&repo, "a.txt", "topic\n");
    let rebase = run(&repo.root, &["rebase", "main"], None).unwrap();
    assert!(!rebase.status.success());
    check(&repo.root);

    let shallow = clone(&origin, &["--depth=1"]);
    check(&shallow.root);
    assert_clean(&shallow);
}

#[test]
fn a_partial_clone_can_be_copied_again_after_every_new_commit() {
    let origin = Repo::new();
    origin.git(&["config", "uploadpack.allowFilter", "true"]);
    commit(&origin, "a.txt", "one\n");
    let repo = clone(&origin, &["--filter=blob:none", "--no-checkout"]);
    commit(&origin, "a.txt", "two\n");
    let cache = Cache::new();
    // What the error advises when files are missing.
    repo.git(&["fetch", "--refetch", "--no-filter"]);
    let config = fs::read(repo.root.join(".git/config")).unwrap();
    for text in ["three\n", "four\n"] {
        commit(&origin, "a.txt", text);
        let copy = make(&repo.root, &cache.0, None).unwrap();
        assert_eq!(fs::read_to_string(copy.root.join("a.txt")).unwrap(), text);
        remove(&copy, &cache.0).unwrap();
    }
    assert_eq!(fs::read(repo.root.join(".git/config")).unwrap(), config);
}

#[test]
fn a_copy_is_removed_when_parts_of_it_are_gone() {
    let (_origin, repo, _) = behind();
    let cache = Cache::new();
    let made = || make(&repo.root, &cache.0, None).unwrap();

    let copy = made();
    fs::remove_dir_all(&copy.root).unwrap();
    remove(&copy, &cache.0).unwrap();
    assert_clean(&repo);

    let copy = made();
    fs::remove_file(copy.root.join(".git")).unwrap();
    remove(&copy, &cache.0).unwrap();
    assert_clean(&repo);

    let copy = made();
    fs::remove_dir_all(repo.root.join(".git/worktrees")).unwrap();
    remove(&copy, &cache.0).unwrap();
    assert_clean(&repo);

    // The user emptied the cache.
    let copy = made();
    fs::remove_dir_all(cache.0.join("wiki")).unwrap();
    remove(&copy, &cache.0).unwrap();
    assert_clean(&repo);

    // `git worktree add` was killed half way: its entry is locked.
    let copy = made();
    repo.git(&["worktree", "lock", copy.root.to_str().unwrap()]);
    remove(&copy, &cache.0).unwrap();
    assert_clean(&repo);

    let copy = made();
    fs::remove_dir_all(&repo.root).unwrap();
    remove(&copy, &cache.0).unwrap();
    assert!(cache.copies().is_empty());
}

#[test]
fn nothing_slice_did_not_make_is_removed() {
    let (_origin, repo, _) = behind();
    let cache = Cache::new();
    let copy = make(&repo.root, &cache.0, None).unwrap();
    let folder = copy.root.parent().unwrap().to_owned();
    let id = folder.file_name().unwrap().to_str().unwrap().to_owned();
    let wiki = folder.parent().unwrap().to_owned();
    for root in [
        repo.root.clone(),
        folder.clone(),
        wiki.clone(),
        copy.root.join("."),
        copy.root.join(".."),
        folder
            .join("../..")
            .join("x")
            .join(copy.root.file_name().unwrap()),
        PathBuf::new(),
    ] {
        let fake = CleanCopy {
            root: root.clone(),
            ..copy.clone()
        };
        assert!(remove(&fake, &cache.0).is_err(), "{root:?}");
    }
    assert!(copy.root.join("a.txt").exists());

    // A dead copy whose record was changed to name other things.
    release(&folder);
    let file = folder.join(RECORD);
    let good = fs::read_to_string(&file).unwrap();
    let private = format!("refs/slice/wiki/{id}");
    let root = copy.root.to_str().unwrap();
    for bad in [
        good.replace(&private, "refs/heads/main"),
        good.replace(root, repo.root.to_str().unwrap()),
        String::new(),
        "{}".into(),
    ] {
        assert_ne!(bad, good);
        fs::write(&file, bad).unwrap();
        sweep(&cache.0);
        assert!(remove(&copy, &cache.0).is_err());
        assert!(repo.root.join("a.txt").exists() && copy.root.exists());
        repo.git(&["rev-parse", "--verify", "refs/heads/main"]);
        repo.git(&["rev-parse", "--verify", &private]);
    }
    fs::write(&file, good).unwrap();

    // Folders and links that aren't copies.
    let kept = wiki.join("notes");
    fs::create_dir(&kept).unwrap();
    let odd = wiki.join("0".repeat(32));
    fs::create_dir(&odd).unwrap();
    fs::write(odd.join("mine.txt"), "mine").unwrap();
    let link = wiki.join("1".repeat(32));
    std::os::unix::fs::symlink(&repo.root, &link).unwrap();
    // A copy replaced by a link to the checkout.
    fs::remove_dir_all(&copy.root).unwrap();
    std::os::unix::fs::symlink(&repo.root, &copy.root).unwrap();
    sweep(&cache.0);
    assert!(!folder.exists());
    assert!(kept.exists() && odd.join("mine.txt").exists() && link.is_symlink());
    assert!(repo.root.join("a.txt").exists());
    assert_clean(&repo);
}

#[test]
fn a_copy_is_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let (_origin, repo, _) = behind();
    let cache = Cache::new();
    let copy = make(&repo.root, &cache.0, None).unwrap();
    let folder = copy.root.parent().unwrap();
    for dir in [folder.parent().unwrap(), folder, &copy.root] {
        let mode = fs::metadata(dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{dir:?}");
    }
    remove(&copy, &cache.0).unwrap();
}

#[test]
fn a_test_never_uses_the_real_cache_folder() {
    let dir = cache_dir().unwrap();
    assert!(dir.starts_with(std::env::temp_dir()), "{dir:?}");
    let env = |set: &'static [(&str, &str)]| {
        move |key: &str| set.iter().find(|(k, _)| *k == key).map(|(_, v)| v.into())
    };
    let find = |set| system_cache(env(set)).map(|dir| dir.to_str().unwrap().to_owned());
    assert_eq!(
        find(&[("SLICE_CACHE_DIR", "/s"), ("HOME", "/h")]).unwrap(),
        "/s"
    );
    let home = if cfg!(target_os = "macos") {
        "/h/Library/Caches/slice"
    } else {
        "/h/.cache/slice"
    };
    assert_eq!(
        find(&[("SLICE_CACHE_DIR", ""), ("HOME", "/h")]).unwrap(),
        home
    );
    if cfg!(not(target_os = "macos")) {
        assert_eq!(
            find(&[("XDG_CACHE_HOME", "/x"), ("HOME", "/h")]).unwrap(),
            "/x/slice"
        );
        assert_eq!(
            find(&[("XDG_CACHE_HOME", "rel"), ("HOME", "/h")]).unwrap(),
            home
        );
    }
    assert!(find(&[]).is_err());
}

#[test]
fn a_commit_asked_for_by_id_keeps_the_name_its_branch_has_on_the_remote() {
    let origin = Repo::new();
    commit(&origin, "a.txt", "one\n");
    origin.git(&["branch", "-M", "master"]);
    let repo = clone(&origin, &[]);
    origin.git(&["branch", "-M", "main"]);
    commit(&origin, "a.txt", "two\n");
    let cache = Cache::new();
    let before = snapshot(&repo.root);
    let made = |at: Option<&str>| {
        let copy = make(&repo.root, &cache.0, at).unwrap();
        remove(&copy, &cache.0).unwrap();
        (copy.branch, copy.commit)
    };
    let newest = made(None);
    assert_eq!(newest.0, "main");
    assert_eq!(made(Some(&newest.1)), newest);
    // The old branch comes back beside the default one.
    origin.git(&["branch", "master", "HEAD~1"]);
    assert_eq!(made(None), newest);
    assert_eq!(made(Some(&newest.1)), newest);
    assert_same(&before, &repo.root);
}
