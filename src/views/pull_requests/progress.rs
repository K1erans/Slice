//! Per-PR file progress, unpublished inline notes and unsent text drafts. Only a connected
//! review writes to disk. A file can move in the list without losing its viewed mark.
use super::{LineDraft, PrTab, PullRequestsUi, ReviewKind};
use crate::github::{Inline, Repo};
use crate::guide::Side;
use crate::guide::memory::{Memory, fingerprint};
use crate::state::{FileDiff, PullRequest, State};
use crate::theme::store::config_dir;
use rune::{TextEdit, Tx};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Seconds typing must pause before text drafts are written.
const SAVE_AFTER: f64 = 1.0;

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Record {
    #[serde(default)]
    pub viewed: BTreeMap<String, String>,
    #[serde(default)]
    pub notes: Vec<Note>,
    /// AI findings whose notes went out in a submitted review. Their threads reach the inbox at
    /// its next refresh; until then, and after, they stay added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submitted: Vec<String>,
    /// Unsent text as last written.
    #[serde(default, skip_serializing_if = "Drafts::is_empty")]
    drafts: Drafts,
    /// Text not yet written and when it last changed.
    #[serde(skip)]
    typed: Option<(Drafts, f64)>,
    /// What a guide of this PR last put in it (see [`super::pending::mirror`]).
    #[serde(default, skip_serializing_if = "Mirror::is_empty")]
    pub guide: Mirror,
    /// What a guided review of this target remembers (see [`crate::guide::memory`]). Its
    /// writer is the guided review ([`super::memory_store`]): [`save`] keeps what is on disk.
    #[serde(default, skip_serializing_if = "StoredMemory::is_empty")]
    pub memory: StoredMemory,
    /// Fields a newer Slice wrote: kept as they are, so going back a version loses nothing.
    #[serde(flatten)]
    other: BTreeMap<String, serde_json::Value>,
}

/// A record's `memory`. One this Slice can't read (a newer Slice's: an enum value or a type
/// it doesn't know) is kept as it was written and written back unchanged until a new memory
/// replaces it, so the rest of the record still loads. Fields a newer Slice added inside a
/// readable memory are dropped on the next save.
#[derive(Default, Clone, Debug, PartialEq)]
pub(crate) struct StoredMemory {
    memory: Memory,
    unread: Option<serde_json::Value>,
}

impl StoredMemory {
    /// The memory; an unreadable one is a sentence for the reviewer.
    pub(crate) fn get(&self) -> Result<&Memory, String> {
        match self.unread {
            Some(_) => Err("Your saved progress on this guide couldn't be read, so it starts fresh.".into()),
            None => Ok(&self.memory),
        }
    }

    pub(crate) fn set(&mut self, memory: Memory) {
        *self = Self { memory, unread: None };
    }

    fn is_empty(&self) -> bool {
        self.unread.is_none() && self.memory.is_empty()
    }
}

impl Serialize for StoredMemory {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.unread {
            Some(raw) => raw.serialize(s),
            None => self.memory.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for StoredMemory {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = serde_json::Value::deserialize(d)?;
        Ok(match Memory::deserialize(&raw) {
            Ok(memory) => Self { memory, unread: None },
            Err(_) => Self { memory: Memory::default(), unread: Some(raw) },
        })
    }
}

/// A guide's comments as last mirrored into the pending review: its line comments by id and
/// the block it wrote into the summary. Only changes since are applied, so a note the reader
/// removed, or a summary they rewrote, stays as they left it until that comment changes.
#[derive(Serialize, Deserialize, Default)]
pub(super) struct Mirror {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<(u64, Inline)>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
}

impl Mirror {
    fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.body.is_empty()
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Note {
    pub line: Inline,
    fingerprint: String,
    /// The patch lines the note was written on; empty in notes saved before excerpts.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub excerpt: String,
    #[serde(skip)]
    pub outdated: bool,
    /// The guide line comment this note mirrors; `None` for the reader's own notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<u64>,
    /// The AI finding Add to review made this note from, so the finding stays added however
    /// the note's text is edited, and opens again only when the note is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding: Option<String>,
}

impl Record {
    /// The pending review went out: its notes leave, and the findings they came from stay added.
    pub fn submit(&mut self) {
        for note in self.notes.drain(..) {
            if let Some(id) = note.finding
                && !self.submitted.contains(&id)
            {
                self.submitted.push(id);
            }
        }
    }
}

impl Note {
    pub fn new(line: Inline, f: &FileDiff) -> Self {
        let lines = LineDraft {
            number: 0,
            file: line.path.clone(),
            side: if line.left { Side::Deletions } else { Side::Additions },
            start: line.start,
            end: line.end,
        };
        Self {
            excerpt: super::tools::excerpt(f, &lines),
            line,
            fingerprint: fingerprint(f),
            outdated: false,
            guide: None,
            finding: None,
        }
    }
}

/// Text typed for one PR but not sent. Blank text counts as none.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
struct Drafts {
    #[serde(skip_serializing_if = "String::is_empty")]
    summary: String,
    /// `approve` or `request_changes`; none means Comment, the connected default.
    #[serde(skip_serializing_if = "Option::is_none")]
    verdict: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<LineText>,
    #[serde(skip_serializing_if = "String::is_empty")]
    comment: String,
    /// Reply drafts by review thread id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    replies: BTreeMap<String, String>,
}

/// The line composer: its comment, its suggested replacement and the lines it is on.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
struct LineText {
    text: String,
    suggestion: Option<String>,
    at: Option<Lines>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
struct Lines {
    path: String,
    left: bool,
    start: u32,
    end: u32,
    /// The patch lines when the draft was written: a changed patch drops the selection.
    excerpt: String,
}

impl Drafts {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    fn of(ui: &PullRequestsUi, p: &PullRequest) -> Self {
        let keep = |t: &TextEdit| if t.text.trim().is_empty() { String::new() } else { t.text.clone() };
        let at = ui.line_draft.as_ref().filter(|d| d.number == p.number).map(|d| Lines {
            path: d.file.clone(),
            left: d.side == Side::Deletions,
            start: d.start,
            end: d.end,
            excerpt: p
                .files
                .iter()
                .find(|f| f.path == d.file)
                .map(|f| super::tools::excerpt(f, d))
                .unwrap_or_default(),
        });
        let suggestion = ui
            .suggestion
            .as_ref()
            .filter(|edit| at.as_ref().is_none_or(|at| at.excerpt != edit.text))
            .map(|edit| edit.text.clone());
        let text = keep(&ui.line_text);
        Self {
            summary: keep(&ui.review),
            verdict: match ui.review_kind {
                ReviewKind::Approve => Some("approve".into()),
                ReviewKind::RequestChanges => Some("request_changes".into()),
                ReviewKind::Comment => None,
            },
            line: (!text.is_empty() || suggestion.is_some()).then_some(LineText { text, suggestion, at }),
            comment: keep(&ui.comment),
            replies: ui
                .replies
                .iter()
                .filter(|(_, t)| !t.text.trim().is_empty())
                .map(|(id, t)| (id.clone(), t.text.clone()))
                .collect(),
        }
    }

    /// Fill `ui`'s empty fields from the drafts. False when the line draft's lines changed
    /// since it was written: its text comes back without a selection.
    fn apply(&self, ui: &mut PullRequestsUi, p: &PullRequest) -> bool {
        let fill = |edit: &mut TextEdit, text: &str| {
            if edit.text.is_empty() && !text.is_empty() {
                *edit = TextEdit::new(text);
            }
        };
        fill(&mut ui.review, &self.summary);
        fill(&mut ui.comment, &self.comment);
        match self.verdict.as_deref() {
            Some("approve") => ui.review_kind = ReviewKind::Approve,
            Some("request_changes") => ui.review_kind = ReviewKind::RequestChanges,
            _ => {}
        }
        for (id, text) in &self.replies {
            fill(ui.replies.entry(id.clone()).or_default(), text);
        }
        let Some(line) = &self.line else { return true };
        fill(&mut ui.line_text, &line.text);
        if ui.line_draft.is_none() && ui.suggestion.is_none() {
            ui.suggestion = line.suggestion.as_deref().map(TextEdit::new);
        }
        let Some(at) = &line.at else { return true };
        if ui.line_draft.is_some() {
            return true;
        }
        let draft = LineDraft {
            number: p.number,
            file: at.path.clone(),
            side: if at.left { Side::Deletions } else { Side::Additions },
            start: at.start,
            end: at.end,
        };
        let fits = p
            .files
            .iter()
            .find(|f| f.path == at.path)
            .is_some_and(|f| super::tools::excerpt(f, &draft) == at.excerpt);
        if fits {
            ui.line_draft = Some(draft);
        }
        fits
    }
}

impl Record {
    fn reconcile(&mut self, files: &[FileDiff]) {
        let hashes: BTreeMap<_, _> = files
            .iter()
            .filter(|f| !f.unified.is_empty() || f.blob.is_some())
            .map(|f| (f.path.as_str(), fingerprint(f)))
            .collect();
        self.viewed.retain(|path, stamp| hashes.get(path.as_str()) == Some(stamp));
        for note in &mut self.notes {
            note.outdated = hashes.get(note.line.path.as_str()) != Some(&note.fingerprint);
        }
    }
}

impl PullRequestsUi {
    pub(super) fn notes(&self, n: u32) -> &[Note] {
        self.records.get(&n).map_or(&[], |r| &r.notes)
    }
    pub(super) fn viewed(&self, n: u32, path: &str) -> bool {
        self.records.get(&n).is_some_and(|r| r.viewed.contains_key(path))
    }
    pub(super) fn count(&self, n: u32) -> usize {
        self.records.get(&n).map_or(0, |r| r.viewed.len())
    }
}

pub(super) fn pr(s: &State, n: u32) -> Option<&PullRequest> {
    s.github
        .live
        .as_ref()
        .map_or(&s.pull_requests, |l| &l.prs)
        .iter()
        .find(|p| p.number == n)
}

pub(super) fn toggle(s: &mut State, n: u32, i: usize) {
    let Some(p) = pr(s, n) else { return };
    let Some(file) = p.files.get(i) else { return };
    let path = file.path.clone();
    let done = s.prs_ui.viewed(n, &path);
    let stamp = fingerprint(file);
    let next = if !done && (s.prs_ui.tab == PrTab::Guided || s.prs_ui.hide_viewed && s.prs_ui.focus_file == Some(i)) {
        (i + 1..p.files.len())
            .chain(0..i)
            .find(|j| !s.prs_ui.viewed(n, &p.files[*j].path) && super::file_list::matches(&s.prs_ui, n, &p.files[*j]))
    } else {
        None
    };
    let ui = &mut s.prs_ui;
    let reviewed = &mut ui.records.entry(n).or_default().viewed;
    if done {
        reviewed.remove(&path);
    } else {
        reviewed.insert(path, stamp);
        if ui.tab == PrTab::Guided {
            ui.step = next.unwrap_or(i);
        } else if ui.hide_viewed && ui.focus_file == Some(i) {
            ui.focus_file = next;
        }
    }
    save(s, n);
}

fn path_for(dir: &Path, repo: &Repo, n: u32) -> PathBuf {
    pr_file(&dir.join("reviews"), repo, n)
}

/// A pull request's record in the reviews folder `reviews`.
pub(super) fn pr_file(reviews: &Path, repo: &Repo, n: u32) -> PathBuf {
    let key = format!("github.com/{}/{}/{}", repo.login, repo.name, n).to_lowercase();
    reviews.join(format!("{}.json", blake3::hash(key.as_bytes())))
}

/// Read the pending list on the inbox worker so unopened PRs can appear after a restart.
pub(super) fn pending_index(repo: &Repo, prs: &[PullRequest]) -> std::collections::BTreeSet<u32> {
    let Some(dir) = config_dir() else {
        return Default::default();
    };
    prs.iter()
        .filter(|p| read(&path_for(&dir, repo, p.number)).is_ok_and(|r| !r.notes.is_empty()))
        .map(|p| p.number)
        .collect()
}

/// The viewer's viewed marks (path to fingerprint) and number of queued, unpublished review comments on connected
/// pull request `n`, from its record on disk. `None` when the record can't be read.
pub(crate) fn viewer_marks(repo: &Repo, n: u32) -> Option<(BTreeMap<String, String>, usize)> {
    let record = read(&path_for(&config_dir()?, repo, n)).ok()?;
    Some((record.viewed, record.notes.len()))
}

pub(super) fn read(path: &Path) -> io::Result<Record> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Record::default()),
        Err(e) => Err(e),
    }
}

pub(super) fn write(path: &Path, data: &Record) -> io::Result<()> {
    if data.notes.is_empty()
        && data.submitted.is_empty()
        && data.viewed.is_empty()
        && data.drafts.is_empty()
        && data.guide.is_empty()
        && data.memory.is_empty()
        && data.other.is_empty()
    {
        return match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        };
    }
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| {
        file.write_all(&serde_json::to_vec(data)?)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

/// Load the saved record the first time `p` opens, bringing back its text drafts, then
/// mark notes whose file changed as outdated. The error is a sentence for the reviewer.
/// A record that can't be read is moved aside to `<name>.json.bad` and the review starts
/// empty, so what is typed next is still saved.
pub(super) fn restore(ui: &mut PullRequestsUi, repo: &Repo, p: &PullRequest) -> Result<(), String> {
    let n = p.number;
    let mut result = Ok(());
    if !ui.records.contains_key(&n)
        && let Some(dir) = config_dir()
    {
        let path = path_for(&dir, repo, n);
        let record = match read(&path) {
            Ok(record) => {
                if !record.drafts.apply(ui, p) {
                    result = Err("This patch changed. Select the lines again to attach your draft.".into());
                }
                record
            }
            Err(e) => {
                let _ = fs::rename(&path, path.with_extension("json.bad"));
                result = Err(format!("Could not restore review. {e}"));
                Record::default()
            }
        };
        ui.records.insert(n, record);
    }
    if let Some(r) = ui.records.get_mut(&n) {
        r.reconcile(&p.files);
    }
    result
}

pub(super) fn save(s: &mut State, n: u32) {
    let Some(live) = &s.github.live else { return };
    if live.selected != Some(n) {
        return;
    }
    let Some(p) = pr(s, n) else { return };
    let drafts = Drafts::of(&s.prs_ui, p);
    let Some(record) = s.prs_ui.records.get_mut(&n) else { return };
    record.drafts = drafts;
    record.typed = None;
    let Some(dir) = config_dir() else { return };
    let path = path_for(&dir, &live.repo, n);
    // The memory may have been saved since this record was loaded (while another PR was
    // selected): keep what is on disk.
    if let Ok(disk) = read(&path) {
        record.memory = disk.memory;
    }
    if let Err(e) = write(&path, record) {
        s.github.error = Some(format!("Could not save review progress. {e}"));
    }
}

/// The connected PR whose saved record is loaded, with its unsaved drafts if they changed.
fn unsaved(s: &State) -> Option<(u32, Drafts)> {
    let n = s.github.live.as_ref()?.selected?;
    let record = s.prs_ui.records.get(&n)?;
    let p = pr(s, n)?;
    if s.prs_ui.line_draft.is_some() && p.files.is_empty() {
        // Not loaded: the draft's lines can't be read. Nothing was typed since it was saved with them.
        return None;
    }
    let drafts = Drafts::of(&s.prs_ui, p);
    (drafts != record.drafts).then_some((n, drafts))
}

/// Write the selected PR's text drafts once typing pauses.
pub(super) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some((n, drafts)) = unsaved(s) else { return false };
    let record = s.prs_ui.records.get_mut(&n).unwrap();
    let since = match &record.typed {
        Some((seen, since)) if *seen == drafts => *since,
        _ => {
            record.typed = Some((drafts, now));
            now
        }
    };
    if now < since + SAVE_AFTER {
        tx.wake_at(since + SAVE_AFTER);
        return false;
    }
    save(s, n);
    s.github.error.is_some()
}

/// Write unsaved text drafts now: on PR switch, disconnect and quit.
pub(crate) fn flush(s: &mut State) {
    if let Some((n, _)) = unsaved(s) {
        save(s, n);
    }
}

/// Drafts other areas own, for the connected-inbox tests.
#[cfg(test)]
impl PullRequestsUi {
    pub(crate) fn suggestion_draft(&mut self) -> &mut Option<TextEdit> {
        &mut self.suggestion
    }
    pub(crate) fn reply_draft(&mut self, thread: &str) -> &mut TextEdit {
        self.replies.entry(thread.into()).or_default()
    }
    pub(crate) fn suggestion_text(&self) -> Option<&str> {
        self.suggestion.as_ref().map(|e| e.text.as_str())
    }
    pub(crate) fn reply_text(&self, thread: &str) -> Option<&str> {
        self.replies.get(thread).map(|e| e.text.as_str())
    }
    /// Each queued note's body and whether it is outdated.
    pub(crate) fn queued(&self, n: u32) -> Vec<(String, bool)> {
        self.notes(n).iter().map(|note| (note.line.body.clone(), note.outdated)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_retains_only_unchanged_files_and_keeps_old_notes_for_review() {
        let path = std::env::temp_dir().join(format!("slice-notes-{}.json", std::process::id()));
        let a = FileDiff::new("a.rs", "+a");
        let b = FileDiff::new("b.rs", "+b");
        let note = Note::new(
            Inline {
                path: "a.rs".into(),
                left: false,
                start: 1,
                end: 1,
                body: "old".into(),
            },
            &a,
        );
        let record = Record {
            viewed: [(a.path.clone(), fingerprint(&a)), (b.path.clone(), fingerprint(&b))].into(),
            notes: vec![note],
            ..Default::default()
        };
        write(&path, &record).unwrap();
        let mut loaded = read(&path).unwrap();
        fs::remove_file(path).unwrap();
        loaded.reconcile(&[b, FileDiff::new("a.rs", "+updated")]);
        assert!(loaded.viewed.contains_key("b.rs"));
        assert!(!loaded.viewed.contains_key("a.rs"));
        assert!(loaded.notes[0].outdated);
        assert_eq!(loaded.notes[0].line.body, "old");
    }

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("slice-drafts-{}-{name}.json", std::process::id()))
    }

    fn pr_with(files: Vec<FileDiff>) -> PullRequest {
        let mut p = crate::mock::pull_requests().remove(0);
        p.files = files;
        p
    }

    #[test]
    fn a_record_saved_before_drafts_still_loads() {
        let path = temp("old");
        let old = r#"{"viewed":{"a.rs":"abc"},"notes":[{"line":{"body":"old","path":"a.rs","left":false,"start":1,"end":2},"fingerprint":"f"}]}"#;
        fs::write(&path, old).unwrap();
        let loaded = read(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(loaded.viewed["a.rs"], "abc");
        assert_eq!(loaded.notes[0].line.body, "old");
        assert_eq!(loaded.notes[0].excerpt, "", "no excerpt before this change");
        assert!(loaded.drafts.is_empty());
        let mut ui = PullRequestsUi::default();
        assert!(loaded.drafts.apply(&mut ui, &pr_with(vec![])));
        assert!(ui.review.text.is_empty() && ui.line_draft.is_none());
    }

    #[test]
    fn every_draft_survives_save_and_restore() {
        let path = temp("all");
        let file = FileDiff::new("a.rs", "@@ -1,2 +1,3 @@\n keep\n-gone\n+new one\n+new two");
        let p = pr_with(vec![file.clone()]);
        let mut ui = PullRequestsUi {
            review: TextEdit::new("  Looks right  "),
            review_kind: ReviewKind::RequestChanges,
            comment: TextEdit::new("General note"),
            line_text: TextEdit::new("Rename this"),
            suggestion: Some(TextEdit::new("")),
            line_draft: Some(LineDraft {
                number: p.number,
                file: "a.rs".into(),
                side: Side::Additions,
                start: 2,
                end: 3,
            }),
            ..Default::default()
        };
        ui.replies.insert("PRRT_1".into(), TextEdit::new("Because"));
        ui.replies.insert("PRRT_2".into(), TextEdit::new("   "));
        let line = Inline { body: "q".into(), path: "a.rs".into(), left: false, start: 2, end: 3 };
        let record = Record {
            notes: vec![Note::new(line, &file)],
            drafts: Drafts::of(&ui, &p),
            ..Default::default()
        };
        write(&path, &record).unwrap();
        let loaded = read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(loaded.notes[0].excerpt, "new one\nnew two");
        let mut back = PullRequestsUi::default();
        assert!(loaded.drafts.apply(&mut back, &p));
        assert_eq!(back.review.text, "  Looks right  ");
        assert_eq!(back.review_kind, ReviewKind::RequestChanges);
        assert_eq!(back.comment.text, "General note");
        assert_eq!(back.line_text.text, "Rename this");
        assert_eq!(back.line_draft, ui.line_draft);
        assert_eq!(back.suggestion.as_ref().map(|e| e.text.as_str()), Some(""), "an empty suggestion deletes the lines");
        assert_eq!(back.replies["PRRT_1"].text, "Because");
        assert!(!back.replies.contains_key("PRRT_2"), "blank replies are not drafts");
        assert_eq!(Drafts::of(&back, &p), record.drafts);

        // A push that changed the picked lines brings the text and the suggestion back
        // without the selection; reselecting lines carries the suggestion over.
        let mut moved = PullRequestsUi::default();
        let pushed = pr_with(vec![FileDiff::new("a.rs", "@@ -1 +1,3 @@\n keep\n+other\n+lines")]);
        assert!(!loaded.drafts.apply(&mut moved, &pushed));
        assert_eq!(moved.line_text.text, "Rename this");
        assert!(moved.line_draft.is_none());
        assert_eq!(moved.suggestion.as_ref().map(|e| e.text.as_str()), Some(""));
    }

    #[test]
    fn an_empty_record_deletes_its_file() {
        let path = temp("empty");
        let p = pr_with(vec![]);
        let ui = PullRequestsUi {
            comment: TextEdit::new("draft"),
            review_kind: ReviewKind::Comment,
            ..Default::default()
        };
        write(&path, &Record { drafts: Drafts::of(&ui, &p), ..Default::default() }).unwrap();
        assert!(path.exists(), "a comment draft alone is kept");
        let blank = PullRequestsUi {
            comment: TextEdit::new(" \n "),
            review_kind: ReviewKind::Comment,
            ..Default::default()
        };
        write(&path, &Record { drafts: Drafts::of(&blank, &p), ..Default::default() }).unwrap();
        assert!(!path.exists(), "whitespace is no draft");
        assert!(read(&path).unwrap().drafts.is_empty());
    }

    #[test]
    fn a_record_of_only_submitted_findings_is_kept() {
        let path = temp("submitted");
        let record = Record {
            submitted: vec!["finding-1".into()],
            ..Default::default()
        };
        write(&path, &record).unwrap();
        let loaded = read(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(loaded.submitted, ["finding-1"]);
    }

    #[test]
    fn a_malformed_record_is_an_error() {
        let path = temp("bad");
        fs::write(&path, r#"{"viewed":[],"drafts":{"summary":3}}"#).unwrap();
        assert!(read(&path).is_err());
        fs::remove_file(path).unwrap();
    }
}
