//! From an empty wiki to the pages it will have: what **Generate wiki** does, the outline job at work, and the
//! outline a person changes and confirms.
//!
//! The state is [`First`]; every button calls [`crate::autowiki::first`]. A row being changed keeps its text in
//! [`RowEdit`] until **Done** (or **Generate wiki**) puts it in the outline.

use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Field, IconButton, IconButtonVariant, Kit,
    Spinner, TextArea, TextInput,
};
use slice_core::harness::Harness;
use slice_core::wiki::plan::Runner;

use super::custom::{self, CustomTab};
use super::{Mode, report, start_new, updates};
use crate::autowiki::first::{self, First, Planning, Proposed, Row};
use crate::icons;
use crate::state::{Route, State};
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::review::job::{Blocked, HERE};
use crate::views::review::shell_pages::{self, Aim};

/// The widest the outline gets.
const OUTLINE_W: f32 = 880.0;
/// From this much room the groups stand in a column of their own, and a row's questions beside its title.
const COLUMNS_FROM: f32 = 700.0;
const GROUP_W: f32 = 112.0;
/// A row's title beside its questions, which get the rest: a name of 34 characters fits.
const TITLE_W: f32 = 240.0;
/// How many of the outline job's lines show.
const SHOWN: usize = 6;

const AIM: Aim = Aim {
    key: "autowiki/generate",
    to: "generate a wiki",
    there: "generate the wiki there",
    diff: false,
};

/// An outline row being changed.
pub struct RowEdit {
    /// Its place in [`Proposed::rows`].
    pub row: usize,
    pub title: TextEdit,
    /// One per line.
    pub questions: TextEdit,
    /// **Done** was pressed with no question left.
    pub unasked: bool,
}

/// The tool a wiki here would be written with, and where it runs.
pub fn runner(s: &State) -> Result<(Runner, String), Blocked> {
    match &s.autowiki_ui.sample_runner {
        Some(sample) => Ok(sample.clone()),
        None => first::runner(s),
    }
}

/// "Claude Code (opus)".
pub fn tool(r: &Runner) -> String {
    match &r.model {
        Some(model) => format!("{} ({model})", r.harness.name()),
        None => r.harness.name().to_owned(),
    }
}

/// "this computer", "devbox".
fn place_name(place: &str) -> &str {
    if place == HERE {
        "this computer"
    } else {
        place
    }
}

/// "1 page", "4 pages".
pub fn counted(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// "11 pages · about 22 AI jobs · Claude Code on this computer · 12 to 20 minutes".
fn size_line(p: &Proposed) -> String {
    let pages = p.rows.iter().filter(|r| r.on).count();
    let mut out = format!(
        "{} · about {} AI jobs · {} on {}",
        counted(pages, "page"),
        pages * 2,
        tool(&p.runner),
        place_name(&p.place)
    );
    match p.minutes {
        Some((a, b)) if a == b => {
            out.push_str(&format!(" · about {}", counted(a as usize, "minute")))
        }
        Some((a, b)) => out.push_str(&format!(" · {a} to {b} minutes")),
        None => {}
    }
    out
}

// ---------------------------------------------------------------------------
// Actions

fn plan(s: &mut State, tx: &mut Tx) {
    s.autowiki_ui.mode = Mode::Run;
    first::plan(s, tx);
}

/// Leaves the outline, or stops the job making it.
fn cancel(s: &mut State) {
    s.autowiki_ui.row_edit = None;
    s.autowiki_ui.mode = Mode::Read;
    first::drop_plan(s);
}

fn proposed(s: &mut State) -> Option<&mut Proposed> {
    match &mut s.autowiki.first {
        First::Planned(p) => Some(p),
        _ => None,
    }
}

fn toggle(s: &mut State, i: usize) {
    if let Some(row) = proposed(s).and_then(|p| p.rows.get_mut(i)) {
        row.on = !row.on;
    }
}

/// Opens row `i`'s fields, keeping what another row's hold. That row stays open when it can't be kept.
fn edit(s: &mut State, i: usize, tx: &mut Tx) {
    if !keep_edit(s) {
        return;
    }
    let Some(row) = proposed(s).and_then(|p| p.rows.get(i)) else {
        return;
    };
    s.autowiki_ui.row_edit = Some(RowEdit {
        row: i,
        title: TextEdit::new(row.plan.title.clone()),
        questions: TextEdit::new(row.plan.questions.join("\n")),
        unasked: false,
    });
    tx.focus(TITLE_KEY, true);
}

/// Puts the open row's text in the outline: ends trimmed, blank lines dropped. False when it has no question; its
/// fields stay open then.
fn keep_edit(s: &mut State) -> bool {
    let Some(e) = &mut s.autowiki_ui.row_edit else {
        return true;
    };
    let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let questions: Vec<String> = e
        .questions
        .text
        .lines()
        .map(words)
        .filter(|q| !q.is_empty())
        .collect();
    e.unasked = questions.is_empty();
    if e.unasked {
        return false;
    }
    let (i, title) = (e.row, words(&e.title.text));
    s.autowiki_ui.row_edit = None;
    if let Some(row) = proposed(s).and_then(|p| p.rows.get_mut(i)) {
        (row.plan.title, row.plan.questions) = (title, questions);
    }
    true
}

fn drop_edit(s: &mut State) {
    s.autowiki_ui.row_edit = None;
}

fn generate(s: &mut State, tx: &mut Tx) {
    if keep_edit(s) && ready(s) {
        s.autowiki_ui.mode = Mode::Run;
        first::generate(s, tx);
    }
}

/// The outline can be written as it is.
fn ready(s: &State) -> bool {
    let First::Planned(p) = &s.autowiki.first else {
        return false;
    };
    p.rows.iter().any(|r| r.on) && (0..p.rows.len()).all(|i| first::row_error(s, i).is_none())
}

// ---------------------------------------------------------------------------
// Start

/// A wiki nothing was generated for: what **Generate wiki** does, and starting by hand. The demo's empty wiki only has
/// the latter.
pub fn start(s: &State, k: &Kit) -> El {
    let first_page = |variant: ButtonVariant| {
        Button::new("Create the first page")
            .variant(variant)
            .icon(&icons::PLUS)
            .on_press(|s: &mut State, tx: &mut Tx| start_new(s, Some("Home"), tx))
            .build(k)
            .key("autowiki/empty-create")
    };
    if !s.is_local() {
        return ui::empty_state(
            "autowiki/empty",
            ui::EmptyKind::Detail,
            &icons::BOOK_TEXT,
            "This AutoWiki is empty",
            "Write down what the code doesn't say: how to set up, how it fits together, how you ship. Pages link to each other with [[Page\u{a0}name]].",
            Some(first_page(ButtonVariant::Neutral)),
        );
    }
    let m = colors();
    let empty = s.autowiki.pages.is_empty();
    let (title, hint) = if empty {
        (
            "This AutoWiki is empty",
            "Let your coding tool write the first pages from the repository, or write them yourself.",
        )
    } else {
        (
            "Generate a wiki",
            "AutoWiki adds its pages beside the ones here. It never writes over a page you made.",
        )
    };
    let other = if empty {
        first_page(ButtonVariant::Neutral)
    } else {
        Button::new("Cancel")
            .variant(ButtonVariant::Ghost)
            .on_press(cancel)
            .build(k)
            .key("autowiki/generate/cancel")
    };
    let mut c = col().w_full().max_w(460.0).gap(20.0).child(
        col()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                rune::icon(&icons::BOOK_TEXT, 28.0)
                    .color(m.fg_faint)
                    .mb(4.0),
            )
            .child(text(title).font(ty::H2).color(m.fg))
            .child(
                text(hint)
                    .font(ty::BODY)
                    .color(m.fg_muted)
                    .align(rune::Align::Center)
                    .wrap()
                    .max_w(420.0),
            ),
    );
    let setup_btn = Button::new("AutoWiki setup")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .icon(&icons::SETTINGS)
        .on_press(|s: &mut State| super::custom::open(s, super::custom::CustomTab::Questions))
        .build(k)
        .key("autowiki/empty-setup");
    match runner(s) {
        Ok((r, place)) => {
            let go = Button::new("Generate wiki")
                .icon(&icons::SPARKLES)
                .on_press(plan);
            c = c
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .justify_center()
                        .flex_wrap()
                        .child(ui::primary_when_actionable(go, true, k).key("autowiki/generate"))
                        .child(other),
                )
                .child(row().w_full().justify_center().child(setup_btn))
                .child(steps(&tool(&r), place_name(&place)));
        }
        Err(blocked) => {
            c = c
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .justify_center()
                        .flex_wrap()
                        .child(other)
                        .child(setup_btn),
                )
                .child(shell_pages::blocked(s, &blocked, &AIM, k));
        }
    }
    centred("autowiki/empty", c)
}

/// What happens after **Generate wiki**, in order.
fn steps(tool: &str, place: &str) -> El {
    let m = colors();
    let says = [
        (
            "It reads the default branch",
            format!("{tool} runs on {place}, read-only. Your uncommitted work stays out of it."),
        ),
        (
            "It proposes the pages",
            "You choose which to keep, and can rename them and change their questions.".to_owned(),
        ),
        (
            "It writes them once you confirm",
            "Each page links what it says to the code, documents and commits behind it.".to_owned(),
        ),
    ];
    let mut c = col()
        .key("autowiki/generate/steps")
        .role("list")
        .w_full()
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface);
    for (i, (title, detail)) in says.into_iter().enumerate() {
        let mut line = row()
            .role("listitem")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(12.0)
            .items_start()
            .child(
                row()
                    .size(20.0, 20.0)
                    .radius(10.0)
                    .fill(m.muted)
                    .center()
                    .child(text((i + 1).to_string()).font(ty::COUNT).color(m.fg_muted)),
            )
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(title).font(ty::LABEL_MEDIUM).color(m.fg).wrap())
                    .child(text(detail).font(ty::LABEL).color(m.fg_muted).wrap()),
            );
        if i > 0 {
            line = line.border_sides([1.0, 0.0, 0.0, 0.0], m.border);
        }
        c = c.child(line);
    }
    c
}

/// `content` in the middle of the detail pane, scrolling when it doesn't fit.
fn centred(key: &str, content: El) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .grow(1.0)
                .px(24.0)
                .py(28.0)
                .center()
                .child(content),
        )
}

// ---------------------------------------------------------------------------
// The outline job

/// The heading of a job's screen: what leads it, the title, a sentence.
fn heading(lead: El, title: &str, detail: String) -> El {
    let m = colors();
    col()
        .w_full()
        .gap(8.0)
        .child(
            row().w_full().gap(12.0).items_center().child(lead).child(
                text(title.to_owned())
                    .font(ty::H1)
                    .color(m.fg)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            ),
        )
        .child(
            text(detail)
                .font(ty::BODY)
                .color(m.fg_muted)
                .wrap()
                .selectable(true),
        )
}

pub fn planning(s: &State, p: &Planning, k: &Kit) -> El {
    let m = colors();
    let who = match runner(s) {
        Ok((r, place)) => format!(
            "{} is reading the default branch on {}",
            tool(&r),
            place_name(&place)
        ),
        Err(_) => "Your coding tool is reading the default branch".to_owned(),
    };
    let lines = &p.progress[p.progress.len().saturating_sub(SHOWN)..];
    let font = ty::META_MONO.lh(20.0);
    let mut log = col()
        .key("autowiki/plan/log")
        .role("log")
        .label("Progress")
        .w_full()
        .min_h(SHOWN as f32 * 20.0 + 18.0)
        .px(12.0)
        .py(8.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface);
    if lines.is_empty() {
        log = log.child(text("Starting…").font(font).color(m.fg_muted));
    }
    for (i, line) in lines.iter().enumerate() {
        let color = if i + 1 == lines.len() {
            m.fg
        } else {
            m.fg_muted
        };
        log = log.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    text(if i + 1 == lines.len() { "›" } else { "·" })
                        .font(font)
                        .color(color),
                )
                .child(
                    text(report::doing(line))
                        .font(font)
                        .color(color)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    let content = col()
        .w_full()
        .max_w(520.0)
        .gap(16.0)
        .child(heading(
            Spinner::new().size(16.0).color(m.fg_muted).build(k),
            "Planning the wiki",
            format!(
                "{who}, read-only, to propose the pages. You check them before anything is written."
            ),
        ))
        .child(log)
        .child(
            Button::new("Cancel")
                .on_press(cancel)
                .build(k)
                .key("autowiki/plan/cancel")
                .self_start(),
        );
    centred("autowiki/plan", content)
}

pub fn no_plan(why: &str, k: &Kit) -> El {
    let again = Button::new("Try again")
        .icon(&icons::REFRESH_CW)
        .on_press(plan);
    let content = col()
        .w_full()
        .max_w(520.0)
        .gap(16.0)
        .child(heading(
            row()
                .size(16.0, 16.0)
                .center()
                .child(el().size(8.0, 8.0).radius(4.0).fill(colors().danger)),
            "The outline couldn't be made",
            why.to_owned(),
        ))
        .child(
            row()
                .gap(8.0)
                .child(ui::primary_when_actionable(again, true, k).key("autowiki/plan/again"))
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .on_press(cancel)
                        .build(k)
                        .key("autowiki/plan/cancel"),
                ),
        );
    centred("autowiki/no-plan", content)
}

// ---------------------------------------------------------------------------
// The outline

/// `content` in the outline's column, whatever the pane's width.
fn in_column(content: El) -> El {
    row()
        .w_full()
        .justify_center()
        .px(24.0)
        .child(content.w_full().max_w(OUTLINE_W).min_w(0.0))
}

pub fn outline(s: &State, p: &Proposed, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let wide = s.autowiki_ui.detail_w >= COLUMNS_FROM;
    let read = format!(
        "{}, read from {} at {}",
        p.project_kind,
        p.copy.branch,
        super::sources::short(&p.copy.commit)
    );
    let head = col()
        .gap(4.0)
        .child(
            text(format!("AutoWiki · {}", s.repo().name))
                .font(ty::TITLE)
                .color(m.fg)
                .role("heading")
                .truncate(),
        )
        .child(
            text(size_line(p))
                .key("autowiki/setup/size")
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .wrap(),
        )
        .child(text(read).font(ty::LABEL).color(m.fg_muted).wrap());

    let mut list = col()
        .key("autowiki/setup/rows")
        .py(if wide { 12.0 } else { 8.0 });
    let mut from = 0;
    while from < p.rows.len() {
        let group = &p.rows[from].plan.group;
        let len = p.rows[from..]
            .iter()
            .take_while(|r| r.plan.group == *group)
            .count();
        let mut rows = col().grow(1.0).shrink().min_w(0.0).gap(1.0);
        for (i, r) in p.rows.iter().enumerate().skip(from).take(len) {
            rows = rows.child(outline_row(s, i, r, wide, k));
        }
        let label = ui::eyebrow(group);
        let mut block = if wide {
            row()
                .items_start()
                .child(
                    row()
                        .w(GROUP_W)
                        .h(36.0)
                        .items_center()
                        .child(label.truncate()),
                )
                .child(rows)
        } else {
            col()
                .child(row().h(26.0).px(8.0).items_center().child(label))
                .child(rows.w_full())
        };
        block = block
            .key(format!("autowiki/setup/group/{from}"))
            .w_full()
            .py(6.0);
        if from > 0 {
            block = block.border_sides([1.0, 0.0, 0.0, 0.0], m.border);
        }
        list = list.child(block);
        from += len;
    }
    let add_q = Button::new("Add a question")
        .icon(&icons::PLUS)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| custom::open(s, CustomTab::Questions))
        .build(k)
        .key("autowiki/setup/add-question");
    let instr_notes = Button::new("Instructions and notes")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| custom::open(s, CustomTab::Instructions))
        .build(k)
        .key("autowiki/setup/instructions-notes");
    list = list.child(
        row()
            .w_full()
            .pt(12.0)
            .gap(8.0)
            .flex_wrap()
            .items_center()
            .child(add_q)
            .child(instr_notes),
    );

    let on = p.rows.iter().any(|r| r.on);
    let ok = ready(s);
    let note = if !on {
        "Switch on at least one page."
    } else if !ok {
        "Fix the pages marked above."
    } else {
        "Nothing is written until you press Generate wiki."
    };
    // An open row may hold what makes the outline right: pressing the button looks at it first.
    let can = ok || (on && s.autowiki_ui.row_edit.is_some());
    let go = Button::new("Generate wiki")
        .disabled(!can)
        .on_press(generate);
    let current = row()
        .key("autowiki/setup/current")
        .gap(10.0)
        .items_center()
        .child(
            text("Keep it current")
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .nowrap(),
        )
        .child(updates::settings::when(s, 164.0, k, layer));
    let note = text(note)
        .key("autowiki/setup/note")
        .font(ty::LABEL)
        .color(m.fg_muted)
        .wrap()
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let buttons = row()
        .gap(8.0)
        .items_center()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .help("Leave the outline. Nothing is written.")
                .on_press(cancel)
                .build(k)
                .key("autowiki/setup/cancel"),
        )
        .child(ui::primary_when_actionable(go, can, k).key("autowiki/setup/generate"));
    let foot = if wide {
        row()
            .gap(20.0)
            .items_center()
            .child(current)
            .child(note)
            .child(buttons)
    } else {
        col()
            .gap(10.0)
            .child(current)
            .child(row().w_full().gap(8.0).items_center().child(note).child(buttons))
    };

    col()
        .key("autowiki/setup")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(
            in_column(head)
                .pt(20.0)
                .pb(16.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], m.border),
        )
        .child(
            col()
                .key("autowiki/setup/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(in_column(list)),
        )
        .child(
            in_column(foot)
                .py(12.0)
                .fill(m.surface)
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border),
        )
}

fn row_key(i: usize) -> String {
    format!("autowiki/setup/row/{i}")
}

/// A page to write or leave out: its switch, its name and what it answers, or why the outline left it out.
fn outline_row(s: &State, i: usize, r: &Row, wide: bool, k: &Kit) -> El {
    let m = colors();
    if let Some(e) = s.autowiki_ui.row_edit.as_ref().filter(|e| e.row == i) {
        return edit_row(s, e, k);
    }
    let key = row_key(i);
    let title = &r.plan.title;
    let name = if title.is_empty() { "Untitled" } else { title };
    let says = match &r.left_out {
        Some(why) if !r.on => format!("Left out: {why}"),
        _ => r.plan.questions.join(" "),
    };
    let check = Checkbox::new(r.on)
        .label(format!("Write {name}"))
        .hide_label()
        .on_toggle(move |s: &mut State| toggle(s, i))
        .build(k)
        .key(format!("{key}/on"));
    let title = text(name.to_owned())
        .font(ty::LABEL_MEDIUM)
        .color(if r.on { m.fg } else { m.fg_muted })
        .truncate()
        .min_w(0.0);
    let says = text(says.clone())
        .key(format!("{key}/says"))
        .font(if wide { ty::LABEL } else { ty::META })
        .color(if r.on { m.fg_muted } else { m.fg_faint })
        .truncate()
        .min_w(0.0)
        .help(says);
    let words = if wide {
        row()
            .gap(16.0)
            .items_center()
            .child(title.w(TITLE_W))
            .child(says.grow(1.0).shrink())
    } else {
        col().gap(1.0).child(title.w_full()).child(says.w_full())
    };
    let pencil = IconButton::new(&icons::PENCIL)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(format!("Change {name}"))
        .on_press(move |s: &mut State, tx: &mut Tx| edit(s, i, tx))
        .build(k)
        .key(format!("{key}/edit"))
        .opacity(0.6);
    let line = row()
        .key(key.clone())
        .w_full()
        .min_h(36.0)
        .pl(8.0)
        .pr(4.0)
        .py(if wide { 4.0 } else { 6.0 })
        .gap(4.0)
        .items_center()
        .radius(size::RADIUS_MD)
        .hover_fill(m.hover)
        .on_press(move |s: &mut State| toggle(s, i))
        .child(check)
        .child(words.grow(1.0).shrink().min_w(0.0))
        .child(pencil);
    match first::row_error(s, i) {
        Some(why) => col()
            .w_full()
            .child(line)
            .child(problem(&key, why).pl(34.0).pb(8.0)),
        None => line,
    }
}

/// Why a row can't be written as it is.
fn problem(key: &str, why: String) -> El {
    let m = colors();
    row()
        .key(format!("{key}/problem"))
        .w_full()
        .gap(6.0)
        .items_center()
        .child(rune::icon(&icons::CIRCLE_ALERT, 12.0).color(m.danger))
        .child(
            text(why)
                .font(ty::META)
                .color(m.danger)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

const TITLE_KEY: &str = "autowiki/setup/edit/title";

/// Esc leaves the row as it was, without leaving the outline.
fn edit_keys(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let esc = ev.key == Key::Escape;
    if esc {
        drop_edit(s);
    }
    esc
}

/// The row's name and questions as fields, in its place.
fn edit_row(s: &State, e: &RowEdit, k: &Kit) -> El {
    let m = colors();
    let name = TextInput::new(&e.title)
        .label("Page name")
        .width(None)
        .on_edit_opt(|s: &mut State| s.autowiki_ui.row_edit.as_mut().map(|e| &mut e.title))
        .on_submit(|s: &mut State, _: &mut Tx| {
            keep_edit(s);
        })
        .on_key(edit_keys)
        .build(k)
        .key(TITLE_KEY);
    let questions = TextArea::new(&e.questions)
        .label("Questions it answers")
        .placeholder("What should this page answer?")
        .width(None)
        .rows(2)
        .auto_grow(2, 8)
        .return_inserts_newline(true)
        .invalid(e.unasked)
        .on_edit_opt(|s: &mut State| s.autowiki_ui.row_edit.as_mut().map(|e| &mut e.questions))
        .on_key(edit_keys)
        .build(k)
        .key("autowiki/setup/edit/questions");
    let asked = Field::new()
        .label("Questions it answers, one per line")
        .control(questions)
        .error_opt(
            e.unasked
                .then(|| "A page needs at least one question.".to_owned()),
        );
    let mut c = col()
        .key("autowiki/setup/edit")
        .w_full()
        .my(4.0)
        .px(12.0)
        .py(12.0)
        .gap(12.0)
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border_strong)
        .child(Field::new().label("Page name").control(name).build(k))
        .child(asked.build(k));
    if let Some(why) = first::row_error(s, e.row) {
        c = c.child(problem("autowiki/setup/edit", why));
    }
    c.child(
        row()
            .w_full()
            .gap(8.0)
            .child(spacer())
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(drop_edit)
                    .build(k)
                    .key("autowiki/setup/edit/cancel"),
            )
            .child(
                Button::new("Done")
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        keep_edit(s);
                    })
                    .build(k)
                    .key("autowiki/setup/edit/done"),
            ),
    )
}

// ---------------------------------------------------------------------------
// Headless scenes

/// What a coding tool at its limit is reported as (`slice_core::job`).
pub const OVER_LIMIT: &str = "Claude Code is busy or over its usage limit. Try again later.";

/// A real repository's AutoWiki, still empty, with a coding tool signed in.
pub fn scene_start(s: &mut State) {
    s.route = Route::AutoWiki;
    s.local.target = Some(crate::local::Target {
        root: "/home/kk/Code/payments-api".into(),
        branch: "kk/refund-retries".into(),
        head: "0123456789abcdef".into(),
        remote: Some("origin".into()),
        upstream: Some("origin/kk/refund-retries".into()),
        stamp: String::new(),
        local_stamp: String::new(),
        detached: false,
    });
    s.autowiki.pages.clear();
    s.autowiki_ui.sample_runner = Some((
        Runner {
            harness: Harness::Claude,
            model: None,
            effort: None,
        },
        HERE.into(),
    ));
}

/// The same, before any coding tool is connected.
pub fn scene_no_tool(s: &mut State) {
    scene_start(s);
    s.autowiki_ui.sample_runner = None;
}

/// A wiki made by hand: the quiet way in below its pages.
pub fn scene_by_hand(s: &mut State) {
    scene_start(s);
    s.autowiki.pages = crate::mock_autowiki::pages(crate::autowiki::now());
}

pub fn scene_planning(s: &mut State) {
    scene_start(s);
    s.autowiki.first = First::Planning(Planning {
        progress: [
            "Bash: git log --oneline -30",
            "Read: README.md",
            "Read: package.json",
            "Glob: src/refunds/**",
            "Read: src/refunds/worker.ts",
            "Read: docs/architecture.md",
            "Read: src/ledger/client.ts",
        ]
        .map(str::to_owned)
        .into(),
    });
}

pub fn scene_no_plan(s: &mut State) {
    scene_start(s);
    s.autowiki.first = First::NoPlan(OVER_LIMIT.into());
}

pub fn scene_setup(s: &mut State) {
    scene_start(s);
    s.autowiki.first = First::Planned(Box::new(crate::mock_autowiki::proposed()));
}

/// The outline beside pages that are there already, one row being changed.
pub fn scene_setup_edit(s: &mut State) {
    scene_by_hand(s);
    s.autowiki_ui.mode = Mode::Run;
    let mut p = crate::mock_autowiki::proposed();
    // The wiki has pages with these names.
    p.rows.retain(|r| {
        ![
            "Getting started",
            "Architecture",
            "Idempotency keys",
            "Contributing",
        ]
        .contains(&r.plan.title.as_str())
    });
    p.rows[3].on = false;
    let refunds = &p.rows[2].plan;
    s.autowiki_ui.row_edit = Some(RowEdit {
        row: 2,
        title: TextEdit::new(refunds.title.clone()),
        questions: TextEdit::new("What does a refund do to the ledger?\nHow can it fail?"),
        unasked: false,
    });
    s.autowiki.first = First::Planned(Box::new(p));
}

/// Two rows with one name.
pub fn scene_setup_problem(s: &mut State) {
    scene_setup(s);
    if let Some(p) = proposed(s) {
        p.rows[7].plan.title = "Refunds".into();
    }
}
