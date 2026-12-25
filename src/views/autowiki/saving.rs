//! Save, Restore and Delete, from the press to what the screen says once the disk has it.
//!
//! The wiki writes on a thread of its own, one change to a page at a time ([`Pending`]). Until it lands the editor
//! stays open: Save and Cancel are off, typing goes on. When the save lands the editor closes, unless something was
//! typed since: then it stays, as an edit of the revision just saved. A refused change leaves everything as it was.

use rune::Tx;
use slice_core::wiki::{NEW_GROUP, Origin, Page, PageId, Proposal, Text};

use super::{AutoWikiUi, Confirm, Mode, drafts, overtaken, refused, signed, title_error, title_shape};
use crate::autowiki::{Ask, Landed, Refusal, Slot, Wiki, new_id};
use crate::state::State;

/// A change takes this long before the screen says it is waiting: most take a few milliseconds, and would flicker.
const SLOW: f64 = 0.3;

/// What settling a proposal says when it isn't the one that was on screen any more.
pub const MOVED_ON: &str = "This page has changed since you opened it. Nothing was saved: look at it again.";

/// What the screen asked of its wiki and still waits for.
#[derive(Default)]
pub struct Work {
    change: Option<Pending>,
    /// The editor to open once nothing is on its way.
    pub next: Option<Next>,
    /// To toast at the next poll, true for an error.
    pub said: Vec<(String, bool)>,
}

/// The change to a page that is on its way to disk.
struct Pending {
    /// Interface-clock seconds.
    since: f64,
    slow: bool,
    what: What,
}

enum What {
    Save {
        id: PageId,
        /// The page is new.
        new: bool,
        /// The editor's title, text and summary at the press.
        sent: [String; 3],
        done: String,
    },
    /// A change that adds no text of the person's: a proposal settled, a page handed back or restored.
    Settle { id: PageId, done: String },
    Restore {
        id: PageId,
        /// The place of the revision in the page's history, counted from 1.
        n: usize,
        shown: Shown,
    },
    Delete { id: PageId, title: String, shown: Shown },
}

/// What was on screen at the press: it only changes with the page while the person is still there.
type Shown = (Option<PageId>, Mode, Option<u32>);

fn shown(ui: &AutoWikiUi) -> Shown {
    (ui.current, ui.mode, ui.revision)
}

/// An editor asked for while the disk was busy.
pub enum Next {
    /// On this page.
    Edit(PageId),
    /// On this page, with this proposal's changes made.
    Proposal(PageId, Box<Proposal>),
    /// On a new page, titled when a link named it.
    New(Option<String>),
}

impl Work {
    /// The open editor is being saved.
    pub fn saving(&self) -> bool {
        self.change.as_ref().is_some_and(|p| matches!(p.what, What::Save { .. }))
    }

    /// The change on its way takes long enough to say so.
    pub fn slow(&self) -> bool {
        self.change.as_ref().is_some_and(|p| p.slow)
    }

    /// Notes when the change on its way becomes slow. True when it just did.
    pub fn tick(&mut self, now: f64) -> bool {
        let Some(p) = self.change.as_mut().filter(|p| !p.slow && now - p.since > SLOW) else { return false };
        p.slow = true;
        match p.what {
            // The editor's button says it.
            What::Save { .. } => {}
            What::Settle { .. } => self.said.push(("Saving…".into(), false)),
            What::Restore { .. } => self.said.push(("Restoring…".into(), false)),
            What::Delete { .. } => self.said.push(("Deleting…".into(), false)),
        }
        true
    }
}

/// Save the editor: a new revision of its page, or a new page. No-op while it can't. When it is refused the editor
/// stays open with everything in it, and [`super::problem`] says why.
pub fn save(s: &mut State, tx: &mut Tx) {
    if s.autowiki.work.saving() {
        return;
    }
    let Some(e) = s.autowiki_ui.editor.as_ref() else { return };
    if !e.changed() {
        if e.page.is_some() {
            s.toast("Nothing to save: the page is unchanged", false, tx);
        }
        return;
    }
    // Whether the title is free and the page still the same is asked of the disk: another window may have changed it.
    if let Some(err) = title_shape(e) {
        s.toast(err, true, tx);
        return;
    }
    let by = signed(s);
    let Some(e) = s.autowiki_ui.editor.as_mut() else { return };
    // The save may wait for another window. Until it lands, the draft has the last of the typing.
    drafts::write(&mut s.autowiki, e);
    let (title, body) = e.result();
    let typed = e.summary.text.trim().to_owned();
    let (sent, slot) = (e.typed(), e.autosave.slot());
    let (id, ask, done) = match e.page {
        Some(id) => {
            let done = format!("Saved {title}");
            let proposal = e.proposal.clone();
            let change = move |p: &mut Page| {
                let summary = match typed {
                    typed if !typed.is_empty() => typed,
                    _ if let Some(seen) = &proposal => seen.reason.clone(),
                    _ if p.title() != title => format!("Rename to {title}"),
                    _ => format!("Update {title}"),
                };
                let text = Text { title, body, summary };
                match proposal {
                    Some(seen) => p.accept_edited(&seen, text, by),
                    None => {
                        p.edit(text, by);
                        true
                    }
                }
            };
            (id, Ask::Edit { id, base: e.base, change: Box::new(change) }, done)
        }
        None => {
            let id = new_id();
            let order = s.autowiki.pages.iter().filter(|p| p.group == NEW_GROUP).map(|p| p.order + 1).max().unwrap_or(0);
            let summary = if typed.is_empty() { format!("Create {title}") } else { typed };
            let done = format!("Created {title}");
            let page = Page::new(id, NEW_GROUP, order, Text { title, body, summary }, by, Origin::Person);
            (id, Ask::Create(Box::new(page)), done)
        }
    };
    let new = e.page.is_none();
    start(s, ask, slot, What::Save { id, new, sent, done }, tx);
}

/// Makes `change` to page `id` as it was on screen, at revision `base`. `change` says whether it could be made; when it
/// couldn't, or the page has moved on, nothing changes and the person is told.
pub fn settle(s: &mut State, id: PageId, base: u32, done: String, change: impl FnOnce(&mut Page) -> bool + Send + 'static, tx: &mut Tx) {
    if waits(s, tx) {
        return;
    }
    start(s, Ask::Edit { id, base, change: Box::new(change) }, Slot::default(), What::Settle { id, done }, tx);
}

/// Save revision `rev`'s text as page `id`'s newest revision.
pub fn restore(s: &mut State, id: PageId, rev: u32, tx: &mut Tx) {
    let Some(page) = s.autowiki.page(id) else { return };
    let (base, by) = (page.current().id, signed(s));
    let Some(n) = page.revisions.iter().position(|r| r.id == rev) else { return };
    if rev == base || waits(s, tx) {
        return;
    }
    let change = move |p: &mut Page| p.restore(rev, by);
    let what = What::Restore { id, n: n + 1, shown: shown(&s.autowiki_ui) };
    start(s, Ask::Edit { id, base, change: Box::new(change) }, Slot::default(), what, tx);
}

/// Confirmed Delete: remove the page; the list's next page shows.
pub fn delete(s: &mut State, tx: &mut Tx) {
    let Some(Confirm::Delete(id)) = s.autowiki_ui.confirm else { return };
    if waits(s, tx) {
        return;
    }
    s.autowiki_ui.confirm = None;
    let Some(page) = s.autowiki.page(id) else { return };
    let (base, title) = (page.current().id, page.title().to_owned());
    let what = What::Delete { id, title, shown: shown(&s.autowiki_ui) };
    start(s, Ask::Delete { id, base }, Slot::default(), what, tx);
}

/// One change at a time: says so when another is on its way.
fn waits(s: &mut State, tx: &mut Tx) -> bool {
    let waits = s.autowiki.work.change.is_some();
    if waits {
        s.toast("Slice is still saving the last change. Try again in a moment.", false, tx);
    }
    waits
}

fn start(s: &mut State, ask: Ask, slot: Slot, what: What, tx: &mut Tx) {
    let now = tx.clock();
    s.autowiki.work.change = Some(Pending { since: now, slow: false, what });
    s.autowiki.start(ask, slot);
    // In memory it has landed already.
    drafts::poll(s, now, tx);
}

/// Takes in what the wiki has done, with `wait` all it was asked for. True when there was something.
pub fn land(wiki: &mut Wiki, ui: &mut AutoWikiUi, wait: bool) -> bool {
    let mut any = false;
    while let Some(landed) = wiki.landed(wait) {
        any = true;
        match landed {
            Landed::Change(result) => change_landed(wiki, ui, result),
            Landed::Draft(result) => draft_landed(ui, result),
            Landed::Stopped => {
                let why = "it stopped halfway";
                change_landed(wiki, ui, Err(Refusal::Failed(why.into())));
                draft_landed(ui, Err(why.into()));
            }
            Landed::Other => {}
        }
    }
    any
}

fn draft_landed(ui: &mut AutoWikiUi, result: Result<(), String>) {
    if let Some(e) = ui.editor.as_mut() {
        e.autosave.landed(result);
    }
}

fn change_landed(wiki: &mut Wiki, ui: &mut AutoWikiUi, result: Result<(), Refusal>) {
    let Some(Pending { what, .. }) = wiki.work.change.take() else { return };
    let said = match (what, result) {
        (What::Settle { done, .. }, Ok(())) => (done, false),
        (What::Settle { .. }, Err(Refusal::Changed)) => (MOVED_ON.to_owned(), true),
        (What::Save { id, sent, done, .. }, Ok(())) => (saved(wiki, ui, id, &sent, done), false),
        (What::Save { id, new, .. }, Err(refusal)) => {
            // The editor it was saved from needs the person first.
            wiki.work.next = None;
            (save_refused(wiki, ui, (!new).then_some(id), &refusal), true)
        }
        (What::Restore { id, n, shown: was }, Ok(())) => {
            let Some(page) = wiki.page(id) else { return };
            if shown(ui) == was {
                ui.revision = Some(page.current().id);
            }
            (format!("Restored revision {n} of {}", page.title()), false)
        }
        (What::Delete { title, shown: was, .. }, Ok(())) => {
            if shown(ui) == was {
                (ui.current, ui.mode, ui.revision) = (None, Mode::Read, None);
            }
            (format!("Deleted {title}"), false)
        }
        (What::Restore { id, .. } | What::Delete { id, .. } | What::Settle { id, .. }, Err(refusal)) => (refused(wiki, Some(id), &refusal), true),
    };
    wiki.work.said.push(said);
}

/// Page `id` was saved with what the editor had `sent`: the editor closes, or goes on with what was typed since.
fn saved(wiki: &Wiki, ui: &mut AutoWikiUi, id: PageId, sent: &[String; 3], done: String) -> String {
    if ui.confirm == Some(Confirm::Discard) {
        ui.confirm = None;
    }
    match (ui.editor.as_mut().filter(|e| e.typed() != *sent), wiki.page(id)) {
        (Some(e), Some(page)) => {
            e.go_on(page, sent);
            ui.current = Some(id);
            format!("{done}. What you typed since isn't saved yet.")
        }
        _ => {
            ui.editor = None;
            ui.show(id);
            done
        }
    }
}

/// `page` is `None` for a new one.
fn save_refused(wiki: &Wiki, ui: &mut AutoWikiUi, page: Option<PageId>, refusal: &Refusal) -> String {
    let why = refused(wiki, page, refusal);
    let Some(e) = ui.editor.as_mut() else { return why };
    if matches!(refusal, Refusal::Failed(_)) {
        e.failed = Some(why.clone());
        return why;
    }
    // The rest shows for as long as it is so: in the title's error, or from the pages just read again.
    e.failed = None;
    title_error(wiki, e).or_else(|| overtaken(wiki, e)).unwrap_or(why)
}
