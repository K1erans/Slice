//! What changed in a repository between two commits, from Git's own diff.

use super::ask::fenced;
use super::files::full_id;
use crate::Result;
use crate::command::{TOO_LARGE, failure, git, run};
use crate::job::invisible;
use crate::rules::glob::glob;
use crate::rules::noise::noise;
use std::path::{Path, PathBuf};

/// The most bytes of a patch in a prompt. A larger one is left out: the job reads the files.
const PATCH: usize = 400_000;
/// The least that Git writes in a patch for each path it is given, beside the path itself.
const HEADER: usize = 16;
/// The most bytes of the list of files.
const LIST: usize = 40_000;

pub struct Changes {
    root: PathBuf,
    from: String,
    to: String,
    /// By new path, or the old one of a deleted file. Renames are found as Git finds them. Files AutoWiki ignores are
    /// here too, marked.
    pub files: Vec<Changed>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// `None`: a new file.
    pub old: Option<String>,
    /// `None`: deleted.
    pub new: Option<String>,
    /// In order, without context. Empty for a file that only moved, [`EVERYTHING`] when Git shows no lines of a change.
    pub hunks: Vec<Hunk>,
    /// Git shows no lines of it and searches none: it has no text, or `.gitattributes` says so.
    pub binary: bool,
    /// A lock file, a generated file or one the setup skips: it affects no page.
    pub ignored: bool,
}

/// Lines `old` of the old file became lines `new` of the new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old: Span,
    pub new: Span,
}

/// `count` lines after line `after`, so an empty one still has a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub after: u32,
    pub count: u32,
}

impl Changed {
    /// Its path now, or before it was deleted.
    pub fn path(&self) -> &str {
        self.new
            .as_deref()
            .or(self.old.as_deref())
            .unwrap_or_default()
    }
}

impl Changes {
    /// From commit `from` to `to` (full ids) in the repository at `root`; neither has to be the other's ancestor.
    /// `skip`: globs of paths AutoWiki ignores.
    pub fn between(root: &Path, from: &str, to: &str, skip: &[String]) -> Result<Changes> {
        if !full_id(from) || !full_id(to) {
            return Err("That isn't a commit id.".into());
        }
        let kept = |path: &Option<String>| {
            let skips = |path: &str| skip.iter().any(|pattern| glob(pattern, path));
            path.clone()
                .filter(|path| plain(path) && !noise(path) && !skips(path))
        };
        let list = run(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--name-status",
                "-z",
                "-M",
                from,
                to,
            ],
            None,
        )?;
        if !list.status.success() {
            return Err(failure(&list));
        }
        let list = String::from_utf8_lossy(&list.stdout).into_owned();
        let mut parts = list.split('\0').filter(|part| !part.is_empty());
        let mut files = Vec::new();
        while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
            let path = path.to_owned();
            let (old, new) = match status.as_bytes()[0] {
                b'A' => (None, Some(path)),
                b'D' => (Some(path), None),
                b'R' => (Some(path), parts.next().map(str::to_owned)),
                b'C' => (None, parts.next().map(str::to_owned)),
                _ => (Some(path.clone()), Some(path)),
            };
            // One that moved out of a skipped folder is new to the wiki, and one that moved into it is gone.
            let (old, new, ignored) = match (kept(&old), kept(&new)) {
                (None, None) => (old, new, true),
                (old, new) => (old, new, false),
            };
            files.push(Changed {
                old,
                new,
                hunks: Vec::new(),
                binary: false,
                ignored,
            });
        }
        let mut changes = Changes {
            root: root.to_owned(),
            from: from.to_owned(),
            to: to.to_owned(),
            files,
        };
        changes.find_hunks()?;
        changes.files.retain(|file| plain(file.path()));
        Ok(changes)
    }

    /// These files, for tests of what reads them.
    #[cfg(test)]
    pub fn of(files: Vec<Changed>) -> Changes {
        Changes {
            root: PathBuf::new(),
            from: String::new(),
            to: String::new(),
            files,
        }
    }

    fn find_hunks(&mut self) -> Result<()> {
        // One Git process for all files, which come in the list's order.
        let all = match self.diff(&["-U0"], &[]) {
            Ok(patch) => Some(by_file(&patch)),
            Err(e) if e == TOO_LARGE => None,
            Err(e) => return Err(e),
        };
        let all = match all.filter(|shown| shown.len() == self.files.len()) {
            Some(shown) => shown,
            None => {
                let one = |file| match self.diff(&["-U0"], &[file]) {
                    Ok(patch) => Ok(by_file(&patch)
                        .into_iter()
                        .fold(Shown::default(), Shown::and)),
                    // Too much of it changed to tell which lines didn't.
                    Err(e) if e == TOO_LARGE => Ok(Shown {
                        hunks: vec![EVERYTHING],
                        binary: false,
                    }),
                    Err(e) => Err(e),
                };
                self.files.iter().map(one).collect::<Result<_>>()?
            }
        };
        for (file, shown) in self.files.iter_mut().zip(all) {
            file.binary = shown.binary;
            if file.old.is_some() && file.new.is_some() {
                file.hunks = shown.hunks;
            }
        }
        Ok(())
    }

    /// Whether commit `id` is there to compare with.
    pub fn has(root: &Path, id: &str) -> bool {
        let name = format!("{id}^{{commit}}");
        full_id(id) && git(root, &["cat-file", "-e", &name]).is_ok()
    }

    /// The patch, invalid UTF-8 replaced: files come in any encoding.
    fn diff(&self, options: &[&str], files: &[&Changed]) -> Result<String> {
        let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-color", "-M"];
        args.extend(options);
        args.extend([self.from.as_str(), &self.to, "--"]);
        // Without paths, all of it.
        args.extend(paths(files));
        let patch = run(&self.root, &args, None)?;
        match patch.status.success() {
            true => Ok(String::from_utf8_lossy(&patch.stdout).into_owned()),
            false => Err(failure(&patch)),
        }
    }

    /// Nothing a page could describe changed.
    pub fn only_ignored(&self) -> bool {
        self.files.iter().all(|file| file.ignored)
    }

    /// For a prompt: the changed files, then the patch in a fence, or how to read it when it is too big.
    pub fn prompt(&self) -> Result<String> {
        let (ignored, kept): (Vec<&Changed>, Vec<_>) = self.files.iter().partition(|f| f.ignored);
        let line = |file: &&Changed| match (&file.old, &file.new) {
            (None, Some(new)) => format!("added    {new}"),
            (Some(old), None) => format!("deleted  {old}"),
            (Some(old), Some(new)) if old != new => format!("renamed  {old} => {new}"),
            _ => format!("changed  {}", file.path()),
        };
        let list: Vec<String> = kept.iter().map(line).collect();
        let mut out = format!("Files:\n{}", fenced("text", &list.join("\n"), LIST));
        if !ignored.is_empty() {
            out.push_str(&format!(
                "\n\n{} more files are left out: lock files, generated files, or paths the wiki skips.",
                ignored.len()
            ));
        }
        if kept.is_empty() {
            return Ok(out);
        }
        // Git writes every path it is given into the patch. So with this many the patch is too big anyway, and the
        // system might refuse the command.
        let named: usize = paths(&kept).map(|path| path.len() + HEADER).sum();
        let patch = match named > PATCH {
            true => Err(TOO_LARGE.into()),
            false => self.diff(&[], &kept),
        };
        let patch = match patch {
            Ok(patch) => Some(patch).filter(|patch| patch.len() <= PATCH),
            Err(e) if e == TOO_LARGE => None,
            Err(e) => return Err(e),
        };
        out.push_str("\n\n");
        out.push_str(&match patch {
            Some(patch) => fenced("diff", &patch, usize::MAX),
            None => format!(
                "The patch is too big to include. Read the files in your working directory. `git diff {} {} -- <path>` \
                 shows one file's change.",
                self.from, self.to
            ),
        });
        Ok(out)
    }
}

/// Whether a file name reads as what it is. As `Files` does: another could pass for a different file.
fn plain(path: &str) -> bool {
    let odd = |c: char| c.is_control() || invisible(c) || matches!(c, '\u{2028}' | '\u{2029}');
    !path.chars().any(odd)
}

/// The old and new paths of `files`.
fn paths<'a>(files: &[&'a Changed]) -> impl Iterator<Item = &'a str> {
    let names = files.iter().flat_map(|file| [&file.old, &file.new]);
    names.flatten().map(String::as_str)
}

/// What a patch without context shows of one file.
#[derive(Default)]
struct Shown {
    hunks: Vec<Hunk>,
    binary: bool,
}

impl Shown {
    fn and(mut self, more: Shown) -> Shown {
        self.hunks.extend(more.hunks);
        self.binary |= more.binary;
        self
    }
}

/// Each file of a patch without context, where no line of a file starts with a letter.
fn by_file(patch: &str) -> Vec<Shown> {
    let mut files: Vec<Shown> = Vec::new();
    let mut header = "";
    for line in patch.lines() {
        if line.starts_with("diff ") {
            // A file that became a symbolic link is deleted and added, under the same header twice.
            if line != header {
                files.push(Shown::default());
            }
            header = line;
        } else if let Some(file) = files.last_mut() {
            let binary = line.starts_with("Binary files ");
            file.binary |= binary;
            file.hunks
                .extend(if binary { Some(EVERYTHING) } else { hunk(line) });
        }
    }
    files
}

/// Any line may have changed.
pub(super) const EVERYTHING: Hunk = Hunk {
    old: Span {
        after: 0,
        count: u32::MAX,
    },
    new: Span {
        after: 0,
        count: u32::MAX,
    },
};

/// "@@ -12,2 +12,3 @@ …"
fn hunk(line: &str) -> Option<Hunk> {
    let mut parts = line.strip_prefix("@@ -")?.split(' ');
    let old = span(parts.next()?)?;
    let new = span(parts.next()?.strip_prefix('+')?)?;
    (parts.next()? == "@@").then_some(Hunk { old, new })
}

fn span(text: &str) -> Option<Span> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let (start, count): (u32, u32) = (start.parse().ok()?, count.parse().ok()?);
    // Git names the line before an empty range, and the first line of any other.
    let after = if count == 0 {
        start
    } else {
        start.checked_sub(1)?
    };
    Some(Span { after, count })
}

#[cfg(all(test, unix))]
mod tests;
