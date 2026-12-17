//! Review memory: the comments of the last review you sent, on the Briefing's
//! "Last review" tab as code unchanged / moved / code changed / no longer in
//! the diff, with "Still applies" and "Resolved" (and resolve-all-changed).
//! Comments on a chapter or on the whole change come back too ("Chapter still
//! here", "General"), and so do comments written last time and never sent
//! whose lines have changed since ("Never sent"; when that is all there is,
//! the tab reads "Unsent comments from last time").
//! Pending ones are also pinned to their chapter and shown on their line.
//!
//! Ported from guided-review `src/web/memory.tsx` (`CarryOverPanel`) and
//! `src/core/review-memory.ts`.
//!
//! OWNER: dialogs/memory agent.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use super::chapters::kinds;
use super::chapters::severity_badge;
use super::whiteboard::atoms::{chip, keyable};
use rune_kit::{Badge, BadgeVariant};

use crate::guide::{
    CarryDecision, CarryEntry, CarryPlace, CarryStatus, CodeRef, GlobalComment, LineComment,
    Review, SectionComment,
};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

/// The column's text inset: the same as the tab labels and the other guide
/// tabs, so switching tabs doesn't shift the left edge.
const INSET: f32 = 24.0;

#[derive(Default)]
pub struct MemoryUi {
    /// Once every entry is decided: the one-line summary is unfolded.
    pub show_decided: bool,
}

const GROUPS: [CarryStatus; 4] = [CarryStatus::Same, CarryStatus::Moved, CarryStatus::Changed, CarryStatus::Gone];

fn status_label(st: CarryStatus) -> (&'static str, &'static str) {
    match st {
        CarryStatus::Same => ("Code unchanged", "The lines it’s on haven’t changed: probably not addressed yet."),
        CarryStatus::Moved => ("Moved, unchanged", "The same lines, further up or down the file."),
        CarryStatus::Changed => ("Code changed", "The lines it was on were rewritten or removed: probably addressed."),
        CarryStatus::Gone => ("No longer in the diff", "Its file or chapter isn’t part of this change any more."),
    }
}

/// Comments whose code changed or left the diff: "probably addressed".
fn addressed(e: &CarryEntry) -> bool {
    matches!(e.status, CarryStatus::Changed | CarryStatus::Gone)
}

/// The tab's title: "From your last review", or, when everything in it was
/// written last time and never sent, "Unsent comments from last time".
pub fn heading(r: &Review) -> &'static str {
    if !r.carry_over.is_empty() && r.carry_over.iter().all(|e| e.never_sent) {
        "Unsent comments from last time"
    } else {
        "From your last review"
    }
}

/// Where a carried comment was: "client.ts:47", "Chapter · Refunds are …", "General".
pub fn place_label(e: &CarryEntry) -> String {
    match &e.place {
        CarryPlace::Line => format!("{}:{}", e.file.rsplit('/').next().unwrap_or(&e.file), e.line),
        CarryPlace::Chapter(title) => format!("Chapter · {title}"),
        CarryPlace::General => "General".into(),
    }
}

/// "Still applies": back into this review.
/// - On lines: on its lines, side and range as written (marked "From last
///   round"), while the file is still in the diff; as a general comment when not.
/// - On a chapter: on that chapter while a chapter of that title is in the
///   guide; as a general comment naming it when not.
/// - On the whole change: a general comment again.
///
/// A comment already on the pull request keeps its posted text, so it isn't
/// sent again as an edit (as [`crate::guide::memory`] restores it).
pub fn keep(s: &mut State, id: u64) {
    let Some(r) = s.review.as_mut() else { return };
    let Some(i) = r.carry_over.iter().position(|e| e.id == id && e.decision == CarryDecision::Pending) else { return };
    let e = r.carry_over[i].clone();
    // Its own id: a comment already on the pull request reads as posted, not as new.
    let new_id = e.id;
    let posted = r.last_sent(id).is_some();
    let earlier = |place: String| {
        if posted {
            e.text.clone()
        } else {
            format!("Earlier, on {place}: {}", e.text.trim())
        }
    };
    let chapter = |title: &str| r.guide.as_ref().and_then(|g| g.sections.iter().position(|sec| sec.title == title));
    match &e.place {
        CarryPlace::Chapter(title) => {
            match chapter(title).filter(|_| e.status != CarryStatus::Gone) {
                Some(section) => r.section_comments.push(SectionComment { id: new_id, section, text: e.text.clone(), severity: e.severity }),
                None => r.global_comments.push(GlobalComment {
                    id: new_id,
                    text: earlier(format!("the chapter “{title}”")),
                    severity: e.severity,
                }),
            }
        }
        CarryPlace::General => r.global_comments.push(GlobalComment { id: new_id, text: e.text.clone(), severity: e.severity }),
        CarryPlace::Line if e.status == CarryStatus::Gone => {
            r.global_comments.push(GlobalComment {
                id: new_id,
                text: earlier(format!("`{}` line {}", e.file, e.line)),
                severity: e.severity,
            });
        }
        CarryPlace::Line => r.line_comments.push(LineComment {
            id: new_id,
            file: e.file.clone(),
            side: e.side,
            start: e.line,
            end: e.end.max(e.line),
            text: e.text.clone(),
            severity: e.severity,
            from_last_round: true,
        }),
    }
    r.carry_over[i].decision = CarryDecision::Kept;
}

/// "Resolved".
pub fn resolve(s: &mut State, id: u64) {
    if let Some(e) = s.review.as_mut().and_then(|r| r.carry_over.iter_mut().find(|e| e.id == id)) {
        if e.decision == CarryDecision::Pending {
            e.decision = CarryDecision::Resolved;
        }
    }
}

/// "Resolve the N whose code changed".
pub fn resolve_addressed(s: &mut State) {
    if let Some(r) = s.review.as_mut() {
        for e in r.carry_over.iter_mut().filter(|e| e.decision == CarryDecision::Pending && addressed(e)) {
            e.decision = CarryDecision::Resolved;
        }
    }
}

/// `file:line` as a ref chip that shows those lines in the guide.
fn line_ref(key: String, e: &CarryEntry) -> El {
    let cr = CodeRef { file: e.file.clone(), start: e.line.max(1), end: e.line.max(1) };
    let name = e.file.rsplit('/').next().unwrap_or(&e.file);
    let help = cr.label();
    chip(key, format!("{name}:{}", e.line), help, move |s: &mut State, tx: &mut Tx| super::whiteboard::reveal(s, &cr, tx))
}

/// One pending comment: badge and line, the comment, the old code when it
/// changed, then "Still applies" / "Resolved". Its status is the group it sits
/// in, so it isn't repeated here.
fn entry_row(e: &CarryEntry, k: &Kit) -> El {
    let m = colors();
    let id = e.id;
    let unchanged = matches!(e.status, CarryStatus::Same | CarryStatus::Moved);
    let mut tags = row().gap(8.0).items_center().w_full();
    // Not on lines, its status isn't a group of its own: say it on the row.
    if matches!(e.place, CarryPlace::Chapter(_)) && e.status != CarryStatus::Gone {
        tags = tags.child(
            Badge::new("Chapter still here").variant(BadgeVariant::Warning).build(k).key("status").help("A chapter of that title is still in the guide"),
        );
    }
    if e.never_sent {
        tags = tags.child(Badge::new("Never sent").build(k).key("never-sent").help("Written last time, never sent: its lines have changed since"));
    }
    tags = tags.child(severity_badge(e.severity, k).key("severity"));
    tags = tags.child(if e.on_lines() && e.status != CarryStatus::Gone {
        line_ref(format!("review/carry/{id}/at"), e)
    } else {
        let at = if e.on_lines() { format!("{}:{}", e.file, e.line) } else { place_label(e) };
        text(at).font(if e.on_lines() { ty::META_MONO } else { ty::META }).color(m.fg_muted).truncate().shrink().min_w(0.0).key("at")
    });
    let mut content = col().w_full().gap(8.0).child(tags).child(kinds::inline(&e.text, ty::LABEL, m.fg));
    // The old lines only matter when they changed: shown struck through.
    if e.status == CarryStatus::Changed && !e.anchor.trim().is_empty() {
        let anchor = e.anchor.clone();
        let len = anchor.len();
        content = content.child(
            row().w_full().px(8.0).py(2.0).radius(size::RADIUS_SM).border(1.0, m.border).fill(m.bg).child(
                text(anchor).font(ty::MONO).color(m.fg_muted).strike(0, len, None).truncate(),
            ),
        );
    }
    let (keep_v, resolve_v) =
        if unchanged { (ButtonVariant::Neutral, ButtonVariant::Ghost) } else { (ButtonVariant::Ghost, ButtonVariant::Neutral) };
    let actions = row()
        .gap(8.0)
        .items_center()
        .child(
            Button::new("Still applies")
                .variant(keep_v)
                .control_size(ControlSize::Small)
                .help("Add it back to this review")
                .on_press(move |s: &mut State| keep(s, id))
                .build(k)
                .key(format!("review/carry/{id}/keep")),
        )
        .child(
            Button::new("Resolved")
                .variant(resolve_v)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| resolve(s, id))
                .build(k)
                .key(format!("review/carry/{id}/resolve")),
        );
    col()
        .key(format!("review/carry/{id}"))
        .w_full()
        .gap(10.0)
        .px(INSET)
        .py(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(content)
        .child(actions)
}

/// The decided entries, folded to one line ("2 still apply, 2 resolved").
fn decided(r: &Review, open: bool, k: &Kit) -> Option<El> {
    let m = colors();
    let kept = r.carry_over.iter().filter(|e| e.decision == CarryDecision::Kept).count();
    let resolved = r.carry_over.iter().filter(|e| e.decision == CarryDecision::Resolved).count();
    if kept + resolved == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if kept > 0 {
        parts.push(format!("{kept} still {}", if kept == 1 { "applies" } else { "apply" }));
    }
    if resolved > 0 {
        parts.push(format!("{resolved} resolved"));
    }
    let line = row()
        .key("review/carry/summary")
        .role("button")
        .label("Decided")
        .expanded(open)
        .w_full()
        .h(40.0)
        .gap(8.0)
        .items_center()
        .px(INSET)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .hover_fill(m.hover)
        .press_fill(m.muted)
        .child(ui::icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, m.fg_muted))
        .child(ui::icon(&icons::CIRCLE_CHECK, m.success))
        .child(text("Decided").font(ty::LABEL_MEDIUM).color(m.fg))
        .child(text(parts.join(", ")).font(ty::LABEL).color(m.fg_muted).truncate().shrink().min_w(0.0))
        .on_press(|s: &mut State| s.review_ui.memory.show_decided = !s.review_ui.memory.show_decided);
    let mut c = col().key("review/carry/decided").w_full().child(keyable(line, k));
    if open {
        for e in r.carry_over.iter().filter(|e| e.decision != CarryDecision::Pending) {
            let done = if e.decision == CarryDecision::Kept { "Still applies" } else { "Resolved" };
            c = c.child(
                col()
                    .key(format!("review/carry/{}/done", e.id))
                    .w_full()
                    .gap(4.0)
                    .px(INSET)
                    .py(8.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .items_center()
                            .child(severity_badge(e.severity, k))
                            .child(text(place_label(e)).font(if e.on_lines() { ty::META_MONO } else { ty::META }).color(m.fg_muted).truncate().shrink().min_w(0.0))
                            .child(spacer())
                            .child(text(done).font(ty::META).color(m.fg_muted)),
                    )
                    .child(text(e.text.replace('`', "")).font(ty::LABEL).color(m.fg_muted).truncate()),
            );
        }
    }
    Some(c)
}

/// The Briefing's "Last review" tab: what you said last round, grouped by
/// what happened to its code, each to keep or resolve. `None` when there is
/// nothing carried over.
pub fn column(s: &State, k: &Kit) -> Option<El> {
    let r = s.review.as_ref()?;
    if r.carry_over.is_empty() {
        return None;
    }
    let m = colors();
    let ui = &s.review_ui.memory;
    let pending: Vec<&CarryEntry> = r.carry_over.iter().filter(|e| e.decision == CarryDecision::Pending).collect();
    let n_addressed = pending.iter().filter(|e| addressed(e)).count();
    let unsent_only = heading(r) != "From your last review";

    let mut head = col()
        .w_full()
        .gap(8.0)
        .px(INSET)
        .pt(16.0)
        .pb(12.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(ui::icon(&icons::HISTORY, m.fg_muted))
                .child(text(heading(r)).font(ty::LABEL_MEDIUM).color(m.fg))
                .child(if r.round_at.is_empty() || unsent_only { rune::el() } else { text(r.round_at.clone()).font(ty::META).color(m.fg_muted) })
                .child(spacer())
                .child(if pending.is_empty() { rune::el() } else { ui::count(pending.len()) }),
        )
        .child(
            text(if pending.is_empty() {
                "Every comment is decided. The ones that still apply are back on their lines."
            } else if unsent_only {
                "You wrote these last time and never sent them. Their lines have changed since: decide what still applies."
            } else {
                "Decide what still applies. Kept comments go back on their lines, marked “From last round”."
            })
            .font(ty::LABEL)
            .color(m.fg_muted)
            .wrap(),
        );
    if n_addressed > 0 {
        head = head.child(
            row().child(
                Button::new(format!("Resolve the {n_addressed} whose code changed"))
                    .icon(&icons::CHECK)
                    .control_size(ControlSize::Small)
                    .on_press(resolve_addressed)
                    .build(k)
                    .key("review/carry/resolve-all"),
            ),
        );
    }

    let mut c = col().key("review/carry").role("region").label(heading(r)).w_full().pb(16.0).child(head);
    let group_head = |key: String, title: &str, n: usize, hint: &str| {
        col()
            .key(key)
            .w_full()
            .gap(2.0)
            .px(INSET)
            .pt(12.0)
            .pb(8.0)
            .fill(m.pane)
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .child(row().gap(8.0).items_center().child(ui::eyebrow(title)).child(ui::count(n)))
            .child(text(hint.to_owned()).font(ty::META).color(m.fg_muted).wrap())
    };
    // Lines, by what happened to their code (a chapter that left the guide is "gone" too).
    for st in GROUPS {
        let group: Vec<&&CarryEntry> = pending.iter().filter(|e| e.status == st && (e.on_lines() || st == CarryStatus::Gone)).collect();
        if group.is_empty() {
            continue;
        }
        let (_, hint) = status_label(st);
        c = c.child(group_head(format!("review/carry/group/{}", st.label()), st.label(), group.len(), hint));
        for e in group {
            c = c.child(entry_row(e, k));
        }
    }
    // Not on lines: a chapter still in the guide, or the whole change.
    let general: Vec<&&CarryEntry> = pending.iter().filter(|e| !e.on_lines() && e.status != CarryStatus::Gone).collect();
    if !general.is_empty() {
        c = c.child(group_head(
            "review/carry/group/chapter".into(),
            "On a chapter or the whole change",
            general.len(),
            "Not tied to lines, so nothing says whether it was addressed: read it again.",
        ));
        for e in general {
            c = c.child(entry_row(e, k));
        }
    }
    if let Some(d) = decided(r, ui.show_decided || pending.is_empty(), k) {
        c = c.child(d);
    }
    Some(c)
}

// ---------------------------------------------------------------------------
// Scenes

pub fn scene_carry_over(s: &mut State) {
    super::dialogs::ready_1482(s);
    super::frame::show_tab(s, super::frame::LeftTab::LastReview);
}

/// Only comments written last time and never sent, their lines changed since.
pub fn scene_carry_over_unsent(s: &mut State) {
    super::dialogs::ready_1482(s);
    if let Some(r) = s.review.as_mut() {
        r.carry_over = crate::mock_guide::pr_1482_unsent();
        r.round_at.clear();
    }
    super::frame::show_tab(s, super::frame::LeftTab::LastReview);
}

/// Every entry decided: the tab lists what was decided.
pub fn scene_carry_over_resolved(s: &mut State) {
    super::dialogs::ready_1482(s);
    keep(s, 9001);
    resolve_addressed(s);
    let ids: Vec<u64> = s.review.as_ref().map_or(Vec::new(), |r| r.carry_over.iter().map(|e| e.id).collect());
    for id in ids {
        resolve(s, id);
    }
    super::frame::show_tab(s, super::frame::LeftTab::LastReview);
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;
    use crate::guide::Severity;

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    fn entry(s: &State, id: u64) -> CarryEntry {
        s.review.as_ref().unwrap().carry_over.iter().find(|e| e.id == id).unwrap().clone()
    }

    #[test]
    fn still_applies_creates_a_line_comment() {
        let mut s = State::new();
        super::super::dialogs::ready_1482(&mut s);
        keep(&mut s, 9001);
        let r = s.review.as_ref().unwrap();
        assert_eq!(r.line_comments.len(), 1);
        let c = &r.line_comments[0];
        assert_eq!((c.file.as_str(), c.start, c.end), (crate::mock_guide::MIGRATION, 6, 6));
        assert!(c.from_last_round);
        assert_eq!(c.severity, Severity::Blocking);
        assert_eq!(entry(&s, 9001).decision, CarryDecision::Kept);

        // A second press does nothing.
        keep(&mut s, 9001);
        assert_eq!(s.review.as_ref().unwrap().line_comments.len(), 1);

        // Gone: its file left the diff, so it comes back as a general comment.
        keep(&mut s, 9004);
        let r = s.review.as_ref().unwrap();
        assert_eq!(r.line_comments.len(), 1);
        assert_eq!(r.global_comments.len(), 1);
    }

    #[test]
    fn still_applies_button_works_in_the_view() {
        let mut rt = app();
        scene_carry_over(&mut rt.state);
        run(&mut rt, 0.3);
        rt.click("review/carry/9003/keep");
        run(&mut rt, 0.2);
        assert!(rt.find("review/carry").is_some(), "the Last review tab is open");
        assert_eq!(entry(&rt.state, 9003).decision, CarryDecision::Kept);
        assert!(rt.state.review.as_ref().unwrap().line_comments.iter().any(|c| c.from_last_round && c.start == 19));
    }

    #[test]
    fn resolve_all_resolves_changed_and_gone_only() {
        let mut s = State::new();
        super::super::dialogs::ready_1482(&mut s);
        resolve_addressed(&mut s);
        assert_eq!(entry(&s, 9002).decision, CarryDecision::Resolved);
        assert_eq!(entry(&s, 9004).decision, CarryDecision::Resolved);
        assert_eq!(entry(&s, 9001).decision, CarryDecision::Pending);
        assert_eq!(entry(&s, 9003).decision, CarryDecision::Pending);
        assert!(s.review.as_ref().unwrap().line_comments.is_empty());
    }

    #[test]
    fn all_decided_collapses_to_a_summary() {
        let mut s = State::new();
        scene_carry_over_resolved(&mut s);
        assert!(s.review.as_ref().unwrap().carry_over.iter().all(|e| e.decision != CarryDecision::Pending));
        let k = crate::theme::kit();
        assert!(column(&s, &k).is_some());
    }

    #[test]
    fn chapter_and_general_comments_come_back_too() {
        let mut s = State::new();
        super::super::dialogs::ready_1482(&mut s);
        // On a chapter still in the guide: back on that chapter.
        keep(&mut s, 9005);
        let r = s.review.as_ref().unwrap();
        assert_eq!(r.section_comments.len(), 1);
        assert_eq!(r.section_comments[0].section, 0, "the chapter of that title");
        // On the whole change: a general comment again.
        keep(&mut s, 9006);
        assert_eq!(s.review.as_ref().unwrap().global_comments.len(), 1);

        // A chapter that left the guide: a general comment naming it.
        let mut s = State::new();
        super::super::dialogs::ready_1482(&mut s);
        let e = s.review.as_mut().unwrap().carry_over.iter_mut().find(|e| e.id == 9005).unwrap();
        e.place = CarryPlace::Chapter("Refunds are queued".into());
        e.status = CarryStatus::Gone;
        keep(&mut s, 9005);
        let r = s.review.as_ref().unwrap();
        assert!(r.section_comments.is_empty());
        assert!(r.global_comments[0].text.starts_with("Earlier, on the chapter “Refunds are queued”"));
    }

    /// `ids` as posted on the pull request, each with its carried text.
    fn post(s: &mut State, ids: &[(u64, crate::guide::CommentKind)]) {
        let r = s.review.as_mut().unwrap();
        let comments = ids
            .iter()
            .map(|&(id, kind)| {
                let e = r.carry_over.iter().find(|e| e.id == id).unwrap();
                crate::guide::PostedComment {
                    id,
                    kind,
                    text: e.text.clone(),
                    severity: e.severity,
                    update: false,
                    github: None,
                }
            })
            .collect();
        r.posted.push(crate::guide::PostedReview {
            at: 0.0,
            unix: 0,
            action: crate::guide::ReviewAction::Comment,
            comments,
        });
    }

    #[test]
    fn still_applies_on_a_posted_comment_keeps_its_posted_text() {
        use crate::guide::{CommentKind, PostMark};
        let mut s = State::new();
        super::super::dialogs::ready_1482(&mut s);
        // A chapter that left the guide, and a file that left the diff.
        let e = s
            .review
            .as_mut()
            .unwrap()
            .carry_over
            .iter_mut()
            .find(|e| e.id == 9005)
            .unwrap();
        e.place = CarryPlace::Chapter("Refunds are queued".into());
        e.status = CarryStatus::Gone;
        post(
            &mut s,
            &[(9005, CommentKind::Chapter), (9004, CommentKind::Line)],
        );
        keep(&mut s, 9005);
        keep(&mut s, 9004);
        let r = s.review.as_ref().unwrap();
        assert_eq!(r.global_comments.len(), 2);
        for c in &r.global_comments {
            assert!(
                !c.text.starts_with("Earlier, on"),
                "posted text kept: {}",
                c.text
            );
            assert_eq!(
                r.post_mark(c.id, &c.text, c.severity),
                PostMark::Posted,
                "not sent again as an edit"
            );
        }
        assert!(
            r.outgoing().iter().all(|o| o.id != 9004 && o.id != 9005),
            "a post doesn't touch them"
        );

        // Never posted: still named where it was.
        let mut s = State::new();
        super::super::dialogs::ready_1482(&mut s);
        keep(&mut s, 9004);
        let r = s.review.as_ref().unwrap();
        assert!(
            r.global_comments[0]
                .text
                .starts_with("Earlier, on `src/refunds/status.ts` line 12: ")
        );
    }

    #[test]
    fn still_applies_keeps_an_unsent_comments_side_and_range() {
        use crate::guide::Side;
        let mut s = State::new();
        scene_carry_over_unsent(&mut s);
        let e = s
            .review
            .as_mut()
            .unwrap()
            .carry_over
            .iter_mut()
            .find(|e| e.id == 9011)
            .unwrap();
        // Written on removed lines 35..=37, which have changed since.
        e.side = Side::Deletions;
        e.end = 37;
        keep(&mut s, 9011);
        let r = s.review.as_ref().unwrap();
        let c = r
            .line_comments
            .iter()
            .find(|c| c.id == 9011)
            .expect("back on its lines");
        assert_eq!((c.side, c.start, c.end), (Side::Deletions, 35, 37));
    }

    #[test]
    fn a_chapter_comment_is_pinned_to_its_chapter_and_listed() {
        let mut rt = app();
        rt.update(|s, _| scene_carry_over(s));
        run(&mut rt, 0.3);
        {
            let r = rt.state.review.as_ref().unwrap();
            let pins = super::super::chapters::pins(r, r.guide.as_ref().unwrap(), 0);
            assert!(pins.contains(&super::super::chapters::Pin::Carry(9005)), "pinned to chapter 01");
            let pins = super::super::chapters::pins(r, r.guide.as_ref().unwrap(), 1);
            assert!(!pins.contains(&super::super::chapters::Pin::Carry(9005)), "and no other");
        }
        // Below the fold at this size: look in the tree, not on screen.
        let has = |key: &str| rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key));
        assert!(has("review/carry/group/chapter"), "its own group on the tab");
        assert!(has("review/carry/9005/keep"));
        assert!(has("review/carry/9006/keep"), "the general one too");
        assert_eq!(heading(rt.state.review.as_ref().unwrap()), "From your last review");
    }

    #[test]
    fn unsent_comments_from_last_time_say_so() {
        let mut rt = app();
        rt.update(|s, _| scene_carry_over_unsent(s));
        run(&mut rt, 0.3);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(heading(r), "Unsent comments from last time");
        let tagged = rt.elements().iter().filter(|e| !e.exiting && e.text.as_deref() == Some("Never sent")).count();
        assert_eq!(tagged, 2, "each one is tagged Never sent");
        // Its code changed: still applies puts it back on its line.
        rt.click("review/carry/9011/keep");
        run(&mut rt, 0.2);
        assert!(rt.state.review.as_ref().unwrap().line_comments.iter().any(|c| c.start == 35 && c.from_last_round));
    }
}
