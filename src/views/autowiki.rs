//! AutoWiki (Route::AutoWiki): the repository's pages, GitHub-wiki style.
//!
//! Middle list: a filter and "New page" over the pages, grouped ("Start here",
//! "Engineering", …), the open page highlighted; while filtering, matching pages with
//! the line that matched. Detail: the page read (title, "last edited by", the Markdown
//! drawn by [`markup`], a contents rail when there is room), its History
//! ([`history`]), or the editor ([`editor`]).
//!
//! Save adds a revision, Restore saves an old revision's text as a new one, Delete (after
//! a confirmation) removes the page. `[[Page name]]` links open pages; a link to a page
//! nobody wrote yet offers to create it.
//!
//! The pages are a [`crate::autowiki::Wiki`]: a real repository's are saved to disk, the
//! demo's stay in memory. Its first pages can be generated ([`setup`], [`progress`]); [`sources`] shows what a
//! generated page rests on. What is typed in the editor is kept as a draft ([`drafts`]).
//! Writing happens off the interface thread ([`saving`]). A change that can't be saved, or that
//! another window got ahead of, is refused: the editor stays open with its text and [`problem`]
//! says why.
//!
//! Keys (`app::on_key` routes here): E edit, H history, / find a page, Ctrl+S save,
//! Esc cancel / back. Single letters never fire while a text field has focus.

pub mod drafts;
mod editor;
pub(crate) mod history;
pub mod markup;
pub mod progress;
pub mod saving;
pub mod setup;
pub mod sources;

use rune::{El, Key, KeyEvent, ScrollSpec, Span, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Divider, Kit, TextInput};
use slice_core::wiki::plan::Runner;
use slice_core::wiki::{GROUPS, Page, PageId, Signed, Text, age, breaks_links, link_name};

pub use editor::{Editor, Tab};
pub use saving::{restore, save};

use crate::app::keys;
use crate::autowiki::first::First;
use crate::autowiki::record::Record;
use crate::autowiki::{Draft, Refusal, Wiki, now};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;
use saving::{Next, delete};

/// The contents rail shows when the detail pane is at least this wide.
const RAIL_FROM: f32 = 860.0;
/// Width of the contents rail.
const RAIL_W: f32 = 200.0;
/// Below this detail width the editor's bar drops its inline keycap.
const NARROW_BELOW: f32 = 600.0;

/// Read the page, look through its History, or see the first wiki being made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Read,
    History,
    /// Generating the wiki: the outline, the progress, or how it went. Shows by itself while there are no pages.
    Run,
}

/// A confirmation waiting on the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    /// Close the editor and lose its changes.
    Discard,
    /// Delete the page with this id.
    Delete(PageId),
    /// A link named a page that doesn't exist: create it?
    Create(String),
}

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct AutoWikiUi {
    /// Id of the page on show; `None` (or a deleted page) shows the first one.
    pub current: Option<PageId>,
    /// Filter over titles and text.
    pub search: TextEdit,
    pub mode: Mode,
    /// Revision of the page picked in History; `None` picks the newest.
    pub revision: Option<u32>,
    /// The open editor, over whatever the detail showed.
    pub editor: Option<Editor>,
    pub confirm: Option<Confirm>,
    /// Width of the detail pane, as last laid out (0 before the first layout).
    pub detail_w: f32,
    /// The outline row being changed.
    pub row_edit: Option<setup::RowEdit>,
    /// The newest run on disk, once looked for: `Some(None)` when there is none.
    pub last_run: Option<Option<Box<Record>>>,
    pub reader: sources::Reader,
    /// Scenes can't sign a coding tool in: the one they show.
    pub sample_runner: Option<(Runner, String)>,
}

impl AutoWikiUi {
    fn query(&self) -> String {
        self.search.text.trim().to_lowercase()
    }
}

// ---------------------------------------------------------------------------
// Pages

/// The page a link named `name` opens.
pub fn find<'a>(s: &'a State, name: &str) -> Option<&'a Page> {
    s.autowiki.find(name)
}

fn group_rank(group: &str) -> usize {
    GROUPS.iter().position(|x| *x == group).unwrap_or(GROUPS.len())
}

/// Every page in list order: by group, then position, then title.
pub fn ordered(s: &State) -> Vec<&Page> {
    let mut v: Vec<&Page> = s.autowiki.pages.iter().collect();
    v.sort_by(|a, b| {
        (group_rank(&a.group), &a.group, a.order, a.title().to_lowercase()).cmp(&(group_rank(&b.group), &b.group, b.order, b.title().to_lowercase()))
    });
    v
}

/// The page on show.
pub fn current(s: &State) -> Option<&Page> {
    s.autowiki_ui.current.and_then(|id| s.autowiki.page(id)).or_else(|| ordered(s).into_iter().next())
}

/// The page the detail shows, read or in its History. `None` while it shows the wiki being made.
fn on_screen(s: &State) -> Option<&Page> {
    let page = current(s)?;
    let making = || {
        let started = !matches!(s.autowiki.first, First::None) || progress::has_run(s);
        // A wiki AutoWiki wrote whose record is gone, or not read yet: its pages are what there is.
        started || !s.autowiki.pages.iter().any(sources::written)
    };
    (s.autowiki_ui.mode != Mode::Run || !making()).then_some(page)
}

/// Pages passing the filter: title matches first, then text matches, each in list order.
pub fn visible(s: &State) -> Vec<&Page> {
    let q = s.autowiki_ui.query();
    let in_title = |p: &Page| p.title().to_lowercase().contains(&q);
    let in_text = |p: &Page| sources::unnumbered(p).to_lowercase().contains(&q);
    let mut v: Vec<&Page> = ordered(s).into_iter().filter(|p| q.is_empty() || in_title(p) || in_text(p)).collect();
    v.sort_by_key(|p| !in_title(p));
    v
}

/// The first line of `body` holding `q` (lower-case), trimmed of Markdown marks.
fn snippet(body: &str, q: &str) -> Option<String> {
    let line = body.lines().find(|l| l.to_lowercase().contains(q))?;
    let t = line.trim().trim_start_matches(['#', '>', '-', '*', '|', ' ']);
    Some(markup::inline(t).text)
}

/// Whether the detail pane is narrow (the editor's bar gets compact).
pub fn is_narrow(s: &State) -> bool {
    let w = s.autowiki_ui.detail_w;
    w > 0.0 && w < NARROW_BELOW
}

fn has_rail(s: &State) -> bool {
    s.autowiki_ui.detail_w >= RAIL_FROM
}

/// Whether a diff is on screen (History), so the toolbar offers Split | Unified.
pub fn shows_diff(s: &State) -> bool {
    s.autowiki_ui.editor.is_none() && s.autowiki_ui.mode == Mode::History && current(s).is_some()
}

/// Why the editor's title can't be saved (`None`: it can).
pub fn title_error(wiki: &Wiki, e: &Editor) -> Option<String> {
    title_shape(e).or_else(|| {
        let t = e.title.text.trim();
        let taken = wiki.find(t).filter(|p| !t.is_empty() && Some(p.id) != e.page)?;
        Some(title_taken(taken.title()))
    })
}

/// Why the editor's title is no title, whatever the other pages are called.
fn title_shape(e: &Editor) -> Option<String> {
    let t = e.title.text.trim();
    if t.is_empty() {
        return e.page.map(|_| "A page needs a title".to_owned());
    }
    breaks_links(t).then(|| "Titles can't contain [[, ]] or |".to_owned())
}

// ---------------------------------------------------------------------------
// Actions

/// Show a page (reading it).
pub fn open_page(s: &mut State, id: PageId) {
    s.autowiki_ui.show(id);
}

impl AutoWikiUi {
    /// Show page `id`, reading it.
    fn show(&mut self, id: PageId) {
        self.current = Some(id);
        self.mode = Mode::Read;
        self.revision = None;
    }
}

/// A link was pressed (its [`markup::Target::id`]): open the page, offer to create a
/// missing one, or "open" a URL.
pub fn open_link(s: &mut State, id: &str, tx: &mut Tx) {
    match markup::Target::from_id(id) {
        Some(markup::Target::Page(name)) => match find(s, &name).map(|p| p.id) {
            Some(pid) => open_page(s, pid),
            None => s.autowiki_ui.confirm = Some(Confirm::Create(name)),
        },
        Some(markup::Target::Url(url)) => s.toast(format!("Would open {url}"), false, tx),
        None => {}
    }
}

/// Edit the page on show (E), caret in the text. It opens as it is on disk now, or with the
/// edit a window left behind.
pub fn start_edit(s: &mut State, tx: &mut Tx) {
    if s.autowiki_ui.editor.is_some() {
        return;
    }
    let Some(id) = current(s).map(|p| p.id) else { return };
    s.autowiki.work.next = Some(Next::Edit(id));
    open_next(s, tx);
}

/// Open the editor on a new page, titled when a link named it (caret in the text),
/// else caret in the title. A new page a window left unfinished opens again.
///
/// An edit that is open stays on disk as a draft, and comes back when its page is edited. When
/// it can't be kept there, it stays open instead, and a wiki in memory asks before it goes.
pub fn start_new(s: &mut State, title: Option<&str>, tx: &mut Tx) {
    s.autowiki_ui.confirm = None;
    if let Some(e) = s.autowiki_ui.editor.as_mut() {
        drafts::write(&mut s.autowiki, e);
    }
    s.autowiki.work.next = Some(Next::New(title.map(str::to_owned)));
    open_next(s, tx);
}

/// Opens the editor that was asked for, once nothing is on its way to disk: until then the page or the draft it
/// opens with may still change. True when it was dealt with.
fn open_next(s: &mut State, tx: &mut Tx) -> bool {
    if s.autowiki.busy() {
        return false;
    }
    match s.autowiki.work.next.take() {
        // The person went elsewhere meanwhile.
        _ if s.route != Route::AutoWiki => false,
        None => false,
        Some(Next::Edit(id)) => {
            if s.autowiki_ui.editor.is_none() && current(s).is_some_and(|p| p.id == id) {
                open_edit(s, id, tx);
            }
            true
        }
        Some(Next::New(title)) => {
            open_new(s, title, tx);
            true
        }
    }
}

fn open_edit(s: &mut State, id: PageId, tx: &mut Tx) {
    s.autowiki.reload();
    let Some(page) = s.autowiki.page(id) else {
        s.toast(gone(&s.autowiki, id), true, tx);
        return;
    };
    let fresh = Editor::edit(page);
    s.autowiki_ui.editor = Some(drafts::left_behind(s, |d| d.page == Some(id)).unwrap_or(fresh));
    tx.focus(BODY_KEY, false);
}

fn open_new(s: &mut State, title: Option<String>, tx: &mut Tx) {
    if let Some(e) = s.autowiki_ui.editor.as_mut() {
        if e.has_input() {
            if let Some(why) = e.autosave.error() {
                let why = format!("Slice can't keep a draft of this edit: {why}. Save or cancel it before you start a new page.");
                s.toast(why, true, tx);
                return;
            }
            if s.autowiki.store().is_none() {
                s.autowiki_ui.confirm = Some(Confirm::Discard);
                return;
            }
        }
        if drafts::write(&mut s.autowiki, e) {
            // Typed, or taken back, while the draft was on its way.
            s.autowiki.work.next = Some(Next::New(title));
            return;
        }
    }
    s.autowiki.reload();
    let title = title.as_deref();
    let same = |d: &Draft| d.page.is_none() && title.is_none_or(|t| link_name(t) == link_name(&d.title));
    s.autowiki_ui.editor = Some(drafts::left_behind(s, same).unwrap_or_else(|| Editor::new_page(title)));
    tx.focus(if title.is_some() { BODY_KEY } else { TITLE_KEY }, false);
}

/// Keys of the editor's title and text fields.
const TITLE_KEY: &str = "autowiki/editor/title";
const BODY_KEY: &str = "autowiki/editor/body";

/// Cancel / Esc in the editor: close it, asking first when there are unsaved changes. Not while it is being saved.
pub fn cancel_edit(s: &mut State, _tx: &mut Tx) {
    match &s.autowiki_ui.editor {
        Some(_) if s.autowiki.work.saving() => {}
        Some(e) if e.has_input() => s.autowiki_ui.confirm = Some(Confirm::Discard),
        Some(_) => close_editor(s),
        None => {}
    }
}

/// Close the editor without saving, unless it is being saved.
fn discard(s: &mut State) {
    if !s.autowiki.work.saving() {
        close_editor(s);
    }
    s.autowiki_ui.confirm = None;
}

/// Close the editor for good: its draft goes too.
fn close_editor(s: &mut State) {
    if let Some(e) = s.autowiki_ui.editor.take() {
        s.autowiki.drop_draft(e.autosave.slot());
    }
}

/// Who signs a change made in this window now.
fn signed(s: &State) -> Signed {
    // A checkout without a Git name shows a request for one in its place. That isn't an author to keep.
    let unnamed = s.is_local() && s.settings.git_name.is_empty();
    let (name, initials) = if unnamed { ("Unknown", "?") } else { (s.account.login.as_str(), s.account.initials.as_str()) };
    Signed { name: name.to_owned(), initials: initials.to_owned(), at: now() }
}

fn title_taken(title: &str) -> String {
    format!("A page named “{title}” already exists")
}

/// Why the page with this id isn't among the pages just read.
fn gone(wiki: &Wiki, id: PageId) -> &'static str {
    let trouble = wiki.trouble();
    if trouble.newer.contains(&id) {
        "This page was saved by a newer Slice. Update Slice to edit it."
    } else if trouble.damaged(id) {
        "This page's file was damaged, so Slice set it aside."
    } else {
        "This page was deleted."
    }
}

/// What a refused change says. The pages have been read again by now.
fn refused(wiki: &Wiki, page: Option<PageId>, refusal: &Refusal) -> String {
    match (refusal, page) {
        (Refusal::Changed, _) => "This page was changed in another Slice window.".to_owned(),
        (Refusal::Deleted | Refusal::Newer, Some(id)) => gone(wiki, id).to_owned(),
        (Refusal::Deleted | Refusal::Newer, None) => "This page can't be saved.".to_owned(),
        (Refusal::TitleTaken(title), _) => title_taken(title),
        (Refusal::Failed(why), _) => format!("Slice couldn't save this: {why}."),
    }
}

/// Why the editor's page has moved on without it (`None`: it hasn't, or Slice can't look now, which Save will say).
/// Saving would lose the newer text, so it can't.
pub fn overtaken(wiki: &Wiki, e: &Editor) -> Option<String> {
    let id = e.page?;
    let what = match wiki.page(id) {
        Some(p) if p.current().id == e.base => return None,
        Some(_) => "This page has changed since you started this edit.",
        None if wiki.trouble().hides(id) => return None,
        None => gone(wiki, id),
    };
    let next = if wiki.page(id).is_some() { "cancel to see the newer page and add it there" } else { "put it in a new page" };
    Some(format!("{what} Your text is still here: copy it, then {next}."))
}

/// What the editor has to say about saving: it can't, it just failed, or the draft isn't safe.
pub fn problem(wiki: &Wiki, e: &Editor) -> Option<String> {
    overtaken(wiki, e).or_else(|| e.failed.clone()).or_else(|| {
        let why = e.autosave.error()?;
        Some(format!("Slice can't keep a draft of this: {why}. Save the page before you close Slice."))
    })
}

/// Show the page's History (H).
pub fn show_history(s: &mut State) {
    if current(s).is_some() {
        s.autowiki_ui.mode = Mode::History;
        s.autowiki_ui.revision = None;
    }
}

/// From History back to the page (Esc).
pub fn back_to_page(s: &mut State) {
    s.autowiki_ui.mode = Mode::Read;
    s.autowiki_ui.revision = None;
}

/// `/`: focus the page filter.
fn focus_search(tx: &mut Tx) {
    tx.focus("autowiki/search", true);
}

// ---------------------------------------------------------------------------
// Keys

/// The AutoWiki's keys (`app::on_key` routes here on Route::AutoWiki, after the app's
/// own chords; a focused control gets its keys first). Ctrl+S saves even while typing;
/// E, H and / never fire while a text field has focus or a dialog is open, and E and H only with their page on screen.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    if ev.key == Key::Command('s') && m.cmd && !m.shift && !m.alt {
        if s.autowiki_ui.editor.is_some() {
            save(s, tx);
            return true;
        }
        return false;
    }
    if s.autowiki_ui.confirm.is_some() {
        return false;
    }
    let plain = !(m.cmd || m.ctrl || m.alt);
    if ev.key == Key::Escape && plain && !m.shift {
        if s.autowiki_ui.editor.is_some() {
            cancel_edit(s, tx);
            return true;
        }
        if s.autowiki_ui.mode == Mode::History {
            back_to_page(s);
            return true;
        }
        return false;
    }
    // An editor about to open gets the letters soon: none of them is a shortcut.
    if tx.text_focused() || !plain || s.autowiki_ui.editor.is_some() || s.autowiki.work.next.is_some() {
        return false;
    }
    let Key::Text(t) = &ev.key else { return false };
    match t.to_lowercase().as_str() {
        "e" if on_screen(s).is_some() => start_edit(s, tx),
        "h" if on_screen(s).is_some() => {
            if s.autowiki_ui.mode == Mode::History {
                back_to_page(s);
            } else {
                show_history(s);
            }
        }
        "/" => focus_search(tx),
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------------------
// View

/// `AppSpec::poll`: what the reader waits for, and the last run. True when something on screen changed.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    sources::poll(s, now, tx) | progress::poll(s)
}

/// The detail while the wiki is being made, and before.
fn making(s: &State, k: &Kit) -> El {
    match &s.autowiki.first {
        First::Planning(p) => setup::planning(s, p, k),
        First::NoPlan(why) => setup::no_plan(why, k),
        First::Planned(p) => setup::outline(s, p, k),
        _ => progress::view(s, k).unwrap_or_else(|| setup::start(s, k)),
    }
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    dialogs(s, k, layer);
    let m = colors();
    let detail = if let Some(e) = &s.autowiki_ui.editor {
        editor::view(s, e, k)
    } else {
        match on_screen(s) {
            None => making(s, k),
            Some(p) if s.autowiki_ui.mode == Mode::History => history::view(s, p, k),
            Some(p) => read(s, p, k),
        }
    };
    let detail = col()
        .key("autowiki/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .on_layout(|s: &mut State, rect: [f32; 4]| {
            if (s.autowiki_ui.detail_w - rect[2]).abs() > 0.5 {
                s.autowiki_ui.detail_w = rect[2];
            }
        })
        .child(detail);
    // Nothing to list yet, so the outline gets the room.
    let planning = matches!(s.autowiki.first, First::Planning(_) | First::NoPlan(_) | First::Planned(_));
    let list = !(planning && s.autowiki.pages.is_empty() && s.autowiki_ui.editor.is_none());
    row().key("autowiki").grow(1.0).min_w(0.0).h_full().min_h(0.0).children(list.then(|| list_pane(s, k))).child(detail)
}

// ----- Middle list

fn list_pane(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut input = TextInput::new(&s.autowiki_ui.search)
        .placeholder("Find a page")
        .label("Find a page")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.search)
        .on_key(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape && !s.autowiki_ui.search.text.is_empty() {
                s.autowiki_ui.search.clear();
                return true;
            }
            false
        });
    if !s.autowiki_ui.search.text.is_empty() {
        input = input.clear_button();
    }
    let new = Button::new("New page")
        .icon(&icons::PLUS)
        .control_size(ControlSize::Small)
        .help("Start a new AutoWiki page")
        .on_press(|s: &mut State, tx: &mut Tx| start_new(s, None, tx))
        .build(k)
        .key("autowiki/new");
    let header = ui::list_header("autowiki/list-header").px(8.0).child(input.build(k).key("autowiki/search").grow(1.0).shrink().min_w(0.0)).child(new);
    col()
        .key("autowiki/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(header)
        .children(progress::strip(s, k))
        .children(notes(s).into_iter().enumerate().map(|(i, note)| {
            text(note).key(format!("autowiki/note/{i}")).px(14.0).py(10.0).font(ty::META).color(m.fg_muted).wrap()
        }))
        .child(page_list(s, k))
        .children(progress::list_foot(s, k))
}

/// What the page list says above the pages: that they won't last, and what isn't among them.
fn notes(s: &State) -> Vec<String> {
    let mut out = Vec::new();
    if s.is_local() && s.autowiki.store().is_none() {
        out.push("Session only · Pages are cleared when Slice closes.".to_owned());
    }
    let trouble = s.autowiki.trouble();
    match trouble.newer.len() {
        0 => {}
        1 => out.push("1 page was made by a newer Slice. Update Slice to open it.".to_owned()),
        n => out.push(format!("{n} pages were made by a newer Slice. Update Slice to open them.")),
    }
    if trouble.newer_drafts > 0 {
        out.push("An unfinished edit was made by a newer Slice. Update Slice to open it.".to_owned());
    }
    match trouble.set_aside.as_slice() {
        [] => {}
        [name] => out.push(format!("A damaged wiki file was set aside. Slice kept it as {name}.")),
        [first, ..] => out.push(format!("{} damaged wiki files were set aside. Slice kept them, the first as {first}.", trouble.set_aside.len())),
    }
    if let Some(why) = trouble.unread.first() {
        out.push(format!("Slice can't read all of this wiki: {why}."));
    }
    out
}

fn page_list(s: &State, k: &Kit) -> El {
    if s.autowiki.pages.is_empty() {
        // The detail pane carries the empty state and its call to action.
        return col().key("autowiki/list-empty").grow(1.0);
    }
    let q = s.autowiki_ui.query();
    let vis = visible(s);
    if vis.is_empty() {
        let typed = s.autowiki_ui.search.text.trim().to_owned();
        let create = Button::new(format!("Create “{typed}”"))
            .icon(&icons::PLUS)
            .on_press(move |s: &mut State, tx: &mut Tx| start_new(s, Some(&typed), tx))
            .build(k)
            .key("autowiki/search-create");
        return ui::empty_state(
            "autowiki/no-results",
            ui::EmptyKind::List,
            &icons::SEARCH,
            &format!("No pages match “{}”", s.autowiki_ui.search.text.trim()),
            "Try another word, or start the page.",
            Some(create),
        );
    }
    // Composing a new page: nothing in the list is the page on screen.
    let open = match &s.autowiki_ui.editor {
        Some(ed) if ed.page.is_none() => None,
        Some(_) => current(s).map(|p| p.id),
        None => on_screen(s).map(|p| p.id),
    };
    let mut list = ui::list_body("autowiki/pages", "AutoWiki pages");
    if q.is_empty() {
        let mut last: Option<&str> = None;
        for p in vis {
            if last != Some(p.group.as_str()) {
                list = list.child(
                    row()
                        .key(format!("autowiki/group/{}", p.group))
                        .w_full()
                        .px(8.0)
                        .pt(if last.is_none() { 4.0 } else { 14.0 })
                        .pb(4.0)
                        .child(ui::eyebrow(&p.group)),
                );
                last = Some(p.group.as_str());
            }
            list = list.child(page_row(p, Some(p.id) == open, None, k));
        }
    } else {
        for p in vis {
            let snip = if p.title().to_lowercase().contains(&q) { None } else { snippet(&sources::unnumbered(p), &q) };
            list = list.child(page_row(p, Some(p.id) == open, snip.map(|t| (t, q.clone())), k));
        }
    }
    list
}

/// A page row: icon, title, age; while filtering, the line that matched below.
fn page_row(p: &Page, selected: bool, snippet: Option<(String, String)>, k: &Kit) -> El {
    let m = colors();
    let id = p.id;
    let top = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(rune::icon(&icons::FILE_TEXT, 14.0).color(if selected { m.fg } else { m.fg_muted }))
        .child(text(p.title().to_owned()).font(if selected { ty::LABEL_MEDIUM } else { ty::LABEL }).color(m.fg).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(age(p.current().at, now())).font(ty::META).color(m.fg_faint).nowrap());
    let mut e = col().key(format!("autowiki/page/{id}")).label(p.title().to_owned()).w_full().px(8.0).py(6.0).gap(2.0).child(top);
    if let Some((line, q)) = snippet {
        let mut t = text(line.clone()).font(ty::META).color(m.fg_muted).truncate();
        // Lowercasing can shift byte offsets outside ASCII; only mark a clean hit.
        let lower = line.to_lowercase();
        if let Some(at) = lower.find(&q).filter(|_| lower.len() == line.len()) {
            if line.is_char_boundary(at) && line.is_char_boundary(at + q.len()) {
                t = t.spans(vec![Span::new(at, at + q.len()).color(m.fg).weight(600.0)]);
            }
        }
        e = e.child(row().w_full().pl(22.0).child(t.grow(1.0).shrink().min_w(0.0)));
    }
    ui::pages_list_option(e, k, selected).press_on_return().on_press(move |s: &mut State| open_page(s, id))
}

// ----- Reading a page

fn read(s: &State, p: &Page, k: &Kit) -> El {
    let m = colors();
    let exists = |name: &str| find(s, name).is_some();
    let cites = sources::cites(p);
    let rev = p.current();
    let n = p.revisions.len();
    let id = p.id;

    let meta = row()
        .key("autowiki/meta")
        .w_full()
        .gap(8.0)
        .items_center()
        .flex_wrap()
        .child(sources::author_mark(rev, 20.0))
        .child(text(format!("Last edited by {}", rev.author)).font(ty::LABEL_MEDIUM).color(m.fg))
        .child(ui::meta_dot())
        .child(text(age(rev.at, now())).font(ty::LABEL).color(m.fg_muted))
        .child(ui::meta_dot())
        .child({
            let label = format!("{n} revision{}", if n == 1 { "" } else { "s" });
            let underline = vec![Span::new(0, label.len()).underline(m.fg_faint)];
            let link = row()
                .key("autowiki/revisions-link")
                .role("button")
                .label(format!("{label}: show History"))
                .px(4.0)
                .radius(size::RADIUS_SM)
                .on_press(|s: &mut State| show_history(s))
                .child(text(label).font(ty::LABEL).color(m.fg_muted).spans(underline));
            ui::pressable(link, k)
        });
    let actions = row()
        .key("autowiki/actions")
        .w_full()
        .gap(8.0)
        .items_center()
        .child(Button::new("Edit").icon(&icons::PENCIL).shortcut(keys::AUTOWIKI_EDIT).show_shortcut().on_press(|s: &mut State, tx: &mut Tx| start_edit(s, tx)).build(k).key("autowiki/edit"))
        .child(Button::new("History").icon(&icons::HISTORY).variant(ButtonVariant::Ghost).shortcut(keys::AUTOWIKI_HISTORY).on_press(|s: &mut State| show_history(s)).build(k).key("autowiki/history-button"))
        .child(spacer())
        .child(
            Button::new("Delete…")
                .icon(&icons::TRASH_2)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| s.autowiki_ui.confirm = Some(Confirm::Delete(id)))
                .build(k)
                .key("autowiki/delete"),
        );
    let article = col()
        .key(format!("autowiki/article/{id}"))
        .w_full()
        .max_w(size::READING_W)
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(ui::eyebrow(&p.group))
                .child(text(p.title().to_owned()).font(ty::H1).color(m.fg).wrap().selectable(true).role("heading"))
                .child(meta)
                .children(sources::provenance(s, p)),
        )
        .child(actions)
        .child(Divider::horizontal().build(k))
        .child(if p.body().trim().is_empty() {
            text("This page is empty. Press Edit to write it.").font(ty::BODY).color(m.fg_faint)
        } else {
            markup::render_cited("autowiki/body", p.body(), markup::Links { exists: &exists, cites: &cites, on_link: sources::follow }, k)
        })
        .children(sources::view(s, p, &cites, k));
    let scroll = col()
        .key(format!("autowiki/page/{id}/scroll"))
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(col().w_full().px(size::DETAIL_PX).pt(size::DETAIL_PT).pb(48.0).child(article));
    let mut r = row().key("autowiki/read").w_full().grow(1.0).min_h(0.0).child(scroll);
    let heads = markup::headings(p.body(), |id| p.sources.contains_key(id));
    if has_rail(s) && heads.len() >= 2 {
        r = r.child(contents(&heads, k));
    }
    r
}

/// "On this page": the page's headings; pressing one scrolls to it.
fn contents(heads: &[(u8, String)], k: &Kit) -> El {
    let m = colors();
    let top = heads.iter().map(|(l, _)| *l).min().unwrap_or(1);
    let mut c = col()
        .key("autowiki/contents")
        .role("navigation")
        .label("On this page")
        .w(RAIL_W)
        .h_full()
        .min_h(0.0)
        .pt(size::DETAIL_PT + 4.0)
        .pr(16.0)
        .pl(4.0)
        .gap(2.0)
        .child(row().gap(6.0).items_center().pl(8.0).pb(6.0).child(rune::icon(&icons::LIST, 12.0).color(m.fg_muted)).child(ui::eyebrow("On this page")));
    for (i, (level, t)) in heads.iter().enumerate() {
        let target = format!("autowiki/body/h/{i}");
        let indent = (level.saturating_sub(top)) as f32 * 12.0;
        let e = row()
            .key(format!("autowiki/toc/{i}"))
            .role("link")
            .label(t.clone())
            .w_full()
            .min_h(26.0)
            .pl(8.0 + indent)
            .pr(6.0)
            .items_center()
            .radius(size::RADIUS_SM)
            .child(text(t.clone()).font(if *level <= top { ty::LABEL } else { ty::META.lh(18.0) }).color(m.fg_muted).truncate())
            .on_press(move |_: &mut State, tx: &mut Tx| tx.scroll_into_view(target.clone()));
        c = c.child(ui::pressable(e, k));
    }
    c
}

// ----- Dialogs

fn dialogs(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let close = |s: &mut State| s.autowiki_ui.confirm = None;
    match &s.autowiki_ui.confirm {
        None => {}
        Some(Confirm::Discard) => {
            let what = match s.autowiki_ui.editor.as_ref().and_then(|e| e.page).and_then(|id| s.autowiki.page(id)) {
                Some(p) => format!("Your edits to {} haven't been saved.", p.title()),
                None => "This new page hasn't been saved.".to_owned(),
            };
            ui::confirm_dialog("autowiki/discard", "Discard your changes?", "Discard", ui::ConfirmTone::Danger)
                .description(what)
                .on_confirm(discard)
                .build(close, k, layer);
        }
        Some(Confirm::Delete(id)) => {
            let Some(p) = s.autowiki.page(*id) else { return };
            let n = p.revisions.len();
            let linking = s.autowiki.pages.iter().filter(|o| o.id != p.id && markup::page_links(o.body()).iter().any(|l| link_name(l) == link_name(p.title()))).count();
            let mut d = format!("The page and its {n} revision{} leave the AutoWiki.", if n == 1 { "" } else { "s" });
            if linking > 0 {
                d.push_str(&format!(" Links to it on {linking} other page{} will show as missing.", if linking == 1 { "" } else { "s" }));
            }
            ui::confirm_dialog("autowiki/delete-dialog", format!("Delete “{}”?", p.title()), "Delete page", ui::ConfirmTone::Danger)
                .description(d)
                .on_confirm(delete)
                .build(close, k, layer);
        }
        Some(Confirm::Create(name)) => {
            let title = name.clone();
            ui::confirm_dialog("autowiki/create-dialog", format!("Create “{name}”?"), "Create page", ui::ConfirmTone::Primary)
                .description(format!("No page is called “{name}” yet. Start it now and every link to it works once you save."))
                .on_confirm(move |s: &mut State, tx: &mut Tx| start_new(s, Some(&title), tx))
                .build(close, k, layer);
        }
    }
}

// ---------------------------------------------------------------------------
// Headless scenes (registered in `app::SCENES`)

fn scene_page(s: &mut State, title: &str) -> PageId {
    s.route = Route::AutoWiki;
    let id = find(s, title).map(|p| p.id).expect("mock page");
    open_page(s, id);
    id
}

/// Getting started, in the editor, with a line added.
pub fn scene_edit(s: &mut State) {
    scene_page(s, "Getting started");
    if let Some(e) = current(s).map(Editor::edit) {
        s.autowiki_ui.editor = Some(e);
    }
    if let Some(e) = s.autowiki_ui.editor.as_mut() {
        let text = e.body.text.replace("## Run the service", "Ask in #payments-dev if Docker gives you trouble.\n\n## Run the service");
        e.body = TextEdit::new(text);
        e.body.focused = true;
        e.summary = TextEdit::new("Point Docker questions at #payments-dev");
    }
}

/// The same edit, after another window saved the page.
pub fn scene_overtaken(s: &mut State) {
    scene_edit(s);
    let id = s.autowiki_ui.current;
    if let Some(p) = s.autowiki.pages.iter_mut().find(|p| Some(p.id) == id) {
        let r = p.current().clone();
        p.edit(Text { title: r.title, body: r.body + "\nReviewed for 2.4.\n", summary: "Review for 2.4".into() }, Signed { name: r.author, initials: r.author_initials, at: r.at });
    }
}

/// The same edit, on the Preview tab.
pub fn scene_preview(s: &mut State) {
    scene_edit(s);
    if let Some(e) = s.autowiki_ui.editor.as_mut() {
        e.tab = Tab::Preview;
        e.body.focused = false;
    }
}

/// The refunds runbook's History, an older revision picked.
pub fn scene_history(s: &mut State) {
    let id = scene_page(s, "Runbook: Refund failures");
    s.autowiki_ui.mode = Mode::History;
    s.autowiki_ui.revision = s.autowiki.page(id).map(|p| p.revisions[1].id);
}

/// New page, from the "New page" button.
pub fn scene_new(s: &mut State) {
    scene_page(s, "Home");
    s.autowiki_ui.editor = Some(Editor::new_page(None));
}

/// No pages at all.
pub fn scene_empty(s: &mut State) {
    s.route = Route::AutoWiki;
    s.autowiki.pages.clear();
}

/// A filter that matches nothing.
pub fn scene_search_empty(s: &mut State) {
    scene_page(s, "Home");
    s.autowiki_ui.search = TextEdit::new("kubernetes");
}

/// Getting started's link to the Local ledger sandbox (not written yet) pressed.
pub fn scene_missing_link(s: &mut State) {
    scene_page(s, "Getting started");
    s.autowiki_ui.confirm = Some(Confirm::Create("Local ledger sandbox".into()));
}

#[cfg(test)]
mod tests;
