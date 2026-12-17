//! The fixed review frame: "read by risk, one screen at a time".
//!
//! Under the stack bar sits the chapter bar ([`bar`]): the picker
//! ("02/03 The refunds table is copied, then dropped"), one segment tick per
//! screen and prev / next. Below it ONE card fills the rest of the window and
//! never page-scrolls: the guide on the left (tabs: Briefing or Chapter,
//! Whiteboard, Last review, and on the Briefing PR evidence and Global
//! comment), the work on the right, and a footer with Prev and the screen's
//! forward action. Only the panes inside the card scroll.
//!
//! Screens ([`screens`]): the Briefing (1), each chapter (a two-way door is
//! 1 screen; a one-way door with a deep read gets acts: Understand, Read the
//! code, Explain it), Everything else (1) and Tests (1). Defend it stays a
//! dialog, opened from the picker, the Briefing and the whiteboard tab.
//!
//! Below [`TWO_COLUMN_FROM`] the card stacks into one column: one tab strip
//! holds the guide's tabs and the work's (the acts stay), and the ticks become
//! a hairline under the chapter bar.
//!
//! Keys ([`on_key`], routed by `app::on_key`): J / K chapter, H / L screen,
//! W the whiteboard tab, Esc the Briefing.

pub mod bar;

use std::collections::{BTreeMap, BTreeSet};

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Keybind, Kit, ScrollBar};

use super::{briefing, chapters, deep_read, dialogs, memory, whiteboard};
use crate::guide::{DoorKind, Guide, Review, ReviewStatus};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

/// The acts of a one-way chapter.
pub const UNDERSTAND: usize = 0;
pub const READ: usize = 1;
pub const EXPLAIN: usize = 2;

/// The guide column of the two-column card.
pub const LEFT_W: f32 = 440.0;
/// The card goes two-column from this width (below it, one column).
pub const TWO_COLUMN_FROM: f32 = 940.0;
/// Header row of each column (tabs, act strip, "The plan").
const HEAD_H: f32 = size::PANE_HEADER_H;
/// The card footer (Prev, forward action).
const FOOT_H: f32 = 52.0;
/// The footer in one column, where every point of height counts.
const FOOT_H_COMPACT: f32 = 46.0;
/// How far an inner pane's scrollable edge fades.
const PANE_FADE: f32 = 28.0;

/// Where the reader is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stop {
    /// Title, intent, overview and the plan.
    #[default]
    Briefing,
    /// A card: chapter `i` (`< sections.len()`), Everything else (`= len`), Tests (`len + 1`).
    Card(usize),
}

/// The guide column's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LeftTab {
    /// "Briefing" on the Briefing, "Chapter" on a chapter.
    #[default]
    Main,
    Whiteboard,
    LastReview,
    /// Briefing only.
    Evidence,
    /// Comments on the whole change (every stop: guided-review opens it from anywhere).
    Global,
}

#[derive(Default)]
pub struct FrameUi {
    pub stop: Stop,
    /// The act each one-way chapter was left on.
    pub acts: BTreeMap<usize, usize>,
    /// Every (card, act) screen the reader has had on show: an act strip tick
    /// is earned by reading, not by jumping past it.
    pub visited: BTreeSet<(usize, usize)>,
    pub left: LeftTab,
    /// One-column card: the guide tab shows instead of the work.
    pub show_left: bool,
    /// The chapter picker is open.
    pub picker_open: bool,
    /// Width of the card last laid out (0 before the first layout: two columns).
    pub card_w: f32,
    /// The forward button took focus when this review's frame first showed.
    pub ready_focused: bool,
    /// Keep the choice of chapter exercises or full diff with this guide. Unset: the demo opens
    /// on the full diff, a real guide on its chapter steps (its Briefing lists the chapters).
    pub show_steps: Option<bool>,
}

// ---------------------------------------------------------------------------
// Model

fn ready_guide(s: &State) -> Option<&Guide> {
    s.review.as_ref().filter(|r| r.status == ReviewStatus::Ready).and_then(|r| r.guide.as_ref())
}

pub fn door_of(g: &Guide, ci: usize) -> Option<DoorKind> {
    g.sections.get(ci)?.door.as_ref().map(|d| d.kind)
}

/// A two-way chapter reads from its pseudocode and the whiteboard's decisions,
/// with the code folded, only when the guide has one of them (a local review's
/// guide has neither, so its code is open). Mirrors `deep_read::two_way_panel`.
pub fn skims(g: &Guide, ci: usize) -> bool {
    door_of(g, ci) == Some(DoorKind::TwoWay) && (g.sections.get(ci).is_some_and(|sec| sec.deep_read.is_some()) || g.whiteboard.is_some())
}

/// Screens a card takes: a one-way chapter with a deep read gets Understand
/// and Read the code, plus Explain it when it has written prompts.
pub fn acts_of(g: &Guide, ci: usize) -> usize {
    match (door_of(g, ci), g.sections.get(ci).and_then(|sec| sec.deep_read.as_ref())) {
        (Some(DoorKind::OneWay), Some(dr)) => {
            if dr.prompts.is_empty() {
                2
            } else {
                3
            }
        }
        _ => 1,
    }
}

/// The Briefing, then every card.
pub fn stops(g: &Guide) -> Vec<Stop> {
    std::iter::once(Stop::Briefing).chain(chapters::card_list(g).into_iter().map(Stop::Card)).collect()
}

/// Every screen in reading order: (stop, act).
pub fn screens(g: &Guide) -> Vec<(Stop, usize)> {
    let mut out = Vec::new();
    for st in stops(g) {
        let n = match st {
            Stop::Briefing => 1,
            Stop::Card(ci) => acts_of(g, ci),
        };
        for a in 0..n {
            out.push((st, a));
        }
    }
    out
}

/// The screen on show. A stop the guide no longer has falls back to the Briefing.
pub fn current(s: &State) -> (Stop, usize) {
    let ui = &s.review_ui.frame;
    let Some(g) = ready_guide(s) else { return (Stop::Briefing, 0) };
    match ui.stop {
        Stop::Card(ci) if chapters::card_list(g).contains(&ci) => {
            let n = acts_of(g, ci);
            (ui.stop, ui.acts.get(&ci).copied().unwrap_or(0).min(n - 1))
        }
        _ => (Stop::Briefing, 0),
    }
}

pub fn is_compact(s: &State) -> bool {
    let w = s.review_ui.frame.card_w;
    w > 0.0 && w < TWO_COLUMN_FROM
}

fn offers_full_diff(s: &State) -> bool {
    !is_compact(s) && match s.settings.review_layout {
        ReviewLayout::Paired => crate::views::pull_requests::guided::paired_review(s),
        ReviewLayout::SideBySide => true,
        ReviewLayout::Shortcut => false,
    }
}

pub(super) fn showing_full_diff(s: &State) -> bool {
    offers_full_diff(s) && !shows_steps(s)
}

/// The work column shows the chapter steps (when the full diff is offered beside the guide).
pub(super) fn shows_steps(s: &State) -> bool {
    let real = s.review.as_ref().is_some_and(|r| r.real.is_some());
    s.review_ui.frame.show_steps.unwrap_or(real)
}

/// The guide tabs this stop has.
pub fn left_tabs(s: &State, r: &Review, g: &Guide, stop: Stop) -> Vec<LeftTab> {
    let mut out = vec![LeftTab::Main];
    if g.whiteboard.is_some() {
        out.push(LeftTab::Whiteboard);
    }
    if !r.carry_over.is_empty() {
        out.push(LeftTab::LastReview);
    }
    if stop == Stop::Briefing && dialogs::evidence_of(s).is_some() {
        out.push(LeftTab::Evidence);
    }
    out.push(LeftTab::Global);
    out
}

/// The guide tab on show (one this stop has).
pub fn left_tab(s: &State, r: &Review, g: &Guide, stop: Stop) -> LeftTab {
    let t = s.review_ui.frame.left;
    if left_tabs(s, r, g, stop).contains(&t) { t } else { LeftTab::Main }
}

// ---------------------------------------------------------------------------
// Navigation

/// Show `stop` on act `act`, with the work in view.
pub fn go(s: &mut State, stop: Stop, act: usize) {
    let n = ready_guide(s).map(|g| g.sections.len());
    let ui = &mut s.review_ui.frame;
    ui.stop = stop;
    ui.picker_open = false;
    ui.show_left = false;
    if stop != Stop::Briefing && ui.left == LeftTab::Evidence {
        ui.left = LeftTab::Main;
    }
    if let Stop::Card(ci) = stop {
        ui.acts.insert(ci, act);
        ui.visited.insert((ci, act));
        if n.is_some_and(|n| ci < n) {
            super::set_active_chapter(s, ci);
        }
    }
}

/// Show `stop` on the act it was left on.
pub fn go_stop(s: &mut State, stop: Stop) {
    let act = match stop {
        Stop::Card(ci) => s.review_ui.frame.acts.get(&ci).copied().unwrap_or(0),
        Stop::Briefing => 0,
    };
    leave_tab(s, stop);
    let first = first_visit(s, stop);
    go(s, stop, act);
    open_on_chapter_tab(s, first);
}

/// `stop` is a chapter the reader has not had on show yet.
fn first_visit(s: &State, stop: Stop) -> bool {
    let chapters = ready_guide(s).map_or(0, |g| g.sections.len());
    matches!(stop, Stop::Card(ci) if ci < chapters && !s.review_ui.frame.acts.contains_key(&ci))
}

/// One column, a chapter's first showing: its narrative, door and tick are on
/// the "Chapter" tab, so start there (wide, they sit beside the work anyway).
fn open_on_chapter_tab(s: &mut State, first: bool) {
    let ui = &mut s.review_ui.frame;
    if first && is_compact_w(ui.card_w) && ui.left != LeftTab::Whiteboard {
        ui.left = LeftTab::Main;
        ui.show_left = true;
    }
}

/// Moving to another stop opens it on its own tab: a chapter's narrative,
/// tick and pins are on "Chapter". Only the whiteboard stays beside the work.
fn leave_tab(s: &mut State, to: Stop) {
    let ui = &mut s.review_ui.frame;
    if ui.stop != to && ui.left != LeftTab::Whiteboard {
        ui.left = LeftTab::Main;
    }
}

/// Whether act `a` of card `ci` has been on show (or the chapter is ticked).
pub fn act_visited(s: &State, ci: usize, a: usize) -> bool {
    s.review_ui.frame.visited.contains(&(ci, a))
        || s.review.as_ref().is_some_and(|r| r.reviewed.get(ci).copied().unwrap_or(false))
}

/// The reader still has chapters to read: some chapter is unticked and the
/// card's forward action is a reading step (not Defend it). While this holds
/// the card's forward button is the screen's primary action, and the
/// header's Approve / Post review stay neutral.
pub fn reading_on(s: &State) -> bool {
    let Some(r) = s.review.as_ref() else { return false };
    let Some(g) = ready_guide(s) else { return false };
    if matches!(r.submitted, Some(crate::guide::Submitted::Posted { .. })) {
        return false;
    }
    let unread = (0..g.sections.len()).any(|ci| !r.reviewed.get(ci).copied().unwrap_or(false));
    unread && forward(s).is_some_and(|f| !matches!(f, Forward::DefendIt | Forward::Finish))
}

/// J / K: the next (`1`) or previous (`-1`) stop.
pub fn step_stop(s: &mut State, delta: i32) {
    let Some(g) = ready_guide(s) else { return };
    let list = stops(g);
    let (stop, _) = current(s);
    let at = list.iter().position(|x| *x == stop).unwrap_or(0) as i32;
    let next = (at + delta).clamp(0, list.len() as i32 - 1) as usize;
    if list[next] != stop {
        go_stop(s, list[next]);
    }
}

/// H / L and the footer's Prev: the next (`1`) or previous (`-1`) screen.
pub fn step_screen(s: &mut State, delta: i32) {
    if showing_full_diff(s) {
        return step_stop(s, delta);
    }
    let Some(g) = ready_guide(s) else { return };
    let list = screens(g);
    let now = current(s);
    let at = list.iter().position(|x| *x == now).unwrap_or(0) as i32;
    let next = (at + delta).clamp(0, list.len() as i32 - 1) as usize;
    if list[next] != now {
        leave_tab(s, list[next].0);
        let first = first_visit(s, list[next].0);
        go(s, list[next].0, list[next].1);
        open_on_chapter_tab(s, first);
    }
}

/// The stop after `stop`, if any.
fn next_stop(g: &Guide, stop: Stop) -> Option<Stop> {
    let list = stops(g);
    let at = list.iter().position(|x| *x == stop)?;
    list.get(at + 1).copied()
}

/// The quiz has questions still to answer.
fn quiz_left(g: &Guide, r: &Review) -> bool {
    g.whiteboard.as_ref().is_some_and(|w| {
        let sc = whiteboard::quiz_score(w, &r.quiz_answers);
        sc.total > 0 && sc.answered < sc.total
    })
}

/// The end of the guide: the header's next step, when there is one.
fn finish(s: &State, r: &Review) -> Option<Forward> {
    super::shell_header::submit_target(s, r).map(|_| Forward::Finish)
}

/// What the footer's forward button does on this screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forward {
    /// Briefing → the first card.
    StartReading,
    /// A one-way chapter's next act.
    NextAct(usize),
    /// Tick the chapter and move on.
    ReviewedAndNext,
    /// Tick the last chapter (nothing comes after it).
    MarkReviewed,
    /// Move on (already reviewed, or not a chapter).
    Next,
    /// The end of the guide: open the quiz.
    DefendIt,
    /// The end of the guide, the quiz done (or none): the header's next step,
    /// Approve / Post review / Send feedback (fable-interaction 7).
    Finish,
}

pub fn forward(s: &State) -> Option<Forward> {
    let r = s.review.as_ref()?;
    let g = ready_guide(s)?;
    let (stop, act) = current(s);
    let next = next_stop(g, stop);
    Some(match stop {
        Stop::Briefing => {
            next?;
            Forward::StartReading
        }
        Stop::Card(ci) if ci < g.sections.len() => {
            if act + 1 < acts_of(g, ci) {
                Forward::NextAct(act + 1)
            } else if !r.reviewed.get(ci).copied().unwrap_or(false) {
                if next.is_some() || quiz_left(g, r) { Forward::ReviewedAndNext } else { Forward::MarkReviewed }
            } else if next.is_some() {
                Forward::Next
            } else if quiz_left(g, r) {
                Forward::DefendIt
            } else {
                return finish(s, r);
            }
        }
        Stop::Card(_) => {
            if next.is_some() {
                Forward::Next
            } else if quiz_left(g, r) {
                Forward::DefendIt
            } else {
                return finish(s, r);
            }
        }
    })
}

/// The footer's forward button ("Start reading", "Read the code →",
/// "Reviewed & next", …).
pub fn primary(s: &mut State, tx: &mut Tx) {
    let Some(f) = forward(s) else { return };
    let (stop, _) = current(s);
    match f {
        Forward::StartReading | Forward::Next => step_stop(s, 1),
        Forward::NextAct(a) => go(s, stop, a),
        Forward::ReviewedAndNext | Forward::MarkReviewed => {
            if let Stop::Card(ci) = stop {
                chapters::reviewed_and_next(s, ci, tx);
            }
        }
        Forward::DefendIt => whiteboard::open_quiz(s),
        Forward::Finish => super::shell_header::submit(s, tx),
    }
}

/// W: the whiteboard tab, or back to the stop's own tab.
pub fn toggle_whiteboard(s: &mut State) {
    if ready_guide(s).is_none_or(|g| g.whiteboard.is_none()) {
        return;
    }
    let ui = &mut s.review_ui.frame;
    if ui.left == LeftTab::Whiteboard && (ui.show_left || !is_compact_w(ui.card_w)) {
        ui.left = LeftTab::Main;
        ui.show_left = false;
    } else {
        ui.left = LeftTab::Whiteboard;
        ui.show_left = true;
    }
}

fn is_compact_w(w: f32) -> bool {
    w > 0.0 && w < TWO_COLUMN_FROM
}

/// Pick a guide tab (in one column it shows instead of the work).
pub fn show_tab(s: &mut State, t: LeftTab) {
    let ui = &mut s.review_ui.frame;
    ui.left = t;
    ui.show_left = true;
}

/// One column: show the work (the acts, the plan, the code).
pub fn show_work(s: &mut State) {
    s.review_ui.frame.show_left = false;
}

/// Nothing else wants the keys: no dialog, quiz or confirm is open.
fn keys_free(s: &State) -> bool {
    s.route == Route::Review
        && ready_guide(s).is_some()
        && s.review.as_ref().is_some_and(|r| r.submitted.is_none() || matches!(r.submitted, Some(crate::guide::Submitted::Posted { .. })))
        && s.review_ui.dialogs.open == dialogs::Open::None
        && !s.review_ui.whiteboard.quiz_open
        && s.review_ui.whiteboard.misread_confirm.is_none()
}

/// The review's own keys (`app::on_key` routes here): J / K chapter, H / L
/// screen, W whiteboard, Esc Briefing. A focused field gets its keys first.
pub fn on_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if !keys_free(s) || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    match &ev.key {
        Key::Text(t) if !ev.mods.shift => match t.as_str() {
            "j" => step_stop(s, 1),
            "k" => step_stop(s, -1),
            "l" => step_screen(s, 1),
            "h" => step_screen(s, -1),
            "w" => toggle_whiteboard(s),
            _ => return false,
        },
        Key::Escape if !ev.mods.shift => {
            let ui = &s.review_ui.frame;
            if ui.picker_open {
                s.review_ui.frame.picker_open = false;
            } else if current(s).0 == Stop::Briefing && (ui.left == LeftTab::Main || !ui.show_left && is_compact_w(ui.card_w)) {
                return false;
            } else {
                go(s, Stop::Briefing, 0);
                s.review_ui.frame.left = LeftTab::Main;
            }
        }
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------------------
// View

/// The chapter bar and the card, for a Ready review.
pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let Some(r) = s.review.as_ref() else { return col().key("review/frame") };
    let Some(g) = r.guide.as_ref() else { return col().key("review/frame") };
    let compact = is_compact(s);
    // Sides match the stack bar's gutter; top and bottom are tighter, since
    // every point of height goes to the panes (the chapter bar sits just above).
    let (pad, pad_y) = if compact { (12.0, 8.0) } else { (20.0, 12.0) };
    let card = if compact { one_column(s, r, g, k) } else { two_columns(s, r, g, k) };
    let card = card.on_layout(|s: &mut State, rect: [f32; 4]| {
        let w = rect[2];
        if (s.review_ui.frame.card_w - w).abs() > 0.5 {
            s.review_ui.frame.card_w = w;
        }
    });

    let mut area = col().key("review/frame/area").w_full().grow(1.0).min_h(0.0).px(pad).py(pad_y).child(card);
    for m in markers(s) {
        area = area.child(m);
    }
    col()
        .key("review/frame")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(bar::view(s, r, g, k, layer))
        .child(area)
}

/// Zero-size elements that act once mounted: follow a ref chip's reveal, and
/// scroll a part of the card into view (scenes, reveals).
fn markers(s: &State) -> Vec<El> {
    let mut out = Vec::new();
    if !s.review_ui.frame.ready_focused {
        // A review that becomes ready puts the keyboard on its one next step
        // ("Start reading"), not wherever focus was left (fable-interaction 20).
        out.push(el().key("review/frame/ready-focus").size(0.0, 0.0).on_mount(|s: &mut State, tx: &mut Tx| {
            s.review_ui.frame.ready_focused = true;
            tx.focus("review/footer/next", false);
        }));
    }
    let ui = &s.review_ui.chapters;
    if let Some((_, cr)) = s.review_ui.whiteboard.revealed.as_ref() {
        let id = (cr.file.clone(), cr.start, cr.end);
        if ui.seen_reveal.as_ref() != Some(&id) {
            out.push(
                el().key(format!("review/frame/reveal/{}:{}-{}", cr.file, cr.start, cr.end))
                    .size(0.0, 0.0)
                    .on_mount(|s: &mut State, tx: &mut Tx| chapters::follow_reveal(s, tx)),
            );
        }
    }
    if let Some((target, at)) = ui.scroll_to.clone().filter(|_| s.review_ui.frame.card_w > 0.0) {
        out.push(el().key(format!("review/frame/scroll-to/{target}")).size(0.0, 0.0).on_mount(
            move |s: &mut State, tx: &mut Tx| {
                s.review_ui.chapters.scroll_to = None;
                if at == chapters::INTO_VIEW {
                    tx.scroll_into_view(target.clone());
                } else {
                    tx.scroll_key_to(target.clone(), at);
                }
            },
        ));
    }
    out
}

/// A screen's id in keys, so each screen's panes start at the top.
fn screen_id(stop: Stop, act: usize) -> String {
    match stop {
        Stop::Briefing => "briefing".into(),
        Stop::Card(ci) => format!("{ci}.{act}"),
    }
}

fn card_frame(key: &str, row_: bool) -> El {
    let m = colors();
    let base = if row_ { row().items_stretch() } else { col() };
    base.key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .border_layout()
        .fill(m.surface)
        .clip_rounded(size::RADIUS_LG)
}

/// An inner pane: the only thing in the card that scrolls. The edge it can
/// scroll towards fades out, and the kit scroll bar shows how far there is to go,
/// so a cut-off row reads as "more below", not as a glitch.
/// It reopens where the reader left it ([`super::remember_scroll`], on the
/// viewport before the scroll bar wraps it).
fn scroll_pane(key: String, content: El, k: &Kit) -> El {
    let pane = col()
        .key(key.clone())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(PANE_FADE)
        .scroll_margin(PANE_FADE)
        .child(content.w_full());
    super::remember_scroll(&key, pane).scroll_bar(k)
}

/// The left pane's key: the whiteboard keeps one pane (and so its scroll) across
/// screens, since it is meant to sit beside the code while the reader steps on.
fn left_pane_key(id: &str, tab: LeftTab) -> String {
    match tab {
        LeftTab::Whiteboard => "review/left/scroll/wb".into(),
        _ => format!("review/left/scroll/{id}/{tab:?}"),
    }
}

/// The guide column's width. The Briefing's guide carries the title, the
/// overview and Look here first, so it gets about half the card (F: 572 of
/// 1180 at 1440); a chapter's guide is narrower (F: 424) so the work has room.
pub fn left_w(s: &State, stop: Stop) -> f32 {
    let w = s.review_ui.frame.card_w;
    if w <= 0.0 {
        return LEFT_W;
    }
    match stop {
        Stop::Briefing => (w * 0.49).clamp(LEFT_W, 620.0),
        Stop::Card(_) => (w * 0.373).clamp(400.0, 520.0),
    }
}

/// The work column's width (two columns), or `None` before the first layout.
fn work_w(s: &State, stop: Stop) -> Option<f32> {
    let w = s.review_ui.frame.card_w;
    (w > 0.0 && !is_compact(s)).then(|| w - left_w(s, stop))
}

/// The work column is too narrow for the act strip's hint and the footer's
/// caption (about 1000–1200pt windows): they give way to what they describe.
fn work_is_tight(s: &State, stop: Stop) -> bool {
    work_w(s, stop).is_some_and(|w| w < 660.0)
}

fn two_columns(s: &State, r: &Review, g: &Guide, k: &Kit) -> El {
    let m = colors();
    let (stop, act) = current(s);
    let id = screen_id(stop, act);
    let tab = left_tab(s, r, g, stop);
    let lw = left_w(s, stop);

    let mut tabs = tab_strip("review/tabs");
    for t in left_tabs(s, r, g, stop) {
        if t == LeftTab::Global {
            // An action, not a view of the guide: set apart at the right (F a).
            tabs = tabs.child(spacer().min_w(8.0));
        }
        tabs = tabs.child(left_tab_button(s, r, g, stop, t, tab == t, k));
    }
    let mut left = col()
        .key("review/left")
        .w(lw)
        .min_w(lw)
        .min_h(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(
            // Clipped, and scrolls sideways if the tabs ever outgrow the column.
            row()
                .key("review/tabs-wrap")
                .w_full()
                .h(HEAD_H)
                .min_h(HEAD_H)
                .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
                .child(col().grow(1.0).min_w(0.0).h_full().scroll_x().scroll_edge_fade(16.0).child(tabs.h_full())),
        )
        .child(scroll_pane(left_pane_key(&id, tab), left_content(s, r, g, stop, tab, k), k));
    if tab == LeftTab::Whiteboard {
        if let Some(f) = whiteboard::column_footer(s, k) {
            // One footer line across the card: the same height and top rule as the work's.
            left = left.child(f.min_h(FOOT_H).h(FOOT_H).py(5.0));
        }
    }

    if showing_full_diff(s) {
        return card_frame("review/card", true).child(left).child(full_diff(s, r, g, stop, k));
    }

    let right = col()
        .key("review/work")
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(work_head(s, r, g, stop, act, k))
        .child(scroll_pane(format!("review/work/scroll/{id}"), work_content(s, r, g, stop, act, k), k))
        .child(footer(s, r, g, stop, act, false, k));

    card_frame("review/card", true).child(left).child(right)
}

/// The same commentable file cards as the chapter reader, without summaries or
/// omitted chapters. Keep the current chapter's files together at the top.
fn full_diff(s: &State, r: &Review, g: &Guide, stop: Stop, k: &Kit) -> El {
    let m = colors();
    let paths = match stop {
        Stop::Briefing => Vec::new(),
        Stop::Card(ci) => chapters::card_files(g, ci),
    };
    let mut files: Vec<_> = r.files.iter().collect();
    files.sort_by_key(|file| paths.iter().position(|(path, _)| path == &file.path).unwrap_or(usize::MAX));
    let mut patch = col().w_full().padding(14.0).gap(14.0);
    for file in files {
        patch = patch.child(chapters::lines::file_card(s, &file.path, None, k));
    }
    let heading = row().key("review/full-diff/head").w_full().h(HEAD_H).px(16.0).center_y().gap(8.0)
        .border_sides([0., 0., 1., 0.], m.border)
        .child(ui::icon(&icons::FILE_DIFF, m.fg_muted))
        .child(text("Full diff").font(ty::LABEL_SEMIBOLD).color(m.fg))
        .children(ui::count_chip(r.files.len()))
        .child(spacer())
        .child(text(if paths.is_empty() { "All changed files" } else { "Chapter files first" }).font(ty::LABEL).color(m.fg_muted));
    let last = stops(g).last() == Some(&stop);
    let nav = row().key("review/full-diff/nav").w_full().h(FOOT_H).px(14.0).center_y().gap(8.0)
        .border_sides([1., 0., 0., 0.], m.border)
        .child(Button::new("Previous").disabled(stop == Stop::Briefing)
            .on_press(|s: &mut State| step_stop(s, -1)).build(k).key("review/footer/prev"))
        .child(spacer())
        .child(Button::new(if last { "Show steps" } else if stop == Stop::Briefing { "Start reading" } else { "Next chapter" })
            .on_press(move |s: &mut State| {
                if last { s.review_ui.frame.show_steps = Some(true); } else { step_stop(s, 1); }
            }).build(k).key("review/footer/next"));
    col().key("review/full-diff").grow(1.0).w(0.0).min_w(0.0).min_h(0.0)
        .child(heading)
        .child(scroll_pane(format!("review/full-diff/scroll/{stop:?}"), patch, k))
        .child(nav)
}

fn one_column(s: &State, r: &Review, g: &Guide, k: &Kit) -> El {
    let (stop, act) = current(s);
    let id = screen_id(stop, act);
    let tab = left_tab(s, r, g, stop);
    let show_left = s.review_ui.frame.show_left;

    let mut tabs = tab_strip("review/tabs");
    let work_tabs = work_tab_buttons(s, g, stop, act, !show_left, k);
    if stop == Stop::Briefing {
        // The plan first: the Briefing's work is where reading starts.
        for w in work_tabs {
            tabs = tabs.child(w);
        }
        for t in left_tabs(s, r, g, stop) {
            tabs = tabs.child(left_tab_button(s, r, g, stop, t, show_left && tab == t, k));
        }
    } else {
        tabs = tabs.child(left_tab_button(s, r, g, stop, LeftTab::Main, show_left && tab == LeftTab::Main, k));
        for w in work_tabs {
            tabs = tabs.child(w);
        }
        for t in left_tabs(s, r, g, stop).into_iter().skip(1) {
            tabs = tabs.child(left_tab_button(s, r, g, stop, t, show_left && tab == t, k));
        }
    }
    let strip = row()
        .key("review/tabs-wrap")
        .w_full()
        .h(HEAD_H)
        .min_h(HEAD_H)
        .border_sides([0.0, 0.0, 1.0, 0.0], colors().border)
        .child(col().grow(1.0).min_w(0.0).h_full().scroll_x().scroll_edge_fade(16.0).child(tabs.h_full()));

    let body = if show_left {
        scroll_pane(left_pane_key(&id, tab), left_content(s, r, g, stop, tab, k), k)
    } else {
        scroll_pane(format!("review/work/scroll/{id}"), work_content(s, r, g, stop, act, k), k)
    };
    // One column has no room for the whiteboard's own footer bar: its Defend it
    // moves into the card footer (see `footer`).
    card_frame("review/card", false).child(strip).child(body).child(footer(s, r, g, stop, act, true, k))
}

// ----- Tabs

/// The tab labels start on the guide's 24pt text inset (22 + the tab's own 2).
fn tab_strip(key: &str) -> El {
    row().key(key.to_owned()).h(HEAD_H).min_h(HEAD_H).px(22.0).gap(14.0).items_stretch()
}

/// One underline tab: label, optional count and dot; the active one is ink with a 2pt rule.
/// An amber dot marks an unresolved item. The accent marks the primary action.
fn tab_el(key: String, label: &str, count: Option<String>, dot: bool, active: bool, k: &Kit) -> El {
    tab_el_icon(key, None, label, true, count, dot, active, k)
}

/// [`tab_el`] led by `icon`; with `show_label` off only the icon shows (the
/// label stays its name and tooltip), for a tab in a narrow guide column.
#[allow(clippy::too_many_arguments)]
fn tab_el_icon(
    key: String,
    icon: Option<&'static rune::Icon>,
    label: &str,
    show_label: bool,
    count: Option<String>,
    dot: bool,
    active: bool,
    k: &Kit,
) -> El {
    let m = colors();
    let ink = if active { m.fg } else { m.fg_muted };
    let mut inner = row().gap(6.0).center_y();
    if let Some(i) = icon {
        inner = inner.child(rune::icon(i, if show_label { 13.0 } else { 15.0 }).color(ink));
    }
    if show_label || icon.is_none() {
        inner = inner.child(text(label.to_owned()).font(if active { ty::LABEL_MEDIUM } else { ty::LABEL }).color(ink).nowrap());
    }
    if let Some(c) = count {
        inner = inner.child(text(c).font(ty::COUNT).color(m.fg_muted));
    }
    if dot {
        inner = inner.child(el().size(5.0, 5.0).radius(2.5).fill(m.warning));
    }
    let mut t = row()
        .key(key)
        .role("tab")
        .label(label.to_owned())
        .checked(active)
        .center_y()
        .px(2.0);
    if !show_label {
        t = t.help(label.to_owned());
    }
    let t = t
        .border_sides([0.0, 0.0, 2.0, 0.0], if active { m.fg } else { rune::Color::TRANSPARENT })
        .child(inner);
    whiteboard::atoms::keyable(t, k)
}

fn left_tab_button(s: &State, r: &Review, g: &Guide, stop: Stop, t: LeftTab, active: bool, k: &Kit) -> El {
    let pending = r.carry_over.iter().filter(|e| e.decision == crate::guide::CarryDecision::Pending).count();
    let (key, label, count, dot): (&str, String, Option<String>, bool) = match t {
        LeftTab::Main => (
            "main",
            match stop {
                Stop::Briefing => "Briefing".into(),
                Stop::Card(ci) if ci < g.sections.len() => "Chapter".into(),
                Stop::Card(ci) => r.card_title(ci).unwrap_or_else(|| "Files".into()),
            },
            None,
            false,
        ),
        LeftTab::Whiteboard => ("whiteboard", "Whiteboard".into(), None, false),
        LeftTab::LastReview => ("last-review", "Last review".into(), (pending > 0).then(|| pending.to_string()), pending > 0),
        LeftTab::Evidence => (
            "evidence",
            "PR evidence".into(),
            dialogs::evidence_of(s).map(|e| e.images.len()).filter(|n| *n > 0).map(|n| n.to_string()),
            false,
        ),
        LeftTab::Global => (
            "global",
            "Global comment".into(),
            (!r.global_comments.is_empty()).then(|| r.global_comments.len().to_string()),
            false,
        ),
    };
    let icon = (t == LeftTab::Global).then_some(&icons::MESSAGE_SQUARE);
    // A chapter's guide column has no room for the words beside its own tabs.
    let show_label = t != LeftTab::Global || stop == Stop::Briefing || is_compact(s);
    let label = if show_label { label } else { "Comment on the whole change".into() };
    tab_el_icon(format!("review/tab/{key}"), icon, &label, show_label, count, dot, active, k).on_press(move |s: &mut State| show_tab(s, t))
}

/// One column: the work's own tabs (the plan, the acts, the door, the files).
fn work_tab_buttons(s: &State, g: &Guide, stop: Stop, act: usize, work_shown: bool, k: &Kit) -> Vec<El> {
    match stop {
        Stop::Briefing => vec![tab_el("review/tab/work".into(), "Plan", None, false, work_shown, k).on_press(show_work)],
        Stop::Card(ci) if acts_of(g, ci) > 1 => (0..acts_of(g, ci))
            .map(|a| {
                let (label, _) = act_label(a, true);
                let done = act < a;
                let _ = done;
                tab_el(format!("review/act/{a}"), &format!("{} {label}", a + 1), act_meta(s, g, ci, a), false, work_shown && act == a, k)
                    .on_press(move |s: &mut State| go(s, Stop::Card(ci), a))
            })
            .collect(),
        Stop::Card(ci) => {
            let label = match door_of(g, ci) {
                Some(DoorKind::TwoWay) => "Two-way door",
                _ => "Files",
            };
            vec![tab_el("review/tab/work".into(), label, None, false, work_shown, k).on_press(show_work)]
        }
    }
}

/// (label, short label) of an act.
fn act_label(a: usize, short: bool) -> (&'static str, &'static str) {
    match a {
        UNDERSTAND => ("Understand", "Understand"),
        READ => (if short { "Read" } else { "Read the code" }, "Read"),
        _ => (if short { "Explain" } else { "Explain it" }, "Explain"),
    }
}

/// "2 files" under Read the code, "1/2" answered under Explain it.
fn act_meta(s: &State, g: &Guide, ci: usize, a: usize) -> Option<String> {
    let r = s.review.as_ref()?;
    let sec = g.sections.get(ci)?;
    match a {
        READ => Some(if sec.diffs.len() == 1 { "1 file".into() } else { format!("{} files", sec.diffs.len()) }),
        EXPLAIN => {
            let n = sec.deep_read.as_ref().map_or(0, |d| d.prompts.len());
            let done = r.attempts.get(&ci).map_or(0, |v| v.iter().filter(|a| !a.is_empty()).count());
            Some(format!("{done}/{n}"))
        }
        _ => None,
    }
}

// ----- Left column

fn left_content(s: &State, r: &Review, g: &Guide, stop: Stop, tab: LeftTab, k: &Kit) -> El {
    let fallback = || match stop {
        Stop::Briefing => briefing::left(s, r, g, k),
        Stop::Card(ci) if ci < g.sections.len() => chapters::chapter_left(s, r, g, ci, k),
        Stop::Card(ci) => chapters::card_left(s, r, g, ci, k),
    };
    match tab {
        LeftTab::Main => fallback(),
        LeftTab::Whiteboard => whiteboard::column(s, k).unwrap_or_else(fallback),
        LeftTab::LastReview => memory::column(s, k).unwrap_or_else(fallback),
        LeftTab::Evidence => dialogs::pr_evidence_column(s, k).unwrap_or_else(fallback),
        LeftTab::Global => chapters::global_column(s, r, k),
    }
}

// ----- Work column

fn work_head(s: &State, r: &Review, g: &Guide, stop: Stop, act: usize, k: &Kit) -> El {
    let m = colors();
    let head = row()
        .key("review/work/head")
        .w_full()
        .h(HEAD_H)
        .min_h(HEAD_H)
        .px(20.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border);
    // Every child is keyed: the head is one element across stops, and its
    // children differ (3 or 4, the act strip's tabs) from one stop to the next.
    let title = |icon: &'static rune::Icon, tint: rune::Color, t: &str| {
        row()
            .key("title")
            .gap(8.0)
            .center_y()
            .child(rune::icon(icon, 14.0).color(tint))
            .child(text(t.to_owned()).font(ty::LABEL_MEDIUM).color(m.fg).nowrap())
    };
    match stop {
        Stop::Briefing => {
            let n = g.sections.len();
            head.child(title(&icons::LIST_CHECKS, m.fg_muted, "The plan"))
                .child(spacer().key("spacer"))
                .child(text(format!("{}/{n} reviewed", r.reviewed_count())).font(ty::META).color(m.fg_muted).key("count"))
        }
        Stop::Card(ci) if acts_of(g, ci) > 1 => act_strip(s, r, g, ci, act, k, head),
        Stop::Card(ci) if door_of(g, ci) == Some(DoorKind::TwoWay) => {
            let shown = r.code_shown.contains(&ci);
            head.child(title(&whiteboard::atoms::SHIELD_CHECK, m.success, "Two-way door"))
                .child(
                    text(if !skims(g, ci) {
                        // No pseudocode and no whiteboard (a local review): the code is the read.
                        "Cheap to undo: a skim of the code is enough."
                    } else if shown {
                        "Cheap to undo. You opened the code; the decisions still say why."
                    } else {
                        "Cheap to undo: understand it from the pseudocode and the decisions; the code stays folded."
                    })
                    .font(ty::META)
                    .color(m.fg_muted)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .key("note"),
                )
                .child(spacer().key("spacer"))
                .child(text("1 screen").font(ty::META).color(m.fg_muted).nowrap().key("count"))
        }
        Stop::Card(ci) => {
            let files = chapters::card_file_count(g, ci);
            let label = r.card_title(ci).unwrap_or_default();
            let (icon, label) = if ci < g.sections.len() { (&chapters::kinds::KIND_CODE, "The code".to_owned()) } else if ci == g.sections.len() {
                (&chapters::kinds::KIND_GENERATED, label)
            } else {
                (&chapters::kinds::KIND_TEST, label)
            };
            head.child(title(icon, m.fg_muted, &label))
                .child(spacer().key("spacer"))
                .child(text(if files == 1 { "1 file".to_owned() } else { format!("{files} files") }).font(ty::META).color(m.fg_muted).key("count"))
        }
    }
}

/// "① Understand › ② Read the code 2 files › ③ Explain it 0/2 ……… H L step".
fn act_strip(s: &State, r: &Review, g: &Guide, ci: usize, act: usize, k: &Kit, head: El) -> El {
    let m = colors();
    let n = acts_of(g, ci);
    let reviewed = r.reviewed.get(ci).copied().unwrap_or(false);
    let mut strip = row().key("strip").gap(10.0).h_full().items_stretch().min_w(0.0).shrink();
    for a in 0..n {
        if a > 0 {
            strip = strip.child(row().key(format!("sep/{a}")).center_y().child(rune::icon(&icons::CHEVRON_RIGHT, 12.0).color(m.fg_faint)));
        }
        let active = a == act;
        // Earned by having had the act on show, not by jumping past it.
        let done = !active && (reviewed || act_visited(s, ci, a));
        let badge = if done && !active {
            rune::icon(&icons::CIRCLE_CHECK, 18.0).color(m.success)
        } else {
            let mut b = row().size(18.0, 18.0).radius(9.0).center();
            b = if active { b.fill(m.fg) } else { b.border(1.0, m.border_strong) };
            b.child(text((a + 1).to_string()).font(ty::META.lh(14.0)).color(if active { m.bg } else { m.fg_muted }))
        };
        let mut inner = row().gap(8.0).center_y().child(badge.key("badge")).child(
            text(act_label(a, false).0)
                .font(if active { ty::LABEL_MEDIUM } else { ty::LABEL })
                .color(if active { m.fg } else { m.fg_muted })
                .nowrap()
                .key("label"),
        );
        if let Some(meta) = act_meta(s, g, ci, a).filter(|_| !work_w(s, Stop::Card(ci)).is_some_and(|w| w < 580.0)) {
            inner = inner.child(text(meta).font(ty::META).color(m.fg_faint).nowrap().key("meta"));
        }
        let t = row()
            .key(format!("review/act/{a}"))
            .role("tab")
            .label(act_label(a, false).0)
            .checked(active)
            .center_y()
            .border_sides([0.0, 0.0, 2.0, 0.0], if active { m.fg } else { rune::Color::TRANSPARENT })
            .child(inner)
            .on_press(move |s: &mut State| go(s, Stop::Card(ci), a));
        strip = strip.child(whiteboard::atoms::keyable(t, k));
    }
    let head = head.items_stretch().child(strip).child(spacer().key("spacer"));
    if work_is_tight(s, Stop::Card(ci)) {
        return head;
    }
    head.child(
        row()
            .key("keys")
            .gap(6.0)
            .center_y()
            .child(Keybind::new(&["H", "L"]).build(k))
            .child(text("step").font(ty::META).color(m.fg_muted)),
    )
}

fn work_content(s: &State, r: &Review, g: &Guide, stop: Stop, act: usize, k: &Kit) -> El {
    match stop {
        Stop::Briefing => briefing::plan(s, r, g, k),
        Stop::Card(ci) if acts_of(g, ci) > 1 => match act {
            UNDERSTAND => deep_read::understand(s, ci, k).unwrap_or_else(|| chapters::files_work(s, r, g, ci, k)),
            READ => chapters::read_the_code(s, r, g, ci, k),
            _ => deep_read::explain(s, ci, k).unwrap_or_else(|| chapters::files_work(s, r, g, ci, k)),
        },
        Stop::Card(ci) if door_of(g, ci) == Some(DoorKind::TwoWay) => chapters::two_way_work(s, r, g, ci, k),
        Stop::Card(ci) => chapters::files_work(s, r, g, ci, k),
    }
}

// ----- Footer

fn forward_label(s: &State, f: Forward, g: &Guide) -> String {
    match f {
        Forward::Finish => s.review.as_ref().and_then(|r| super::shell_header::submit_label(s, r)).unwrap_or("Finish").into(),
        Forward::StartReading => "Start reading".into(),
        Forward::NextAct(a) => act_label(a, false).0.to_owned(),
        Forward::ReviewedAndNext => "Reviewed & next".into(),
        Forward::MarkReviewed => "Mark reviewed".into(),
        Forward::Next => "Next".into(),
        Forward::DefendIt => {
            let n = g.whiteboard.as_ref().map_or(0, |w| w.quiz.len());
            format!("Defend it · {n}")
        }
    }
}

/// "2 of 2 questions unanswered": Explain it's written prompts left blank.
fn unanswered(s: &State, g: &Guide, ci: usize) -> Option<String> {
    let r = s.review.as_ref()?;
    let n = g.sections.get(ci)?.deep_read.as_ref().map_or(0, |d| d.prompts.len());
    let done = r.attempts.get(&ci).map_or(0, |v| v.iter().filter(|a| !a.is_empty()).count());
    (done < n).then(|| format!("{} of {n} {} unanswered", n - done, if n == 1 { "question" } else { "questions" }))
}

/// What comes after this screen, for the footer: "Next: 02 The refunds table…".
fn up_next(s: &State, g: &Guide, stop: Stop, act: usize) -> Option<String> {
    let r = s.review.as_ref()?;
    let list = screens(g);
    let at = list.iter().position(|x| *x == (stop, act))?;
    let (ns, na) = *list.get(at + 1)?;
    Some(match ns {
        Stop::Briefing => "Briefing".into(),
        Stop::Card(_) if ns == stop => format!("{} {}", na + 1, act_label(na, false).0),
        Stop::Card(ci) if ci < g.sections.len() => format!("{:02} {}", ci + 1, g.sections[ci].title),
        Stop::Card(ci) => r.card_title(ci).unwrap_or_default(),
    })
}

/// The quiz's button label: "Defend it · 4", "Defend it · 1/4", "Defended 3/4".
pub fn defend_label(g: &Guide, r: &Review) -> Option<String> {
    let w = g.whiteboard.as_ref().filter(|w| !w.quiz.is_empty())?;
    let sc = whiteboard::quiz_score(w, &r.quiz_answers);
    Some(if sc.answered == 0 {
        format!("Defend it · {}", sc.total)
    } else if sc.answered < sc.total {
        format!("Defend it · {}/{}", sc.answered, sc.total)
    } else {
        format!("Defended {}/{}", sc.correct, sc.total)
    })
}

/// The card footer: what comes next, Prev, and the screen's forward action. On
/// a chapter's last screen "Reviewed & next" sits beside a plain "Next without
/// ticking", so moving on never forces a tick. While there is reading left the
/// forward button is the screen's primary action (see [`reading_on`]).
fn footer(s: &State, r: &Review, g: &Guide, stop: Stop, act: usize, compact: bool, k: &Kit) -> El {
    let m = colors();
    let fw = forward(s);
    let h = if compact { FOOT_H_COMPACT } else { FOOT_H };
    let mut f = row()
        .key("review/footer")
        .w_full()
        .h(h)
        .min_h(h)
        .px(if compact { 12.0 } else { 20.0 })
        .gap(8.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border);
    let wb_shown = compact && s.review_ui.frame.show_left && left_tab(s, r, g, stop) == LeftTab::Whiteboard;
    // The caption names the destination only when the button doesn't. On
    // Explain it, ticking with questions unanswered says what it skips
    // (fable-interaction 14).
    let unanswered = match (stop, fw) {
        (Stop::Card(ci), Some(Forward::ReviewedAndNext | Forward::MarkReviewed)) if act == EXPLAIN && acts_of(g, ci) > 1 => unanswered(s, g, ci),
        _ => None,
    };
    let caption = if matches!(fw, Some(Forward::NextAct(_))) { None } else { up_next(s, g, stop, act) };
    match (wb_shown.then(|| defend_label(g, r)).flatten(), caption) {
        (None, _) if unanswered.is_some() && !compact && !work_is_tight(s, stop) => {
            f = f.child(
                row()
                    .key("review/footer/unanswered")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .child(rune::icon(&icons::CIRCLE_HELP, 13.0).color(m.warning))
                    .child(text(unanswered.unwrap_or_default()).font(ty::META).color(m.fg_muted).truncate().shrink().min_w(0.0)),
            )
        }
        (Some(label), _) => {
            f = f
                .child(
                    Button::new(label)
                        .icon(&whiteboard::atoms::SWORDS)
                        .variant(ButtonVariant::Ghost)
                        .help("Could you defend this change at a whiteboard?")
                        .on_press(|s: &mut State| whiteboard::open_quiz(s))
                        .build(k)
                        .key("review/footer/defend"),
                )
                .child(spacer())
        }
        (None, Some(next)) if !compact && !work_is_tight(s, stop) => {
            f = f.child(
                row()
                    .key("review/footer/up-next")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .child(text("Next").font(ty::META).color(m.fg_faint).nowrap())
                    .child(text(next).font(ty::META).color(m.fg_muted).truncate().shrink().min_w(0.0)),
            )
        }
        _ => f = f.child(spacer()),
    }
    let first = stop == Stop::Briefing;
    f = f.child(
        Button::new("Prev")
            .icon(&super::shell_header::CHEVRON_LEFT)
            .variant(ButtonVariant::Ghost)
            .disabled(first)
            .help("Previous screen (H)")
            .on_press(|s: &mut State| step_screen(s, -1))
            .build(k)
            .key("review/footer/prev"),
    );
    let Some(fw) = fw else { return f };
    if fw == Forward::ReviewedAndNext {
        f = f.child(
            Button::new(if compact { "Skip" } else { "Next without ticking" })
                .variant(ButtonVariant::Ghost)
                .help("Go on without ticking this chapter reviewed (L)")
                .on_press(|s: &mut State| step_screen(s, 1))
                .build(k)
                .key("review/footer/skip"),
        );
    }
    let use_accent = reading_on(s);
    let ink = if use_accent { m.primary_fg } else { m.fg };
    let mut b = Button::new(forward_label(s, fw, g)).help(match fw {
        Forward::NextAct(_) | Forward::Next | Forward::StartReading => "Next screen (L)",
        Forward::ReviewedAndNext => "Tick this chapter reviewed and go on",
        Forward::MarkReviewed => "Tick this chapter reviewed",
        Forward::DefendIt => "Defend it: the quiz on the whiteboard",
        Forward::Finish => "The end of the guide: the review's next step, as in the header",
    });
    b = match fw {
        Forward::ReviewedAndNext | Forward::MarkReviewed => b.icon(&icons::CHECK),
        Forward::DefendIt => b.icon(&whiteboard::atoms::SWORDS),
        Forward::Finish => b.icon(&icons::SEND),
        _ => b,
    };
    if !matches!(fw, Forward::MarkReviewed | Forward::DefendIt | Forward::Finish) {
        b = b.trailing(rune::icon(&super::ARROW_RIGHT, 14.0).color(ink));
    }
    let b = b.control_size(ControlSize::Large).on_press(|s: &mut State, tx: &mut Tx| primary(s, tx));
    f.child(ui::primary_when_actionable(b, use_accent, k).key("review/footer/next"))
}

// ---------------------------------------------------------------------------
// Scenes (`app::SCENES`, "review frame")

/// The Briefing of PR #1482, as a review opens.
pub fn scene_briefing(s: &mut State) {
    dialogs::ready_1482(s);
}

/// The Briefing with the whiteboard tab open.
pub fn scene_briefing_whiteboard(s: &mut State) {
    dialogs::ready_1482(s);
    show_tab(s, LeftTab::Whiteboard);
}

/// The Briefing with the last review's comments open.
pub fn scene_briefing_last_review(s: &mut State) {
    dialogs::ready_1482(s);
    show_tab(s, LeftTab::LastReview);
}

/// The picker open on the one-way chapter.
pub fn scene_picker(s: &mut State) {
    dialogs::ready_1482(s);
    chapters::set_reviewed(s, 0, true);
    go(s, Stop::Card(1), UNDERSTAND);
    s.review_ui.frame.picker_open = true;
}

/// Chapter 02 (one-way), act 1: Understand.
pub fn scene_oneway_understand(s: &mut State) {
    dialogs::ready_1482(s);
    chapters::set_reviewed(s, 0, true);
    go(s, Stop::Card(1), UNDERSTAND);
}

/// Chapter 02, act 2: Read the code, with a line comment being written on the backfill.
pub fn scene_oneway_code(s: &mut State) {
    use crate::guide::{Severity, Side};
    use crate::mock_guide as mg;
    dialogs::ready_1482(s);
    chapters::set_reviewed(s, 0, true);
    go(s, Stop::Card(1), READ);
    let ui = &mut s.review_ui.chapters;
    ui.draft = Some(chapters::Draft { file: mg::BACKFILL.into(), side: Side::Additions, start: 7, end: 7, editing: None });
    ui.draft_text = rune::TextEdit::new(
        "This reads every status. A failed refund never moved money, so copying it books a refund in the ledger that did not happen.",
    );
    ui.draft_severity = Severity::Blocking;
    // Line 7 and the whole composer under it (F, mockup d).
    chapters::scene_scroll(s, "review/composer", chapters::INTO_VIEW);
}

/// Chapter 02, act 3: Explain it, the first answer graded, the second being typed.
pub fn scene_oneway_explain(s: &mut State) {
    use crate::guide::{Attempt, JevVerdict};
    dialogs::ready_1482(s);
    s.settings.guide.jev = true;
    chapters::set_reviewed(s, 0, true);
    go(s, Stop::Card(1), EXPLAIN);
    if let Some(r) = s.review.as_mut() {
        r.attempts.insert(
            1,
            vec![
                vec![Attempt {
                    text: "It's lost: the backfill already ran, the old code keeps writing rows, and 0042 drops the table with them.".into(),
                    verdict: Some(JevVerdict::Matches),
                }],
                Vec::new(),
            ],
        );
    }
    s.review_ui.deep.drafts.insert((1, 1), rune::TextEdit::new("The idempotency key is derived from the payment and amount, so"));
}

/// Chapter 01 (two-way): pseudocode and decisions, code folded, and the check.
pub fn scene_twoway(s: &mut State) {
    dialogs::ready_1482(s);
    go(s, Stop::Card(0), 0);
}

/// The whiteboard tab beside chapter 02's code, the table-removal decision open.
pub fn scene_whiteboard_beside_code(s: &mut State) {
    dialogs::ready_1482(s);
    chapters::set_reviewed(s, 0, true);
    go(s, Stop::Card(1), READ);
    show_tab(s, LeftTab::Whiteboard);
    s.review_ui.whiteboard.open_decision = Some(2);
    s.review_ui.whiteboard.collapsed = true;
    let fi = s.review.as_ref().and_then(|r| r.files.iter().position(|f| f.path == crate::mock_guide::MIGRATION)).unwrap_or(0);
    chapters::scene_scroll(s, chapters::file_key(fi), 0.0);
}

// ---------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use rune::{App, Env, Key, KeyEvent, Mods, Runtime};

    use super::*;

    fn app(size: (f32, f32)) -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime(size, Env::new(true, 1.0));
        rt.update(|s, _| dialogs::ready_1482(s));
        run(&mut rt, 0.2);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    fn key(rt: &mut Runtime<State>, k: Key) {
        rt.key(KeyEvent { key: k, mods: Mods::default() });
        run(rt, 0.1);
    }

    fn letter(rt: &mut Runtime<State>, c: &str) {
        key(rt, Key::Text(c.into()));
    }

    fn at(rt: &Runtime<State>) -> (Stop, usize) {
        current(&rt.state)
    }

    #[test]
    fn opens_on_the_briefing_with_the_plan() {
        let rt = app((1440.0, 900.0));
        assert_eq!(at(&rt), (Stop::Briefing, 0));
        assert!(rt.find("review/brief").is_some(), "the briefing is on the left");
        assert!(rt.find("review/plan").is_some(), "the plan is on the right");
        assert!(rt.find("review/scroll").is_none(), "the page itself does not scroll");
        let g = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap();
        // Briefing, 01 (two-way), 02 × 3 acts, 03, Everything else, Tests.
        assert_eq!(screens(g).len(), 1 + 1 + 3 + 1 + 1 + 1);
    }

    #[test]
    fn j_and_k_step_chapters() {
        let mut rt = app((1440.0, 900.0));
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(0), 0));
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(1), UNDERSTAND));
        letter(&mut rt, "j");
        letter(&mut rt, "j");
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(4), 0), "Tests is the last stop");
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(4), 0), "and it stays there");
        letter(&mut rt, "k");
        assert_eq!(at(&rt), (Stop::Card(3), 0), "Everything else");
        assert_eq!(rt.state.review_ui.shell.active_chapter, 2, "the header pips stay on the last chapter");
    }

    #[test]
    fn h_and_l_step_acts_then_screens() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(1), UNDERSTAND));
        run(&mut rt, 0.1);
        assert!(rt.find("review/dr/1/deep").is_some(), "Understand shows the deep read");
        letter(&mut rt, "l");
        assert_eq!(at(&rt), (Stop::Card(1), READ));
        assert!(rt.find("review/dr/1/code").is_some(), "Read the code shows the code in full");
        letter(&mut rt, "l");
        assert_eq!(at(&rt), (Stop::Card(1), EXPLAIN));
        assert!(rt.find("review/dr/1/written").is_some(), "Explain it shows the written prompts");
        letter(&mut rt, "l");
        assert_eq!(at(&rt), (Stop::Card(2), 0), "past the last act: the next chapter");
        letter(&mut rt, "h");
        assert_eq!(at(&rt), (Stop::Card(1), EXPLAIN), "back onto the last act");
        // J / K come back to the act a chapter was left on.
        letter(&mut rt, "k");
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(1), EXPLAIN));
        // The act strip jumps too.
        rt.click("review/act/0");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(1), UNDERSTAND));
    }

    #[test]
    fn escape_goes_to_the_briefing() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| {
            go(s, Stop::Card(1), READ);
            show_tab(s, LeftTab::Whiteboard);
        });
        run(&mut rt, 0.1);
        key(&mut rt, Key::Escape);
        assert_eq!(at(&rt), (Stop::Briefing, 0));
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Main, "on the Briefing tab");
    }

    #[test]
    fn w_toggles_the_whiteboard_beside_the_code() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(1), READ));
        run(&mut rt, 0.1);
        letter(&mut rt, "w");
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Whiteboard);
        assert!(rt.find("review/wb").is_some(), "the whiteboard is in the left column");
        assert!(rt.find("review/dr/1/code").is_some(), "beside the code");
        letter(&mut rt, "w");
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Main);
        assert!(rt.find("review/chapter/1").is_some());
    }

    #[test]
    fn picker_jumps_and_opens_defend_it() {
        let mut rt = app((1440.0, 900.0));
        rt.click("review/bar/picker");
        run(&mut rt, 0.1);
        assert!(rt.state.review_ui.frame.picker_open);
        rt.click("review/picker/2");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(2), 0));
        assert!(!rt.state.review_ui.frame.picker_open, "a pick closes it");

        rt.click("review/bar/picker");
        run(&mut rt, 0.1);
        rt.click("review/picker/briefing");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Briefing, 0));

        rt.click("review/bar/picker");
        run(&mut rt, 0.1);
        rt.click("review/picker/defend");
        run(&mut rt, 0.1);
        assert!(rt.state.review_ui.whiteboard.quiz_open, "Defend it opens the quiz");
        // Keys stay with the dialog.
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Briefing, 0));
    }

    #[test]
    fn reviewed_and_next_advances_across_acts_and_chapters() {
        let mut rt = app((1440.0, 900.0));
        rt.click("review/footer/next");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(0), 0), "Start reading");
        rt.click("review/footer/next");
        run(&mut rt, 0.1);
        assert!(rt.state.review.as_ref().unwrap().reviewed[0], "Reviewed & next ticks the two-way chapter");
        assert_eq!(at(&rt), (Stop::Card(1), UNDERSTAND));
        rt.click("review/footer/next");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(1), READ), "Read the code →");
        assert!(!rt.state.review.as_ref().unwrap().reviewed[1], "acts don't tick the chapter");
        rt.click("review/footer/next");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(1), EXPLAIN), "Explain it →");
        rt.click("review/footer/next");
        run(&mut rt, 0.1);
        assert!(rt.state.review.as_ref().unwrap().reviewed[1]);
        assert_eq!(at(&rt), (Stop::Card(2), 0));
        // Prev goes back a screen without unticking.
        rt.click("review/footer/prev");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(1), EXPLAIN));
        assert!(rt.state.review.as_ref().unwrap().reviewed[1]);
        // The last stop offers Defend it.
        rt.update(|s, _| go(s, Stop::Card(4), 0));
        run(&mut rt, 0.1);
        assert_eq!(forward(&rt.state), Some(Forward::DefendIt));
        rt.click("review/footer/next");
        run(&mut rt, 0.1);
        assert!(rt.state.review_ui.whiteboard.quiz_open);
    }

    #[test]
    fn a_misread_chapter_asks_before_moving_on() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| {
            if let Some(r) = s.review.as_mut() {
                r.attempts.insert(
                    1,
                    vec![vec![crate::guide::Attempt { text: "x".into(), verdict: Some(crate::guide::JevVerdict::Contradicts) }]],
                );
            }
            go(s, Stop::Card(1), EXPLAIN);
        });
        run(&mut rt, 0.1);
        rt.click("review/footer/next");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.review_ui.whiteboard.misread_confirm, Some(1));
        assert_eq!(at(&rt), (Stop::Card(1), EXPLAIN), "it stays until the reader decides");
    }

    #[test]
    fn keys_type_into_a_field_instead_of_navigating() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(1), UNDERSTAND));
        run(&mut rt, 0.1);
        rt.click("review/card/1/comment");
        run(&mut rt, 0.1);
        rt.click("review/card/1/composer/input");
        run(&mut rt, 0.1);
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(1), UNDERSTAND));
        assert_eq!(rt.state.review_ui.chapters.section_text.text, "j");
    }

    #[test]
    fn a_ref_chip_on_the_whiteboard_opens_the_code_beside_it() {
        // Tall, so the decision is on screen without scrolling the column.
        let mut rt = app((1440.0, 1600.0));
        rt.update(|s, _| show_tab(s, LeftTab::Whiteboard));
        run(&mut rt, 0.1);
        // Decision 2 (table removal) points at the migration, in one-way chapter 02.
        rt.click("review/wb/decision/2");
        run(&mut rt, 0.1);
        rt.click("review/wb/decision/2/ref/0");
        run(&mut rt, 0.3);
        assert_eq!(at(&rt), (Stop::Card(1), READ), "the code act of the chapter holding it");
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Whiteboard, "the whiteboard stays beside it");
    }

    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.presented(key).unwrap_or_else(|| panic!("{key} is drawn")).0
    }

    fn bottom(r: [f32; 4]) -> f32 {
        r[1] + r[3]
    }

    #[test]
    fn the_briefing_fits_one_screen_with_both_defend_it_exits() {
        let rt = app((1440.0, 900.0));
        let plan_pane = rect(&rt, "review/work/scroll/briefing");
        let guide_pane = rect(&rt, "review/left/scroll/briefing/Main");
        assert!(bottom(rect(&rt, "review/plan/defend")) <= bottom(plan_pane) + 0.5, "the plan ends with Defend it, above the footer");
        assert!(bottom(rect(&rt, "review/brief/defend")) <= bottom(guide_pane) + 0.5, "Look here first's Defend it is on screen too");
        assert!(bottom(rect(&rt, "review/brief/whiteboard")) <= bottom(guide_pane) + 0.5, "and so is Open the whiteboard");
        assert!(rect(&rt, "review/left")[2] > 540.0, "the Briefing's guide column is wide (F: 572 at 1440)");
    }

    #[test]
    fn a_chapter_keeps_the_narrower_guide_column() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(0), 0));
        run(&mut rt, 0.2);
        let w = rect(&rt, "review/left")[2];
        assert!((400.0..=480.0).contains(&w), "about 440 at 1440, got {w}");
    }

    #[test]
    fn next_without_ticking_moves_on_and_leaves_the_tick_alone() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(0), 0));
        run(&mut rt, 0.1);
        assert_eq!(forward(&rt.state), Some(Forward::ReviewedAndNext));
        rt.click("review/footer/skip");
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(1), UNDERSTAND));
        assert!(!rt.state.review.as_ref().unwrap().reviewed[0], "nothing was ticked");
        assert!(rt.find("review/footer/skip").is_none(), "an act's step ticks nothing, so it needs no skip");
        rt.update(|s, _| go(s, Stop::Card(1), EXPLAIN));
        run(&mut rt, 0.1);
        assert!(rt.find("review/footer/skip").is_some(), "the chapter's last screen offers it again");
    }

    #[test]
    fn the_card_holds_the_one_primary_while_there_is_reading_left() {
        let mut rt = app((1440.0, 900.0));
        assert!(reading_on(&rt.state), "Start reading, not Approve, on an unread PR");
        rt.update(|s, _| go(s, Stop::Card(1), READ));
        run(&mut rt, 0.1);
        assert!(reading_on(&rt.state), "Read the code → leads on a one-way chapter");
        rt.update(|s, _| {
            for ci in 0..3 {
                chapters::set_reviewed(s, ci, true);
            }
        });
        run(&mut rt, 0.1);
        assert!(!reading_on(&rt.state), "every chapter ticked: the header's submit takes the primary action back");
        rt.update(|s, _| {
            chapters::set_reviewed(s, 2, false);
            go(s, Stop::Card(4), 0);
        });
        run(&mut rt, 0.1);
        assert_eq!(forward(&rt.state), Some(Forward::DefendIt));
        assert!(!reading_on(&rt.state), "Defend it is not a reading step");
    }

    #[test]
    fn act_ticks_are_earned_by_reading_not_by_jumping() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(1), EXPLAIN));
        run(&mut rt, 0.1);
        assert!(!act_visited(&rt.state, 1, UNDERSTAND), "jumping to Explain it skips Understand");
        assert!(!act_visited(&rt.state, 1, READ));
        letter(&mut rt, "h");
        letter(&mut rt, "l");
        assert!(act_visited(&rt.state, 1, READ), "Read the code was on show");
        assert!(!act_visited(&rt.state, 1, UNDERSTAND));
        rt.update(|s, _| chapters::set_reviewed(s, 1, true));
        assert!(act_visited(&rt.state, 1, UNDERSTAND), "a ticked chapter counts every act");
    }

    #[test]
    fn the_plan_cannot_tick_a_one_way_chapter_nobody_opened() {
        let mut rt = app((1440.0, 900.0));
        let _ = rt.try_click("review/plan/1/reviewed");
        run(&mut rt, 0.1);
        assert!(!rt.state.review.as_ref().unwrap().reviewed[1], "a one-way door is ticked after it is read");
        rt.click("review/plan/0/reviewed");
        run(&mut rt, 0.1);
        assert!(rt.state.review.as_ref().unwrap().reviewed[0], "a two-way chapter ticks from the plan");
        rt.update(|s, _| {
            go(s, Stop::Card(1), UNDERSTAND);
            go_stop(s, Stop::Briefing);
        });
        run(&mut rt, 0.1);
        rt.click("review/plan/1/reviewed");
        run(&mut rt, 0.1);
        assert!(rt.state.review.as_ref().unwrap().reviewed[1], "once opened, the plan can tick it");
        rt.click("review/plan/1/reviewed");
        run(&mut rt, 0.1);
        assert!(!rt.state.review.as_ref().unwrap().reviewed[1], "and untick it");
    }

    #[test]
    fn a_new_stop_opens_on_its_own_tab_but_the_whiteboard_stays() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| show_tab(s, LeftTab::LastReview));
        run(&mut rt, 0.1);
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(0), 0));
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Main, "chapter 01 opens on Chapter: its title, tick and pins");
        rt.update(|s, _| show_tab(s, LeftTab::Whiteboard));
        run(&mut rt, 0.1);
        letter(&mut rt, "j");
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Whiteboard, "the whiteboard stays beside the code");
    }

    #[test]
    fn a_local_review_reads_its_code_rather_than_claim_it_is_folded() {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.update(|s, _| crate::views::review::scene_local(s));
        run(&mut rt, 0.2);
        let g = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap();
        assert!(g.whiteboard.is_none() && !g.sections.is_empty());
        assert!((0..g.sections.len()).all(|ci| !skims(g, ci)), "no pseudocode, no whiteboard: nothing to skim instead");
        rt.update(|s, _| go(s, Stop::Card(0), 0));
        run(&mut rt, 0.1);
        assert!(rt.find("review/footer/next").is_some());
    }

    #[test]
    fn the_whiteboard_footer_lines_up_with_the_card_footer() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| {
            go(s, Stop::Card(1), READ);
            show_tab(s, LeftTab::Whiteboard);
        });
        run(&mut rt, 0.2);
        let (wb, foot) = (rect(&rt, "review/wb/defend"), rect(&rt, "review/footer"));
        assert!((wb[1] - foot[1]).abs() < 0.5 && (wb[3] - foot[3]).abs() < 0.5, "one footer line across the card: {wb:?} vs {foot:?}");
    }

    #[test]
    fn one_column_moves_defend_it_into_the_card_footer() {
        let mut rt = app((960.0, 600.0));
        rt.update(|s, _| {
            go(s, Stop::Card(1), READ);
            show_tab(s, LeftTab::Whiteboard);
        });
        run(&mut rt, 0.2);
        assert!(rt.find("review/wb/defend").is_none(), "no second footer bar in one column");
        rt.click("review/footer/defend");
        run(&mut rt, 0.1);
        assert!(rt.state.review_ui.whiteboard.quiz_open);
    }

    #[test]
    fn a_global_comment_can_be_written_from_any_stop() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(1), READ));
        run(&mut rt, 0.1);
        rt.click("review/tab/global");
        run(&mut rt, 0.1);
        assert!(rt.find("review/global-tab").is_some(), "the whole-change composer, from a chapter");
        assert!(rt.find("review/dr/1/code").is_some(), "beside the code");
        letter(&mut rt, "k");
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Main, "moving on returns to the stop's own tab");
    }

    #[test]
    fn one_column_opens_a_new_chapter_on_its_chapter_tab() {
        let mut rt = app((960.0, 600.0));
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(0), 0));
        assert!(rt.state.review_ui.frame.show_left && rt.state.review_ui.frame.left == LeftTab::Main);
        assert!(rt.find("review/chapter/0").is_some(), "its title, door and tick first");
        letter(&mut rt, "k");
        letter(&mut rt, "j");
        assert!(!rt.state.review_ui.frame.show_left, "the second time, straight to the work");
    }

    #[test]
    fn a_ready_review_puts_focus_on_its_next_step() {
        let mut rt = app((1440.0, 900.0));
        run(&mut rt, 0.1);
        let focused: Vec<String> = rt.elements().into_iter().filter(|e| e.focused).filter_map(|e| e.key).collect();
        assert!(focused.iter().any(|k| k == "review/footer/next"), "Start reading has the keyboard: {focused:?}");
        letter(&mut rt, "j");
        assert_eq!(at(&rt), (Stop::Card(0), 0), "and the review's keys still work");
    }

    #[test]
    fn narrow_window_stacks_the_card_and_keeps_the_acts() {
        let mut rt = app((960.0, 600.0));
        run(&mut rt, 0.2);
        assert!(is_compact(&rt.state), "one column at 960×600");
        assert!(rt.find("review/plan").is_some(), "the plan shows first");
        assert!(rt.find("review/brief").is_none());
        rt.click("review/tab/main");
        run(&mut rt, 0.1);
        assert!(rt.find("review/brief").is_some(), "the Briefing tab swaps it in");
        rt.update(|s, _| go(s, Stop::Card(1), UNDERSTAND));
        run(&mut rt, 0.1);
        assert!(rt.find("review/act/1").is_some(), "the acts stay as tabs");
        assert!(rt.find("review/dr/1/deep").is_some());
        assert!(rt.find("review/bar/hairline").is_some(), "the ticks become a hairline");
    }

    fn shows(rt: &Runtime<State>, needle: &str) -> bool {
        rt.elements().iter().any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    #[test]
    fn the_guide_ends_on_the_reviews_next_step_not_a_dead_end() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(4), 0));
        run(&mut rt, 0.1);
        assert_eq!(forward(&rt.state), Some(Forward::DefendIt), "the quiz comes first");
        rt.update(|s, _| {
            for a in s.review.as_mut().unwrap().quiz_answers.iter_mut() {
                *a = Some(0);
            }
        });
        run(&mut rt, 0.1);
        assert_eq!(forward(&rt.state), Some(Forward::Finish), "quiz done: the last button is the review's next step");
        assert!(!reading_on(&rt.state), "and it doesn't take the header's primary action");
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(forward_label(&rt.state, Forward::Finish, r.guide.as_ref().unwrap()), "Approve", "nothing written yet");
        rt.click("review/footer/next");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.dialogs.open, dialogs::Open::Submit, "it opens the submit dialog");
        assert_eq!(rt.state.review_ui.dialogs.action, Some(crate::guide::ReviewAction::Approve));
    }

    #[test]
    fn a_local_review_ends_on_approve_too() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, tx| super::super::start(s, crate::guide::ReviewTarget::LocalChanges, tx));
        run(&mut rt, 6.0);
        let last = *stops(rt.state.review.as_ref().unwrap().guide.as_ref().unwrap()).last().unwrap();
        rt.update(|s, _| {
            go_stop(s, last);
            let n = s.review.as_ref().unwrap().reviewed.len();
            for i in 0..n {
                chapters::set_reviewed(s, i, true);
            }
        });
        run(&mut rt, 0.1);
        assert_eq!(forward(&rt.state), Some(Forward::Finish), "no quiz: the last stop leads out, not to nothing");
        rt.click("review/footer/next");
        run(&mut rt, 0.2);
        assert!(matches!(rt.state.review.as_ref().unwrap().submitted, Some(crate::guide::Submitted::Printed { approved: true, .. })));
    }

    #[test]
    fn ticking_explain_it_with_questions_left_says_so() {
        use crate::guide::Attempt;
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(1), EXPLAIN));
        run(&mut rt, 0.1);
        assert_eq!(forward(&rt.state), Some(Forward::ReviewedAndNext));
        assert!(rt.find("review/footer/unanswered").is_some());
        assert!(shows(&rt, "2 of 2 questions unanswered"));
        rt.update(|s, _| {
            let a = || vec![Attempt { text: "Lost: the backfill already ran.".into(), verdict: None }];
            s.review.as_mut().unwrap().attempts.insert(1, vec![a(), a()]);
        });
        run(&mut rt, 0.1);
        assert!(rt.find("review/footer/unanswered").is_none(), "both answered: nothing to warn about");
    }

    #[test]
    fn composer_scenes_show_the_whole_composer_at_both_sizes() {
        let scenes: [(&str, fn(&mut State)); 3] = [
            ("oneway-code", scene_oneway_code),
            ("line-comment", chapters::scene_line_comment),
            ("range-comment", chapters::scene_range_comment),
        ];
        for size in [(1440.0, 900.0), (960.0, 600.0)] {
            for (name, scene) in scenes {
                let mut rt = App::new(crate::spec()).headless_runtime(size, Env::new(true, 1.0));
                rt.update(|s, _| scene(s));
                run(&mut rt, 0.6);
                let c = rect(&rt, "review/composer");
                let foot = rect(&rt, "review/footer");
                let card = rect(&rt, "review/card");
                assert!(bottom(c) <= foot[1] + 0.5, "{name} at {size:?}: the composer ends above the footer ({c:?}, footer {foot:?})");
                assert!(c[1] >= card[1], "{name} at {size:?}: and starts inside the card");
            }
        }
    }

    #[test]
    fn the_briefing_names_the_plan_and_a_doorless_chapters_role() {
        let rt = app((1440.0, 900.0));
        assert!(rt.find("review/brief/plan").is_some(), "Against your plan, in the facts");
        assert!(shows(&rt, "Against your plan"));
        assert!(shows(&rt, "typing glue for chapter 01’s emit"), "chapter 03's plan row says what it is for");
        assert!(shows(&rt, "6 to settle: 3 on lines, 1 on a chapter, 1 general, 1 gone from the diff."));
    }

    #[test]
    fn read_the_code_numbers_its_own_steps_and_has_one_way_on() {
        let mut rt = app((1440.0, 900.0));
        rt.update(|s, _| go(s, Stop::Card(1), READ));
        run(&mut rt, 0.2);
        assert!(rt.find("review/dr/1/code/explain").is_none(), "the footer's Explain it is the only button");
        assert!(rt.find("review/footer/next").is_some());
        assert!(shows(&rt, "The change, in short"));
    }
}
