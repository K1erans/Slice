//! The chapter bar under the stack bar: the picker ("02/03 The refunds table
//! is copied, then dropped", a rune-kit `Popover` listing the Briefing, every
//! chapter with its door and Reviewed tick, Everything else, Tests and Defend
//! it), one segment tick per screen (a one-way chapter owns three, boxed), and
//! prev / next chapter. In one column the ticks become a hairline under it.
//!
//! The picker is a listbox: opening it puts the keyboard on the row of the
//! stop on show, ↑ / ↓ (or J / K) move, Enter opens the row, Esc and Tab close
//! it and hand focus back to the trigger.

use rune::{El, Key, KeyEvent, Mods, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Keybind, Kit, Placement, Popover,
};

use super::{Stop, acts_of, current, door_of, go, go_stop, is_compact, step_stop};
use crate::guide::{CarryDecision, DoorKind, Guide, Review};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::views::review::chapters::{self, kinds};
use crate::views::review::whiteboard::{self, atoms};

const BAR_H: f32 = 48.0;
const PICKER_W: f32 = 440.0;

pub fn view(s: &State, r: &Review, g: &Guide, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let compact = is_compact(s);
    let (stop, _) = current(s);
    let list = super::stops(g);
    let at = list.iter().position(|x| *x == stop).unwrap_or(0);

    let mut controls = row()
        .key("review/bar/row")
        .w_full()
        .h(BAR_H)
        .px(if compact { 12.0 } else { 20.0 })
        .gap(12.0)
        .center_y()
        .child(picker(s, r, g, compact, k, layer));
    if !compact && !super::showing_full_diff(s) {
        controls = controls.child(ticks(s, r, g, k));
    }
    if let Some((from, act)) = whiteboard::came_from(s) {
        controls = controls.child(back_chip(g, from, act, k));
    }
    controls = controls.child(spacer());
    if super::offers_full_diff(s) {
        controls = controls.child(
            rune_kit::SegmentedControl::new(&["Full diff", "Chapter steps"], Some(usize::from(s.review_ui.frame.show_steps)))
                .label("Beside the guide").fit()
                .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.review_ui.frame.show_steps = i == 1)
                .build(k).key("review/work-mode"),
        );
    } else if !compact {
        controls = controls.child(
            row()
                .gap(6.0)
                .center_y()
                .child(Keybind::new(&["J", "K"]).build(k))
                .child(text("chapter").font(ty::META).color(m.fg_muted)),
        );
    }
    // Bordered, as the mockups draw them: a bare chevron reads as disabled.
    let nav = |icon: &'static rune::Icon, key: &str, label: &str, delta: i32, enabled: bool| {
        IconButton::new(icon)
            .variant(IconButtonVariant::Neutral)
            .label(label.to_owned())
            .help(format!("{label} ({})", if delta > 0 { "J" } else { "K" }))
            .disabled(!enabled)
            .on_press(move |s: &mut State| step_stop(s, delta))
            .build(k)
            .key(key.to_owned())
    };
    controls = controls
        .child(nav(&crate::views::review::shell_header::CHEVRON_LEFT, "review/bar/prev", "Previous chapter", -1, at > 0))
        .child(nav(&icons::CHEVRON_RIGHT, "review/bar/next", "Next chapter", 1, at + 1 < list.len()));

    let mut bar = col()
        .key("review/bar")
        .role("navigation")
        .label("Chapters")
        .w_full()
        .fill(m.bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(controls);
    if compact {
        bar = bar.child(hairline(s, r, g));
    }
    bar
}

/// "Back to 02 · Explain it": a ref chip took the reader to another screen
/// (a misread answer's lines live in another chapter, say), and this is the
/// way back to where they pressed it.
fn back_chip(g: &Guide, from: Stop, act: usize, k: &Kit) -> El {
    let (num, title) = position(g, from);
    let place = match from {
        Stop::Card(ci) if acts_of(g, ci) > 1 => format!("{num} · {}", super::act_label(act, false).0),
        Stop::Card(ci) if ci < g.sections.len() => format!("chapter {num}"),
        _ => title,
    };
    Button::new(format!("Back to {place}"))
        .icon(&icons::UNDO_2)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .help("Back to where you opened these lines")
        .on_press(|s: &mut State| whiteboard::go_back(s))
        .build(k)
        .key("review/bar/back")
}

// ---------------------------------------------------------------------------
// Picker

/// "02" (or "–" off the chapters) and the stop's title.
fn position(g: &Guide, stop: Stop) -> (String, String) {
    let n = g.sections.len();
    match stop {
        Stop::Briefing => ("–".into(), "Briefing".into()),
        Stop::Card(ci) if ci < n => (format!("{:02}", ci + 1), g.sections[ci].title.clone()),
        Stop::Card(ci) => ("–".into(), if ci == n { "Everything else".into() } else { "Tests".into() }),
    }
}

fn picker(s: &State, r: &Review, g: &Guide, compact: bool, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let (stop, _) = current(s);
    let open = s.review_ui.frame.picker_open;
    let (num, title) = position(g, stop);
    let one_way = matches!(stop, Stop::Card(ci) if door_of(g, ci) == Some(DoorKind::OneWay));
    let mono = ty::LABEL_MONO;
    let mut trigger = row()
        .key("review/bar/picker")
        .role("button")
        .label(format!("Chapter: {title}"))
        .help("Jump to a chapter")
        .h(size::BUTTON_H)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .border(1.0, if open { m.border_strong } else { m.border })
        .fill(m.surface)
        .hover_fill(m.hover)
        .press_fill(m.muted)
        .child(match stop {
            // The Briefing keeps the counter's rhythm: "–/03 Briefing".
            Stop::Briefing => text(format!("–/{:02}", g.sections.len())).font(mono).color(m.fg_muted),
            // Not a chapter: its icon instead of a number.
            Stop::Card(ci) if ci == g.sections.len() => rune::icon(&chapters::kinds::KIND_GENERATED, 14.0).color(m.fg_muted),
            Stop::Card(ci) if ci > g.sections.len() => rune::icon(&chapters::kinds::KIND_TEST, 14.0).color(m.fg_muted),
            Stop::Card(_) => row()
                .child(text(num).font(mono).color(m.fg))
                .child(text(format!("/{:02}", g.sections.len())).font(mono).color(m.fg_muted)),
        })
        .child(text(title).font(ty::LABEL_MEDIUM).color(m.fg).truncate().grow(1.0).shrink().min_w(0.0));
    if one_way {
        // Quiet: the list's rows carry the red One-way tag.
        trigger = trigger.child(rune::icon(&kinds::ARROW_RIGHT, 12.0).color(m.fg_muted).help("One-way door"));
    }
    trigger = trigger
        .expanded(open)
        .child(rune::icon(if open { &icons::CHEVRON_UP } else { &icons::CHEVRON_DOWN }, 14.0).color(m.fg_muted))
        .on_press(|s: &mut State, tx: &mut Tx| {
            if s.review_ui.frame.picker_open {
                close_picker(s, tx);
            } else {
                open_picker(s, tx);
            }
        });
    trigger = if compact { trigger.grow(1.0).shrink().min_w(160.0).max_w(PICKER_W) } else { trigger.w(PICKER_W).shrink().min_w(200.0) };
    let trigger = atoms::keyable(trigger, k);

    let width = if compact { 420.0 } else { 560.0 };
    Popover::new("review/picker")
        .trigger(trigger)
        .label("Chapters")
        .open(open)
        .placement(Placement::BottomStart)
        .padding(0.0)
        .width(width)
        .on_close(|s: &mut State| s.review_ui.frame.picker_open = false)
        .child(picker_list(r, g, stop, k))
        .build(k, layer)
        .shrink()
        .min_w(0.0)
}

/// Key of the picker's row for `stop`.
fn row_key(stop: Stop) -> String {
    match stop {
        Stop::Briefing => "review/picker/briefing".into(),
        Stop::Card(ci) => format!("review/picker/{ci}"),
    }
}

/// Open the picker with the keyboard on the row of the stop on show.
pub fn open_picker(s: &mut State, tx: &mut Tx) {
    s.review_ui.frame.picker_open = true;
    focus_picker(s, tx);
}

/// Put the keyboard on the open picker's current row.
pub fn focus_picker(s: &State, tx: &mut Tx) {
    let ring = tx.by_keys();
    tx.focus(row_key(current(s).0), ring);
}

/// Close the picker from the keyboard: focus goes back to its trigger.
pub fn close_picker(s: &mut State, tx: &mut Tx) {
    s.review_ui.frame.picker_open = false;
    s.review_ui.shell.closed_at = Some(tx.clock());
    tx.focus("review/bar/picker", true);
}

/// Keys while focus is in the picker's list. ↑ / ↓, Home / End and Enter are
/// the listbox's own; J / K move as the arrows do, Esc and Tab close, and no
/// other letter reaches the review's chapter keys behind the list.
fn picker_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    match &ev.key {
        Key::Escape | Key::Tab => close_picker(s, tx),
        Key::Left | Key::Right => {}
        Key::Text(t) => match t.to_lowercase().as_str() {
            "j" => tx.send_key(KeyEvent { key: Key::Down, mods: Mods::default() }),
            "k" => tx.send_key(KeyEvent { key: Key::Up, mods: Mods::default() }),
            // Space presses the row.
            " " => return false,
            _ => {}
        },
        _ => return false,
    }
    true
}

fn picker_list(r: &Review, g: &Guide, stop: Stop, k: &Kit) -> El {
    let m = colors();
    let n = g.sections.len();
    // A plain focus group: the arrows move the highlight and Enter picks.
    // (`ui::pages_listbox` also presses the row the arrows land on, which
    // would jump and close the list on the first arrow.)
    let mut list = col()
        .key("review/picker/list")
        .role("listbox")
        .label("Chapters")
        .focus_group()
        .on_key(picker_key)
        .w_full()
        .py(4.0);
    list = list.child(
        row()
            .w_full()
            .px(12.0)
            .pt(8.0)
            .pb(4.0)
            .center_y()
            .child(crate::ui::eyebrow("Guide"))
            .child(spacer())
            .child(text(format!("{}/{n} reviewed", r.reviewed_count())).font(ty::META).color(m.fg_muted)),
    );

    // The Briefing.
    let pending = r.carry_over.iter().filter(|e| e.decision == CarryDecision::Pending).count();
    let mut meta = Vec::new();
    if g.whiteboard.is_some() {
        meta.push("whiteboard".to_owned());
    }
    if pending > 0 {
        meta.push(format!("{pending} carried over"));
    }
    list = list.child(picker_row(
        "review/picker/briefing".into(),
        rune::icon(&icons::BOOK_OPEN, 14.0).color(m.fg_muted),
        "Briefing".into(),
        text(meta.join(" · ")).font(ty::META).color(m.fg_muted),
        stop == Stop::Briefing,
        false,
        |s: &mut State| go(s, Stop::Briefing, 0),
        k,
    ));

    for ci in chapters::card_list(g) {
        let chapter = ci < n;
        let reviewed = chapter && r.reviewed.get(ci).copied().unwrap_or(false);
        let files = chapters::card_file_count(g, ci);
        let mut trail = row().gap(8.0).center_y();
        if reviewed {
            trail = trail.child(rune::icon(&icons::CHECK, 13.0).color(m.success).label("Reviewed"));
        }
        if r.changed.contains(&ci) {
            trail = trail.child(changed_badge(k));
        }
        if door_of(g, ci) == Some(DoorKind::OneWay) {
            trail = trail.child(Badge::new("One-way").variant(BadgeVariant::Danger).icon(&kinds::ARROW_RIGHT).build(k));
        }
        trail = trail.child(
            text(if files == 1 { "1 file".to_owned() } else { format!("{files} files") }).font(ty::META).color(m.fg_muted),
        );
        let lead = if chapter {
            text(format!("{:02}", ci + 1)).font(ty::META_MONO).color(m.fg_muted)
        } else {
            el()
        };
        list = list.child(picker_row(
            format!("review/picker/{ci}"),
            lead,
            r.card_title(ci).unwrap_or_default(),
            trail,
            stop == Stop::Card(ci),
            reviewed,
            move |s: &mut State| go_stop(s, Stop::Card(ci)),
            k,
        ));
    }

    if let Some(w) = g.whiteboard.as_ref().filter(|w| !w.quiz.is_empty()) {
        let sc = whiteboard::quiz_score(w, &r.quiz_answers);
        let meta = if sc.answered == 0 {
            format!("{} questions on the whiteboard", sc.total)
        } else {
            format!("{}/{} answered · {} right", sc.answered, sc.total, sc.correct)
        };
        list = list.child(el().w_full().h(1.0).mt(4.0).mb(4.0).fill(m.border)).child(picker_row(
            "review/picker/defend".into(),
            rune::icon(&atoms::SWORDS, 14.0).color(m.fg_muted),
            "Defend it".into(),
            text(meta).font(ty::META).color(m.fg_muted),
            false,
            false,
            |s: &mut State| {
                s.review_ui.frame.picker_open = false;
                whiteboard::open_quiz(s);
            },
            k,
        ));
    }

    col()
        .key("review/picker/body")
        .w_full()
        .child(list)
        .child(
            row()
                .w_full()
                .h(36.0)
                .px(12.0)
                .gap(6.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .child(Keybind::new(&["↑", "↓"]).build(k))
                .child(text("move").font(ty::META).color(m.fg_muted))
                .child(el().w(6.0))
                .child(Keybind::new(&["↵"]).build(k))
                .child(text("open").font(ty::META).color(m.fg_muted))
                .child(spacer())
                .child(Keybind::new(&["Esc"]).build(k))
                .child(text("closes").font(ty::META).color(m.fg_muted)),
        )
}

#[allow(clippy::too_many_arguments)]
fn picker_row(key: String, lead: El, title: String, trail: El, active: bool, done: bool, on: impl Fn(&mut State) + 'static, k: &Kit) -> El {
    let m = colors();
    let r = row()
        .key(key)
        .label(title.clone())
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 0.0, 2.0], if active { m.fg } else { rune::Color::TRANSPARENT })
        .child(row().w(24.0).center_y().child(lead))
        .child(
            text(title)
                .font(if active { ty::LABEL_MEDIUM } else { ty::LABEL })
                .color(if done && !active { m.fg_muted } else { m.fg })
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(trail)
        .on_press(on);
    let r = if active { r.fill(m.muted) } else { r };
    crate::ui::pages_list_option(r.radius(0.0), k, active).press_on_return()
}

/// A chapter read or ticked before its files changed: read it again.
pub fn changed_badge(k: &Kit) -> El {
    Badge::new("Changed").variant(BadgeVariant::Warning).build(k).help(CHANGED)
}

/// What a changed chapter's flag says.
pub const CHANGED: &str = "Changed since you read it";

// ---------------------------------------------------------------------------
// Ticks

/// Height of a tick's segment, and of the row that takes its presses.
const TICK_H: f32 = 6.0;
const TICK_HIT_H: f32 = 28.0;
/// Padding either side of a segment: it widens the press target, not the segment.
const TICK_PAD: f32 = 3.0;

/// (stop, act) → how the segment reads: the screen on show (ink), reviewed
/// (success), an act that has been on show (pale success), or still ahead.
/// An act is "done" by being read, not by being stepped past (`act_visited`).
fn tick_color(s: &State, r: &Review, g: &Guide, cur: (Stop, usize), stop: Stop, act: usize) -> rune::Color {
    let m = colors();
    if (stop, act) == cur {
        return m.fg;
    }
    match stop {
        Stop::Card(ci) if ci < g.sections.len() && r.reviewed.get(ci).copied().unwrap_or(false) => m.success,
        Stop::Card(ci) if acts_of(g, ci) > 1 && super::act_visited(s, ci, act) => m.success.alpha(0.6),
        Stop::Card(ci) if r.changed.contains(&ci) => m.warning,
        // `fg_faint`, not a border colour: the ticks carry meaning (4.6:1 on the bar).
        _ => m.fg_faint,
    }
}

fn tick_help(r: &Review, g: &Guide, stop: Stop, act: usize) -> String {
    let help = tick_place(g, stop, act);
    match stop {
        Stop::Card(ci) if r.changed.contains(&ci) => format!("{help} · {CHANGED}"),
        _ => help,
    }
}

fn tick_place(g: &Guide, stop: Stop, act: usize) -> String {
    let (num, title) = position(g, stop);
    match stop {
        Stop::Card(ci) if acts_of(g, ci) > 1 => format!("{num} {title} · {}", super::act_label(act, false).0),
        Stop::Briefing => "Briefing".into(),
        _ if num == "–" => title,
        _ => format!("{num} {title}"),
    }
}

fn tick(key: String, w: f32, color: rune::Color, help: String, on: impl Fn(&mut State) + 'static, k: &Kit) -> El {
    let t = row()
        .key(key)
        .role("button")
        .label(help.clone())
        .help(help)
        .h(TICK_HIT_H)
        .px(TICK_PAD)
        .center_y()
        .radius(size::RADIUS_SM)
        .child(el().w(w).h(TICK_H).radius(TICK_H / 2.0).fill(color))
        .on_press(on);
    atoms::pressable(t, k)
}

fn ticks(s: &State, r: &Review, g: &Guide, k: &Kit) -> El {
    let m = colors();
    let cur = current(s);
    let mut out = row().key("review/bar/ticks").gap(2.0).center_y().focus_group();
    out = out.child(tick(
        "review/tick/briefing".into(),
        18.0,
        tick_color(s, r, g, cur, Stop::Briefing, 0),
        "Briefing".into(),
        |s: &mut State| go(s, Stop::Briefing, 0),
        k,
    ));
    for ci in chapters::card_list(g) {
        let n = acts_of(g, ci);
        if n > 1 {
            // One chapter, several screens: a box that hugs its segments (12pt
            // tall, as the mockups draw it), under press targets of full height.
            const ACT_W: f32 = 18.0;
            let w = n as f32 * (ACT_W + 2.0 * TICK_PAD);
            let one_way = door_of(g, ci) == Some(DoorKind::OneWay);
            let mut group = row().key(format!("review/tick/{ci}")).gap(0.0).center_y().h(TICK_HIT_H).child(
                el().absolute(0.0, (TICK_HIT_H - 12.0) / 2.0)
                    .size(w, 12.0)
                    .radius(size::RADIUS_SM)
                    .border(1.0, if one_way { m.danger.alpha(0.55) } else { m.border_strong }),
            );
            for a in 0..n {
                group = group.child(tick(
                    format!("review/tick/{ci}/{a}"),
                    ACT_W,
                    tick_color(s, r, g, cur, Stop::Card(ci), a),
                    tick_help(r, g, Stop::Card(ci), a),
                    move |s: &mut State| go(s, Stop::Card(ci), a),
                    k,
                ));
            }
            out = out.child(group);
        } else {
            out = out.child(tick(
                format!("review/tick/{ci}"),
                22.0,
                tick_color(s, r, g, cur, Stop::Card(ci), 0),
                tick_help(r, g, Stop::Card(ci), 0),
                move |s: &mut State| go(s, Stop::Card(ci), 0),
                k,
            ));
        }
    }
    if g.whiteboard.as_ref().is_some_and(|w| !w.quiz.is_empty()) {
        let done = g.whiteboard.as_ref().is_some_and(|w| whiteboard::quiz_score(w, &r.quiz_answers).answered == w.quiz.len());
        out = out.child(atoms::pressable(
            row()
                .key("review/tick/defend")
                .role("button")
                .label("Defend it")
                .help("Defend it: the quiz on the whiteboard")
                .size(28.0, TICK_HIT_H)
                .center()
                .radius(size::RADIUS_SM)
                .child(rune::icon(&atoms::SWORDS, 13.0).color(if done { m.success } else { m.fg_muted }))
                .on_press(|s: &mut State| whiteboard::open_quiz(s)),
            k,
        ));
    }
    out
}

/// One column: the ticks as a hairline along the bar's bottom edge. It shows
/// where the reader is and takes no presses (a 2pt line can't be hit): the
/// picker and J / K move there.
fn hairline(s: &State, r: &Review, g: &Guide) -> El {
    let cur = current(s);
    let mut line = row().key("review/bar/hairline").w_full().h(3.0).gap(2.0).px(12.0).a11y_hidden();
    for (stop, act) in super::screens(g) {
        let w = if stop == Stop::Briefing { 0.5 } else { 1.0 };
        line = line.child(el().grow(w).h(3.0).radius(1.5).fill(tick_color(s, r, g, cur, stop, act)));
    }
    line
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;
    use crate::views::review::dialogs;
    use crate::views::review::frame::{EXPLAIN, READ, UNDERSTAND};

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.update(|s, _| dialogs::ready_1482(s));
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    fn color(s: &State, stop: Stop, act: usize) -> rune::Color {
        let r = s.review.as_ref().unwrap();
        tick_color(s, r, r.guide.as_ref().unwrap(), current(s), stop, act)
    }

    #[test]
    fn a_tick_is_earned_by_reading_not_by_jumping_past() {
        let mut rt = app();
        let m = colors();
        // Straight to Explain it: the two acts before it were never on show.
        rt.update(|s, _| go(s, Stop::Card(1), EXPLAIN));
        assert_eq!(color(&rt.state, Stop::Card(1), EXPLAIN), m.fg, "the screen on show");
        assert_eq!(color(&rt.state, Stop::Card(1), UNDERSTAND), m.fg_faint, "skipped, so not ticked");
        assert_eq!(color(&rt.state, Stop::Card(1), READ), m.fg_faint);
        // Read them: now they count.
        rt.update(|s, _| {
            go(s, Stop::Card(1), UNDERSTAND);
            go(s, Stop::Card(1), READ);
            go(s, Stop::Card(1), EXPLAIN);
        });
        assert_eq!(color(&rt.state, Stop::Card(1), UNDERSTAND), m.success.alpha(0.6));
        assert_eq!(color(&rt.state, Stop::Card(1), READ), m.success.alpha(0.6));
        // Reviewed: the whole chapter is done.
        rt.update(|s, _| s.review.as_mut().unwrap().reviewed[1] = true);
        assert_eq!(color(&rt.state, Stop::Card(1), UNDERSTAND), m.success);
        // Ahead reads at 3:1 or better on the bar, not as a border.
        assert_eq!(color(&rt.state, Stop::Card(2), 0), m.fg_faint);
    }

    #[test]
    fn the_hairline_shows_but_takes_no_presses() {
        let mut rt = App::new(crate::spec()).headless_runtime((960.0, 600.0), Env::new(true, 1.0));
        rt.update(|s, _| dialogs::ready_1482(s));
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("review/bar/hairline").is_some(), "one column: the ticks are a hairline");
        assert!(rt.find("review/tick/briefing").is_none());
        assert!(rt.find("review/bar/prev").is_some() && rt.find("review/bar/next").is_some());
    }
}

