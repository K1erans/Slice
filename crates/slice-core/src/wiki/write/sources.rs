//! What a page rests on: reading the repository at the page's commit, and the citations while they are checked.

use super::comments;
use super::quote::{Quote, Words};
use super::reply::Declaration;
use crate::wiki::files::Files;
use crate::wiki::setup::Note;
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
    /// What pull requests say, by number.
    said: BTreeMap<u32, Rc<Text>>,
    /// Project notes from the setup, numbered from 1 in prompts.
    notes: Vec<(Note, Rc<Text>)>,
    texts: RefCell<HashMap<String, Option<Rc<Text>>>>,
    mentions: RefCell<HashMap<String, bool>>,
}

/// A file, a commit's message, or what people wrote in a pull request.
pub struct Text {
    pub lines: Vec<String>,
    words: Words,
}

impl Text {
    /// Any of its words can state a reason.
    fn prose(text: &str) -> Rc<Text> {
        Text::new(text, std::slice::from_ref(&(0..text.len())))
    }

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
            said: BTreeMap::new(),
            notes: Vec::new(),
            texts: RefCell::default(),
            mentions: RefCell::default(),
        }
    }

    /// With what these pull requests say.
    pub fn hearing(self, said: &BTreeMap<u32, String>) -> Repository {
        let said = said
            .iter()
            .map(|(number, text)| (*number, Text::prose(text)));
        Repository {
            said: said.collect(),
            ..self
        }
    }

    /// With these project notes available as sources and for command checks.
    pub fn with_notes(self, notes: &[Note]) -> Repository {
        let notes = notes
            .iter()
            .map(|note| (note.clone(), Text::prose(&note.text)))
            .collect();
        Repository { notes, ..self }
    }

    /// The 1-based project note.
    pub fn note(&self, number: usize) -> Option<&Note> {
        number
            .checked_sub(1)
            .and_then(|i| self.notes.get(i))
            .map(|(note, _)| note)
    }

    pub fn said(&self, number: u32) -> Option<Rc<Text>> {
        self.said.get(&number).cloned()
    }

    pub fn still_reads(&self, cited: &[Source]) -> bool {
        self.files.still_reads(cited)
    }

    /// `lines` with the name their file has at this commit.
    pub fn followed(&self, lines: &Lines) -> Lines {
        self.files.followed(lines)
    }

    /// Whether `lines` read at this commit as they did at their own. An update only points those at it that moved or
    /// changed, so the commit they name says nothing.
    pub fn reads(&self, lines: &Lines) -> bool {
        1 <= lines.start
            && lines.start <= lines.end
            && self.text(&lines.path).is_some_and(|text| {
                lines.end as usize <= text.lines.len()
                    && super::lines_hash(&text.range(lines.start, lines.end)) == lines.hash
            })
    }

    /// Where the text that `lines` had stands in its file.
    pub fn places(&self, lines: &Lines) -> Vec<RangeInclusive<u32>> {
        let count = lines.end.saturating_sub(lines.start) as usize + 1;
        let Some(text) = self.text(&lines.path) else {
            return Vec::new();
        };
        let same = |some: &[String]| super::lines_hash(&some.join("\n")) == lines.hash;
        (1..)
            .zip(text.lines.windows(count))
            .filter(|(_, some)| same(some))
            .map(|(start, some)| start..=start + some.len() as u32 - 1)
            .collect()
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
        Some((id, Text::prose(&message)))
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

    /// Whether some file or project note has `words` on one line.
    pub fn mentions(&self, words: &str) -> bool {
        if self.notes.iter().any(|(note, _)| note.text.contains(words)) {
            return true;
        }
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
    PullRequest { number: u32 },
    Note(Note),
}

impl Cited {
    /// Whether it is `other`, or has its lines among its own.
    fn holds(&self, other: &Cited) -> bool {
        match (self, other) {
            (
                Cited::Lines { path, start, end },
                Cited::Lines {
                    path: at,
                    start: from,
                    end: to,
                },
            ) => path == at && start <= from && to <= end,
            _ => self == other,
        }
    }
}

/// The number in "#1524", "1524" or "pr 1524".
fn pr_number(text: &str) -> Option<u32> {
    let text = text.trim().to_lowercase();
    let text = text.strip_prefix("pr").unwrap_or(&text).trim_start();
    text.strip_prefix('#').unwrap_or(text).parse().ok()
}

/// The 1-based note index in "1", "#1", "note 1", or `start`.
fn note_number(text: &str, start: i64) -> Option<usize> {
    let text = text.trim().to_lowercase();
    let text = text.strip_prefix("note").unwrap_or(&text).trim_start();
    let text = text.strip_prefix('#').unwrap_or(text);
    text.parse::<usize>()
        .ok()
        .or_else(|| usize::try_from(start).ok())
        .filter(|n| *n >= 1)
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
    /// The first id for a new source. The ones below are the page's own and keep their meaning. 0: they are all new.
    first: u64,
    /// The sources a job gave a number that is the page's own, by that number.
    renamed: BTreeMap<u64, u64>,
}

impl<'a> Sources<'a> {
    pub fn new(repository: &'a Repository) -> Self {
        Sources {
            repository,
            all: BTreeMap::new(),
            first: 0,
            renamed: BTreeMap::new(),
        }
    }

    /// Those a page has already, without the ones whose lines are gone. New ones get ids from `first` up.
    pub fn of_page<'s>(
        repository: &'a Repository,
        page: impl Iterator<Item = (&'s String, &'s Source)>,
        first: u64,
    ) -> Self {
        let cited = |source: &Source| match source {
            Source::Code(lines) | Source::Document(lines) => {
                repository.reads(lines).then(|| Cited::Lines {
                    path: lines.path.clone(),
                    start: lines.start,
                    end: lines.end,
                })
            }
            Source::Commit { id } => Some(Cited::Commit { id: id.clone() }),
            Source::PullRequest { number } => Some(Cited::PullRequest { number: *number }),
            Source::Note(note) => Some(Cited::Note(note.clone())),
        };
        let all = page.filter_map(|(id, source)| Some((id.parse().ok()?, cited(source)?)));
        Sources {
            all: all.collect(),
            first,
            ..Sources::new(repository)
        }
    }

    pub fn declare_all(&mut self, declared: &[Declaration]) {
        // Those that keep their number first: another one could get it otherwise.
        let kept =
            |source: &&Declaration| u64::try_from(source.id).is_ok_and(|id| id >= self.first);
        let (kept, other): (Vec<_>, Vec<_>) = declared.iter().partition(kept);
        for source in kept.into_iter().chain(other) {
            if let Ok(id) = u64::try_from(source.id) {
                let lines = (source.start, source.end);
                self.declare(id, &source.kind, &source.path, lines, &source.commit);
            }
        }
    }

    /// Adds the source a job gave as `id`, if what it names exists. The first of two with one id counts.
    fn declare(&mut self, id: u64, kind: &str, path: &str, lines: (i64, i64), commit: &str) {
        let cited = match kind {
            "code" | "document" => self.lines(path, lines),
            "commit" => self
                .repository
                .commit(commit)
                .map(|(id, _)| Cited::Commit { id }),
            "pr" => pr_number(commit)
                .filter(|number| self.repository.said.contains_key(number))
                .map(|number| Cited::PullRequest { number }),
            "note" => note_number(commit, lines.0)
                .or_else(|| note_number(path, lines.0))
                .and_then(|n| self.repository.note(n))
                .map(|note| Cited::Note(note.clone())),
            _ => None,
        };
        let Some(cited) = cited else { return };
        if id >= self.first {
            self.all.entry(id).or_insert(cited);
            return;
        }
        // A number of the page's own. Its source stays what it was, so another one gets a number of its own.
        let same = self.all.get(&id).is_some_and(|old| old.holds(&cited));
        if !same && !self.renamed.contains_key(&id) {
            let own = self.holding(cited);
            self.renamed.insert(id, own);
        }
    }

    /// The id of the source that a job means by `id`.
    pub fn meant(&self, id: &str) -> Option<String> {
        // "[^01]" names source 1 too.
        let id = id.parse::<u64>().ok()?;
        let id = self.renamed.get(&id).copied().unwrap_or(id);
        self.all.contains_key(&id).then(|| id.to_string())
    }

    /// Whether `id` is one of the page's own, or a marker it had without a source.
    pub fn is_old(&self, id: &str) -> bool {
        self.first > 0 && id.parse::<u64>().is_ok_and(|id| id < self.first)
    }

    /// The first id for a new source.
    pub fn first(&self) -> u64 {
        self.first.max(1)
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
                Cited::Commit { .. } | Cited::PullRequest { .. } | Cited::Note(_) => {
                    let text = match cited {
                        Cited::Commit { id } => self.repository.commit(id).map(|(_, text)| text),
                        Cited::PullRequest { number } => self.repository.said(*number),
                        Cited::Note(note) => Some(Text::prose(&note.text)),
                        Cited::Lines { .. } => None,
                    };
                    if text.is_some_and(|text| !text.words.find(quote).is_empty()) {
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
            _ => None,
        }));
        for path in paths {
            let found = self
                .repository
                .text(&path)
                .map(|text| text.words.find(quote));
            if let Some(lines) = found.and_then(|places| places.into_iter().next()) {
                let id = self.holding(Cited::Lines {
                    path: path.clone(),
                    start: *lines.start(),
                    end: *lines.end(),
                });
                return Some(self.found(id, &path, &lines, quote));
            }
        }
        let named = pr_number(path);
        let said = self.repository.said.iter().find(|(number, text)| {
            named.map_or(path.trim().eq_ignore_ascii_case("pr"), |n| n == **number)
                && !text.words.find(quote).is_empty()
        });
        let source = if let Some((number, _)) = said {
            Cited::PullRequest { number: *number }
        } else if let Some((note, _)) = self
            .repository
            .notes
            .iter()
            .find(|(_, text)| !text.words.find(quote).is_empty())
        {
            Cited::Note(note.clone())
        } else {
            let (id, message) = self.repository.commit(path)?;
            if message.words.find(quote).is_empty() {
                return None;
            }
            Cited::Commit { id }
        };
        let id = self.holding(source);
        Some(Place {
            id: id.to_string(),
            comment: None,
        })
    }

    /// The source that holds what `cited` names: one the page has already, or a new one.
    fn holding(&mut self, cited: Cited) -> u64 {
        let same = self.all.iter().find(|(_, c)| c.holds(&cited));
        same.map(|(id, _)| *id).unwrap_or_else(|| {
            // Ids come from a job, so the largest can be the largest there is.
            let free = |id: &u64| !self.all.contains_key(id);
            let id = (self.first()..).find(free).unwrap_or(0);
            self.all.insert(id, cited);
            id
        })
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
            Cited::PullRequest { number } => Source::PullRequest { number: *number },
            Cited::Note(note) => Source::Note(note.clone()),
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
