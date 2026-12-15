//! Shared by the rp-* models: an isolated Git environment, a `git` runner and a tree listing.
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The environment for the server and every Git command: no user config, fixed dates, no
/// identity, and an ssh stand-in that only logs and fails. Nothing here reaches a network.
pub fn env(home: &Path, ssh: &Path) -> Vec<(String, String)> {
    let path = std::env::var("PATH").unwrap_or_default();
    [
        ("PATH", path),
        ("HOME", home.display().to_string()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z".into()),
        ("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z".into()),
        ("GIT_SSH", ssh.display().to_string()),
        ("LC_ALL", "C".into()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

/// Makes this process's own Git calls (the in-process "local" side) use the same environment.
pub fn adopt(env: &[(String, String)]) {
    for (k, v) in env {
        // Safe here: the model runs one trial at a time and starts no thread before this.
        unsafe { std::env::set_var(k, v) };
    }
    for k in [
        "GIT_AUTHOR_NAME",
        "GIT_AUTHOR_EMAIL",
        "GIT_COMMITTER_NAME",
        "GIT_COMMITTER_EMAIL",
        "GIT_ALLOW_PROTOCOL",
        "GIT_TEMPLATE_DIR",
        "GIT_DIR",
        "GIT_WORK_TREE",
    ] {
        unsafe { std::env::remove_var(k) };
    }
}

pub fn git_env(dir: &Path, args: &[&str], env: &[(String, String)]) -> (bool, String) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run git");
    let text = String::from_utf8_lossy(&out.stdout).trim_end().to_string()
        + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text)
}

/// Every entry under `root` except `origin.git`, not following symlinks and not entering
/// `.git`: `path -> kind` where files carry their size and links their target.
pub fn tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            if rel == "origin.git" || rel == "sshlog" {
                continue;
            }
            let Ok(md) = fs::symlink_metadata(&p) else { continue };
            if md.file_type().is_symlink() {
                let t = fs::read_link(&p).unwrap_or_default();
                out.insert(rel, format!("l:{}", t.display()));
            } else if md.is_dir() {
                out.insert(rel, "d".into());
                if p.file_name().is_some_and(|n| n != ".git") {
                    walk(base, &p, out);
                }
            } else {
                out.insert(rel, format!("f:{}", md.len()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// `/a/b/../c` without touching the disk.
pub fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

pub fn unlock(root: &Path) {
    let _ = fs::set_permissions(root.join("world/ro"), fs::Permissions::from_mode(0o755));
}

pub fn write_ssh_stub(path: &Path) {
    fs::write(path, "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$(dirname \"$0\")/sshlog\"\nexit 1\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
