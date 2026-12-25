//! Half-written edits, kept on disk so closing Slice, or a crash, doesn't lose them.
//!
//! While the editor has unsaved changes, what is in it is written about a second after it changes, and at once when
//! the repository is switched or Slice quits. The wiki's thread writes it, so typing never waits for the disk; only
//! [`flush`] does. The copy goes when the page is saved or the changes are thrown away.
//! Opening the repository again opens the editor on the newest copy no other window holds; an older one comes back
//! when its page is edited, or at the next start.

use rune::Tx;

use super::{AutoWikiUi, Editor, open_next, saving};
use crate::autowiki::{Draft, Slot, Wiki, now};
use crate::state::State;

/// What is typed is on disk this long after it changed, also while typing goes on.
const SAVE_AFTER: f64 = 1.0;
/// A write failed: tried again this long after.
const RETRY_AFTER: f64 = 5.0;
/// While something is on its way to disk, look this often whether it landed.
const LOOK_AGAIN: f64 = 0.02;

/// The open editor's copy on disk.
#[derive(Debug, Default)]
pub struct Autosave {
    /// Its file, held against other windows. Empty until there is something to keep.
    slot: Slot,
    /// What the file holds.
    kept: Option<Draft>,
    /// What is on its way there.
    writing: Option<Draft>,
    /// When the editor has to be written, once it differs from `kept`.
    due: Option<f64>,
    error: Option<String>,
}

impl Autosave {
    /// Why the last write failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn slot(&self) -> Slot {
        self.slot.clone()
    }

    /// The write on its way is done, or failed for this reason.
    pub fn landed(&mut self, result: Result<(), String>) {
        let Some(draft) = self.writing.take() else { return };
        match result {
            Ok(()) => (self.kept, self.error) = (Some(draft), None),
            Err(why) => self.error = Some(why),
        }
    }
}

/// Whether the file already holds what the editor does.
fn up_to_date(e: &Editor) -> bool {
    match &e.autosave.kept {
        Some(d) => {
            e.has_input()
                && d.title == e.title.text
                && d.body == e.body.text
                && d.summary == e.summary.text
        }
        None => !e.has_input(),
    }
}

/// The open repository's wiki, and those of the repositories switched away from: an edit there that couldn't be
/// written yet is only in memory.
fn wikis(s: &mut State) -> impl Iterator<Item = (&mut Wiki, &mut AutoWikiUi)> {
    std::iter::once((&mut s.autowiki, &mut s.autowiki_ui)).chain(s.local.parked_wikis())
}

/// `AppSpec::poll`: take in what the wikis have done, write the editors that are due, and open the editor that waited
/// for the disk. True when something on screen changed.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut said = Vec::new();
    let mut changed = false;
    for (wiki, ui) in wikis(s) {
        changed |= saving::land(wiki, ui, false);
        changed |= wiki.work.tick(now);
        changed |= tick(wiki, ui, now, tx);
        said.append(&mut wiki.work.said);
    }
    changed |= !said.is_empty();
    for (words, is_error) in said {
        s.toast(words, is_error, tx);
    }
    changed |= open_next(s, tx);
    if wikis(s).any(|(wiki, _)| wiki.busy()) {
        tx.wake_at(now + LOOK_AGAIN);
    }
    changed
}

fn tick(wiki: &mut Wiki, ui: &mut AutoWikiUi, now: f64, tx: &mut Tx) -> bool {
    let Some(e) = ui.editor.as_mut() else { return false };
    if !can_write(wiki, e) {
        return false;
    }
    if up_to_date(e) {
        e.autosave.due = None;
        return e.autosave.error.take().is_some();
    }
    let after = if e.autosave.error.is_some() { RETRY_AFTER } else { SAVE_AFTER };
    let due = *e.autosave.due.get_or_insert(now + after);
    if now < due {
        tx.wake_at(due);
        return false;
    }
    write(wiki, e);
    false
}

/// Write every editor and wait until everything asked for is on disk: Slice quits, or the window is about to leave
/// this repository.
pub fn flush(s: &mut State) {
    for (wiki, ui) in wikis(s) {
        wiki.work.next = None;
        // First what is on its way: what was typed after Save belongs to the revision that makes.
        saving::land(wiki, ui, true);
        if let Some(e) = ui.editor.as_mut() {
            write(wiki, e);
            saving::land(wiki, ui, true);
        }
    }
}

/// Whether `e`'s copy may be written now. Not while the last write is on its way, nor while the page is being saved:
/// the copy goes with the save, and a later one would outlive it.
fn can_write(wiki: &Wiki, e: &Editor) -> bool {
    wiki.store().is_some() && e.autosave.writing.is_none() && !wiki.work.saving()
}

/// Has `e`'s copy on disk brought up to date. True when there was something to do and it has begun.
pub fn write(wiki: &mut Wiki, e: &mut Editor) -> bool {
    if !can_write(wiki, e) {
        return false;
    }
    e.autosave.due = None;
    if up_to_date(e) {
        return false;
    }
    if !e.has_input() {
        // Everything typed was taken back.
        wiki.drop_draft(std::mem::take(&mut e.autosave).slot);
        return true;
    }
    let draft = Draft {
        page: e.page,
        base: e.base,
        title: e.title.text.clone(),
        body: e.body.text.clone(),
        summary: e.summary.text.clone(),
        at: now(),
        proposal: e.proposal.clone().map(Box::new),
    };
    wiki.write_draft(e.autosave.slot(), draft.clone());
    e.autosave.writing = Some(draft);
    true
}

/// Opens the editor on the newest draft left behind, unless it is open already.
pub fn resume(s: &mut State) {
    if s.autowiki_ui.editor.is_none() {
        s.autowiki_ui.editor = left_behind(s, |_| true);
        // The list marks the page being edited, and Cancel goes back to it.
        if let Some(id) = s.autowiki_ui.editor.as_ref().and_then(|e| e.page) {
            s.autowiki_ui.current = Some(id);
        }
    }
}

/// An editor on the newest draft that `wanted` picks and no window has open.
pub fn left_behind(s: &mut State, wanted: impl Fn(&Draft) -> bool) -> Option<Editor> {
    for (file, draft) in s.autowiki.loose_drafts() {
        if !wanted(&draft) {
            continue;
        }
        let page = draft.page.and_then(|id| s.autowiki.page(id));
        let mut e = Editor::resume(&draft, page);
        let (title, body) = e.result();
        // Slice stopped between saving the page and dropping the draft.
        let saved = match draft.page {
            Some(_) => page.filter(|p| p.current().id != draft.base),
            None => s.autowiki.find(&title),
        };
        if saved.is_some_and(|p| p.title() == title && p.body() == body) {
            file.remove();
            continue;
        }
        e.autosave = Autosave {
            slot: Slot::holding(file),
            kept: Some(draft),
            ..Autosave::default()
        };
        return Some(e);
    }
    None
}
