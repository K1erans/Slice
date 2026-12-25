//! What a repository holds at one commit, read from Git's objects and never from the file system: a symbolic link
//! can't lead out of the repository, and nothing uncommitted is seen.

use super::write::lines_hash;
use super::{Lines, Source};
use crate::Result;
use crate::command::{failure, git, run};
use crate::job::invisible;
use crate::rules::glob::glob;
use serde::{Deserialize, Serialize};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// A larger file isn't read.
const FILE_LIMIT: u64 = 2 * 1024 * 1024;
/// Lines of context on each side of an [`excerpt`].
const CONTEXT: u32 = 3;
/// The most lines an [`excerpt`] has.
const EXCERPT_LIMIT: usize = 400;

/// The files of one commit.
pub struct Files {
    root: PathBuf,
    commit: String,
    /// Sorted.
    paths: Vec<String>,
    /// Bytes, beside `paths`.
    sizes: Vec<u64>,
    /// Older commits, as far as they were asked for. `None`: the repository doesn't have it.
    past: RefCell<HashMap<String, Option<Rc<Past>>>>,
}

/// Another commit, seen from this one.
struct Past {
    files: Files,
    /// The files renamed since, by their old name.
    renamed: OnceCell<HashMap<String, String>>,
}

impl Files {
    /// The files of `commit` (a full id) in the repository at `root`. One whose name has a line break or a sign nobody
    /// sees is left out: shown or copied, it could pass for something else.
    pub fn at(root: &Path, commit: &str) -> Result<Files> {
        if !full_id(commit) {
            return Err("That isn't a commit id.".into());
        }
        let list = run(root, &["ls-tree", "-r", "-l", "-z", "--full-tree", commit], None)?;
        if !list.status.success() {
            return Err(failure(&list));
        }
        let mut found: Vec<(String, u64)> = list
            .stdout
            .split(|b| *b == 0)
            .filter_map(|entry| {
                // "100644 blob <id> <size>\t<path>". A symbolic link is 120000, a submodule 160000.
                let entry = std::str::from_utf8(entry).ok()?;
                let (meta, path) = entry.split_once('\t').filter(|(_, path)| plain(path))?;
                let mut meta = meta.split_ascii_whitespace();
                let size = meta.next().filter(|mode| mode.starts_with("100")).and(meta.nth(2))?;
                Some((path.to_owned(), size.parse().ok()?))
            })
            .collect();
        found.sort();
        let (paths, sizes) = found.into_iter().unzip();
        Ok(Files {
            root: root.to_owned(),
            commit: commit.to_owned(),
            paths,
            sizes,
            past: RefCell::default(),
        })
    }

    /// Every regular file's path, sorted. No symbolic links or submodules, and no path that isn't UTF-8.
    /// Without the files that a glob of `skip` matches.
    pub fn skipping(self, skip: &[String]) -> Files {
        let files = self.paths.into_iter().zip(self.sizes);
        let kept = files.filter(|(path, _)| !skip.iter().any(|pattern| glob(pattern, path)));
        let (paths, sizes) = kept.unzip();
        Files {
            paths,
            sizes,
            ..self
        }
    }

    /// Those of the `skip` globs that match no folder here, unless they take all of it. A coding tool's rule for such a
    /// glob hides the same files; for any other it would hide a whole folder that `skip` doesn't.
    pub fn sparing_folders(&self, skip: &[String]) -> Vec<String> {
        let mut folders: Vec<&str> = self
            .paths
            .iter()
            .flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at]))
            .collect();
        folders.sort();
        folders.dedup();
        let spares = |pattern: &&String| {
            let pattern = pattern.trim();
            pattern.ends_with("/**") || !folders.iter().any(|folder| glob(pattern, folder))
        };
        skip.iter().filter(spares).cloned().collect()
    }

    fn place(&self, path: &str) -> Option<usize> {
        self.paths.binary_search_by(|p| p.as_str().cmp(path)).ok()
    }

    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// A file's text, invalid UTF-8 replaced. `None`: there is no such file, or it is binary or over 2 MiB.
    pub fn text(&self, path: &str) -> Option<String> {
        let at = self.place(path)?;
        if self.sizes[at] > FILE_LIMIT {
            return None;
        }
        let name = format!("{}:{path}", self.commit);
        let blob = run(&self.root, &["cat-file", "blob", &name], None).ok()?;
        (blob.status.success() && !blob.stdout.contains(&0))
            .then(|| String::from_utf8_lossy(&blob.stdout).into_owned())
    }

    /// The full id and message of commit `id` (at least 7 digits of it), when it is `commit` or one of its ancestors.
    pub fn message(&self, id: &str) -> Option<(String, String)> {
        if id.len() < 7 || !hex(id) {
            return None;
        }
        let name = format!("{id}^{{commit}}");
        let id = git(&self.root, &["rev-parse", "--verify", "--quiet", &name]).ok()?;
        let id = id.trim_end().to_owned();
        let ancestor = ["merge-base", "--is-ancestor", &id, &self.commit];
        if !run(&self.root, &ancestor, None).ok()?.status.success() {
            return None;
        }
        let message = git(&self.root, &["log", "-1", "--format=%B", &id]).ok()?;
        Some((id, message))
    }

    /// Whether every one of these lines stands as it did at its own commit: its file still has them, wherever they are now,
    /// under any name. Lines that were gone there already are as they were while they are gone; they aren't once their
    /// file comes back or goes. Sources that aren't lines of a file never change.
    pub fn still_reads(&self, cited: &[Source]) -> bool {
        cited.iter().filter_map(Source::lines).all(|lines| {
            let now = self.stands(&self.followed(lines));
            match self.past(&lines.commit) {
                Some(then) => then.files.stands(lines) == now,
                None => now == Some(true),
            }
        })
    }

    /// Whether the file of these lines has their text, anywhere. `None`: there is no such file.
    fn stands(&self, lines: &Lines) -> Option<bool> {
        self.place(&lines.path)?;
        let text = self.text(&lines.path).unwrap_or_default();
        let text: Vec<&str> = text.lines().collect();
        let count = lines.end.saturating_sub(lines.start) as usize + 1;
        Some(
            text.windows(count)
                .any(|some| lines_hash(&some.join("\n")) == lines.hash),
        )
    }

    /// `lines` with the name that their file has here, when it was renamed since their commit.
    pub fn followed(&self, lines: &Lines) -> Lines {
        let mut lines = lines.clone();
        if self.place(&lines.path).is_none()
            && let Some(past) = self.past(&lines.commit)
            && let Some(path) = past
                .renamed
                .get_or_init(|| self.renamed_since(&lines.commit))
                .get(&lines.path)
        {
            lines.path.clone_from(path);
        }
        lines
    }

    fn past(&self, commit: &str) -> Option<Rc<Past>> {
        let mut past = self.past.borrow_mut();
        let read = || {
            let files = Files::at(&self.root, commit).ok()?;
            Some(Rc::new(Past {
                files,
                renamed: OnceCell::new(),
            }))
        };
        past.entry(commit.to_owned()).or_insert_with(read).clone()
    }

    fn renamed_since(&self, commit: &str) -> HashMap<String, String> {
        let args = [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "-M",
            "--diff-filter=R",
            commit,
            &self.commit,
        ];
        let Some(list) = run(&self.root, &args, None)
            .ok()
            .filter(|list| list.status.success())
        else {
            return HashMap::new();
        };
        // "R087", the old name and the new one.
        let list = String::from_utf8_lossy(&list.stdout);
        let parts: Vec<&str> = list.split_terminator('\0').collect();
        let (renames, _) = parts.as_chunks();
        renames
            .iter()
            .map(|[_, old, new]| ((*old).to_owned(), (*new).to_owned()))
            .collect()
    }

    /// Whether `words` stand together on one line of some text file.
    pub fn mentions(&self, words: &str) -> bool {
        !words.trim().is_empty()
            && !words.contains('\n')
            && run(
                &self.root,
                &["grep", "-q", "-I", "-F", "-e", words, &self.commit],
                None,
            )
            .is_ok_and(|out| out.status.success())
    }
}

/// Part of a file at a commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excerpt {
    /// The number of the first line in `lines`.
    pub first: u32,
    pub lines: Vec<String>,
}

/// The cited `lines` in the repository at `root`, with a few lines around them.
pub fn excerpt(root: &Path, lines: &Lines) -> Result<Excerpt> {
    let text = Files::at(root, &lines.commit)?
        .text(&lines.path)
        .ok_or("Slice can't read that file at the commit the page cites.")?;
    let first = lines.start.saturating_sub(CONTEXT).max(1);
    let last = lines.end.saturating_add(CONTEXT);
    let count = (last.saturating_sub(first) as usize + 1).min(EXCERPT_LIMIT);
    Ok(Excerpt {
        first,
        lines: text
            .lines()
            .skip(first as usize - 1)
            .take(count)
            .map(|line| line.chars().take(2000).collect())
            .collect(),
    })
}

/// Whether a file name reads as what it is.
fn plain(path: &str) -> bool {
    !path
        .chars()
        .any(|c| c.is_control() || invisible(c) || matches!(c, '\u{2028}' | '\u{2029}'))
}

fn hex(id: &str) -> bool {
    id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A whole commit id: SHA-1 or SHA-256.
pub(super) fn full_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && hex(id)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::fixture::Repo;
    use std::fs;

    #[test]
    fn reads_the_commit_and_nothing_else() {
        let repo = Repo::new();
        fs::write(repo.root.join("a.rs"), "one\ntwo\n// run cargo xtask now\n").unwrap();
        fs::write(repo.root.join("b.bin"), [0, 1, 2]).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", repo.root.join("link")).unwrap();
        repo.git(&["add", "."]);
        repo.git(&["commit", "-m", "First\n\nBecause it is needed."]);
        let first = repo.git(&["rev-parse", "HEAD"]);
        repo.git(&["switch", "-c", "other"]);
        repo.git(&["commit", "--allow-empty", "-m", "Elsewhere"]);
        let other = repo.git(&["rev-parse", "HEAD"]);
        fs::write(repo.root.join("a.rs"), "uncommitted").unwrap();
        fs::write(repo.root.join(".env"), "SECRET").unwrap();

        let files = Files::at(&repo.root, &first).unwrap();
        assert_eq!(files.paths(), ["a.rs", "b.bin"]);
        assert_eq!(files.text("a.rs").unwrap(), "one\ntwo\n// run cargo xtask now\n");
        for path in ["b.bin", "link", ".env", "../a.rs", "/etc/passwd", ""] {
            assert_eq!(files.text(path), None, "{path}");
        }
        let (id, message) = files.message(&first[..8]).unwrap();
        assert_eq!(id, first);
        assert!(message.contains("Because it is needed."));
        for id in [other.as_str(), "HEAD", "--all", "abc", "0000000"] {
            assert_eq!(files.message(id), None, "{id}");
        }
        assert!(files.mentions("cargo xtask"));
        for words in ["uncommitted", "SECRET", "cargo\nxtask", " ", "-e"] {
            assert!(!files.mentions(words), "{words}");
        }
        assert!(Files::at(&repo.root, "HEAD").is_err());

        let lines = Lines {
            path: "a.rs".into(),
            start: 2,
            end: 9,
            hash: String::new(),
            commit: first,
        };
        let got = excerpt(&repo.root, &lines).unwrap();
        assert_eq!((got.first, got.lines.len()), (1, 3));
    }

    #[test]
    fn a_file_name_that_shows_as_another_is_left_out() {
        let repo = Repo::new();
        let odd = ["a\ntouch owned\n.md", "\u{202e}dm.a", "a\u{200b}.md", "a\u{2028}.md", "a\t.md", "a\u{7f}"];
        for name in odd {
            fs::write(repo.root.join(name), "x\n").unwrap();
        }
        fs::write(repo.root.join("é 日本.md"), "x\n").unwrap();
        repo.git(&["add", "."]);
        repo.git(&["commit", "-m", "Odd"]);
        let files = Files::at(&repo.root, &repo.git(&["rev-parse", "HEAD"])).unwrap();
        assert_eq!(files.paths(), ["é 日本.md"]);
        assert!(odd.iter().all(|name| files.text(name).is_none()));
    }
}
