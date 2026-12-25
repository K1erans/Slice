//! The page editor (Edit and New page): a title field, Write | Preview tabs over the
//! Markdown body, and a bottom bar with the edit summary, Cancel and Save page.
//!
//! Save adds a revision (or the page); Cancel, or Esc, with unsaved changes asks
//! before throwing them away. Ctrl+S saves from any field. While a save is on its way the
//! fields still take typing; Save and Cancel wait for it.

use rune::{El, Key, KeyEvent, ScrollSpec, Span, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Field, Kit, SegmentedControl, TextArea, TextAreaMetrics, TextInput};
use slice_core::wiki::{Page, PageId, Proposal};

use super::drafts::Autosave;
use super::{cancel_edit, markup, overtaken, problem, save, title_error};
use crate::app::keys;
use crate::autowiki::Draft;
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

/// Write (the Markdown) or Preview (as the page will read).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Write,
    Preview,
}

/// An open editor: a page's draft, or a new page's.
#[derive(Debug)]
pub struct Editor {
    /// The page being edited; `None` for a new page.
    pub page: Option<PageId>,
    /// The page's revision it was opened on (0 for a new page). Save only replaces this one.
    pub base: u32,
    /// It opened with this proposal's changes made. Save settles it.
    pub proposal: Option<Proposal>,
    pub title: TextEdit,
    pub body: TextEdit,
    pub summary: TextEdit,
    pub tab: Tab,
    /// The title and body it opened with, to tell unsaved changes.
    base_title: String,
    base_body: String,
    /// Why the last Save failed.
    pub failed: Option<String>,
    /// The copy of the draft on disk.
    pub autosave: Autosave,
}

impl Editor {
    /// Editing `page`, caret in the body.
    pub fn edit(page: &Page) -> Editor {
        let mut body = TextEdit::new(page.body());
        body.focused = true;
        Editor {
            page: Some(page.id),
            base: page.current().id,
            proposal: None,
            title: TextEdit::new(page.title()),
            body,
            summary: TextEdit::default(),
            tab: Tab::Write,
            base_title: page.title().to_owned(),
            base_body: page.body().to_owned(),
            failed: None,
            autosave: Autosave::default(),
        }
    }

    /// Editing `page` with its pending changes made, caret where the first one is. `None` when there are none, or they don't fit its text any more.
    pub fn proposed(page: &Page) -> Option<Editor> {
        let text = page.proposed_body()?;
        let mut body = TextEdit::new(text.as_str());
        body.focused = true;
        let same = page.body().chars().zip(text.chars()).take_while(|(a, b)| a == b);
        let at = same.map(|(c, _)| c.len_utf8()).sum();
        (body.anchor, body.focus) = (at, at);
        Some(Editor { proposal: page.proposal.clone(), body, base_body: text, ..Editor::edit(page) })
    }

    /// A new page, titled `title` when a link named it (caret in the body), else empty
    /// (caret in the title).
    pub fn new_page(title: Option<&str>) -> Editor {
        let mut t = TextEdit::new(title.unwrap_or(""));
        let mut body = TextEdit::default();
        if title.is_some() {
            body.focused = true;
        } else {
            t.focused = true;
        }
        Editor {
            page: None,
            base: 0,
            proposal: None,
            title: t,
            body,
            summary: TextEdit::default(),
            tab: Tab::Write,
            base_title: title.unwrap_or("").to_owned(),
            base_body: String::new(),
            failed: None,
            autosave: Autosave::default(),
        }
    }

    /// `draft` again, as a window left it. `page` is its page as it is now (`None`: a new page, or a page that is
    /// gone).
    pub fn resume(draft: &Draft, page: Option<&Page>) -> Editor {
        let base = page.and_then(|p| p.revision(draft.base));
        Editor {
            page: draft.page,
            base: draft.base,
            proposal: draft.proposal.as_deref().cloned(),
            title: TextEdit::new(draft.title.as_str()),
            body: TextEdit::new(draft.body.as_str()),
            summary: TextEdit::new(draft.summary.as_str()),
            tab: Tab::Write,
            base_title: base.map_or_else(String::new, |r| r.title.clone()),
            base_body: base.map_or_else(String::new, |r| r.body.clone()),
            failed: None,
            autosave: Autosave::default(),
        }
    }

    /// The page was saved with what was in the editor then (`sent`), and more was typed since: that is now an edit
    /// of the revision just saved, with a draft of its own.
    pub fn go_on(&mut self, page: &Page, sent: &[String; 3]) {
        self.page = Some(page.id);
        self.base = page.current().id;
        self.proposal = None;
        self.base_title = page.title().to_owned();
        self.base_body = page.body().to_owned();
        // The summary was about what is saved.
        if self.summary.text == sent[2] {
            self.summary.clear();
        }
        self.failed = None;
        self.autosave = Autosave::default();
    }

    /// The title, text and summary as they stand.
    pub fn typed(&self) -> [String; 3] {
        [&self.title, &self.body, &self.summary].map(|field| field.text.clone())
    }

    /// The title and text Save stores.
    pub fn result(&self) -> (String, String) {
        let mut body = self.body.text.clone();
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        (self.title.text.trim().to_owned(), body)
    }

    /// Anything typed since it opened. A new page counts as changed once it has text.
    pub fn dirty(&self) -> bool {
        let fresh = self.page.is_none() && !(self.title.text.trim().is_empty() && self.body.text.trim().is_empty());
        fresh || self.title.text != self.base_title || self.body.text != self.base_body
    }

    /// Anything worth keeping as a draft: [`Editor::dirty`], or a summary typed ahead of the change.
    pub fn has_input(&self) -> bool {
        self.dirty() || !self.summary.text.trim().is_empty()
    }

    /// What Save would change. A new page needs a title; an edit needs a difference.
    pub fn changed(&self) -> bool {
        match self.page {
            None => !self.title.text.trim().is_empty(),
            Some(_) => self.proposal.is_some() || self.title.text.trim() != self.base_title || self.body.text != self.base_body,
        }
    }
}

/// Ctrl+S saves and Esc cancels from inside any of the editor's fields.
fn field_keys(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    match ev.key {
        Key::Command('s') if m.cmd && !m.shift && !m.alt => {
            save(s, tx);
            true
        }
        Key::Escape if !(m.cmd || m.ctrl || m.alt || m.shift) => {
            cancel_edit(s, tx);
            true
        }
        _ => false,
    }
}

fn ed(s: &mut State) -> Option<&mut Editor> {
    s.autowiki_ui.editor.as_mut()
}

/// The editor in the detail pane.
pub fn view(s: &State, e: &Editor, k: &Kit) -> El {
    let m = colors();
    let narrow = super::is_narrow(s);
    let heading = match e.page.and_then(|id| s.autowiki.page(id)) {
        Some(p) => format!("Editing {}", p.title()),
        None if e.page.is_some() => format!("Editing {}", e.title.text.trim()),
        None => "New page".to_owned(),
    };
    let tabs = SegmentedControl::new(&["Write", "Preview"], Some(if e.tab == Tab::Write { 0 } else { 1 }))
        .label("Editor view")
        .fit()
        .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| {
            if let Some(e) = ed(s) {
                e.tab = if i == 0 { Tab::Write } else { Tab::Preview };
            }
        })
        .build(&segmented_kit(k))
        .key("autowiki/editor/tabs");
    let head = row()
        .key("autowiki/editor/head")
        .w_full()
        .gap(12.0)
        .items_center()
        .flex_wrap()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(ui::eyebrow(match (&e.proposal, e.page) {
                    (Some(_), _) => "Edit AutoWiki's proposal",
                    (None, Some(_)) => "Edit page",
                    (None, None) => "AutoWiki",
                }))
                .child(text(heading).font(ty::TITLE).color(m.fg).wrap()),
        )
        .child(tabs);

    let err = title_error(&s.autowiki, e);
    let title = Field::new()
        .label("Title")
        .control(
            TextInput::new(&e.title)
                .label("Page title")
                .placeholder("Page title, like Deploy checklist")
                .width(None)
                .invalid(err.is_some())
                .on_edit_opt(|s: &mut State| ed(s).map(|e| &mut e.title))
                .on_key(field_keys)
                .build(k)
                .key(super::TITLE_KEY),
        )
        .error_opt(err)
        .build(k);

    let body = match e.tab {
        Tab::Write => write(e, k),
        Tab::Preview => preview(s, e, k),
    };

    let scroll = col()
        .key("autowiki/editor/scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .max_w(size::READING_W + 2.0 * size::DETAIL_PX)
                .px(size::DETAIL_PX)
                .pt(size::DETAIL_PT)
                .pb(24.0)
                .gap(16.0)
                .child(head)
                .child(title)
                .child(body),
        );
    col().key("autowiki/editor").w_full().grow(1.0).min_h(0.0).child(scroll).children(problem(&s.autowiki, e).map(problem_bar)).child(bottom_bar(s, e, narrow, k))
}

/// Why the text isn't saved, over the bar with Save.
fn problem_bar(why: String) -> El {
    let m = colors();
    row()
        .key("autowiki/editor/problem")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .items_center()
        .fill(m.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(ui::icon(&icons::CIRCLE_ALERT, m.danger))
        .child(text(why).font(ty::LABEL).color(m.fg).wrap().grow(1.0).shrink().min_w(0.0))
}

/// A kit whose segmented "selected" pill is `raised`, so it reads against the page.
fn segmented_kit(k: &Kit) -> Kit {
    let mut tk = k.clone();
    tk.c.bg_base = colors().raised;
    tk
}

/// The Markdown, in mono, coloured by the shared highlighter as you type.
fn write(e: &Editor, k: &Kit) -> El {
    let m = colors();
    let mut mk = k.clone();
    mk.metrics.text_area = Some(TextAreaMetrics { style: ty::MONO.lh(20.0), padding: 14.0 });
    let area = TextArea::new(&e.body)
        .label("Page text (Markdown)")
        .placeholder("Write in Markdown. Link pages with [[Page name]].")
        .width(None)
        .rows(16)
        .auto_grow(16, 400)
        .reveal_caret_on_focus(e.proposal.is_some())
        .return_inserts_newline(true)
        .spans(markdown_spans(&e.body.text))
        .on_edit_opt(|s: &mut State| ed(s).map(|e| &mut e.body))
        .on_key(field_keys)
        .build(&mk)
        .key(super::BODY_KEY);
    let hint = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(rune::icon(&icons::CIRCLE_HELP, 12.0).color(m.fg_faint))
        .child(
            text("**bold**  *italic*  `code`  ## Heading  - list  ```ts fences  [[Page name]] links")
                .font(ty::META_MONO)
                .color(m.fg_faint)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    col().key("autowiki/editor/write").w_full().gap(8.0).child(area).child(hint)
}

/// Syntax colours for the Markdown source (headings, code, emphasis, links).
fn markdown_spans(src: &str) -> Vec<Span> {
    let numbered: Vec<(u32, &str)> = src.split('\n').enumerate().map(|(i, l)| (i as u32, l)).collect();
    let colors = crate::views::diff::syntax::highlight("markdown", &numbered);
    let mut out = Vec::new();
    let mut at = 0usize;
    for (n, l) in &numbered {
        if let Some(cs) = colors.get(n) {
            for (r, c) in cs {
                out.push(Span::new(at + r.start, at + r.end).color(*c));
            }
        }
        at += l.len() + 1;
    }
    out
}

/// The page as it will read, in a card.
fn preview(s: &State, e: &Editor, k: &Kit) -> El {
    let m = colors();
    let card = col()
        .key("autowiki/editor/preview")
        .w_full()
        .min_h(200.0)
        .padding(20.0)
        .gap(14.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.pane);
    let title = e.title.text.trim();
    let card = card.child(text(if title.is_empty() { "Untitled".to_owned() } else { title.to_owned() }).font(ty::H1).color(if title.is_empty() { m.fg_faint } else { m.fg }).wrap());
    if e.body.text.trim().is_empty() {
        return card.child(text("Nothing to preview yet.").font(ty::BODY).color(m.fg_faint));
    }
    let exists = |name: &str| super::find(s, name).is_some();
    let page = e.page.and_then(|id| s.autowiki.page(id));
    let sources = |id: &str| {
        let pending = e.proposal.as_ref().and(page).and_then(Page::pending);
        pending.and_then(|edits| edits.sources.get(id)).or_else(|| page?.sources.get(id))
    };
    let cites = super::sources::cites_in(&e.body.text, sources);
    let links = markup::Links { exists: &exists, cites: &cites, on_link: super::sources::follow };
    card.child(markup::render_cited("autowiki/preview", &e.body.text, links, k))
}

/// Edit summary, Cancel and the screen's one primary, Save page.
fn bottom_bar(s: &State, e: &Editor, narrow: bool, k: &Kit) -> El {
    let m = colors();
    let work = &s.autowiki.work;
    let can_save = !work.saving() && e.changed() && title_error(&s.autowiki, e).is_none() && overtaken(&s.autowiki, e).is_none();
    let label = match e.page {
        _ if work.saving() && work.slow() => "Saving…",
        Some(_) => "Save page",
        None => "Create page",
    };
    let mut save_b = Button::new(label)
        .shortcut(keys::AUTOWIKI_SAVE)
        .disabled(!can_save)
        .on_press(save);
    if !narrow {
        save_b = save_b.show_shortcut();
    }
    let summary = TextInput::new(&e.summary)
        .label("Edit summary")
        .placeholder(if narrow { "Edit summary" } else { "Describe this change (optional)" })
        .leading_icon(&icons::MESSAGE_SQUARE)
        .width(None)
        .on_edit_opt(|s: &mut State| ed(s).map(|e| &mut e.summary))
        .on_submit(save)
        .on_key(field_keys)
        .build(k)
        .key("autowiki/editor/summary");
    row()
        .key("autowiki/editor/bar")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .items_center()
        .fill(m.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(summary.grow(1.0).shrink().min_w(0.0))
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).shortcut(keys::AUTOWIKI_CANCEL).disabled(work.saving()).on_press(cancel_edit).build(k).key("autowiki/editor/cancel"))
        .child(ui::primary_when_actionable(save_b, can_save, k).key("autowiki/editor/save"))
}
