//! Which pages the changes between two commits could affect, and where the lines they cite stand now. Without AI, and
//! pure: the same page, texts and changes always give the same answer.
//!
//! A page is listed when any of these is true (docs/AUTO_WIKI.md, "Finding affected pages"):
//!
//! - a changed file is one of its sources, under its old or new name
//! - the lines it cites read differently; lines that only moved are pointed at again and don't list it
//! - it names a `code term` that was in the repository at its baseline and is gone now
//! - it links to a page that was archived, unless someone turned down taking that link out
//! - it takes a reason from a code comment, and the code around that comment changed

mod around;
mod follow;
mod numbered;

use super::changes::Changes;
use super::files::Files;
use super::judge::{PageText, Why};
use super::proposal::Anchors;
use super::text::{Kind, code_spans, markers_in, parts, within};
use super::write::lines_hash;
use super::{Lines, Reason, Source, link_name};
use around::around;
use follow::{Now, follow};
use numbered::Numbered;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// A longer code term is an example, not a name.
const TERM_MAX: usize = 200;

/// The files of one commit, as finding pages needs them.
pub trait Texts {
    /// A file's text. `None`: there is none, or it is no text.
    fn text(&self, path: &str) -> Option<String>;
    /// Whether `words` stand together on one line of some file, or in a file's path.
    fn mentions(&self, words: &str) -> bool;
}

impl Texts for Files {
    fn text(&self, path: &str) -> Option<String> {
        Files::text(self, path)
    }

    fn mentions(&self, words: &str) -> bool {
        self.paths().iter().any(|path| path.contains(words)) || Files::mentions(self, words)
    }
}

/// The repository at a page's baseline and now.
pub struct Between<'a> {
    pub before: &'a dyn Texts,
    pub after: &'a dyn Texts,
    pub changes: &'a Changes,
    /// The commit `after` reads, for the lines pointed at again.
    pub commit: &'a str,
}

/// What the changes mean for one page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Affected {
    /// Why it is listed, each reason once. Empty: it isn't.
    pub why: Vec<Why>,
    /// Where its lines stand now. Changed lines point at what replaced them; lines that are gone aren't here.
    pub anchors: Anchors,
}

/// `archived`: titles of the pages that were taken out of the wiki.
///
/// Ignored files count for nothing. A source or reason that only an older revision used is pointed at again, but doesn't
/// list the page.
pub fn affected(page: &PageText, between: &Between, archived: &[String]) -> Affected {
    let cited = cited(page);
    let mut seen = Seen {
        between,
        files: BTreeMap::new(),
    };
    let mut why = BTreeSet::new();
    let mut anchors = Anchors::default();
    for (id, source) in &page.sources {
        let Some((lines, touched)) = source.lines().and_then(|l| Some((l, seen.touched(l)?)))
        else {
            continue;
        };
        if cited.contains(id.as_str()) {
            why.extend(touched.why);
        }
        if let Some(now) = touched.now.filter(|now| now != lines) {
            let now = match source {
                Source::Document(_) => Source::Document(now),
                _ => Source::Code(now),
            };
            anchors.sources.insert(id.clone(), now);
        }
    }
    for reason in &page.reasons {
        let Some((comment, touched)) = reason
            .comment
            .as_ref()
            .and_then(|c| Some((c, seen.touched(c)?)))
        else {
            continue;
        };
        if cited.contains(reason.source.as_str()) {
            why.extend(touched.why);
            why.extend(touched.around);
        }
        if let Some(now) = touched.now.filter(|now| now != comment) {
            anchors.reasons.push(Reason {
                comment: Some(now),
                ..reason.clone()
            });
        }
    }
    // Of one file, that cited lines of it changed says it all.
    let changed: Vec<Why> = why
        .iter()
        .filter_map(|why| match why {
            Why::LinesChanged(path) => Some(Why::FileChanged(path.clone())),
            _ => None,
        })
        .collect();
    why.retain(|why| !changed.contains(why));
    why.extend(
        terms(page)
            .into_iter()
            .filter(|term| seen.gone(term))
            .map(|term| Why::TermGone(term.to_owned())),
    );
    let mut links: BTreeSet<String> = links(&page.body).into_iter().map(link_name).collect();
    for kept in &page.kept_links {
        links.remove(&link_name(kept));
    }
    let linked = archived
        .iter()
        .filter(|title| links.contains(&link_name(title)));
    why.extend(linked.cloned().map(Why::PageArchived));
    Affected {
        why: why.into_iter().collect(),
        anchors,
    }
}

/// The changed files that no page cites, under any name, without the ignored ones: how a new subsystem gets noticed.
pub fn uncovered(pages: &[PageText], changes: &Changes) -> Vec<String> {
    let known: BTreeSet<&str> = pages
        .iter()
        .flat_map(sources)
        .filter_map(|(_, source)| Some(source.lines()?.path.as_str()))
        .collect();
    let files = changes.files.iter().filter(|file| !file.ignored);
    files
        .filter(|file| {
            let mut names = file.old.iter().chain(&file.new);
            !names.any(|name| known.contains(name.as_str()))
        })
        .map(|file| file.path().to_owned())
        .collect()
}

/// The text of `body` outside code blocks.
fn prose(body: &str) -> impl Iterator<Item = &str> {
    let parts = parts(body).into_iter();
    parts
        .filter(|part| part.kind != Kind::Code)
        .map(|part| &body[part.span])
}

/// The ids of the sources that the page's text cites now.
fn cited(page: &PageText) -> BTreeSet<&str> {
    prose(&page.body)
        .flat_map(|text| markers_in(text).into_iter().map(|(_, id)| id))
        .collect()
}

/// The sources that the page's text cites now, by id.
pub fn sources(page: &PageText) -> Vec<(&str, &Source)> {
    let cited = cited(page);
    let all = page
        .sources
        .iter()
        .map(|(id, source)| (id.as_str(), source));
    all.filter(|(id, _)| cited.contains(id)).collect()
}

/// The page's code terms, each once.
fn terms(page: &PageText) -> BTreeSet<&str> {
    let spans = |text| {
        let spans = code_spans(text).into_iter();
        spans.map(move |span| text[span.start + 1..span.end - 1].trim())
    };
    prose(&page.body)
        .flat_map(spans)
        .filter(|term| !term.is_empty() && term.len() <= TERM_MAX)
        .collect()
}

/// The names in the `[[links]]` of `body`, without their labels.
pub fn links(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for text in prose(body) {
        let code = code_spans(text);
        for (open, _) in text
            .match_indices("[[")
            .filter(|(at, _)| !within(&code, *at))
        {
            let inside = &text[open + 2..];
            // A page name never spans lines, so one left open isn't looked for through the whole page.
            let line = inside.lines().next().unwrap_or_default();
            if let Some(end) = line.find("]]") {
                let name = line[..end].split('|').next();
                out.extend(name);
            }
        }
    }
    out
}

/// What the changes did to some lines of a file.
struct Touched {
    why: Option<Why>,
    /// Set when the lines read the same and what is [`around`] them doesn't.
    around: Option<Why>,
    /// Where they stand.
    now: Option<Lines>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Before,
    After,
}

/// What one page looks at, each file read once.
struct Seen<'a> {
    between: &'a Between<'a>,
    /// By place in [`Changes::files`].
    files: BTreeMap<(usize, Side), Option<Rc<Numbered>>>,
}

impl Seen<'_> {
    /// `None`: the file `lines` are in didn't change, or it is ignored.
    fn touched(&mut self, lines: &Lines) -> Option<Touched> {
        let Between {
            changes, commit, ..
        } = *self.between;
        let named = |name: &Option<String>| name.as_deref() == Some(lines.path.as_str());
        // A page may cite a file under a name that it only has now: it was gone when the page was last checked.
        let at = changes
            .files
            .iter()
            .position(|file| named(&file.old))
            .or_else(|| changes.files.iter().position(|file| named(&file.new)))?;
        let file = &changes.files[at];
        if file.ignored {
            return None;
        }
        let path = file.path().to_owned();
        if file.new.is_none() {
            return Some(Touched {
                why: Some(Why::FileGone(path)),
                around: None,
                now: None,
            });
        }
        let edited = !file.hunks.is_empty() || file.old.is_none();
        let Some(new) = self.text(at, Side::After) else {
            return Some(Touched {
                why: Some(Why::LinesChanged(path)),
                around: None,
                now: None,
            });
        };
        let point = |start, end| {
            let text = new.range(start, end)?;
            Some(Lines {
                path: path.clone(),
                start,
                end,
                hash: lines_hash(text),
                commit: commit.to_owned(),
            })
        };
        let old = self.text(at, Side::Before);
        Some(match follow(lines, &file.hunks, old.as_deref(), &new) {
            Now::Same(start, end) => {
                let differs = |old: &Rc<Numbered>| {
                    around(old, lines.start, lines.end) != around(&new, start, end)
                };
                let stands = (path.as_str(), start, end);
                let moved = stands != (lines.path.as_str(), lines.start, lines.end);
                Touched {
                    around: (edited && old.as_ref().is_some_and(differs))
                        .then(|| Why::CommentCode(path.clone())),
                    now: moved.then(|| point(start, end)).flatten(),
                    why: edited.then_some(Why::FileChanged(path)),
                }
            }
            Now::Changed(place) => Touched {
                now: place.and_then(|(start, end)| point(start, end)),
                around: None,
                why: Some(Why::LinesChanged(path)),
            },
        })
    }

    /// Whether the changes took the last mention of `term` out of the repository.
    fn gone(&mut self, term: &str) -> bool {
        // A call is written with what it passes.
        let term = term.strip_suffix("()").unwrap_or(term);
        !term.is_empty()
            && (0..self.between.changes.files.len()).any(|at| self.held(at, term))
            && !self.between.after.mentions(term)
            && self.between.before.mentions(term)
    }

    /// Whether file `at` may have lost a mention of `term`: its name or a line that is gone could have held it.
    fn held(&mut self, at: usize, term: &str) -> bool {
        let file = &self.between.changes.files[at];
        let Some(name) = file.old.as_ref().filter(|_| !file.ignored) else {
            return false;
        };
        let renamed = file.old != file.new;
        let cut = file.new.is_none() || file.hunks.iter().any(|hunk| hunk.old.count > 0);
        let binary = file.binary;
        // What is too big to read could hold anything. Nothing is ever found in a binary file.
        (renamed && name.contains(term))
            || cut
                && self
                    .text(at, Side::Before)
                    .map_or(!binary, |text| text.holds(term))
    }

    fn text(&mut self, at: usize, side: Side) -> Option<Rc<Numbered>> {
        let file = &self.between.changes.files[at];
        let (texts, name) = match side {
            Side::Before => (self.between.before, &file.old),
            Side::After => (self.between.after, &file.new),
        };
        let read = || Some(Rc::new(Numbered::new(&texts.text(name.as_deref()?)?)));
        self.files.entry((at, side)).or_insert_with(read).clone()
    }
}

#[cfg(test)]
mod tests;
