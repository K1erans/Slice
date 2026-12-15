//! The whiteboard (decisions behind the change, "Look here first", hardest
//! question, failures, not verified, plan deviations), the "Defend it" prompt
//! after the chapters, the quiz dialog and the misread-confirm dialog.
//! Ported from guided-review `src/web/WhiteboardPanel.tsx`, `Whiteboard.tsx`
//! and the misread confirm in `App.tsx`.
//!
//! Public API for the other review areas:
//! - [`column`], [`column_footer`]: the Whiteboard tab of the guide column.
//! - [`overlays`]: the quiz and misread dialogs.
//! - [`open_quiz`]: opens "Defend it" (the shell's header calls it).
//! - [`open_misread_confirm`]: chapters call it when "Reviewed" is ticked on a
//!   one-way chapter whose written answer Jev says contradicts the code
//!   (`Review::chapter_misread`).
//! - [`reveal`]: every ref chip calls it. See its doc for what it sets.
//!
//! OWNER: whiteboard/deep-read agent.

pub(crate) mod atoms;
mod quiz;

use rune::{El, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use super::frame::{self, Stop};
use crate::guide::{CodeRef, DoorKind, PlanSource, Provenance, Review, ReviewStatus, ReviewTarget, Whiteboard};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use atoms::*;

/// The column's text inset: the same as the tab labels and the Briefing and
/// Chapter tabs, so switching tabs doesn't shift the left edge.
const INSET: f32 = 24.0;

pub use quiz::quiz_score;

#[derive(Default)]
pub struct WhiteboardUi {
    /// The panel is folded to its header.
    pub collapsed: bool,
    /// The decision row that is unfolded.
    pub open_decision: Option<usize>,
    /// "Show the n decisions you asked for".
    pub show_stated: bool,
    /// Hardest question: the answer is revealed.
    pub hardest_shown: bool,
    /// Hardest question: "I had it" (true) / "I didn’t" (false).
    pub hardest_graded: Option<bool>,
    /// The "Defend it" quiz dialog is open.
    pub quiz_open: bool,
    /// Question shown in the quiz; `quiz.len()` is the summary page.
    pub quiz_at: usize,
    /// Chapter whose "Your explanation doesn’t match the code yet" confirm is open.
    pub misread_confirm: Option<usize>,
    /// The last ref chip pressed: (chapter it lives in, the lines). Set by
    /// [`reveal`]; the chapters view may scroll to / highlight it and then
    /// leave it (it is overwritten by the next reveal).
    pub revealed: Option<(Option<usize>, CodeRef)>,
    /// A ref chip took the reader to another screen: where they came from, so
    /// the chapter bar can offer the way back (see [`came_from`]).
    pub reveal_from: Option<RevealFrom>,
}

/// A reveal that crossed screens: `origin` → `target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevealFrom {
    pub origin: (Stop, usize),
    pub target: (Stop, usize),
    /// The frame has shown `target` since the chip was pressed.
    arrived: bool,
}

/// Where the reader was before a ref chip took them to the screen on show,
/// while they are still on it. Moving on by any other means forgets it.
pub fn came_from(s: &State) -> Option<(Stop, usize)> {
    let f = s.review_ui.whiteboard.reveal_from?;
    (f.arrived && frame::current(s) == f.target).then_some(f.origin)
}

/// Go back to where a ref chip was pressed (the chapter bar's "Back to …").
pub fn go_back(s: &mut State) {
    if let Some(f) = s.review_ui.whiteboard.reveal_from.take() {
        frame::go(s, f.origin.0, f.origin.1);
    }
}

/// Called from `review::poll`: follow a cross-screen reveal until the reader
/// leaves its target, then forget where they came from.
pub fn track_reveal(s: &mut State) -> bool {
    let Some(f) = s.review_ui.whiteboard.reveal_from else { return false };
    let now = frame::current(s);
    if !f.arrived && now == f.target {
        s.review_ui.whiteboard.reveal_from = Some(RevealFrom { arrived: true, ..f });
        true
    } else if (f.arrived && now != f.target) || (!f.arrived && now != f.origin) {
        s.review_ui.whiteboard.reveal_from = None;
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Public API

/// Open the "Defend it" quiz dialog, at the first unanswered question (or the
/// summary when every question is answered).
pub fn open_quiz(s: &mut State) {
    let Some(len) = quiz_len(s) else { return };
    if len == 0 {
        return;
    }
    let answers = s.review.as_ref().map(|r| r.quiz_answers.clone()).unwrap_or_default();
    let first_open = (0..len).find(|i| answers.get(*i).copied().flatten().is_none());
    let ui = &mut s.review_ui.whiteboard;
    ui.quiz_at = first_open.unwrap_or(len);
    ui.quiz_open = true;
}

/// Ask before ticking a misread one-way chapter "Reviewed": "Your explanation
/// doesn’t match the code yet" with "Mark reviewed anyway" (sets
/// `reviewed[chapter] = true`) and "Re-read and try again" (reveals the lines
/// the guide's answer points at, which also unlocks the second try).
pub fn open_misread_confirm(s: &mut State, chapter: usize) {
    s.review_ui.whiteboard.misread_confirm = Some(chapter);
}

/// A ref chip (file:start–end) was pressed: show those lines.
///
/// - Finds the chapter whose diffs include `r.file` (Tests / Everything else
///   give `None`) and records `(chapter, r)` in
///   `s.review_ui.whiteboard.revealed` for the chapters view to scroll to.
/// - A folded two-way chapter is unfolded (`review.code_shown.insert(i)`).
/// - The file counts as opened for the one-way "Try again" gate
///   (`s.review_ui.deep.opened`).
/// - When the lines are on another screen, remembers this one so the chapter
///   bar can offer "Back to …" ([`came_from`]).
/// - No toast for a jump inside the guide: the chapter bar says where the
///   reader landed, and a toast sat on the card's footer. It only speaks up
///   when the file isn't in this diff, so nothing can be shown.
pub fn reveal(s: &mut State, r: &CodeRef, tx: &mut Tx) {
    let origin = frame::current(s);
    let Some(review) = s.review.as_mut() else { return };
    let chapter = review.guide.as_ref().and_then(|g| g.sections.iter().position(|sec| sec.diffs.iter().any(|d| d.file == r.file)));
    let in_diff = review.files.iter().any(|f| f.path == r.file);
    let mut target = None;
    if let Some(g) = &review.guide {
        let n = g.sections.len();
        if let Some(i) = chapter {
            let two_way = g.sections[i].door.as_ref().is_none_or(|d| d.kind == DoorKind::TwoWay);
            if two_way {
                review.code_shown.insert(i);
            }
            target = Some((Stop::Card(i), if frame::acts_of(g, i) > 1 { frame::READ } else { 0 }));
        } else if g.unplaced.iter().any(|f| *f == r.file) {
            target = Some((Stop::Card(n), 0));
        } else if g.tests.iter().any(|t| t.file == r.file) {
            target = Some((Stop::Card(n + 1), 0));
        }
    }
    s.review_ui.deep.opened.insert(r.file.clone());
    s.review_ui.whiteboard.revealed = Some((chapter, r.clone()));
    // The same chip pressed again is a new reveal, not one already followed
    // (the reader may have gone back, or scrolled away, in between).
    s.review_ui.chapters.seen_reveal = None;
    s.review_ui.whiteboard.reveal_from = match target {
        Some(target) if in_diff && target != origin => Some(RevealFrom { origin, target, arrived: false }),
        _ => None,
    };
    if !in_diff {
        s.toast(format!("{} isn’t in this diff", short_ref(r)), false, tx);
    }
}

// ---------------------------------------------------------------------------
// Helpers

fn quiz_len(s: &State) -> Option<usize> {
    whiteboard_of(s).map(|w| w.quiz.len())
}

fn whiteboard_of(s: &State) -> Option<&Whiteboard> {
    let r = s.review.as_ref()?;
    if r.status != ReviewStatus::Ready {
        return None;
    }
    r.guide.as_ref()?.whiteboard.as_ref()
}

/// The plan the guide was written against, if any.
fn plan_of(s: &State) -> Option<&PlanSource> {
    s.review.as_ref()?.guide.as_ref()?.plan.as_ref()
}

/// "Against your plan · Claude Code session, 2 h ago" (WhiteboardPanel.tsx),
/// or just "Against your plan" where room is short. The tooltip names the source.
pub fn plan_tag(p: &PlanSource, full: bool, k: &Kit) -> El {
    let label = if full { format!("Against your plan · {}", p.source) } else { "Against your plan".to_owned() };
    Badge::new(label)
        .variant(BadgeVariant::Success)
        .build(k)
        .help(format!("Decisions from your plan aren’t quizzed. Source: {} ({} messages)", p.source, p.messages))
}

/// "4 decisions · 1 default, 1 guess".
fn count_chips(w: &Whiteboard) -> El {
    let m = colors();
    let default = w.decisions.iter().filter(|d| d.provenance == Provenance::Default).count();
    let guess = w.decisions.iter().filter(|d| d.provenance == Provenance::Guess).count();
    let font = ty::COUNT.family(rune::tok::Family::Mono);
    let mut r = row().center_y().child(text(format!("{} decisions", w.decisions.len())).font(font).color(m.fg_muted));
    if default + guess > 0 {
        let mut parts = Vec::new();
        if default > 0 {
            parts.push(format!("{default} default"));
        }
        if guess > 0 {
            parts.push(format!("{guess} guess"));
        }
        r = r.child(text(" · ").font(font).color(m.fg_muted)).child(text(parts.join(", ")).font(font).color(m.warning));
    }
    r
}

// ---------------------------------------------------------------------------
// Panel

/// The whiteboard as a left-column tab (the Briefing's, or beside a
/// chapter's code): the summary and "Look here first" (foldable), the
/// decisions, the hardest question and what the diff doesn't verify.
pub fn column(s: &State, k: &Kit) -> Option<El> {
    let w = whiteboard_of(s)?;
    let ui = &s.review_ui.whiteboard;
    let m = colors();

    let chevron = if ui.collapsed { &icons::CHEVRON_RIGHT } else { &icons::CHEVRON_DOWN };
    let toggle = row()
        .key("review/wb/toggle")
        .role("button")
        .label(if ui.collapsed { "Show the summary" } else { "Hide the summary" })
        .expanded(!ui.collapsed)
        .h(28.0)
        .px(4.0)
        .gap(8.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .child(rune::icon(chevron, 14.0).color(m.fg_muted))
        .child(text("Summary").font(ty::LABEL_MEDIUM).color(m.fg))
        .on_press(|s: &mut State| {
            let ui = &mut s.review_ui.whiteboard;
            ui.collapsed = !ui.collapsed;
        });
    let mut c = col().key("review/wb").w_full().pb(8.0).child(
        row()
            .key("review/wb/header")
            .w_full()
            // The toggle has 4pt of its own padding.
            .px(INSET - 4.0)
            .pt(12.0)
            .gap(12.0)
            .center_y()
            .child(pressable(toggle, k))
            .child(rune::spacer())
            .child(count_chips(w)),
    );
    if let Some(p) = plan_of(s) {
        c = c.child(row().key("review/wb/plan").w_full().px(INSET).pt(4.0).child(plan_tag(p, true, k)));
    }
    if !ui.collapsed {
        if !w.summary.is_empty() {
            c = c.child(col().key("review/wb/summary").w_full().px(INSET).pt(8.0).child(md(&w.summary, PROSE, m.fg).w_full()));
        }
        if let Some(a) = attention(s, w, k) {
            c = c.child(a);
        }
    }
    c = c.child(decisions(s, w, k));
    c = c.child(bottom(s, w, k));
    Some(c)
}

/// "Look here first": deviations, the weakest point, decisions nobody made, failures.
fn attention(s: &State, w: &Whiteboard, k: &Kit) -> Option<El> {
    let m = colors();
    let flagged_ds: Vec<usize> = (0..w.decisions.len()).filter(|i| flagged(w.decisions[*i].provenance)).collect();
    if w.deviations.is_empty() && w.weakest_point.is_empty() && flagged_ds.is_empty() && w.failures.is_empty() {
        return None;
    }
    let _ = s;
    let item = |dot_el: El, body: El| row().w_full().gap(8.0).items_start().child(dot_el).child(col().grow(1.0).min_w(0.0).child(body));
    let mut list = col().w_full().gap(8.0).pt(8.0);
    for (n, dv) in w.deviations.iter().enumerate() {
        let planned = if dv.planned.is_empty() { "not in the plan" } else { dv.planned.as_str() };
        let body = col()
            .w_full()
            .gap(4.0)
            .child(
                Rich::new()
                    .push("Not what you planned. ", m.fg, Some(500.0))
                    .push("You planned: ", m.fg_muted, None)
                    .push(planned, m.fg, None)
                    .push(" It does: ", m.fg_muted, None)
                    .push(&dv.built, m.fg, None)
                    .build(ty::LABEL)
                    .w_full(),
            )
            .child(ref_chips(&format!("review/wb/deviation/{n}"), &dv.refs));
        list = list.child(item(dot(true), body).key(format!("review/wb/deviation/{n}")));
    }
    if !w.weakest_point.is_empty() {
        list = list.child(item(
            dot(true),
            Rich::new()
                .push("Weakest point. ", m.fg, Some(500.0))
                .push(&w.weakest_point, m.fg_muted, None)
                .build(ty::LABEL)
                .w_full(),
        ));
    }
    for i in flagged_ds {
        let d = &w.decisions[i];
        let link = pressable(
            row()
                .key(format!("review/wb/flagged/{i}"))
                .role("link")
                .label(format!("Open decision: {}", d.area))
                .radius(size::RADIUS_SM)
                .border_sides([0.0, 0.0, 1.0, 0.0], m.border_strong)
                .child(text(d.area.clone()).font(ty::LABEL_MEDIUM).color(m.fg).nowrap())
                .on_press(move |s: &mut State| s.review_ui.whiteboard.open_decision = Some(i)),
            k,
        );
        // As the Briefing's list: the choice on its own line, flush with the bullet text.
        let body = col()
            .w_full()
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .gap(4.0)
                    .items_start()
                    .flex_wrap()
                    .child(link)
                    .child(text("was nobody’s explicit call:").font(SMALL).color(m.fg_muted)),
            )
            .child(md(&d.choice, SMALL, m.fg_muted).w_full());
        list = list.child(item(dot(true), body));
    }
    for (trigger, outcome) in &w.failures {
        list = list.child(item(
            dot(false),
            Rich::new()
                .push(trigger, m.fg, None)
                .push(" → ", m.fg_muted, None)
                .push(outcome, m.fg_muted, None)
                .build(ty::LABEL)
                .w_full(),
        ));
    }
    Some(
        col().key("review/wb/attention-wrap").w_full().px(INSET).pt(16.0).child(stripe_box(
            Some(m.warning),
            m.surface,
            size::RADIUS_MD,
            col().key("review/wb/attention").w_full().padding(12.0).child(label("Look here first")).child(list),
        )),
    )
}

/// The decision rows (one line each, unfold for the detail), stated ones folded into one row.
fn decisions(s: &State, w: &Whiteboard, k: &Kit) -> El {
    let m = colors();
    let ui = &s.review_ui.whiteboard;
    let stated: Vec<usize> = (0..w.decisions.len()).filter(|i| w.decisions[*i].provenance == Provenance::Stated).collect();
    let mut shown: Vec<usize> = (0..w.decisions.len()).filter(|i| w.decisions[*i].provenance != Provenance::Stated).collect();
    if ui.show_stated {
        shown.extend(stated.iter().copied());
    }
    let mut list = col().w_full().pt(4.0);
    for i in shown {
        list = list.child(decision_row(s, w, i, k));
    }
    if !stated.is_empty() {
        let n = stated.len();
        let open = ui.show_stated;
        let chev = rune::icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 14.0).color(m.fg_muted);
        list = list.child(pressable(
            row()
                .key("review/wb/stated-toggle")
                .role("button")
                .label(format!("{} the decisions you asked for", if open { "Hide" } else { "Show" }))
                .expanded(open)
                .w_full()
                .min_h(36.0)
                .px(INSET)
                .py(8.0)
                .gap(12.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .child(row().w(64.0).child(pill(Provenance::Stated, k)))
                .child(
                    text(format!(
                        "{} the {n} decision{} you asked for{}. You know these; they aren’t quizzed.",
                        if open { "Hide" } else { "Show" },
                        if n == 1 { "" } else { "s" },
                        if plan_of(s).is_some() { " in your plan" } else { "" }
                    ))
                    .font(SMALL)
                    .color(m.fg_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink(),
                )
                .child(chev)
                .on_press(|s: &mut State| {
                    let ui = &mut s.review_ui.whiteboard;
                    ui.show_stated = !ui.show_stated;
                }),
            k,
        ));
    }
    col()
        .key("review/wb/decisions")
        .w_full()
        .pt(16.0)
        .child(row().px(INSET).child(label(if stated.is_empty() { "Decisions" } else { "Decisions you didn’t make" })))
        .child(list)
}

/// One decision. The head is two lines, so the decision itself is never cut
/// mid-identifier in a 440pt column: the pill and the area, then the choice
/// (wrapped). Open, the detail is a labelled grid: Instead of / If wrong /
/// Evidence / In the code.
fn decision_row(s: &State, w: &Whiteboard, i: usize, k: &Kit) -> El {
    let m = colors();
    let d = &w.decisions[i];
    let open = s.review_ui.whiteboard.open_decision == Some(i);
    let chev = rune::icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 14.0).color(m.fg_muted);
    let head = col()
        .key(format!("review/wb/decision/{i}"))
        .role("button")
        .label(format!("{}: {}", d.area, d.choice))
        .expanded(open)
        .w_full()
        .px(INSET)
        .py(8.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(pill(d.provenance, k))
                .child(text(d.area.clone()).font(ty::LABEL.lh(18.0)).color(m.fg_muted).truncate().grow(1.0).shrink().min_w(0.0))
                .child(chev),
        )
        .child(Rich::new().push(&d.choice, m.fg, None).build(ty::LABEL).wrap().w_full())
        .on_press(move |s: &mut State| {
            let ui = &mut s.review_ui.whiteboard;
            ui.open_decision = if ui.open_decision == Some(i) { None } else { Some(i) };
        });
    let mut r = col().key(format!("review/wb/decision-wrap/{i}")).w_full().border_sides([1.0, 0.0, 0.0, 0.0], m.border);
    r = r.child(pressable(head, k));
    if open {
        let line = |name: &str, value: El| {
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(text(name.to_owned()).font(SMALL).color(m.fg_faint).nowrap().w(76.0))
                .child(col().grow(1.0).w(0.0).min_w(0.0).child(value))
        };
        let mut body = col().key(format!("review/wb/decision-body/{i}")).w_full().gap(6.0).px(INSET).pb(12.0);
        if !d.alternative.is_empty() {
            body = body.child(line("Instead of", md(&d.alternative, SMALL, m.fg).w_full()));
        }
        if !d.matters.is_empty() {
            body = body.child(line("If wrong", md(&d.matters, SMALL, m.fg).w_full()));
        }
        if !d.evidence.is_empty() {
            let (name, ev) = if d.provenance == Provenance::Stated {
                ("Asked for", md(&format!("“{}”", d.evidence), SMALL, m.fg_muted))
            } else {
                ("Evidence", md(&d.evidence, SMALL, m.fg_muted))
            };
            body = body.child(line(name, ev.w_full()));
        }
        body = body.child(line("In the code", ref_chips(&format!("review/wb/decision/{i}"), &d.refs)));
        r = r.child(body);
    }
    r
}

/// Hardest question (reveal card), then "Not verified by this diff".
fn bottom(s: &State, w: &Whiteboard, k: &Kit) -> El {
    let m = colors();
    let ui = &s.review_ui.whiteboard;
    let mut grid = col()
        .key("review/wb/bottom")
        .w_full()
        .mt(16.0)
        .gap(16.0)
        .px(INSET)
        .py(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border);

    let (question, answer) = &w.hardest_question;
    if !question.is_empty() {
        let mut card = col()
            .key("review/wb/hardest")
            .w_full()
            .padding(12.0)
            .radius(size::RADIUS_MD)
            .border(1.0, m.border)
            .fill(m.surface)
            .child(
                row()
                    .key("head")
                    .gap(6.0)
                    .center_y()
                    .child(rune::icon(&icons::CIRCLE_HELP, 12.0).color(m.fg_muted))
                    .child(label("Be ready to answer")),
            )
            .child(md(question, QUESTION, m.fg).w_full().mt(6.0).key("question"));
        if !ui.hardest_shown {
            card = card.child(
                row().key("reveal").mt(12.0).child(
                    Button::new("Think of your answer, then reveal")
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.review_ui.whiteboard.hardest_shown = true)
                        .build(k)
                        .key("review/wb/hardest-reveal"),
                ),
            );
        } else {
            card = card.child(
                col()
                    .key("answer")
                    .w_full()
                    .mt(8.0)
                    .pt(8.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                    .child(md(answer, ty::LABEL.lh(20.0), m.fg_muted).w_full()),
            );
            card = card.child(match ui.hardest_graded {
                Some(had) => text(if had {
                    "Good. You could defend that."
                } else {
                    "Worth re-reading the code it points at before you approve."
                })
                .font(SMALL)
                .color(m.fg_muted)
                .wrap()
                .mt(8.0)
                .key("graded"),
                None => row()
                    .key("grade")
                    .mt(12.0)
                    .gap(8.0)
                    .child(
                        Button::new("I had it")
                            .icon(&icons::CHECK)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.review_ui.whiteboard.hardest_graded = Some(true))
                            .build(k)
                            .key("review/wb/hardest-had"),
                    )
                    .child(
                        Button::new("I didn’t")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.review_ui.whiteboard.hardest_graded = Some(false))
                            .build(k)
                            .key("review/wb/hardest-missed"),
                    ),
            });
        }
        grid = grid.child(card);
    }
    if !w.not_verified.is_empty() {
        let mut list = col().w_full().gap(4.0).mt(8.0);
        for n in &w.not_verified {
            list = list.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(dot(false))
                    .child(md(n, SMALL, m.fg_muted).grow(1.0).shrink()),
            );
        }
        grid = grid.child(
            col()
                .key("review/wb/not-verified")
                .w_full()
                .child(label("Not verified by this diff"))
                .child(list),
        );
    }
    grid
}

// ---------------------------------------------------------------------------
// Defend it

/// Height of the bar under the whiteboard tab: the card footer's, so the two
/// rules meet in one line across the card.
const FOOTER_H: f32 = 52.0;

/// The Defend-it prompt's two lines (guided-review `Whiteboard.tsx`
/// `DefendItPrompt`), before and after the quiz.
fn defend_copy(answered: usize, correct: usize, total: usize) -> (String, String) {
    if answered == total {
        let sub = if correct == total { "Every answer matched the code." } else { "The ones you missed point at the lines to re-read." };
        (format!("You defended {correct} of {total}"), sub.to_owned())
    } else {
        let qs = if total == 1 { "1 question".to_owned() } else { format!("{total} questions") };
        (
            "Could you defend this change at a whiteboard?".to_owned(),
            format!("{qs} on why it works this way, where it fails and what it does, graded against the code."),
        )
    }
}

/// Under the whiteboard tab: "Could you defend this change at a whiteboard?"
/// and the quiz button ("Defend it · 4", "Defend it · 1/4", "Defended 3/4").
pub fn column_footer(s: &State, k: &Kit) -> Option<El> {
    let w = whiteboard_of(s)?;
    if w.quiz.is_empty() {
        return None;
    }
    let review = s.review.as_ref()?;
    let m = colors();
    let sc = quiz_score(w, &review.quiz_answers);
    let (title, sub) = defend_copy(sc.answered, sc.correct, sc.total);
    let label = review.guide.as_ref().and_then(|g| frame::defend_label(g, review)).unwrap_or_else(|| "Defend it".to_owned());
    Some(
        row()
            .key("review/wb/defend")
            .w_full()
            .h(FOOTER_H)
            .px(INSET)
            .gap(12.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .child(
                // One block of two lines: the question in full, then as much of
                // the second sentence as the column has room for. The whole of
                // it is the tooltip (and the accessible description).
                col().key("review/wb/defend-copy").grow(1.0).w(0.0).min_w(0.0).help(format!("{title} {sub}")).child(
                    Rich::new()
                        .push(&title, m.fg, Some(500.0))
                        .push(" ", m.fg_muted, None)
                        .push(&sub, m.fg_muted, None)
                        .build(ty::META)
                        .wrap()
                        .max_lines(2)
                        .w_full(),
                ),
            )
            .child(
                Button::new(label)
                    .icon(&SWORDS)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| open_quiz(s))
                    .build(k)
                    .key("review/wb/defend-start"),
            ),
    )
}

// ---------------------------------------------------------------------------
// Overlays

/// Push the quiz dialog / misread-confirm dialog when open.
pub fn overlays(s: &State, k: &Kit, layer: &mut Vec<El>) {
    quiz::quiz_dialog(s, k, layer);
    quiz::misread_dialog(s, k, layer);
}

// ---------------------------------------------------------------------------
// Scenes (`app::SCENES`, "review whiteboard + deep read")

/// A Ready review of PR #1482 from `mock_guide`, on Route::Review.
pub fn ready_1482(s: &mut State) {
    use crate::mock_guide as mg;
    let mut r = Review::new(ReviewTarget::PullRequest(1482), mg::pr_1482_files());
    let g = mg::pr_1482_guide();
    r.status = ReviewStatus::Ready;
    r.reviewed = vec![false; g.sections.len()];
    r.quiz_answers = vec![None; g.whiteboard.as_ref().map_or(0, |w| w.quiz.len())];
    r.guide = Some(g);
    r.carry_over = mg::pr_1482_carry_over();
    r.round_at = "2 days ago".into();
    r.stack = Some(mg::pr_1482_stack());
    s.review = Some(r);
    s.route = Route::Review;
    s.review_ui.frame = Default::default();
}

/// The whiteboard with a flagged decision unfolded and the hardest answer revealed.
pub fn scene_whiteboard(s: &mut State) {
    ready_1482(s);
    let ui = &mut s.review_ui.whiteboard;
    ui.open_decision = Some(2);
    ui.hardest_shown = true;
    super::frame::show_tab(s, super::frame::LeftTab::Whiteboard);
}

/// "Defend it" open on its first question.
pub fn scene_quiz(s: &mut State) {
    ready_1482(s);
    open_quiz(s);
}

/// "Defend it" with two answers in (one wrong), showing the wrong one graded.
pub fn scene_quiz_answered(s: &mut State) {
    ready_1482(s);
    if let Some(r) = s.review.as_mut() {
        r.quiz_answers[0] = Some(0);
        r.quiz_answers[1] = Some(1);
    }
    open_quiz(s);
    s.review_ui.whiteboard.quiz_at = 1;
}

/// The misread confirm on chapter 2 (its first written answer contradicts the code).
pub fn scene_misread_confirm(s: &mut State) {
    ready_1482(s);
    if let Some(r) = s.review.as_mut() {
        r.attempts.insert(
            1,
            vec![
                vec![crate::guide::Attempt {
                    text: "Nothing: the migration copies any remaining rows into the ledger before dropping the table.".into(),
                    verdict: Some(crate::guide::JevVerdict::Contradicts),
                }],
                Vec::new(),
            ],
        );
    }
    s.settings.guide.jev = true;
    super::frame::go(s, super::frame::Stop::Card(1), super::frame::EXPLAIN);
    open_misread_confirm(s, 1);
}

#[cfg(test)]
mod tests {
    use rune::{App, Cx, Env, Runtime};

    use super::*;

    /// Mounts just this area's views (the shell may still be a stub).
    fn view(s: &State, _cx: &mut Cx<State>) -> El {
        let k = crate::theme::kit();
        let mut layer = Vec::new();
        // As in the app: the column scrolls, the Defend-it bar stays below it.
        let mut body = col().key("t").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec::default());
        if let Some(p) = column(s, &k) {
            body = body.child(p);
        }
        let mut c = col().w_full().h_full().child(body);
        if let Some(d) = column_footer(s, &k) {
            c = c.child(d);
        }
        overlays(s, &k, &mut layer);
        rune_kit::root(c, layer)
    }

    fn rt() -> Runtime<State> {
        let _ = App::new(crate::spec());
        let mut s = State::new();
        ready_1482(&mut s);
        let mut rt = Runtime::new(s, view, (1200.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    /// The key of option `choice` of quiz question `q` (options are shuffled on screen).
    fn quiz_option(rt: &Runtime<State>, q: usize, choice: usize) -> String {
        let _ = rt;
        format!("review/wb/quiz/{q}/option/{choice}")
    }

    #[test]
    fn quiz_grades_each_answer_and_scores() {
        let mut rt = rt();
        rt.click("review/wb/defend-start");
        assert!(rt.state.review_ui.whiteboard.quiz_open);
        assert_eq!(rt.state.review_ui.whiteboard.quiz_at, 0);

        // Right answer on 0.
        let k = quiz_option(&rt, 0, 0);
        rt.click(&k);
        assert_eq!(rt.state.review.as_ref().unwrap().quiz_answers[0], Some(0));
        rt.click("review/wb/quiz/next");
        assert_eq!(rt.state.review_ui.whiteboard.quiz_at, 1);
        // Wrong answer on 1; a graded answer can't be changed.
        let k = quiz_option(&rt, 1, 2);
        rt.click(&k);
        assert!(rt.find(&quiz_option(&rt, 1, 0)).is_some());
        rt.click("review/wb/quiz/back");
        assert_eq!(rt.state.review_ui.whiteboard.quiz_at, 0);
        rt.click("review/wb/quiz/next");
        rt.click("review/wb/quiz/next");
        for q in 2..4 {
            let k = quiz_option(&rt, q, 0);
            rt.click(&k);
            rt.click("review/wb/quiz/next");
        }
        assert_eq!(rt.state.review_ui.whiteboard.quiz_at, 4, "summary page");
        let w = whiteboard_of(&rt.state).unwrap();
        let sc = quiz_score(w, &rt.state.review.as_ref().unwrap().quiz_answers);
        assert_eq!((sc.answered, sc.correct, sc.total), (4, 3, 4));
        rt.click("review/wb/quiz/done");
        assert!(!rt.state.review_ui.whiteboard.quiz_open);
        rt.click("review/wb/defend-start");
        assert_eq!(rt.state.review_ui.whiteboard.quiz_at, 4, "reopens on the summary");

        rt.click("review/wb/quiz/reset");
        assert!(rt.state.review.as_ref().unwrap().quiz_answers.iter().all(|a| a.is_none()));
        assert_eq!(rt.state.review_ui.whiteboard.quiz_at, 0);
    }

    #[test]
    fn misread_confirm_marks_reviewed_anyway() {
        let mut rt = rt();
        rt.update(|s, _| scene_misread_confirm(s));
        rt.frame(0.1);
        assert!(!rt.state.review.as_ref().unwrap().reviewed[1]);
        rt.click("review/wb/misread/anyway");
        assert!(rt.state.review.as_ref().unwrap().reviewed[1]);
        assert_eq!(rt.state.review_ui.whiteboard.misread_confirm, None);
    }

    #[test]
    fn misread_reread_reveals_the_guides_lines() {
        let mut rt = rt();
        rt.update(|s, _| scene_misread_confirm(s));
        rt.frame(0.1);
        rt.click("review/wb/misread/reread");
        let s = &rt.state;
        assert!(!s.review.as_ref().unwrap().reviewed[1]);
        assert_eq!(s.review_ui.whiteboard.misread_confirm, None);
        assert!(s.review_ui.deep.opened.contains(crate::mock_guide::BACKFILL));
    }

    #[test]
    fn ref_chip_reveals_and_unfolds_a_two_way_chapter() {
        let mut rt = rt();
        // Decision 1 (idempotency key) points at the client, in two-way chapter 0.
        rt.click("review/wb/decision/1");
        rt.click("review/wb/decision/1/ref/0");
        let s = &rt.state;
        assert!(s.review.as_ref().unwrap().code_shown.contains(&0));
        assert_eq!(s.review_ui.whiteboard.revealed.as_ref().map(|r| r.0), Some(Some(0)));
        assert!(s.toasts.is_empty(), "a jump inside the guide says nothing over the card's footer");
        let from = s.review_ui.whiteboard.reveal_from.expect("the way back is remembered");
        assert_eq!((from.origin, from.target), ((Stop::Briefing, 0), (Stop::Card(0), 0)));
    }

    #[test]
    fn a_ref_outside_the_diff_says_so() {
        let mut rt = rt();
        rt.update(|s, tx| reveal(s, &CodeRef { file: "src/nowhere.ts".into(), start: 3, end: 4 }, tx));
        let s = &rt.state;
        assert!(s.toasts.iter().any(|t| t.message.contains("isn’t in this diff")), "nothing can be shown, so it says why");
        assert!(s.review_ui.whiteboard.reveal_from.is_none());
    }

    #[test]
    fn defend_it_prompt_reads_as_the_reference() {
        let (title, sub) = defend_copy(0, 0, 4);
        assert_eq!(title, "Could you defend this change at a whiteboard?");
        assert_eq!(sub, "4 questions on why it works this way, where it fails and what it does, graded against the code.");
        assert_eq!(defend_copy(4, 4, 4), ("You defended 4 of 4".to_owned(), "Every answer matched the code.".to_owned()));
        assert_eq!(defend_copy(4, 3, 4).1, "The ones you missed point at the lines to re-read.");
        // The button counts: nothing answered, some, all.
        let mut rt = rt();
        assert!(rt.find("review/wb/defend-start").is_some());
        let label = |rt: &Runtime<State>| {
            let r = rt.state.review.as_ref().unwrap();
            frame::defend_label(r.guide.as_ref().unwrap(), r).unwrap()
        };
        assert_eq!(label(&rt), "Defend it · 4");
        rt.update(|s, _| s.review.as_mut().unwrap().quiz_answers[0] = Some(0));
        assert_eq!(label(&rt), "Defend it · 1/4");
    }

    #[test]
    fn a_decision_reads_in_full_and_opens_as_a_labelled_grid() {
        let mut rt = rt();
        // Closed: the choice wraps under the pill and the area, nothing is cut.
        assert!(rt.find("review/wb/decision/1").is_some());
        assert!(rt.find("review/wb/decision-body/1").is_none());
        rt.click("review/wb/decision/1");
        assert_eq!(rt.state.review_ui.whiteboard.open_decision, Some(1));
        assert!(rt.find("review/wb/decision-body/1").is_some());
        assert!(rt.find("review/wb/decision/1/ref/0").is_some(), "its refs are in the grid");
    }

    #[test]
    fn panel_collapses_and_hardest_question_reveals() {
        let mut rt = rt();
        rt.click("review/wb/hardest-reveal");
        assert!(rt.state.review_ui.whiteboard.hardest_shown);
        rt.click("review/wb/hardest-had");
        assert_eq!(rt.state.review_ui.whiteboard.hardest_graded, Some(true));
        rt.click("review/wb/toggle");
        assert!(rt.state.review_ui.whiteboard.collapsed);
        assert!(rt.find("review/wb/summary").is_none());
        assert!(rt.find("review/wb/decision/1").is_some(), "the decisions stay");
    }

    #[test]
    fn shuffle_matches_the_web() {
        // Permutation of 0..n, stable per question.
        let o = shuffled_order("Why?", 4);
        let mut sorted = o.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3]);
        assert_eq!(o, shuffled_order("Why?", 4));
    }

    #[test]
    fn the_whiteboard_says_what_plan_it_was_checked_against() {
        let mut rt = rt();
        rt.update(|s, _| s.review_ui.whiteboard.show_stated = false);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        let shows = |rt: &Runtime<State>, needle: &str| rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)));
        assert!(rt.find("review/wb/plan").is_some());
        assert!(shows(&rt, "Against your plan · Claude Code session, 2 h ago"));
        assert!(shows(&rt, "you asked for in your plan."), "the stated fold names the plan");
        rt.update(|s, _| s.review.as_mut().unwrap().guide.as_mut().unwrap().plan = None);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("review/wb/plan").is_none(), "no plan, no tag");
        assert!(shows(&rt, "you asked for. You know these"));
    }
}
