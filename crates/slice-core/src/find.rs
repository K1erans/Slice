//! The Git repositories in this machine's home folder, so Slice can list a host's
//! repositories instead of asking for a path.
use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The most repositories one listing holds.
pub const MOST: usize = 500;
/// How many folders below home a repository can be: `~/go/src/github.com/owner/repo` is 5 deep.
const DEPTH: usize = 5;
/// How long a scan looks before it gives what it has.
const LIMIT: Duration = Duration::from_secs(8);

/// Folders that hold no checkouts of the user's own, or that take long to read.
const SKIPPED: &[&str] = &["node_modules", "target", "vendor"];
/// The same, directly in a home folder. On a Mac, reading some of these asks for permission.
const SKIPPED_AT_HOME: &[&str] = &["Library", "Applications", "Music", "Movies", "Pictures"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub path: PathBuf,
    /// The current branch, empty when HEAD is detached or can't be read.
    pub branch: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    /// The most recently used first.
    pub repos: Vec<Found>,
    /// The scan stopped at a limit, so there may be more.
    pub partial: bool,
}

pub fn repositories() -> Result<Listing> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .ok_or("The home folder on this computer isn't set.")?;
    // The path `git` gives for a checkout has no links in it, so neither do these.
    let home = fs::canonicalize(&home)
        .map_err(|e| format!("Slice can't read the home folder on this computer. {e}"))?;
    let start = Instant::now();
    Ok(scan(&home, || start.elapsed() >= LIMIT, MOST))
}

/// Looks until `late`, level by level, so a limit drops the deepest folders. A folder that can't be read is
/// skipped, and links aren't followed.
fn scan(home: &Path, late: impl Fn() -> bool, most: usize) -> Listing {
    let mut found: Vec<(SystemTime, Found)> = Vec::new();
    let mut partial = false;
    let mut queue = VecDeque::from([(home.to_owned(), 0)]);
    'scan: while let Some((dir, depth)) = queue.pop_front() {
        if late() {
            partial = true;
            break;
        }
        if let Some(repo) = repository(&dir) {
            if found.len() == most {
                partial = true;
                break;
            }
            found.push(repo);
            // A home folder kept in Git still holds other checkouts; a project's folder doesn't.
            if depth > 0 {
                continue;
            }
        }
        if depth == DEPTH {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // One folder can hold any number of entries, or sit on a slow disk.
            if late() {
                partial = true;
                break 'scan;
            }
            // `file_type` doesn't follow links.
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            // A name that isn't plain text can't be sent or shown.
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.')
                || name.chars().any(char::is_control)
                || SKIPPED.contains(&name)
                || (depth == 0 && SKIPPED_AT_HOME.contains(&name))
            {
                continue;
            }
            queue.push_back((entry.path(), depth + 1));
        }
    }
    found.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.path.cmp(&y.path)));
    Listing {
        repos: found.into_iter().map(|(_, repo)| repo).collect(),
        partial,
    }
}

/// `dir` as a checkout, with when it was last used. Linked worktrees and submodules have a
/// `.git` file rather than a folder and belong to another checkout, so they don't count.
fn repository(dir: &Path) -> Option<(SystemTime, Found)> {
    let git = dir.join(".git");
    let head = git.join("HEAD");
    if !fs::symlink_metadata(&git).ok()?.is_dir() || !fs::metadata(&head).ok()?.is_file() {
        return None;
    }
    let used = ["index", "HEAD", "logs/HEAD"]
        .iter()
        .filter_map(|f| fs::metadata(git.join(f)).ok()?.modified().ok())
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let path = dir.to_owned();
    Some((
        used,
        Found {
            path,
            branch: branch(&head).unwrap_or_default(),
        },
    ))
}

fn branch(head: &Path) -> Option<String> {
    let mut text = String::new();
    let file = fs::File::open(head).ok()?;
    file.take(1024).read_to_string(&mut text).ok()?;
    let name = text.trim_end().strip_prefix("ref: refs/heads/")?;
    // `.invalid` stands in for the branch when refs are kept in reftables.
    (name.len() <= 255 && name != ".invalid" && !name.chars().any(char::is_control))
        .then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Home(PathBuf);
    impl Home {
        fn new() -> Self {
            static ID: AtomicU64 = AtomicU64::new(0);
            let id = ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("slice-find-{}-{id}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn never() -> bool {
        false
    }

    /// A `.git` folder in `home`/`at` on `head`, last used `age` seconds ago.
    fn checkout(home: &Path, at: &str, head: &str, age: u64) {
        let git = home.join(at).join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("HEAD"), head).unwrap();
        fs::File::options()
            .write(true)
            .open(git.join("HEAD"))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(age))
            .unwrap();
    }

    fn names(home: &Path, listing: &Listing) -> Vec<String> {
        let relative = |f: &Found| f.path.strip_prefix(home).unwrap().display().to_string();
        listing.repos.iter().map(relative).collect()
    }

    #[test]
    fn lists_checkouts_newest_first_with_their_branches() {
        let dir = Home::new();
        let home = dir.path();
        checkout(home, "old", "ref: refs/heads/main\n", 300);
        checkout(home, "code/new", "ref: refs/heads/feat/list\n", 10);
        checkout(home, "go/src/host/me/deep", "0123456789\n", 100);
        let listing = scan(home, never, MOST);
        assert_eq!(names(home, &listing), ["code/new", "go/src/host/me/deep", "old"]);
        let branches: Vec<_> = listing.repos.iter().map(|r| r.branch.as_str()).collect();
        assert_eq!(branches, ["feat/list", "", "main"]);
        assert!(!listing.partial);
    }

    #[test]
    fn skips_nested_hidden_linked_and_too_deep_folders() {
        let dir = Home::new();
        let home = dir.path();
        let main = "ref: refs/heads/main\n";
        checkout(home, "app", main, 0);
        for skipped in [
            "app/inner",
            ".cache/tool",
            "web/node_modules/dep",
            "Library/thing",
            "a/b/c/d/e/f",
        ] {
            checkout(home, skipped, main, 0);
        }
        // A linked worktree has a `.git` file, and an empty `.git` folder isn't a repository.
        fs::create_dir_all(home.join("worktree")).unwrap();
        fs::write(home.join("worktree/.git"), "gitdir: ../app/.git/worktrees/w\n").unwrap();
        fs::create_dir_all(home.join("broken/.git")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("app"), home.join("link")).unwrap();
        assert_eq!(names(home, &scan(home, never, MOST)), ["app"]);
    }

    #[test]
    fn a_home_folder_in_git_still_lists_what_is_in_it() {
        let dir = Home::new();
        checkout(dir.path(), "", "ref: refs/heads/dotfiles\n", 0);
        checkout(dir.path(), "app", "ref: refs/heads/main\n", 50);
        assert_eq!(names(dir.path(), &scan(dir.path(), never, MOST)), ["", "app"]);
    }

    #[test]
    fn a_limit_gives_what_was_found_and_says_there_may_be_more() {
        let dir = Home::new();
        for name in ["a", "b", "c"] {
            checkout(dir.path(), name, "ref: refs/heads/main\n", 0);
        }
        let capped = scan(dir.path(), never, 2);
        assert!(capped.partial && capped.repos.len() == 2);
        let exact = scan(dir.path(), never, 3);
        assert!(!exact.partial && exact.repos.len() == 3);
        let late = scan(dir.path(), || true, MOST);
        assert!(late.partial && late.repos.is_empty());
    }

    #[test]
    fn time_runs_out_inside_one_large_folder_too() {
        let dir = Home::new();
        for i in 0..50 {
            fs::create_dir(dir.path().join(format!("folder-{i}"))).unwrap();
        }
        let asked = std::cell::Cell::new(0);
        let late = || {
            asked.set(asked.get() + 1);
            asked.get() > 10
        };
        assert!(scan(dir.path(), late, MOST).partial);
        assert_eq!(asked.get(), 11, "it stops at once, with the folder half read");
    }
}
