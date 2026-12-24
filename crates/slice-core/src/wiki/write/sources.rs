//! What a page rests on: reading the repository at the page's commit, and the citations while they are checked.

use super::comments;
use super::quote::{Quote, Words};
use crate::wiki::files::Files;
use crate::wiki::{Lines, Source};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::path::Path;
use std::rc::Rc;

/// How far from a citation its words may stand for it to be widened instead of joined by a second one.
const NEAR: u32 = 10;

/// The repository at one commit, each file read and searched once.
pub struct Repository {
    files: Files,
    root: String,
    texts: RefCell<HashMap<String, Option<Rc<Text>>>>,
    mentions: RefCell<HashMap<String, bool>>,
}

/// A file, or a commit's message.
pub struct Text {
    pub lines: Vec<String>,
    words: Words,
}

impl Text {
    fn new(text: &str, stating: &[std::ops::Range<usize>]) -> Rc<Text> {
        Rc::new(Text {
            lines: text.lines().map(str::to_owned).collect(),
            words: Words::new(text, stating),
        })
    }

    /// Lines `start` to `end`, which exist.
    fn range(&self, start: u32, end: u32) -> String {
        self.lines[start as usize - 1..end as usize].join("\n")
    }
}

impl Repository {
    pub fn new(files: Files, root: &Path) -> Repository {
        Repository {
            files,
            root: root.to_string_lossy().into_owned(),
            texts: RefCell::default(),
            mentions: RefCell::default(),
        }
    }

    pub fn text(&self, path: &str) -> Option<Rc<Text>> {
        let read = || {
            let text = self.files.text(path)?;
            Some(Text::new(&text, &comments::stating(path, &text)))
        };
        let mut texts = self.texts.borrow_mut();
        texts.entry(path.to_owned()).or_insert_with(read).clone()
    }

    /// Whether `quote`, which stands on `lines` of `path` and can state a reason there ([`comments::stating`]), is in a
    /// comment.
    fn in_comment(&self, path: &str, lines: &RangeInclusive<u32>, quote: &Quote) -> bool {
        if comments::is_prose(path) {
            return false;
        }
        // In other code only a comment states a reason. GitHub's own YAML does so anywhere, so there it takes a look.
        !comments::is_github_yaml(path)
            || self.files.text(path).is_some_and(|text| {
                let words = Words::new(&text, &comments::comments(path, &text));
                words.find(quote).contains(lines)
            })
    }

    /// A commit's full id and message.
    pub fn commit(&self, id: &str) -> Option<(String, Rc<Text>)> {
        let (id, message) = self.files.message(id.trim())?;
        Some((
            id,
            Text::new(&message, std::slice::from_ref(&(0..message.len()))),
        ))
    }

    /// The path a job means: it may write the whole path, or lines after it.
    fn path(&self, written: &str) -> Option<String> {
        let path = written.trim().trim_matches('`');
        let path = path
            .strip_prefix(&self.root)
            .map_or(path, |inside| inside.trim_start_matches('/'));
        let path = path.strip_prefix("./").unwrap_or(path);
        let lines = |c: char| c.is_ascii_digit() || matches!(c, ':' | '-' | '#' | 'L');
        [path, path.trim_end_matches(lines)]
            .into_iter()
            .find(|p| self.has(p))
            .map(str::to_owned)
    }

    fn has(&self, path: &str) -> bool {
        let paths = self.files.paths();
        paths.binary_search_by(|p| p.as_str().cmp(path)).is_ok()
    }

    /// Whether some file has `words` on one line.
    pub fn mentions(&self, words: &str) -> bool {
        let mut mentions = self.mentions.borrow_mut();
        *mentions
            .entry(words.to_owned())
            .or_insert_with(|| self.files.mentions(words))
    }

    pub fn has_folder(&self, folder: &str) -> bool {
        let folder = folder.trim_start_matches("./").trim_end_matches('/');
        let start = format!("{folder}/");
        !folder.is_empty() && self.files.paths().iter().any(|p| p.starts_with(&start))
    }

    /// The text of every file with one of these names, in any folder.
    pub fn named(&self, names: &[&str]) -> Vec<String> {
        let paths = self.files.paths().iter();
        paths
            .filter(|p| names.contains(&p.rsplit('/').next().unwrap_or(p)))
            .filter_map(|p| self.files.text(p))
            .collect()
    }
}

/// A checked citation: its file has those lines, and its commit is part of the branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cited {
    Lines { path: String, start: u32, end: u32 },
    Commit { id: String },
}

/// Where a reason's words stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The source that holds them now.
    pub id: String,
    /// The lines of the comment, when that's what they are in.
    pub comment: Option<Lines>,
}

/// A page's sources, by the ids in its markers.
pub struct Sources<'a> {
    pub repository: &'a Repository,
    all: BTreeMap<u64, Cited>,
}

impl<'a> Sources<'a> {
    pub fn new(repository: &'a Repository) -> Self {
        Sources {
            repository,
            all: BTreeMap::new(),
        }
    }

    /// Adds the source a job gave as `id`, if what it names exists. The first of two with one id counts.
    pub fn declare(&mut self, id: u64, kind: &str, path: &str, lines: (i64, i64), commit: &str) {
        let cited = match kind {
            "code" | "document" => self.lines(path, lines),
            "commit" => self
                .repository
                .commit(commit)
                .map(|(id, _)| Cited::Commit { id }),
            _ => None,
        };
        if let Some(cited) = cited {
            self.all.entry(id).or_insert(cited);
        }
    }

    /// `None` when none of the lines exists. A range that runs past the end of the file is shortened to it: jobs are
    /// often one line off there.
    fn lines(&self, path: &str, (start, end): (i64, i64)) -> Option<Cited> {
        let path = self.repository.path(path)?;
        let count = u32::try_from(self.repository.text(&path)?.lines.len()).ok()?;
        let end = end.min(i64::from(count));
        let (start, end) = (u32::try_from(start).ok()?, u32::try_from(end).ok()?);
        (1 <= start && start <= end).then_some(Cited::Lines { path, start, end })
    }

    pub fn get(&self, id: &str) -> Option<&Cited> {
        self.all.get(&id.parse().ok()?)
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &Cited)> {
        self.all.iter().map(|(id, cited)| (*id, cited))
    }

    /// Finds `quote`: in the lines the sources `near` cite, around them, or in the rest of `path` (a file or a
    /// commit) or of their files. The citation is corrected to hold it: widened when the words are close to it,
    /// joined by another source otherwise.
    pub fn place(&mut self, quote: &str, near: &[String], path: &str) -> Option<Place> {
        let quote = Quote::new(quote)?;
        let cited: Vec<(u64, Cited)> = near
            .iter()
            .filter_map(|id| Some((id.parse().ok()?, self.get(id)?.clone())))
            .collect();
        self.in_citation(&quote, &cited, 0)
            .or_else(|| self.in_citation(&quote, &cited, NEAR))
            .or_else(|| self.anywhere(&quote, &cited, path))
    }

    /// In the lines of a citation and up to `around` lines from it. The closest one wins.
    fn in_citation(&mut self, quote: &Quote, cited: &[(u64, Cited)], around: u32) -> Option<Place> {
        let mut best: Option<(u32, u64, RangeInclusive<u32>)> = None;
        for (id, cited) in cited {
            let (path, start, end) = match cited {
                Cited::Lines { path, start, end } => (path, *start, *end),
                Cited::Commit { id: commit } => {
                    let Some((_, message)) = self.repository.commit(commit) else {
                        continue;
                    };
                    if !message.words.find(quote).is_empty() {
                        return Some(Place {
                            id: id.to_string(),
                            comment: None,
                        });
                    }
                    continue;
                }
            };
            let Some(text) = self.repository.text(path) else {
                continue;
            };
            for lines in text.words.find(quote) {
                let off = start
                    .saturating_sub(*lines.start())
                    .max(lines.end().saturating_sub(end));
                if off <= around && best.as_ref().is_none_or(|(least, ..)| off < *least) {
                    best = Some((off, *id, lines));
                }
            }
        }
        let (_, id, lines) = best?;
        let Some(Cited::Lines { path, start, end }) = self.all.get_mut(&id) else {
            return None;
        };
        *start = (*start).min(*lines.start());
        *end = (*end).max(*lines.end());
        let path = path.clone();
        Some(self.found(id, &path, &lines, quote))
    }

    fn anywhere(&mut self, quote: &Quote, cited: &[(u64, Cited)], path: &str) -> Option<Place> {
        let mut paths: Vec<String> = self.repository.path(path).into_iter().collect();
        paths.extend(cited.iter().filter_map(|(_, cited)| match cited {
            Cited::Lines { path, .. } => Some(path.clone()),
            Cited::Commit { .. } => None,
        }));
        for path in paths {
            let found = self
                .repository
                .text(&path)
                .map(|text| text.words.find(quote));
            if let Some(lines) = found.and_then(|places| places.into_iter().next()) {
                let id = self.holding(&path, &lines);
                return Some(self.found(id, &path, &lines, quote));
            }
        }
        let (commit, message) = self.repository.commit(path)?;
        if message.words.find(quote).is_empty() {
            return None;
        }
        let commit = Cited::Commit { id: commit };
        let same = self
            .all
            .iter()
            .find(|(_, c)| **c == commit)
            .map(|(id, _)| *id);
        let id = same.unwrap_or_else(|| self.add(commit));
        Some(Place {
            id: id.to_string(),
            comment: None,
        })
    }

    /// The source that cites `lines` of `path`: one the page has already, or a new one.
    fn holding(&mut self, path: &str, lines: &RangeInclusive<u32>) -> u64 {
        let holds = |cited: &Cited| {
            matches!(cited, Cited::Lines { path: at, start, end }
                if at == path && start <= lines.start() && lines.end() <= end)
        };
        let same = self.all.iter().find(|(_, c)| holds(c)).map(|(id, _)| *id);
        same.unwrap_or_else(|| {
            self.add(Cited::Lines {
                path: path.to_owned(),
                start: *lines.start(),
                end: *lines.end(),
            })
        })
    }

    fn add(&mut self, cited: Cited) -> u64 {
        // Ids come from a job, so the largest can be the largest there is.
        let id = (1..).find(|id| !self.all.contains_key(id)).unwrap_or(0);
        self.all.insert(id, cited);
        id
    }

    fn found(&self, id: u64, path: &str, lines: &RangeInclusive<u32>, quote: &Quote) -> Place {
        let comment = self.repository.in_comment(path, lines, quote);
        Place {
            id: id.to_string(),
            comment: comment.then(|| self.cite(path, *lines.start(), *lines.end())),
        }
    }

    fn cite(&self, path: &str, start: u32, end: u32) -> Lines {
        let text = self.repository.text(path);
        Lines {
            path: path.to_owned(),
            start,
            end,
            hash: super::lines_hash(&text.map_or_else(String::new, |t| t.range(start, end))),
            commit: self.repository.files.commit().to_owned(),
        }
    }

    /// The source as a page stores it.
    pub fn stored(&self, id: &str) -> Option<Source> {
        Some(match self.get(id)? {
            Cited::Commit { id } => Source::Commit { id: id.clone() },
            Cited::Lines { path, start, end } => {
                let lines = self.cite(path, *start, *end);
                match comments::is_prose(path) {
                    true => Source::Document(lines),
                    false => Source::Code(lines),
                }
            }
        })
    }
}
