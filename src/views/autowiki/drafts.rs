//! Half-written edits, kept on disk so closing Slice, or a crash, doesn't lose them.
//!
//! While the editor has unsaved changes, what is in it is written about a second after it changes, and at once when
//! the repository is switched or Slice quits. The copy goes when the page is saved or the changes are thrown away.
//! Opening the repository again opens the editor on the newest copy no other window holds; an older one comes back
//! when its page is edited, or at the next start.

use rune::Tx;

use super::{AutoWikiUi, Editor};
use crate::autowiki::{Draft, DraftFile, Store, Wiki, now, reason};
use crate::state::State;

/// What is typed is on disk this long after it changed, also while typing goes on.
const SAVE_AFTER: f64 = 1.0;
/// A write failed: tried again this long after.
const RETRY_AFTER: f64 = 5.0;

/// The open editor's copy on disk.
#[derive(Debug, Default)]
pub struct Autosave {
    /// Its file, held against other windows. `None` until there is something to keep.
    file: Option<DraftFile>,
    /// What the file holds.
    kept: Option<Draft>,
    /// When the editor has to be written, once it differs from `kept`.
    due: Option<f64>,
    error: Option<String>,
}

impl Autosave {
    /// Why the last write failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The edit was saved or thrown away: so is its copy.
    pub fn finish(self) {
        if let Some(file) = self.file {
            file.remove();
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
fn wikis(s: &mut State) -> impl Iterator<Item = (&Wiki, &mut AutoWikiUi)> {
    std::iter::once((&s.autowiki, &mut s.autowiki_ui)).chain(s.local.parked_wikis())
}

/// `AppSpec::poll`: write the editors that are due. True when what one says about its draft changed.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    wikis(s).fold(false, |changed, (wiki, ui)| {
        changed | tick(wiki, ui, now, tx)
    })
}

fn tick(wiki: &Wiki, ui: &mut AutoWikiUi, now: f64, tx: &mut Tx) -> bool {
    let (Some(store), Some(e)) = (wiki.store(), ui.editor.as_mut()) else {
        return false;
    };
    if up_to_date(e) {
        e.autosave.due = None;
        return e.autosave.error.take().is_some();
    }
    let due = *e.autosave.due.get_or_insert(now + SAVE_AFTER);
    if now < due {
        tx.wake_at(due);
        return false;
    }
    let before = e.autosave.error.clone();
    write(store, e);
    if e.autosave.error.is_some() {
        e.autosave.due = Some(now + RETRY_AFTER);
        tx.wake_at(now + RETRY_AFTER);
    }
    e.autosave.error != before
}

/// Write every editor now: Slice quits, or the window is about to leave this one.
pub fn flush(s: &mut State) {
    for (wiki, ui) in wikis(s) {
        if let (Some(store), Some(e)) = (wiki.store(), ui.editor.as_mut()) {
            write(store, e);
        }
    }
}

/// Bring `e`'s copy on disk up to date.
fn write(store: &Store, e: &mut Editor) {
    e.autosave.due = None;
    if up_to_date(e) {
        return;
    }
    if !e.has_input() {
        // Everything typed was taken back.
        std::mem::take(&mut e.autosave).finish();
        return;
    }
    let draft = Draft {
        page: e.page,
        base: e.base,
        title: e.title.text.clone(),
        body: e.body.text.clone(),
        summary: e.summary.text.clone(),
        at: now(),
    };
    let auto = &mut e.autosave;
    let written = match auto.file.take() {
        Some(file) => Ok(file),
        None => store.new_draft(),
    }
    .and_then(|file| auto.file.insert(file).write(&draft));
    match written {
        Ok(()) => (auto.kept, auto.error) = (Some(draft), None),
        Err(e) => auto.error = Some(reason(&e)),
    }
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
            file: Some(file),
            kept: Some(draft),
            ..Autosave::default()
        };
        return Some(e);
    }
    None
}
