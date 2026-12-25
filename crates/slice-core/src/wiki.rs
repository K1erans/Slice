//! AutoWiki's model: pages, their revisions, where each revision came from, what a page rests on, and whose page it
//! is. Pure: no files, no clock, no AI. The app stores [`Page`] as JSON; [`setup`] is the setup file.
//!
//! Change a page's text through [`Page::edit`], [`Page::restore`], [`Page::accept`], [`Page::accept_edited`],
//! [`Page::revise`] and [`Page::write`]: each adds a revision with its [`Origin`], and [`Page::owner`] reads the
//! origins, so nothing has to remember to mark a page as someone's.
//!
//! **Sources.** A page marks what a statement rests on with a Markdown footnote marker, `[^id]`, and [`Page::sources`]
//! holds the source by that id. An id is never given to another source, so an old revision's markers still find
//! theirs after a restore. A file's lines follow the code: an update points them at where they stand now
//! ([`Page::settle`]).
//!
//! **Changing the stored shape.** A new optional field needs no migration: older files read as its default. Anything
//! an older Slice would misread, or drop when it saves (a new [`Origin`], [`Source`], [`DefaultId`] or [`Harness`], a
//! field that matters), needs a new [`VERSION`], which makes older Slices leave the file alone.

pub mod affected;
mod ask;
pub mod changes;
pub mod copy;
pub mod files;
pub mod judge;
pub mod merged;
pub mod plan;
pub mod proposal;
pub mod revise;
pub mod setup;
pub mod text;
pub mod write;

pub use proposal::{
    Anchors, Archived, AskedQuestion, Change, Declined, Edits, MAX_WAITING_QUESTIONS, NewPage,
    Offered, OpenQuestion, Proposal, QuestionState, Rejected, Rejection, merge_asked, question_key,
};

use crate::harness::Harness;
use serde::{Deserialize, Serialize};
use setup::{DefaultId, Note};
use std::collections::BTreeMap;
use std::fmt;

/// The version of a stored page this model reads and writes. 2 added proposals, rejections and archived pages.
pub const VERSION: u32 = 2;

/// The page list's groups, in order. A page in any other group lists after them.
pub const GROUPS: [&str; 4] = ["Start here", "Engineering", "Process", "Operations"];

/// The group a page made by hand goes into.
pub const NEW_GROUP: &str = "Other pages";

/// Names a page for good: renaming it doesn't change its id, and a deleted page's id isn't used again.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct PageId(pub u64);

impl fmt::Display for PageId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl From<PageId> for String {
    fn from(id: PageId) -> String {
        id.to_string()
    }
}

impl TryFrom<String> for PageId {
    type Error = String;

    /// Only the spelling [`fmt::Display`] writes, so one page never has two file names.
    fn try_from(text: String) -> Result<Self, String> {
        u64::from_str_radix(&text, 16)
            .ok()
            .map(PageId)
            .filter(|id| id.to_string() == text)
            .ok_or_else(|| format!("`{text}` is not a page id"))
    }
}

/// A page of a repository's wiki.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    /// Not in the page's own file: the file's name says it.
    #[serde(skip)]
    pub id: PageId,
    /// The page list's group ("Start here", "Engineering", …) and the place within it.
    pub group: String,
    pub order: u32,
    /// Oldest first; the last is the page as it reads now. Never empty, and ids grow ([`Page::check`]).
    pub revisions: Vec<Revision>,
    /// When the page was last handed back to AutoWiki (**Let AutoWiki manage this page**).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed_back: Option<HandBack>,
    /// What the page answers. Empty for a page made by hand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// Custom questions added to this page that AutoWiki has not answered yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unanswered: Vec<String>,
    /// Those of `unanswered` that an edit job was asked about and changed nothing for. They aren't answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<String>,
    /// The default-branch commit the page was last checked against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    /// The commit its lines stand at, when that isn't the baseline: someone saved the page while an update worked on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_at: Option<String>,
    /// By the id in the text's `[^id]` markers. Holds every source any revision cites; ids are never reused.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, Source>,
    /// The reasons AutoWiki's newest text states, each with the words it rests on. A person's later edit doesn't
    /// touch them, so a sentence may be gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<Reason>,
    /// Questions of this page that the repository didn't answer when it was last written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<String>,
    /// The one change waiting to be accepted, edited or rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Proposal>,
    /// Changes someone turned down, so they aren't offered again until their sources change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<Rejection>,
    /// Taken out of the wiki: not listed, linked to or updated until someone brings it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<Archived>,
}

/// One saved version of a page: its title and text at that point.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    /// Counts up within its page.
    pub id: u32,
    pub title: String,
    /// Markdown, with `[[Page name]]` links between pages and `[^id]` source markers.
    pub body: String,
    pub author: String,
    pub author_initials: String,
    /// Unix seconds. [`age`] says it for people.
    pub at: u64,
    /// The edit summary ("" when none was given).
    pub summary: String,
    pub origin: Origin,
}

/// Who or what made a revision. This decides whose page it is ([`Page::owner`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// A person typed it.
    Person,
    /// AutoWiki wrote it and saved it without asking.
    AutoWiki(Written),
    /// AutoWiki wrote it and the revision's author accepted it.
    Accepted(Written),
    /// The revision's author brought back the text of revision `revision`.
    Restored { revision: u32 },
}

/// How AutoWiki came to write something.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    /// The merged pull requests behind it. Empty for the first wiki and for direct pushes.
    pub prs: Vec<u32>,
    /// The default-branch commit it describes.
    pub commit: String,
    pub tool: Harness,
    /// `None`: the tool's own default.
    pub model: Option<String>,
}

/// Something a page answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Question {
    /// Every question of a default page.
    Default(DefaultId),
    /// One in the user's own words.
    Own(String),
}

impl Question {
    /// The question in words, or those of its default page.
    pub fn words(&self) -> Vec<String> {
        match self {
            Question::Default(id) => {
                let page = setup::DEFAULTS.iter().find(|d| d.id == *id);
                let questions = page.map_or(&[][..], |page| page.questions);
                questions.iter().map(|q| (*q).to_owned()).collect()
            }
            Question::Own(question) => vec![question.clone()],
        }
    }
}

/// What a statement rests on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Code(Lines),
    PullRequest {
        number: u32,
    },
    Commit {
        id: String,
    },
    /// Lines of a document in the repository (prose, not code).
    Document(Lines),
    /// A project note, as it read when it was cited.
    Note(Note),
}

/// Lines of a file at a commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lines {
    /// From the repository root.
    pub path: String,
    /// Counted from 1, both included.
    pub start: u32,
    pub end: u32,
    /// Of the lines' text, so a later check can tell moved from changed.
    pub hash: String,
    pub commit: String,
}

/// Why something is the way it is, and the words that say so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    /// The sentence as it stands in the page, without its markers.
    pub text: String,
    /// The id in [`Page::sources`] of the source that states it.
    pub source: String,
    /// The words the reason check or the page job gave, which Slice found in the source. They may differ from it in
    /// case, punctuation, comment signs, line breaks and Markdown marks, and leave some out at "…", so look them up as
    /// [`write`] does or read [`Reason::comment`], and never compare them byte for byte.
    pub quote: String,
    /// The words are a comment in the code, on these lines. The reason is checked again whenever the code around
    /// them changes, even when the comment doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<Lines>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandBack {
    /// The newest revision then. Only later ones can make the page someone's again.
    pub revision: u32,
    pub by: String,
    /// Unix seconds.
    pub at: u64,
}

/// Whose page it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// A person changed its text: AutoWiki only offers proposals.
    You,
    /// Managed by AutoWiki, which may save over it.
    AutoWiki,
}

/// Who signs a revision, and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub name: String,
    pub initials: String,
    /// Unix seconds.
    pub at: u64,
}

/// What a revision says: a page's title and text, and the edit summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub title: String,
    pub body: String,
    pub summary: String,
}

impl Page {
    /// A new page with its first revision. It has no questions, sources or baseline yet.
    pub fn new(
        id: PageId,
        group: &str,
        order: u32,
        text: Text,
        by: Signed,
        origin: Origin,
    ) -> Page {
        let mut page = Page {
            id,
            group: group.to_owned(),
            order,
            revisions: Vec::new(),
            handed_back: None,
            questions: Vec::new(),
            unanswered: Vec::new(),
            tried: Vec::new(),
            baseline: None,
            lines_at: None,
            sources: BTreeMap::new(),
            reasons: Vec::new(),
            gaps: Vec::new(),
            proposal: None,
            rejected: Vec::new(),
            archived: None,
        };
        page.push(text, by, origin);
        page
    }

    /// A custom question waits that no edit job has looked for an answer to.
    pub fn untried(&self) -> bool {
        let tried = |q: &String| self.tried.iter().any(|old| old.eq_ignore_ascii_case(q));
        self.unanswered.iter().any(|q| !tried(q))
    }

    /// The page as it reads now.
    pub fn current(&self) -> &Revision {
        self.revisions
            .last()
            .expect("a page has at least one revision")
    }

    pub fn title(&self) -> &str {
        &self.current().title
    }

    pub fn body(&self) -> &str {
        &self.current().body
    }

    pub fn revision(&self, id: u32) -> Option<&Revision> {
        self.revisions.iter().find(|r| r.id == id)
    }

    /// Yours when a person edited it, or restored an old revision, since it was last handed back. Accepting a
    /// proposal changes nothing: the text is still AutoWiki's.
    pub fn owner(&self) -> Owner {
        let after = self.handed_back.as_ref().map_or(0, |h| h.revision);
        let yours = self
            .revisions
            .iter()
            .filter(|r| r.id > after)
            .any(|r| matches!(r.origin, Origin::Person | Origin::Restored { .. }));
        if yours { Owner::You } else { Owner::AutoWiki }
    }

    /// A person saves `text`.
    pub fn edit(&mut self, text: Text, by: Signed) {
        self.push(text, by, Origin::Person);
    }

    /// AutoWiki saves `text` without asking. False, and nothing happens, when the page is yours: that takes a
    /// [`Proposal`].
    pub fn write(&mut self, text: Text, by: Signed, written: Written) -> bool {
        if self.owner() == Owner::You {
            return false;
        }
        self.push(text, by, Origin::AutoWiki(written));
        true
    }

    /// A person brings back revision `id`'s title and text, as a new revision. False, and nothing happens, when
    /// there is no such revision or it is the page already.
    pub fn restore(&mut self, id: u32, by: Signed) -> bool {
        let Some(at) = self.revisions.iter().position(|r| r.id == id) else {
            return false;
        };
        if at + 1 == self.revisions.len() {
            return false;
        }
        let old = &self.revisions[at];
        let text = Text {
            title: old.title.clone(),
            body: old.body.clone(),
            summary: format!("Restore revision {} ({})", at + 1, old.author),
        };
        self.push(text, by, Origin::Restored { revision: id });
        true
    }

    /// **Let AutoWiki manage this page**: from here on it may save over the text again.
    pub fn hand_back(&mut self, by: &str, at: u64) {
        self.handed_back = Some(HandBack {
            revision: self.current().id,
            by: by.to_owned(),
            at,
        });
    }

    /// Why a page read from a file can't be used. The rest of the model relies on what this checks.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.revisions.is_empty() {
            return Err("the page has no revisions");
        }
        if !self.revisions.is_sorted_by(|a, b| a.id < b.id) {
            return Err("the page's revisions are out of order");
        }
        Ok(())
    }

    fn push(&mut self, text: Text, by: Signed, origin: Origin) {
        self.revisions.push(Revision {
            id: self.revisions.last().map_or(0, |r| r.id) + 1,
            title: text.title,
            body: text.body,
            author: by.name,
            author_initials: by.initials,
            at: by.at,
            summary: text.summary,
            origin,
        });
    }
}

/// A page name as links match it: case, spaces, `-` and `_` don't matter.
pub fn link_name(name: &str) -> String {
    name.split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether `title` holds something a `[[Page name]]` link can't spell.
pub fn breaks_links(title: &str) -> bool {
    title.contains("[[") || title.contains("]]") || title.contains('|')
}

/// How long before `now` something happened: "just now", "4 min ago", "yesterday", "3 weeks ago". Both are Unix
/// seconds. A time after `now` (the computer's clock went back) reads "just now".
pub fn age(at: u64, now: u64) -> String {
    let ago = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    let minutes = now.saturating_sub(at) / 60;
    let days = minutes / (24 * 60);
    match days {
        0 if minutes == 0 => "just now".to_owned(),
        0 if minutes < 60 => format!("{minutes} min ago"),
        0 => ago(minutes / 60, "hour"),
        1 => "yesterday".to_owned(),
        2..=6 => ago(days, "day"),
        7..=59 => ago(days / 7, "week"),
        60..=364 => ago(days / 30, "month"),
        _ => ago(days / 365, "year"),
    }
}

#[cfg(test)]
mod tests;
