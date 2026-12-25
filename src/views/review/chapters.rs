//! The chapter screens' pieces: the chapter's guide column (number, title,
//! Reviewed, door tags, narrative, Shape, files, "Pinned to this chapter",
//! chapter comments), the two-way work (pseudocode, decisions, folded code,
//! the check), one-way "Read the code", Everything else and Tests, file cards
//! with line/range comments, chapter checks, and global comments.
//!
//! Ported from guided-review's `src/viewer/` (GuideSectionCard,
//! GuideFileCard, GuideGlobalComments) and `src/web/` (DiffRenderer,
//! SectionComments, ChapterChecks). The frame ([`super::frame`]) decides which
//! screen shows; this file draws them.
//!
//! Public API for the other review areas:
//! - [`go_to`]: show a card (chapter, "Everything else" =
//!   `sections.len()`, "Tests" = `sections.len() + 1`).
//! - [`set_reviewed`] / [`toggle_reviewed`]: the "Reviewed" tick.
//! - [`reveal_lines`] / [`reveal_file`]: go to the screen holding the code,
//!   unfold it and scroll there. A ref chip that sets `whiteboard.revealed` is
//!   picked up by the frame on its own.
//! - [`open_chapter_comment`] / [`open_global_comment`]: open a composer.
//!
//! Keys: `review/chapter/{card}` (guide column), `review/card/{card}/reviewed`,
//! `review/card/{card}/comment`, `review/file/{file}`, line gutters
//! `review/f{file}/a{line}` (`d` for removed lines), the line composer
//! `review/composer/{input,save,cancel}`.
//!
//! OWNER: chapters agent.

mod comments;
pub(super) mod kinds;
pub mod lines;

use std::collections::{BTreeMap, BTreeSet};

use rune::{El, Icon, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Checkbox, Keybind, Kit};

use super::frame::{self, Stop};
use super::{deep_read, whiteboard};
use crate::guide::{
    CarryDecision, CarryPlace, CarryStatus, CodeRef, DoorKind, GlobalComment, Guide, Provenance, Review, SectionComment, Severity, Side,
    SketchFormat,
};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

pub use lines::{diff_mode, file_key, gutter_key};
pub(super) use comments::severity_badge;
use comments::{ComposerSpec, comment_card, composer, context_tag};
use whiteboard::atoms::{pill, pressable, stripe_box};

/// Lucide `pin`.
pub static PIN: Icon = Icon {
    name: "slice-review-pin",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5" /><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" /></g>"#,
};

/// Where a revealed line lands below the top of the work pane.
const LAND_AT: f32 = 120.0;

/// An open line comment composer: on `start..=end` of one side of `file`.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub file: String,
    pub side: Side,
    pub start: u32,
    pub end: u32,
    /// Editing this saved comment instead of writing a new one.
    pub editing: Option<u64>,
}

#[derive(Default)]
pub struct ChaptersUi {
    /// Cards whose door "Why / Impact" is open.
    pub door_open: BTreeSet<usize>,
    /// Cards whose "Shape" sketch is open.
    pub sketch_open: BTreeSet<usize>,
    /// Cards whose type-escape list is open.
    pub escapes_open: BTreeSet<usize>,
    /// Fold overrides per file path. Unset: generated files are folded.
    pub file_folded: BTreeMap<String, bool>,
    /// The line gutter under the pointer (shows "+").
    pub hover: Option<(String, Side, u32)>,
    /// The line / range composer.
    pub draft: Option<Draft>,
    pub draft_text: TextEdit,
    pub draft_severity: Severity,
    /// Chapter comment composer: (card, editing comment).
    pub section_draft: Option<(usize, Option<u64>)>,
    pub section_text: TextEdit,
    pub section_severity: Severity,
    /// Global comment composer: `Some(editing comment)` while open.
    pub global_draft: Option<Option<u64>>,
    pub global_text: TextEdit,
    pub global_severity: Severity,
    /// Lines shown after a ref chip or a check was pressed: (file, start, end).
    pub highlight: Option<(String, u32, u32)>,
    /// The whiteboard reveal already followed.
    pub(super) seen_reveal: Option<(String, u32, u32)>,
    /// Scroll this key to this offset once it is drawn (reveals and scenes).
    pub scroll_to: Option<(String, f32)>,
    /// The misread confirm was opened by "Reviewed & next" on this chapter:
    /// "Mark reviewed anyway" then moves on as well.
    pub advance_after_confirm: Option<usize>,
}

// ---------------------------------------------------------------------------
// Cards

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardKind {
    Chapter,
    Unplaced,
    Tests,
}

/// Every card in order: the chapters, then "Everything else" and Tests when present.
pub fn card_list(g: &Guide) -> Vec<usize> {
    let n = g.sections.len();
    let mut out: Vec<usize> = (0..n).collect();
    if !g.unplaced.is_empty() {
        out.push(n);
    }
    if !g.tests.is_empty() {
        out.push(n + 1);
    }
    out
}

fn kind_of(g: &Guide, ci: usize) -> CardKind {
    let n = g.sections.len();
    if ci < n {
        CardKind::Chapter
    } else if ci == n {
        CardKind::Unplaced
    } else {
        CardKind::Tests
    }
}

/// The card's files with their per-file summaries.
pub(super) fn card_files(g: &Guide, ci: usize) -> Vec<(String, Option<String>)> {
    match kind_of(g, ci) {
        CardKind::Chapter => g.sections[ci].diffs.iter().map(|d| (d.file.clone(), Some(d.summary.clone()))).collect(),
        CardKind::Unplaced => g.unplaced.iter().map(|f| (f.clone(), None)).collect(),
        CardKind::Tests => g.tests.iter().map(|d| (d.file.clone(), Some(d.summary.clone()))).collect(),
    }
}

pub fn card_file_count(g: &Guide, ci: usize) -> usize {
    card_files(g, ci).len()
}

fn reviewed(r: &Review, i: usize) -> bool {
    r.reviewed.get(i).copied().unwrap_or(false)
}

/// The card holding `path` (a chapter first, then Everything else, then Tests).
fn card_of_file(g: &Guide, path: &str) -> Option<usize> {
    card_list(g).into_iter().find(|ci| card_files(g, *ci).iter().any(|(f, _)| f == path))
}

/// A fresh comment id, above every id in the review.
pub(super) fn next_id(s: &State) -> u64 {
    let Some(r) = s.review.as_ref() else { return 1 };
    r.line_comments
        .iter()
        .map(|c| c.id)
        .chain(r.section_comments.iter().map(|c| c.id))
        .chain(r.global_comments.iter().map(|c| c.id))
        .chain(r.carry_over.iter().map(|c| c.id))
        // Posted ones that are no longer in the review: a new comment never takes their id.
        .chain(r.posted.iter().flat_map(|p| p.comment_ids()))
        .max()
        .unwrap_or(0)
        + 1
}

// ---------------------------------------------------------------------------
// Actions

/// Show card `ci` (on the act it was left on).
pub fn go_to(s: &mut State, ci: usize, tx: &mut Tx) {
    let _ = tx;
    frame::go_stop(s, Stop::Card(ci));
}

/// Set chapter `i`'s "Reviewed" tick.
pub fn set_reviewed(s: &mut State, i: usize, on: bool) {
    let Some(r) = s.review.as_mut() else { return };
    if r.reviewed.len() <= i {
        r.reviewed.resize(i + 1, false);
    }
    r.reviewed[i] = on;
    // Ticked again: read again, so no longer "Changed since you read it".
    if on {
        r.changed.remove(&i);
    }
}

/// The "Reviewed" toggle. A one-way chapter whose written answer contradicts
/// the code asks first (whiteboard's misread confirm).
pub fn toggle_reviewed(s: &mut State, i: usize) {
    let Some(r) = s.review.as_ref() else { return };
    let on = reviewed(r, i);
    if !on && r.chapter_misread(i) {
        whiteboard::open_misread_confirm(s, i);
        return;
    }
    set_reviewed(s, i, !on);
}

/// "Reviewed & next": tick the chapter (the misread confirm may ask first) and
/// move on to the next stop, or open Defend it after the last one.
pub(super) fn reviewed_and_next(s: &mut State, ci: usize, tx: &mut Tx) {
    let _ = tx;
    let Some(r) = s.review.as_ref() else { return };
    if !reviewed(r, ci) {
        toggle_reviewed(s, ci);
    }
    let Some(r) = s.review.as_ref() else { return };
    if !reviewed(r, ci) {
        // The misread confirm asks first; "Mark reviewed anyway" carries on from here.
        if s.review_ui.whiteboard.misread_confirm == Some(ci) {
            s.review_ui.chapters.advance_after_confirm = Some(ci);
        }
        return;
    }
    move_on_from(s, ci);
}

/// After chapter `ci` is ticked: the next stop, or Defend it after the last.
pub(super) fn move_on_from(s: &mut State, ci: usize) {
    let Some(g) = s.review.as_ref().and_then(|r| r.guide.as_ref()) else { return };
    let list = frame::stops(g);
    let at = list.iter().position(|x| *x == Stop::Card(ci));
    match at.and_then(|i| list.get(i + 1)).copied() {
        Some(next) => frame::go_stop(s, next),
        None if g.whiteboard.as_ref().is_some_and(|w| !w.quiz.is_empty()) => whiteboard::open_quiz(s),
        None => {}
    }
}

fn toggle_in(set: &mut BTreeSet<usize>, i: usize) {
    if !set.remove(&i) {
        set.insert(i);
    }
}

/// Go to the screen holding `file` (a one-way chapter's "Read the code", a
/// two-way chapter with its code unfolded), unfold the file, tint lines
/// `start..=end` and scroll there.
pub fn reveal_lines(s: &mut State, file: &str, start: u32, end: u32, tx: &mut Tx) {
    let _ = tx;
    let Some(r) = s.review.as_ref() else { return };
    let Some(g) = r.guide.as_ref() else { return };
    let Some(fi) = r.files.iter().position(|f| f.path == file) else { return };
    if let Some(ci) = card_of_file(g, file) {
        let act = if frame::acts_of(g, ci) > 1 { frame::READ } else { 0 };
        let two_way = frame::door_of(g, ci) == Some(DoorKind::TwoWay);
        if two_way {
            deep_read::show_code(s, ci);
        }
        frame::go(s, Stop::Card(ci), act);
    }
    let ui = &mut s.review_ui.chapters;
    ui.file_folded.insert(file.to_owned(), false);
    if start > 0 {
        ui.highlight = Some((file.to_owned(), start, end.max(start)));
        ui.scroll_to = Some((gutter_key(fi, Side::Additions, start), LAND_AT));
    } else {
        ui.scroll_to = Some((file_key(fi), 0.0));
    }
}

/// Unfold and scroll to a whole file.
pub fn reveal_file(s: &mut State, file: &str, tx: &mut Tx) {
    reveal_lines(s, file, 0, 0, tx);
}

/// A ref chip pressed in the whiteboard or a deep read: show its lines once.
pub(super) fn follow_reveal(s: &mut State, tx: &mut Tx) {
    let Some((_, r)) = s.review_ui.whiteboard.revealed.clone() else { return };
    let id = (r.file.clone(), r.start, r.end);
    if s.review_ui.chapters.seen_reveal.as_ref() == Some(&id) {
        return;
    }
    s.review_ui.chapters.seen_reveal = Some(id);
    reveal_lines(s, &r.file, r.start, r.end, tx);
}

/// Open the "Comment on this chapter" composer on card `ci`.
///
/// The field takes focus at once (through its model), so typed letters go into
/// it and never reach the review's J / K / H / L / W keys.
pub fn open_chapter_comment(s: &mut State, ci: usize) {
    if let Some((old_ci, _)) = s.review_ui.chapters.section_draft {
        super::drafts::keep(s, super::drafts::Which::Chapter(old_ci));
    }
    let ui = &mut s.review_ui.chapters;
    ui.section_draft = Some((ci, None));
    ui.section_text = focused(TextEdit::default());
    ui.section_severity = Severity::default();
}

/// A composer's field, focused.
fn focused(mut t: TextEdit) -> TextEdit {
    t.focused = true;
    t
}

/// A composer just opened from a button: focus its field and bring it on screen.
fn focus_composer(key: &str, tx: &mut Tx) {
    tx.focus(format!("{key}/input"), false);
    tx.scroll_into_view(key.to_owned());
}

/// A composer opened without a `Tx` (editing a saved comment): land it in its pane.
fn land_composer(s: &mut State, key: String) {
    s.review_ui.chapters.scroll_to = Some((key, LAND_AT));
}

fn chapter_composer_key(ci: usize) -> String {
    format!("review/card/{ci}/composer")
}

const GLOBAL_COMPOSER: &str = "review/global/composer";

fn edit_chapter_comment(s: &mut State, id: u64) {
    let Some(c) = s.review.as_ref().and_then(|r| r.section_comments.iter().find(|c| c.id == id)).cloned() else { return };
    if let Some((old_ci, _)) = s.review_ui.chapters.section_draft {
        super::drafts::keep(s, super::drafts::Which::Chapter(old_ci));
    }
    let ui = &mut s.review_ui.chapters;
    ui.section_draft = Some((c.section, Some(id)));
    ui.section_text = focused(TextEdit::new(&c.text));
    ui.section_severity = c.severity;
    land_composer(s, chapter_composer_key(c.section));
}

fn save_chapter_comment(s: &mut State) {
    let body = s.review_ui.chapters.section_text.text.trim().to_owned();
    let Some((ci, editing)) = s.review_ui.chapters.section_draft else { return };
    if body.is_empty() {
        return;
    }
    let severity = s.review_ui.chapters.section_severity;
    let id = next_id(s);
    let Some(r) = s.review.as_mut() else { return };
    match editing {
        Some(eid) => {
            if let Some(c) = r.section_comments.iter_mut().find(|c| c.id == eid) {
                c.text = body;
                c.severity = severity;
            }
        }
        None => r.section_comments.push(SectionComment { id, section: ci, text: body, severity }),
    }
    cancel_chapter_comment(s);
}

fn cancel_chapter_comment(s: &mut State) {
    s.review_ui.chapters.section_draft = None;
    s.review_ui.chapters.section_text = TextEdit::default();
}

fn delete_chapter_comment(s: &mut State, id: u64) {
    if let Some(r) = s.review.as_mut() {
        r.section_comments.retain(|c| c.id != id);
    }
}

/// Open the "Comment on the whole change" composer (on the Briefing's Global comment tab).
pub fn open_global_comment(s: &mut State) {
    super::drafts::keep(s, super::drafts::Which::Global);
    let ui = &mut s.review_ui.chapters;
    ui.global_draft = Some(None);
    ui.global_text = focused(TextEdit::default());
    ui.global_severity = Severity::default();
}

fn edit_global_comment(s: &mut State, id: u64) {
    let Some(c) = s.review.as_ref().and_then(|r| r.global_comments.iter().find(|c| c.id == id)).cloned() else { return };
    super::drafts::keep(s, super::drafts::Which::Global);
    let ui = &mut s.review_ui.chapters;
    ui.global_draft = Some(Some(id));
    ui.global_text = focused(TextEdit::new(&c.text));
    ui.global_severity = c.severity;
    land_composer(s, GLOBAL_COMPOSER.to_owned());
}

fn save_global_comment(s: &mut State) {
    let body = s.review_ui.chapters.global_text.text.trim().to_owned();
    let Some(editing) = s.review_ui.chapters.global_draft else { return };
    if body.is_empty() {
        return;
    }
    let severity = s.review_ui.chapters.global_severity;
    let id = next_id(s);
    let Some(r) = s.review.as_mut() else { return };
    match editing {
        Some(eid) => {
            if let Some(c) = r.global_comments.iter_mut().find(|c| c.id == eid) {
                c.text = body;
                c.severity = severity;
            }
        }
        None => r.global_comments.push(GlobalComment { id, text: body, severity }),
    }
    cancel_global_comment(s);
}

fn cancel_global_comment(s: &mut State) {
    s.review_ui.chapters.global_draft = None;
    s.review_ui.chapters.global_text = TextEdit::default();
}

fn delete_global_comment(s: &mut State, id: u64) {
    if let Some(r) = s.review.as_mut() {
        r.global_comments.retain(|c| c.id != id);
    }
}

// ---------------------------------------------------------------------------
// Pins: what the whiteboard and the last review say about a chapter

/// Something pinned to a chapter because it touches the chapter's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    /// A whiteboard decision (not one you stated).
    Decision(usize),
    /// A plan deviation.
    Deviation(usize),
    /// A pending comment from the last review.
    Carry(u64),
}

/// The chapter's pins: flagged decisions first, then the others, plan
/// deviations, and carried-over comments still to settle.
pub fn pins(r: &Review, g: &Guide, ci: usize) -> Vec<Pin> {
    let Some(sec) = g.sections.get(ci) else { return Vec::new() };
    let files: Vec<&str> = sec.diffs.iter().map(|d| d.file.as_str()).collect();
    let touches = |refs: &[CodeRef]| refs.iter().any(|cr| files.contains(&cr.file.as_str()));
    let mut out = Vec::new();
    if let Some(w) = g.whiteboard.as_ref() {
        let mut ds: Vec<usize> =
            (0..w.decisions.len()).filter(|i| w.decisions[*i].provenance != Provenance::Stated && touches(&w.decisions[*i].refs)).collect();
        ds.sort_by_key(|i| !whiteboard::atoms::flagged(w.decisions[*i].provenance));
        out.extend(ds.into_iter().map(Pin::Decision));
        out.extend((0..w.deviations.len()).filter(|n| touches(&w.deviations[*n].refs)).map(Pin::Deviation));
    }
    let here = |e: &crate::guide::CarryEntry| match &e.place {
        CarryPlace::Line => files.contains(&e.file.as_str()),
        CarryPlace::Chapter(title) => *title == sec.title,
        CarryPlace::General => false,
    };
    out.extend(r.carry_over.iter().filter(|e| e.decision == CarryDecision::Pending && here(e)).map(|e| Pin::Carry(e.id)));
    out
}

pub fn pin_badge(r: &Review, g: &Guide, p: &Pin, k: &Kit) -> El {
    match *p {
        Pin::Decision(i) => g.whiteboard.as_ref().map_or_else(el, |w| pill(w.decisions[i].provenance, k)),
        Pin::Deviation(_) => Badge::new("Plan").variant(BadgeVariant::Warning).build(k),
        Pin::Carry(id) => r.carry_over.iter().find(|e| e.id == id).map_or_else(el, |e| severity_badge(e.severity, k)),
    }
}

pub fn pin_title(r: &Review, g: &Guide, p: &Pin) -> String {
    let _ = r;
    match *p {
        Pin::Decision(i) => g.whiteboard.as_ref().map_or_else(String::new, |w| w.decisions[i].area.clone()),
        Pin::Deviation(_) => "Not what you planned".into(),
        Pin::Carry(_) => "Your last review".into(),
    }
}

fn pin_meta(r: &Review, g: &Guide, p: &Pin) -> String {
    match *p {
        Pin::Decision(i) => g.whiteboard.as_ref().map_or_else(String::new, |w| {
            let d = &w.decisions[i];
            if whiteboard::atoms::flagged(d.provenance) { "nobody’s explicit call".into() } else { d.choice.replace('`', "") }
        }),
        Pin::Deviation(n) => g.whiteboard.as_ref().map_or_else(String::new, |w| w.deviations[n].built.replace('`', "")),
        Pin::Carry(id) => r.carry_over.iter().find(|e| e.id == id).map_or_else(String::new, |e| {
            let status = match e.status {
                CarryStatus::Same => "code unchanged",
                CarryStatus::Moved => "moved",
                CarryStatus::Changed => "code changed",
                CarryStatus::Gone => "no longer in the diff",
            };
            if e.on_lines() { format!("line {}, {status}", e.line) } else { "on this chapter".into() }
        }),
    }
}

/// Show whiteboard decision `i`, open, on the Whiteboard tab and scrolled to,
/// so the reader sees what they pressed (pins, the skim panel's decisions).
pub fn show_decision(s: &mut State, i: usize) {
    s.review_ui.whiteboard.open_decision = Some(i);
    s.review_ui.whiteboard.collapsed = false;
    frame::show_tab(s, frame::LeftTab::Whiteboard);
    s.review_ui.chapters.scroll_to = Some((format!("review/wb/decision-wrap/{i}"), 12.0));
}

/// Open what a pin points at: the decision on the whiteboard tab, the plan
/// deviation there, or the carried-over comment on its line.
fn open_pin(s: &mut State, p: Pin, tx: &mut Tx) {
    match p {
        Pin::Decision(i) => show_decision(s, i),
        Pin::Deviation(_) => {
            s.review_ui.whiteboard.collapsed = false;
            frame::show_tab(s, frame::LeftTab::Whiteboard);
        }
        Pin::Carry(id) => {
            let Some(e) = s.review.as_ref().and_then(|r| r.carry_over.iter().find(|e| e.id == id)).cloned() else { return };
            if !e.on_lines() {
                // A chapter comment has no line to show: open it on the Last review tab.
                frame::show_tab(s, frame::LeftTab::LastReview);
                s.review_ui.chapters.scroll_to = Some((format!("review/carry/{id}"), 12.0));
                return;
            }
            let cr = CodeRef { file: e.file, start: e.line.max(1), end: e.line.max(1) };
            whiteboard::reveal(s, &cr, tx);
        }
    }
}

fn pins_block(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> Option<El> {
    // A two-way chapter's skim panel lists its decisions beside this column already.
    let skims = deep_read::skims(s, ci);
    let pins: Vec<Pin> = pins(r, g, ci).into_iter().filter(|p| !(skims && matches!(p, Pin::Decision(_)))).collect();
    if pins.is_empty() {
        return None;
    }
    let m = colors();
    let mut c = col().key(format!("review/chapter/{ci}/pins")).w_full().gap(2.0).child(
        row().gap(6.0).center_y().pb(4.0).child(rune::icon(&PIN, 12.0).color(m.fg_faint)).child(ui::eyebrow("Pinned to this chapter")),
    );
    for (n, p) in pins.into_iter().enumerate() {
        let key = match p {
            Pin::Decision(i) => format!("review/pin/decision/{i}"),
            Pin::Deviation(i) => format!("review/pin/deviation/{i}"),
            Pin::Carry(id) => format!("review/pin/carry/{id}"),
        };
        let _ = n;
        c = c.child(pressable(
            row()
                .key(key)
                .role("button")
                .label(format!("{} · {}", pin_title(r, g, &p), pin_meta(r, g, &p)))
                .w_full()
                .h(30.0)
                .px(6.0)
                .gap(8.0)
                .center_y()
                .radius(size::RADIUS_SM)
                .child(pin_badge(r, g, &p, k))
                .child(text(pin_title(r, g, &p)).font(ty::LABEL_MEDIUM).color(m.fg).nowrap())
                .child(text(format!("· {}", pin_meta(r, g, &p))).font(ty::LABEL).color(m.fg_muted).truncate().shrink().min_w(0.0))
                .child(spacer())
                .child(rune::icon(&icons::CHEVRON_RIGHT, 13.0).color(m.fg_faint))
                .on_press(move |s: &mut State, tx: &mut Tx| open_pin(s, p, tx)),
            k,
        ));
    }
    Some(c)
}

// ---------------------------------------------------------------------------
// The guide column of a chapter

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The blast-radius badge: Warning when elevated, an outlined Neutral tag
/// otherwise (one mapping for the chapter and the plan).
pub(super) fn blast_badge(radius: &str, prefix: bool, k: &Kit) -> El {
    let elevated = ["large", "high", "wide", "widespread", "broad", "global", "major", "critical", "systemic"]
        .contains(&radius.trim().to_ascii_lowercase().as_str());
    let label = if prefix { format!("Blast radius {radius}") } else { radius.to_owned() };
    // Grey tags take the strong border so they hold up on the plan's surface (fidelity 14).
    if elevated { Badge::new(label).variant(BadgeVariant::Warning).build(k) } else { Badge::new(label).high_contrast().build(k) }
}

/// "One-way" (danger) or "Two-way" (a grey tag with the strong border).
pub(super) fn door_badge(kind: DoorKind, k: &Kit) -> El {
    let b = Badge::new(kind.label());
    if kind == DoorKind::OneWay {
        b.variant(BadgeVariant::Danger).icon(&kinds::ARROW_RIGHT).build(k)
    } else {
        b.high_contrast().icon(&kinds::ARROW_LEFT_RIGHT).build(k)
    }
}

/// A real guide's chapter with no door call: the guide couldn't classify it,
/// and it is never shown as either door.
pub(super) fn unclassified_badge(k: &Kit) -> El {
    Badge::new("Unclassified")
        .variant(BadgeVariant::Warning)
        .build(k)
        .help("The guide didn’t call this chapter a one-way or a two-way door. Read it as if it were one-way.")
}

/// "One-way" / "Two-way" and "Blast radius Large": compact tags whose tooltip
/// gives the reason and ramifications; pressing them opens "Why / Impact".
fn door_tags(g: &Guide, ci: usize, open: bool, k: &Kit) -> Option<El> {
    let d = g.sections.get(ci)?.door.as_ref()?;
    let one_way = d.kind == DoorKind::OneWay;
    let mut tags = row().gap(4.0).items_center().radius(size::RADIUS_SM).child(
        door_badge(d.kind, k),
    );
    if !d.blast_radius.is_empty() {
        tags = tags.child(blast_badge(&d.blast_radius, true, k));
    }
    let mut tip =
        vec![if one_way { "One-way door (hard to reverse)".to_owned() } else { "Two-way door (cheap to reverse)".to_owned() }];
    if !d.blast_radius.is_empty() {
        tip.push(format!("Blast radius: {}", d.blast_radius));
    }
    if !d.reason.is_empty() {
        tip.push(d.reason.clone());
    }
    if !d.ramifications.is_empty() {
        tip.push(format!("Impact: {}", d.ramifications));
    }
    let tags = tags.help(tip.join("\n"));
    Some(if d.reason.is_empty() && d.ramifications.is_empty() {
        tags
    } else {
        pressable(
            tags.key(format!("review/card/{ci}/door"))
                .role("button")
                .label(if open { "Hide why" } else { "Why this door" })
                .expanded(open)
                .on_press(move |s: &mut State| toggle_in(&mut s.review_ui.chapters.door_open, ci)),
            k,
        )
    })
}

fn door_details(g: &Guide, ci: usize) -> Option<El> {
    let m = colors();
    let d = g.sections.get(ci)?.door.as_ref()?;
    let mut c = col().key(format!("review/card/{ci}/door-details")).w_full().gap(4.0).px(12.0).py(8.0);
    if !d.reason.is_empty() {
        c = c.child(kinds::inline(&format!("**Why:** {}", d.reason), ty::LABEL, m.fg));
    }
    if !d.ramifications.is_empty() {
        c = c.child(kinds::inline(&format!("**Impact:** {}", d.ramifications), ty::LABEL, m.fg_muted));
    }
    let stripe = if d.kind == DoorKind::OneWay { m.danger } else { m.border_strong };
    Some(stripe_box(Some(stripe), m.bg, size::RADIUS_SM, c))
}

fn reviewed_box(r: &Review, ci: usize, k: &Kit) -> El {
    Checkbox::new(reviewed(r, ci))
        .label("Reviewed")
        .on_toggle(move |s: &mut State| toggle_reviewed(s, ci))
        .build(k)
        .key(format!("review/card/{ci}/reviewed"))
}

/// "02 / 03".
fn position(ci: usize, n: usize) -> El {
    let m = colors();
    let mono = ty::LABEL_MONO;
    row().child(text(format!("{:02}", ci + 1)).font(mono).color(m.fg)).child(text(format!(" / {n:02}")).font(mono).color(m.fg_muted))
}

/// One of the card's files as a row: name, folder, +/-. Pressing it shows the file.
fn file_row(r: &Review, path: &str, k: &Kit) -> El {
    let m = colors();
    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
    let dir = path.rsplit_once('/').map(|(d, _)| d.rsplit('/').next().unwrap_or(d).to_owned()).unwrap_or_default();
    let fi = r.files.iter().position(|f| f.path == path);
    let mut stats = row().gap(6.0);
    if let Some(f) = r.file(path) {
        if f.additions() > 0 {
            stats = stats.child(text(format!("+{}", f.additions())).font(ty::META_MONO).color(m.success));
        }
        if f.deletions() > 0 {
            stats = stats.child(text(format!("−{}", f.deletions())).font(ty::META_MONO).color(m.danger));
        }
    }
    let p = path.to_owned();
    pressable(
        row()
            .key(format!("review/files/{}", fi.map_or_else(|| path.to_owned(), |i| i.to_string())))
            .role("button")
            .label(format!("Show {path}"))
            .help(path.to_owned())
            .w_full()
            .h(32.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(size::RADIUS_MD)
            .border(1.0, m.border)
            .fill(m.bg)
            .child(text(name).font(ty::LABEL_MONO).color(m.fg).nowrap())
            .child(text(dir).font(ty::META_MONO).color(m.fg_faint).truncate().shrink().min_w(0.0))
            .child(spacer())
            .child(stats)
            .on_press(move |s: &mut State, tx: &mut Tx| reveal_file(s, &p, tx)),
        k,
    )
}

/// The chapter's guide column: number, title, Reviewed and door tags,
/// narrative, Shape, files, pins and the chapter's comments.
pub fn chapter_left(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let m = colors();
    let ui = &s.review_ui.chapters;
    let sec = &g.sections[ci];
    let n = g.sections.len();
    let mut c = col()
        .key(format!("review/chapter/{ci}"))
        .w_full()
        .gap(12.0)
        .px(24.0)
        .pt(20.0)
        .pb(24.0)
        .child(position(ci, n))
        .child(text(sec.title.clone()).font(ty::H2).color(m.fg).wrap().selectable(true));
    // The optional blocks are keyed, so opening the door note or the sketch
    // doesn't shift the identity (hover, focus) of what follows.
    let mut tags = row().key("tags").gap(12.0).center_y().flex_wrap().child(reviewed_box(r, ci, k));
    if r.changed.contains(&ci) {
        tags = tags.child(
            Badge::new(super::frame::bar::CHANGED)
                .variant(BadgeVariant::Warning)
                .build(k)
                .key(format!("review/card/{ci}/changed"))
                .help("Its files changed since you last read or ticked it: read it again"),
        );
    }
    if let Some(t) = door_tags(g, ci, ui.door_open.contains(&ci), k) {
        tags = tags.child(t);
    } else if r.real.is_some() {
        tags = tags.child(unclassified_badge(k).key(format!("review/card/{ci}/unclassified")));
    }
    c = c.child(tags);
    if ui.door_open.contains(&ci) {
        if let Some(d) = door_details(g, ci) {
            c = c.child(d);
        }
    }
    if !sec.overview.trim().is_empty() {
        c = c.child(kinds::prose(&sec.overview, ty::LABEL.lh(21.0), m.fg_muted).key("overview"));
    }
    if let Some(sk) = sec.sketch.as_ref() {
        let open = ui.sketch_open.contains(&ci);
        let mut block = col().key("sketch").w_full().gap(8.0).child(pressable(
            row()
                .key(format!("review/card/{ci}/sketch"))
                .role("button")
                .label(if open { "Hide the shape sketch" } else { "Show the shape sketch" })
                .expanded(open)
                .h(24.0)
                .px(4.0)
                .gap(8.0)
                .items_center()
                .self_start()
                .radius(size::RADIUS_SM)
                .on_press(move |s: &mut State| toggle_in(&mut s.review_ui.chapters.sketch_open, ci))
                .child(ui::icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, m.fg_muted))
                .child(text("Shape").font(ty::LABEL_MEDIUM).color(m.fg_muted))
                .child(text(sk.label.clone()).font(ty::META).color(m.fg_muted)),
            k,
        ));
        if open {
            block = block.child(kinds::code_block(&sk.content, sk.format == SketchFormat::Diff).key("content"));
        }
        c = c.child(block);
    }
    let mut files = col().key(format!("review/chapter/{ci}/files")).w_full().gap(6.0).pt(4.0);
    for d in &sec.diffs {
        files = files.child(file_row(r, &d.file, k));
    }
    c = c.child(el().key("rule").w_full().h(1.0).fill(m.border)).child(files);
    if let Some(p) = pins_block(s, r, g, ci, k) {
        c = c.child(p);
    }
    c.child(section_comments(s, r, g, ci, k))
}

/// Everything else / Tests: what they are, their files and their comments.
pub fn card_left(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let m = colors();
    let title = r.card_title(ci).unwrap_or_default();
    let overview = match kind_of(g, ci) {
        CardKind::Tests if !g.tests_overview.trim().is_empty() => g.tests_overview.clone(),
        CardKind::Tests => format!(
            "The {} in this change, kept out of the chapters.",
            if g.tests.len() == 1 { "test file".to_owned() } else { format!("{} test files", g.tests.len()) }
        ),
        _ => "Changed files the guide did not place in a chapter. They are listed here so nothing is skipped.".to_owned(),
    };
    if let (Some(real), CardKind::Unplaced) = (r.real.as_ref(), kind_of(g, ci)) {
        return everything_else(s, r, g, ci, &real.skipped, k);
    }
    let mut files = col().w_full().gap(6.0);
    for (f, _) in card_files(g, ci) {
        files = files.child(file_row(r, &f, k));
    }
    col()
        .key(format!("review/chapter/{ci}"))
        .w_full()
        .gap(12.0)
        .px(24.0)
        .pt(20.0)
        .pb(24.0)
        .child(text(title).font(ty::H2).color(m.fg))
        .child(kinds::prose(&overview, ty::LABEL.lh(21.0), m.fg_muted))
        .child(el().w_full().h(1.0).fill(m.border))
        .child(files)
        .child(section_comments(s, r, g, ci, k))
}

/// A real guide's Everything else: the changed files it missed, then the ones
/// Slice left out of what was sent (noise and generated files), which the guide
/// never saw and so never missed.
fn everything_else(s: &State, r: &Review, g: &Guide, ci: usize, skipped: &[String], k: &Kit) -> El {
    let m = colors();
    let key = format!("review/chapter/{ci}");
    let head = |title: &str, hint: String| {
        col().w_full().gap(2.0).child(ui::eyebrow(title)).child(text(hint).font(ty::META).color(m.fg_muted).wrap())
    };
    let mut missed = col()
        .key(format!("{key}/missed"))
        .w_full()
        .gap(6.0)
        .child(head("Missed by the guide", format!("{} no chapter covers. Read them here.", plural(g.unplaced.len(), "changed file", "changed files"))));
    for f in &g.unplaced {
        missed = missed.child(file_row(r, f, k));
    }
    let mut c = col()
        .key(key.clone())
        .w_full()
        .gap(12.0)
        .px(24.0)
        .pt(20.0)
        .pb(24.0)
        .child(text("Everything else").font(ty::H2).color(m.fg))
        .child(el().w_full().h(1.0).fill(m.border))
        .child(missed);
    if !skipped.is_empty() {
        let mut left_out = col()
            .key(format!("{key}/skipped"))
            .w_full()
            .gap(6.0)
            .pt(6.0)
            .child(head("Left out of what was sent", "Lock files, minified bundles, source maps and generated files. The guide never saw them.".into()));
        for f in skipped {
            left_out = left_out.child(skipped_row(r, f).key(format!("{key}/skipped/{f}")));
        }
        c = c.child(left_out);
    }
    c.child(section_comments(s, r, g, ci, k))
}

/// A file left out of what was sent: name, folder, +/−. Diff shows its lines.
pub(super) fn skipped_row(r: &Review, path: &str) -> El {
    let m = colors();
    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
    let dir = path.rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default();
    let mut stats = row().gap(6.0);
    if let Some(f) = r.file(path) {
        if f.additions() > 0 {
            stats = stats.child(text(format!("+{}", f.additions())).font(ty::META_MONO).color(m.fg_muted));
        }
        if f.deletions() > 0 {
            stats = stats.child(text(format!("−{}", f.deletions())).font(ty::META_MONO).color(m.fg_muted));
        }
    }
    row()
        .help(path.to_owned())
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .border(1.0, m.border)
        .border_dash(4.0, 3.0)
        .child(rune::icon(&kinds::KIND_GENERATED, 13.0).color(m.fg_faint))
        .child(text(name).font(ty::LABEL_MONO).color(m.fg_muted).nowrap())
        .child(text(dir).font(ty::META_MONO).color(m.fg_faint).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(stats)
}

/// The Briefing's "Global comment" tab: comments on the whole change.
pub fn global_column(s: &State, r: &Review, k: &Kit) -> El {
    let m = colors();
    col()
        .key("review/global-tab")
        .w_full()
        .gap(12.0)
        .px(24.0)
        .pt(20.0)
        .pb(24.0)
        .child(text("Comment on the whole change").font(ty::H2).color(m.fg))
        .child(
            text("It goes at the top of your review, above the chapter and line comments.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        )
        .child(global_comments(s, r, k))
}

// ---------------------------------------------------------------------------
// The work column

/// The card's file cards, or a note when none of them is in the diff.
fn file_cards(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let m = colors();
    let files = card_files(g, ci);
    let mut c = col().w_full().gap(16.0);
    if files.iter().all(|(f, _)| r.file(f).is_none()) {
        return c.child(
            col()
                .w_full()
                .min_h(120.0)
                .gap(4.0)
                .center()
                .child(text("None of this chapter’s files are in the current diff").font(ty::LABEL_MEDIUM).color(m.fg))
                .child(text("The guide may be out of date. Regenerate it to match.").font(ty::META).color(m.fg_muted)),
        );
    }
    for (f, summary) in &files {
        c = c.child(lines::file_card(s, f, summary.as_deref(), k));
    }
    c
}

/// Two-way chapter: pseudocode and the decisions with the code folded (until
/// "Read the code anyway"), then the check.
pub fn two_way_work(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let mut c = col().key(format!("review/dr/{ci}/two-way")).w_full().gap(12.0).padding(16.0);
    match deep_read::two_way_panel(s, ci, k) {
        Some(p) => {
            c = c.child(p);
            if r.code_shown.contains(&ci) {
                c = c.child(file_cards(s, r, g, ci, k));
            }
        }
        None => c = c.child(file_cards(s, r, g, ci, k)),
    }
    if let Some(e) = deep_read::code_tail(s, ci, k) {
        c = c.child(e);
    }
    // Sensitive files and type escapes come last, so "Did you get it?" stays
    // on the first screen.
    if let Some(e) = chapter_checks(s, r, g, ci, k) {
        c = c.child(e);
    }
    c
}

/// One-way act 2: "The change, in short", then "The code, in full" with line
/// and range comments, then the way on to Explain it.
pub fn read_the_code(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let m = colors();
    let sec = &g.sections[ci];
    let mut c = col().key(format!("review/dr/{ci}/code")).w_full().gap(16.0).padding(20.0);
    // Steps count from 1 on each act's own screen (fable-interaction 23).
    let mut n = 0;
    if let Some(pc) = sec.deep_read.as_ref().and_then(|d| deep_read::pseudocode(&format!("review/dr/{ci}/short"), &d.pseudocode, None)) {
        n += 1;
        c = c.child(
            col()
                .key(format!("review/dr/{ci}/in-short"))
                .w_full()
                .gap(8.0)
                .child(row().w_full().center_y().child(deep_read::step(n, "The change, in short")).child(spacer()).child(text("pseudocode").font(ty::META).color(m.fg_muted)))
                .child(pc),
        );
    }
    n += 1;
    c = c.child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(deep_read::step(n, "The code, in full"))
            .child(spacer())
            .child(
                text(format!("{} · hover a line number to comment, click another for a range", plural(sec.diffs.len(), "file", "files")))
                    .font(ty::META)
                    .color(m.fg_muted)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            ),
    );
    if let Some(e) = chapter_checks(s, r, g, ci, k) {
        c = c.child(e);
    }
    c = c.child(file_cards(s, r, g, ci, k));
    if frame::acts_of(g, ci) > frame::EXPLAIN {
        let prompts = sec.deep_read.as_ref().map_or(0, |d| d.prompts.len());
        c = c.child(
            row()
                .key(format!("review/dr/{ci}/code/end"))
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(12.0)
                .center_y()
                .radius(size::RADIUS_MD)
                .border(1.0, m.border_strong)
                .border_dash(4.0, 3.0)
                .child(
                    whiteboard::atoms::Rich::new()
                        .push("That is the code in full. ", m.fg, Some(500.0))
                        .push(
                            &format!(
                                "{} left, in your own words.",
                                if prompts == 1 { "One question is".to_owned() } else { format!("{} questions are", plural_word(prompts)) }
                            ),
                            m.fg_muted,
                            None,
                        )
                        .build(ty::LABEL)
                        .grow(1.0)
                        .shrink(),
                )
                // The footer's "Explain it →" is the way on; this only names its key.
                .child(row().gap(6.0).center_y().child(Keybind::new(&["L"]).build(k)).child(text("Explain it").font(ty::META).color(m.fg_muted).nowrap())),
        );
    }
    c
}

fn plural_word(n: usize) -> String {
    match n {
        2 => "Two".into(),
        3 => "Three".into(),
        4 => "Four".into(),
        n => n.to_string(),
    }
}

/// A card that is only its code: a chapter without a door, Everything else, Tests.
pub fn files_work(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let mut c = col().key(format!("review/files-work/{ci}")).w_full().gap(16.0).padding(20.0);
    if let Some(e) = chapter_checks(s, r, g, ci, k) {
        c = c.child(e);
    }
    c = c.child(file_cards(s, r, g, ci, k));
    if ci < g.sections.len() {
        if let Some(e) = deep_read::code_tail(s, ci, k) {
            c = c.child(e);
        }
    }
    c
}

// ----- Chapter checks (ChapterChecks)

fn chapter_checks(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> Option<El> {
    let m = colors();
    let files = card_files(g, ci);
    let diffs: Vec<&FileDiff> = files.iter().filter_map(|(f, _)| r.file(f)).collect();
    let escapes = kinds::find_type_escapes(diffs.iter().map(|d| (d.path.as_str(), d.unified.as_str())));
    let door = (kind_of(g, ci) == CardKind::Chapter).then(|| g.sections[ci].door.as_ref()).flatten();
    let sensitive = kinds::find_sensitive_files(diffs.iter().map(|d| d.path.as_str()));
    let warn = !sensitive.is_empty() && door.is_none_or(|d| d.kind != DoorKind::OneWay);
    if !warn && escapes.is_empty() {
        return None;
    }
    let mut out = col().key(format!("review/card/{ci}/checks")).w_full().gap(8.0);
    if warn {
        let mut reasons: Vec<&str> = Vec::new();
        for f in &sensitive {
            if !reasons.contains(&f.reason) {
                reasons.push(f.reason);
            }
        }
        let what = if sensitive.len() == 1 { "code" } else { "files" };
        let call = if door.is_some() { "is called a two-way door" } else { "has no door call" };
        let mut list = col().w_full().gap(4.0).pl(20.0);
        for f in &sensitive {
            let path = f.file.clone();
            list = list.child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(pressable(
                        row()
                            .key(format!("review/card/{ci}/sensitive/{}", f.file))
                            .role("link")
                            .label(format!("Show {}", f.file))
                            .shrink()
                            .min_w(0.0)
                            .px(4.0)
                            .radius(size::RADIUS_SM)
                            .on_press(move |s: &mut State, tx: &mut Tx| reveal_file(s, &path, tx))
                            .child(text(f.file.clone()).font(ty::LABEL_MONO).color(m.fg).truncate()),
                        k,
                    ))
                    .child(text(f.reason).font(ty::META).color(m.fg_muted)),
            );
        }
        out = out.child(stripe_box(
            Some(m.warning),
            m.surface,
            size::RADIUS_MD,
            col()
                .w_full()
                .gap(4.0)
                .px(12.0)
                .py(8.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_start()
                        .child(row().h(20.0).items_center().child(rune::icon(&icons::SHIELD_ALERT, 14.0).color(m.warning)))
                        .child(
                            kinds::inline(&format!("Touches {} {what}, but {call}.", reasons.join(", ")), ty::LABEL, m.fg)
                                .grow(1.0)
                                .shrink(),
                        ),
                )
                .child(text("Worth a closer look before calling it easy to undo.").font(ty::LABEL).color(m.fg_muted).pl(24.0))
                .child(list),
        ));
    }
    if !escapes.is_empty() {
        let open = s.review_ui.chapters.escapes_open.contains(&ci);
        let mut labels: Vec<&str> = Vec::new();
        for e in &escapes {
            if !labels.contains(&e.kind.label()) {
                labels.push(e.kind.label());
            }
        }
        let mut bx = col().w_full().gap(8.0).px(8.0).py(8.0).radius(size::RADIUS_MD).border(1.0, m.border).child(pressable(
            row()
                .key(format!("review/card/{ci}/escapes"))
                .role("button")
                .label(if open { "Hide type escapes" } else { "Show type escapes" })
                .expanded(open)
                .w_full()
                .h(28.0)
                .px(4.0)
                .gap(8.0)
                .items_center()
                .radius(size::RADIUS_SM)
                .on_press(move |s: &mut State| toggle_in(&mut s.review_ui.chapters.escapes_open, ci))
                .child(ui::icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, m.fg_muted))
                .child(rune::icon(&kinds::TRIANGLE_ALERT, 13.0).color(m.warning))
                .child(text(format!("{} added", plural(escapes.len(), "type escape", "type escapes"))).font(ty::LABEL).color(m.fg).nowrap())
                .child(spacer())
                .child(text(labels.join(" · ")).font(ty::META_MONO).color(m.fg_muted).truncate()),
            k,
        ));
        if open {
            for e in &escapes {
                let (path, line) = (e.file.clone(), e.line);
                let name = e.file.rsplit('/').next().unwrap_or(&e.file).to_owned();
                bx = bx.child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .pl(24.0)
                        .child(
                            row()
                                .gap(8.0)
                                .items_center()
                                .child(pressable(
                                    row()
                                        .key(format!("review/card/{ci}/escape/{}:{}", e.file, e.line))
                                        .role("link")
                                        .label(format!("Show {name}:{line}"))
                                        .px(4.0)
                                        .radius(size::RADIUS_SM)
                                        .on_press(move |s: &mut State, tx: &mut Tx| reveal_lines(s, &path, line, line, tx))
                                        .child(text(format!("{name}:{line}")).font(ty::LABEL_MONO).color(m.fg)),
                                    k,
                                ))
                                .child(Badge::new(e.kind.label()).variant(BadgeVariant::Warning).build(k)),
                        )
                        .child(text(e.text.clone()).font(ty::LABEL_MONO).color(m.fg_muted).pl(4.0).truncate()),
                );
            }
        }
        out = out.child(bx);
    }
    Some(out)
}

// ----- Comments (SectionComments, GuideGlobalComments)

/// "Comment on this chapter": F's full-width dashed placeholder row. Pressing
/// it opens the composer in its place, focused.
fn add_row(key: String, label: &str, on: impl Fn(&mut State, &mut Tx) + 'static, k: &Kit) -> El {
    let m = colors();
    pressable(
        row()
            .key(key)
            .role("button")
            .label(label.to_owned())
            .w_full()
            .h(32.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(size::RADIUS_MD)
            .border(1.0, m.border_strong)
            .border_dash(4.0, 3.0)
            .child(rune::icon(&kinds::MESSAGE_SQUARE_PLUS, 14.0).color(m.fg_muted))
            .child(text(label.to_owned()).font(ty::LABEL).color(m.fg_muted).nowrap())
            .on_press(on),
        k,
    )
}

/// The card's comments and its composer or "Comment on …".
fn section_comments(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let ui = &s.review_ui.chapters;
    let kind = kind_of(g, ci);
    let mut out = col().key(format!("review/card/{ci}/comments")).w_full().gap(8.0).pt(4.0);
    let context = match kind {
        CardKind::Chapter => format!("Chapter {:02}", ci + 1),
        CardKind::Unplaced => "Everything else".to_owned(),
        CardKind::Tests => "Tests".to_owned(),
    };
    let spec = |editing: bool| ComposerSpec {
        key: chapter_composer_key(ci),
        placeholder: match kind {
            CardKind::Chapter => "A comment on this chapter",
            CardKind::Unplaced => "A comment on these files",
            CardKind::Tests => "A comment on the tests",
        },
        label: format!("Comment on {}", context.to_lowercase()),
        editing,
        context: vec![context_tag(context.clone(), k)],
        edit: |s| &mut s.review_ui.chapters.section_text,
        set_severity: |s, v| s.review_ui.chapters.section_severity = v,
        save: save_chapter_comment,
        cancel: cancel_chapter_comment,
    };
    for c in r.section_comments.iter().filter(|c| c.section == ci) {
        if ui.section_draft == Some((ci, Some(c.id))) {
            out = out.child(composer(&ui.section_text, ui.section_severity, spec(true), k));
        } else {
            let id = c.id;
            out = out.child(comment_card(
                format!("review/sc/{id}"),
                c.severity,
                &c.text,
                Vec::new(),
                move |s| edit_chapter_comment(s, id),
                move |s| delete_chapter_comment(s, id),
                k,
            ));
        }
    }
    if ui.section_draft == Some((ci, None)) {
        out = out.child(composer(&ui.section_text, ui.section_severity, spec(false), k));
    } else {
        let label = match kind {
            CardKind::Chapter => "Comment on this chapter",
            CardKind::Unplaced => "Comment on these files",
            CardKind::Tests => "Comment on the tests",
        };
        out = out.child(add_row(
            format!("review/card/{ci}/comment"),
            label,
            move |s: &mut State, tx: &mut Tx| {
                open_chapter_comment(s, ci);
                focus_composer(&chapter_composer_key(ci), tx);
            },
            k,
        ));
    }
    out
}

/// Comments on the whole change: they go at the top of the review.
fn global_comments(s: &State, r: &Review, k: &Kit) -> El {
    let ui = &s.review_ui.chapters;
    let mut out = col().key("review/global").w_full().gap(8.0);
    let spec = |editing: bool| ComposerSpec {
        key: GLOBAL_COMPOSER.into(),
        placeholder: "What should the author know about this change as a whole?",
        label: "Comment on the whole change".into(),
        editing,
        context: vec![context_tag("Whole change", k)],
        edit: |s| &mut s.review_ui.chapters.global_text,
        set_severity: |s, v| s.review_ui.chapters.global_severity = v,
        save: save_global_comment,
        cancel: cancel_global_comment,
    };
    for c in &r.global_comments {
        if ui.global_draft == Some(Some(c.id)) {
            out = out.child(composer(&ui.global_text, ui.global_severity, spec(true), k));
        } else {
            let id = c.id;
            out = out.child(comment_card(
                format!("review/gc/{id}"),
                c.severity,
                &c.text,
                vec![context_tag("Whole change", k)],
                move |s| edit_global_comment(s, id),
                move |s| delete_global_comment(s, id),
                k,
            ));
        }
    }
    if ui.global_draft == Some(None) {
        out = out.child(composer(&ui.global_text, ui.global_severity, spec(false), k));
    } else {
        out = out.child(add_row(
            "review/global/add".into(),
            "Comment on the whole change",
            |s: &mut State, tx: &mut Tx| {
                open_global_comment(s);
                focus_composer(GLOBAL_COMPOSER, tx);
            },
            k,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Headless scenes (`app::SCENES`, "review chapters")

/// A Ready review of PR #1482 from `mock_guide`, on Route::Review.
pub fn ready_review(s: &mut State) {
    use crate::guide::{ReviewStatus, ReviewTarget};
    use crate::mock_guide as mg;
    let mut r = Review::new(ReviewTarget::PullRequest(1482), mg::pr_1482_files());
    let g = mg::pr_1482_guide();
    r.status = ReviewStatus::Ready;
    r.reviewed = vec![false; g.sections.len()];
    r.quiz_answers = vec![None; g.whiteboard.as_ref().map_or(0, |w| w.quiz.len())];
    r.guide = Some(g);
    r.round_at = "2 days ago".into();
    s.review = Some(r);
    s.route = Route::Review;
    s.review_ui.frame = Default::default();
}

/// Scroll `key` to `at` below the top of its pane once it is drawn, so a
/// scene's screenshot shows the state it is named for.
/// For [`scene_scroll`]: scroll just enough to show all of `key` (a composer
/// with the line it is on just above it), whatever the window's height.
pub const INTO_VIEW: f32 = f32::MIN;

pub fn scene_scroll(s: &mut State, key: impl Into<String>, at: f32) {
    s.review_ui.chapters.scroll_to = Some((key.into(), at));
}

fn file_at(s: &State, path: &str) -> usize {
    s.review.as_ref().and_then(|r| r.files.iter().position(|f| f.path == path)).unwrap_or(0)
}

/// "Read the code anyway" on a two-way chapter, so its file cards show.
fn show_code(s: &mut State, i: usize) {
    deep_read::show_code(s, i);
}

fn line_comment(id: u64, file: &str, start: u32, end: u32, body: &str, severity: Severity, last: bool) -> crate::guide::LineComment {
    crate::guide::LineComment { id, file: file.into(), side: Side::Additions, start, end, text: body.into(), severity, from_last_round: last }
}

/// Chapter 01 with its Shape sketch and door details open (the last chapter ticked).
pub fn scene_chapters(s: &mut State) {
    ready_review(s);
    set_reviewed(s, 2, true);
    let ui = &mut s.review_ui.chapters;
    ui.sketch_open.insert(0);
    ui.door_open.insert(0);
    ui.escapes_open.insert(0);
    frame::go(s, Stop::Card(0), 0);
}

/// A line composer open under `client.ts:30`, with text typed, and "+" on a hovered line.
pub fn scene_line_comment(s: &mut State) {
    use crate::mock_guide as mg;
    ready_review(s);
    show_code(s, 0);
    frame::go(s, Stop::Card(0), 0);
    let ui = &mut s.review_ui.chapters;
    ui.draft = Some(Draft { file: mg::CLIENT.into(), side: Side::Additions, start: 30, end: 30, editing: None });
    ui.draft_text = TextEdit::new("Two genuine refunds of the same amount on one payment share this key.");
    ui.draft_severity = Severity::Blocking;
    ui.hover = Some((mg::SERVICE.into(), Side::Additions, 19));
    if let Some(r) = s.review.as_mut() {
        r.line_comments.push(line_comment(9101, mg::SERVICE, 19, 19, "Nit: `receipt` could be `booked`.", Severity::Nit, true));
    }
    scene_scroll(s, "review/composer", INTO_VIEW);
}

/// A range composer over `client.ts:29–33` and a saved range comment.
pub fn scene_range_comment(s: &mut State) {
    use crate::mock_guide as mg;
    ready_review(s);
    show_code(s, 0);
    frame::go(s, Stop::Card(0), 0);
    s.review_ui.chapters.draft = Some(Draft { file: mg::CLIENT.into(), side: Side::Additions, start: 29, end: 33, editing: None });
    if let Some(r) = s.review.as_mut() {
        r.line_comments.push(line_comment(
            9102,
            mg::SERVICE,
            18,
            20,
            "If `emit` throws, the refund is booked but nobody hears about it. Should the event go through an outbox?",
            Severity::ShouldFix,
            false,
        ));
    }
    scene_scroll(s, "review/composer", INTO_VIEW);
}

/// Chapter comments on chapter 02 and its composer open in the guide column.
pub fn scene_chapter_comments(s: &mut State) {
    ready_review(s);
    if let Some(r) = s.review.as_mut() {
        r.section_comments.push(SectionComment {
            id: 9201,
            section: 1,
            text: "The ledger becoming the only store is the right call, but the PR description should say what happens while it's down.".into(),
            severity: Severity::ShouldFix,
        });
        r.section_comments.push(SectionComment { id: 9202, section: 1, text: "Love the call tree.".into(), severity: Severity::Nit });
    }
    frame::go(s, Stop::Card(1), frame::UNDERSTAND);
    open_chapter_comment(s, 1);
    s.review_ui.chapters.section_text = TextEdit::new("Gate migration 0042 on a row count of zero in `refunds`.");
    s.review_ui.chapters.section_severity = Severity::Blocking;
    scene_scroll(s, "review/card/1/comments", 0.0);
}

/// The Tests screen, with a comment on the tests.
pub fn scene_tests_card(s: &mut State) {
    ready_review(s);
    let n = s.review.as_ref().and_then(|r| r.guide.as_ref()).map_or(0, |g| g.sections.len());
    if let Some(r) = s.review.as_mut() {
        r.section_comments.push(SectionComment {
            id: 9203,
            section: n + 1,
            text: "Nothing covers the backfill or the migration.".into(),
            severity: Severity::Blocking,
        });
    }
    frame::go(s, Stop::Card(n + 1), 0);
}

/// Split diff mode with comments on both sides.
pub fn scene_split_diff(s: &mut State) {
    use crate::mock_guide as mg;
    ready_review(s);
    show_code(s, 0);
    frame::go(s, Stop::Card(0), 0);
    s.diff_mode = DiffMode::Split;
    if let Some(r) = s.review.as_mut() {
        r.line_comments.push(line_comment(9103, mg::SERVICE, 18, 18, "Should this be inside a transaction with the emit?", Severity::ShouldFix, false));
        r.line_comments.push(crate::guide::LineComment {
            id: 9104,
            file: mg::SERVICE.into(),
            side: Side::Deletions,
            start: 18,
            end: 21,
            text: "The `pending` status disappears with this: does the dashboard still filter on it?".into(),
            severity: Severity::Blocking,
            from_last_round: false,
        });
    }
    let fi = file_at(s, mg::SERVICE);
    scene_scroll(s, file_key(fi), 0.0);
}

/// Global comments on the Briefing's Global comment tab, one being written.
pub fn scene_global_comment(s: &mut State) {
    ready_review(s);
    if let Some(r) = s.review.as_mut() {
        r.global_comments.push(GlobalComment {
            id: 9301,
            text: "Please split the table drop into its own PR so it can ship a release later.".into(),
            severity: Severity::Blocking,
        });
    }
    frame::show_tab(s, frame::LeftTab::Global);
    open_global_comment(s);
    s.review_ui.chapters.global_text = TextEdit::new("Otherwise this reads well. Thanks for the call tree.");
    s.review_ui.chapters.global_severity = Severity::Nit;
}

// ---------------------------------------------------------------------------
// Headless tests

#[cfg(test)]
mod tests {
    use rune::{App, Env, Key, KeyEvent, Mods, Runtime};

    use super::*;
    use crate::mock_guide as mg;

    /// The real app on a tall window (so whole diffs are on screen), on chapter 01
    /// with its code unfolded.
    fn rt() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 3200.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            ready_review(s);
            show_code(s, 0);
            frame::go(s, Stop::Card(0), 0);
        });
        run(&mut rt, 0.2);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    fn type_text(rt: &mut Runtime<State>, s: &str) {
        rt.key(KeyEvent { key: Key::Text(s.into()), mods: Mods::default() });
        run(rt, 0.1);
    }

    fn file_index(rt: &Runtime<State>, path: &str) -> usize {
        rt.state.review.as_ref().unwrap().files.iter().position(|f| f.path == path).unwrap()
    }

    #[test]
    fn line_comment_by_clicking_and_typing() {
        let mut rt = rt();
        let fi = file_index(&rt, mg::CLIENT);
        rt.click(&gutter_key(fi, Side::Additions, 30));
        run(&mut rt, 0.2);
        let d = rt.state.review_ui.chapters.draft.clone().expect("composer opened");
        assert_eq!((d.start, d.end), (30, 30));
        assert!(rt.find("review/composer/input").is_some(), "the composer is under the line");

        rt.click("review/composer/input");
        run(&mut rt, 0.1);
        type_text(&mut rt, "Two refunds of the same amount collide here.");
        rt.click("review/composer/save");
        run(&mut rt, 0.2);

        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.line_comments.len(), 1, "the comment was saved");
        let c = &r.line_comments[0];
        assert_eq!((c.file.as_str(), c.start, c.end), (mg::CLIENT, 30, 30));
        assert_eq!(c.text, "Two refunds of the same amount collide here.");
        assert!(rt.state.review_ui.chapters.draft.is_none(), "the composer closed");
        let id = c.id;
        assert!(rt.find(&format!("review/lc/{id}")).is_some(), "the comment shows under its line");

        rt.click(&format!("review/lc/{id}/delete"));
        run(&mut rt, 0.2);
        assert!(rt.state.review.as_ref().unwrap().line_comments.is_empty());
    }

    #[test]
    fn second_click_makes_a_range() {
        let mut rt = rt();
        let fi = file_index(&rt, mg::CLIENT);
        rt.click(&gutter_key(fi, Side::Additions, 29));
        run(&mut rt, 0.2);
        rt.click(&gutter_key(fi, Side::Additions, 33));
        run(&mut rt, 0.2);
        let d = rt.state.review_ui.chapters.draft.clone().unwrap();
        assert_eq!((d.start, d.end), (29, 33));
    }

    #[test]
    fn reviewed_ticks_from_the_chapter_and_the_plan() {
        let mut rt = rt();
        rt.click("review/card/0/reviewed");
        run(&mut rt, 0.2);
        assert!(rt.state.review.as_ref().unwrap().reviewed[0]);
        rt.click("review/card/0/reviewed");
        run(&mut rt, 0.2);
        assert!(!rt.state.review.as_ref().unwrap().reviewed[0]);
        rt.update(|s, _| frame::go(s, Stop::Briefing, 0));
        run(&mut rt, 0.1);
        rt.click("review/plan/2/reviewed");
        run(&mut rt, 0.2);
        assert!(rt.state.review.as_ref().unwrap().reviewed[2], "the plan ticks too");
    }

    #[test]
    fn misread_chapter_asks_before_reviewed() {
        let mut rt = rt();
        rt.update(|s, _| {
            s.review.as_mut().unwrap().attempts.insert(
                1,
                vec![vec![crate::guide::Attempt { text: "x".into(), verdict: Some(crate::guide::JevVerdict::Contradicts) }]],
            );
            frame::go(s, Stop::Card(1), frame::UNDERSTAND);
        });
        run(&mut rt, 0.1);
        rt.click("review/card/1/reviewed");
        run(&mut rt, 0.2);
        assert!(!rt.state.review.as_ref().unwrap().reviewed[1]);
        assert_eq!(rt.state.review_ui.whiteboard.misread_confirm, Some(1));
    }

    #[test]
    fn generated_files_start_folded_but_migrations_do_not() {
        let mut rt = rt();
        let lock = file_index(&rt, mg::LOCKFILE);
        let migration = file_index(&rt, mg::MIGRATION);
        rt.update(|s, _| frame::go(s, Stop::Card(3), 0));
        run(&mut rt, 0.1);
        assert!(rt.find(&format!("review/file/{lock}/header")).is_some());
        assert!(rt.find(&format!("review/file/{lock}/body")).is_none(), "the lockfile starts folded");
        rt.click(&format!("review/file/{lock}/header"));
        run(&mut rt, 0.2);
        assert!(rt.find(&format!("review/file/{lock}/body")).is_some(), "it opens on click");

        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::READ));
        run(&mut rt, 0.1);
        assert!(rt.find(&format!("review/file/{migration}/body")).is_some(), "the migration does not");
    }

    #[test]
    fn chapter_and_global_comments() {
        let mut rt = rt();
        rt.update(|s, _| frame::go(s, Stop::Card(1), 0));
        run(&mut rt, 0.1);
        rt.click("review/card/1/comment");
        run(&mut rt, 0.2);
        rt.click("review/card/1/composer/input");
        type_text(&mut rt, "Gate 0042 on an empty table.");
        rt.click("review/card/1/composer/save");
        run(&mut rt, 0.2);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.section_comments.len(), 1);
        assert_eq!(r.section_comments[0].section, 1);

        rt.update(|s, _| frame::go(s, Stop::Briefing, 0));
        run(&mut rt, 0.1);
        rt.click("review/tab/global");
        run(&mut rt, 0.1);
        rt.click("review/global/add");
        run(&mut rt, 0.2);
        rt.click("review/global/composer/input");
        type_text(&mut rt, "Split the drop into its own PR.");
        rt.click("review/global/composer/save");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review.as_ref().unwrap().global_comments.len(), 1);
    }

    #[test]
    fn a_file_row_opens_its_code() {
        let mut rt = rt();
        let backfill = file_index(&rt, mg::BACKFILL);
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::UNDERSTAND));
        run(&mut rt, 0.1);
        rt.click(&format!("review/files/{backfill}"));
        run(&mut rt, 0.2);
        assert_eq!(frame::current(&rt.state), (Stop::Card(1), frame::READ), "the one-way chapter's code act");
        assert!(rt.find(&file_key(backfill)).is_some());
    }

    #[test]
    fn last_reviews_comment_waits_on_its_line() {
        let mut rt = rt();
        rt.update(|s, _| {
            s.review.as_mut().unwrap().carry_over = mg::pr_1482_carry_over();
            frame::go(s, Stop::Card(1), frame::READ);
        });
        run(&mut rt, 0.2);
        assert!(rt.find("review/carry/9001/inline").is_some(), "migration line 6 carries last round's blocking comment");
        rt.click("review/carry/9001/inline/keep");
        run(&mut rt, 0.2);
        let r = rt.state.review.as_ref().unwrap();
        let c = r.line_comments.iter().find(|c| c.from_last_round).expect("kept as a line comment");
        assert_eq!((c.file.as_str(), c.start), (mg::MIGRATION, 6));
        assert!(rt.find("review/carry/9001/inline").is_none(), "settled");
        assert!(rt.find(&format!("review/lc/{}", c.id)).is_some(), "it is back on its line");
    }

    #[test]
    fn chapter_pins_carry_over_and_decisions() {
        let mut rt = rt();
        let r = rt.state.review.as_ref().unwrap();
        let g = r.guide.as_ref().unwrap();
        // Chapter 01's client carries the idempotency default and the inferred error handling.
        assert_eq!(pins(r, g, 0), vec![Pin::Decision(1), Pin::Decision(3)], "no carry-over in this review");
        rt.update(|s, _| {
            s.review.as_mut().unwrap().carry_over = mg::pr_1482_carry_over();
            frame::go(s, Stop::Card(1), frame::UNDERSTAND);
        });
        run(&mut rt, 0.1);
        let r = rt.state.review.as_ref().unwrap();
        let g = r.guide.as_ref().unwrap();
        assert_eq!(pins(r, g, 1), vec![Pin::Decision(2), Pin::Deviation(0), Pin::Carry(9001)]);
        rt.click("review/pin/decision/2");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.review_ui.frame.left, frame::LeftTab::Whiteboard);
        assert_eq!(rt.state.review_ui.whiteboard.open_decision, Some(2));
    }

    /// The real app at the reference size, on `stop`.
    fn app_at(stop: Stop) -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.update(move |s, _| {
            ready_review(s);
            frame::go(s, stop, 0);
        });
        run(&mut rt, 0.2);
        rt
    }

    #[test]
    fn a_chapter_composer_takes_the_keys_so_letters_dont_navigate() {
        let mut rt = app_at(Stop::Card(1));
        rt.click("review/card/1/comment");
        run(&mut rt, 0.2);
        assert!(rt.state.review_ui.chapters.section_draft.is_some());
        // No click into the field: it has focus already, so J / W / H are text.
        type_text(&mut rt, "jwh");
        assert_eq!(rt.state.review_ui.chapters.section_text.text, "jwh");
        assert_eq!(frame::current(&rt.state), (Stop::Card(1), frame::UNDERSTAND), "still on chapter 02");
        assert_eq!(rt.state.review_ui.frame.left, frame::LeftTab::Main, "W didn't switch to the whiteboard");
    }

    #[test]
    fn the_global_composer_takes_the_keys_too() {
        let mut rt = app_at(Stop::Briefing);
        rt.update(|s, _| frame::show_tab(s, frame::LeftTab::Global));
        run(&mut rt, 0.1);
        rt.click("review/global/add");
        run(&mut rt, 0.2);
        type_text(&mut rt, "jolly");
        assert_eq!(rt.state.review_ui.chapters.global_text.text, "jolly");
        assert_eq!(frame::current(&rt.state).0, Stop::Briefing);
    }

    #[test]
    fn two_way_decisions_are_one_line_each_and_open_on_the_whiteboard() {
        let mut rt = app_at(Stop::Card(0));
        let w = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap().whiteboard.clone().unwrap();
        // Chapter 01's files carry a stated decision (0) and two nobody made (1, 3): F lists those two.
        assert_eq!(w.decisions[0].provenance, Provenance::Stated);
        assert!(rt.find("review/dr/0/skim/decision/0").is_none(), "your own call stays on the whiteboard");
        let (rect, _) = rt.presented("review/dr/0/skim/decision/1").expect("a decision row");
        assert!(rect[3] <= 30.0, "one line, got {}", rect[3]);
        // The left column doesn't repeat them as pins.
        assert!(rt.find("review/pin/decision/1").is_none());
        rt.click("review/dr/0/skim/decision/1");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.frame.left, frame::LeftTab::Whiteboard);
        assert_eq!(rt.state.review_ui.whiteboard.open_decision, Some(1));
        assert!(rt.find("review/wb/decision-body/1").is_some(), "it opens there");
    }

    #[test]
    fn the_two_way_check_fits_the_first_screen() {
        let rt = app_at(Stop::Card(0));
        let (check, _) = rt.presented("review/dr/0/check").expect("the check");
        let (foot, _) = rt.presented("review/footer").expect("the footer");
        assert!(check[1] + check[3] <= foot[1] + 0.5, "check ends at {} under the footer at {}", check[1] + check[3], foot[1]);
        let (skim, _) = rt.presented("review/dr/0/skim").unwrap();
        assert!(check[1] > skim[1], "the check follows the skim panel");
    }

    #[test]
    fn pseudocode_bands_span_the_block() {
        let rt = app_at(Stop::Card(0));
        let (block, _) = rt.presented("review/dr/0/skim/pseudo").unwrap();
        // Line 3 is `key = …  # new`.
        let (line, _) = rt.presented("review/dr/0/skim/pseudo/line/3").unwrap();
        assert!((line[0] + line[2]) > block[0] + block[2] - 3.0, "the band reaches the right edge");
    }

    #[test]
    fn mark_reviewed_anyway_from_the_footer_moves_on() {
        let mut rt = app_at(Stop::Card(1));
        rt.update(|s, tx| {
            s.review.as_mut().unwrap().attempts.insert(
                1,
                vec![vec![crate::guide::Attempt { text: "x".into(), verdict: Some(crate::guide::JevVerdict::Contradicts) }]],
            );
            frame::go(s, Stop::Card(1), frame::EXPLAIN);
            reviewed_and_next(s, 1, tx);
        });
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.whiteboard.misread_confirm, Some(1));
        rt.click("review/wb/misread/anyway");
        run(&mut rt, 0.2);
        assert!(rt.state.review.as_ref().unwrap().reviewed[1]);
        assert_eq!(frame::current(&rt.state).0, Stop::Card(2), "on to the next chapter, as Reviewed & next");

        // From the chapter's own checkbox, it ticks and stays.
        rt.update(|s, _| {
            set_reviewed(s, 1, false);
            frame::go(s, Stop::Card(1), frame::UNDERSTAND);
            toggle_reviewed(s, 1);
        });
        run(&mut rt, 0.2);
        rt.click("review/wb/misread/anyway");
        run(&mut rt, 0.2);
        assert_eq!(frame::current(&rt.state).0, Stop::Card(1));
    }

    #[test]
    fn another_chapters_composer_keeps_the_half_written_comment() {
        let mut rt = rt();
        rt.click("review/card/0/comment");
        run(&mut rt, 0.2);
        type_text(&mut rt, "Half a thought on chapter one");
        assert_eq!(
            rt.state.review_ui.chapters.section_text.text,
            "Half a thought on chapter one"
        );
        rt.update(|s, _| frame::go(s, Stop::Card(1), 0));
        run(&mut rt, 0.2);
        rt.click("review/card/1/comment");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.chapters.section_draft, Some((1, None)));
        rt.update(|s, _| frame::go(s, Stop::Card(0), 0));
        run(&mut rt, 0.2);
        rt.click("review/card/0/comment");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.chapters.section_draft, Some((0, None)));
        assert_eq!(
            rt.state.review_ui.chapters.section_text.text,
            "Half a thought on chapter one",
            "chapter one's text is back"
        );
    }
}
