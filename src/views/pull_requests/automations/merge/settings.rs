//! The merge rule's own settings in the editor's rule column: where it is saved, who merges, the merge method and
//! the approvals it needs, then the floor every merge rule keeps, as locked rows.

use rune::{El, Tx, col, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, SegmentedControl};
use slice_core::rules::Mode;

use super::{Scope, Settings, Shared, door_callout, door_missing, methods, set, shared};
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::views::pull_requests::automations::editor::{Editor, heading};
use crate::{github, icons};

/// The floor, as people read it: what every merge rule checks before its own conditions (slice-core's
/// `decide::floor`).
pub(super) const FLOOR: [&str; 5] = [
    "Not a draft and not from a fork",
    "GitHub says it can merge",
    "Required checks passed",
    "No change requests",
    "No do-not-merge label",
];

/// The most approvals the stepper goes to.
const MAX_APPROVALS: u32 = 10;

/// One labelled line of the settings card: a label, the control, and a muted line under the control.
fn line(label: &str, control: El, note: String) -> El {
    let m = colors();
    row()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .child(
            text(label.to_owned())
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .w(112.0)
                .pt(6.0),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(6.0)
                .child(control)
                .child(text(note).font(ty::META).color(m.fg_muted).wrap().w_full()),
        )
}

fn scope_line(s: &State, ed: &Editor, m: &Settings, k: &Kit) -> El {
    let branch = super::branch(s);
    let readable = matches!(shared(s), Shared::Missing | Shared::Rules(_));
    let existing = m.was.is_some();
    let mut c = SegmentedControl::new(
        &["Shared", "Personal"],
        Some(usize::from(m.scope == Scope::Personal)),
    )
    .label("Saved")
    .fit()
    .on_pick(|s: &mut State, i: usize, _: &mut Tx| {
        set(s, |m| {
            m.scope = if i == 0 {
                Scope::Shared
            } else {
                Scope::Personal
            }
        })
    });
    let locked = "A saved rule stays where it is. Make a new rule to keep one in the other place.";
    if existing {
        for i in 0..2 {
            c = c
                .segment_state(i, rune_kit::State::Disabled)
                .help(i, locked);
        }
    } else if !readable {
        c = c.segment_state(0, rune_kit::State::Disabled).help(
            0,
            "Slice can’t change the shared rules file until it can read it.",
        );
    }
    let control = c.build(k).key("automations/merge/scope");
    if let Some(status) = super::share::status(s, ed, m) {
        let (control, note) = super::share::scope_control(s, status, control, k);
        return line("Saved", control, note);
    }
    let note = match m.scope {
        Scope::Shared => format!(
            "In .github/slice-merge.yml on {branch}. The merge App and your team follow it."
        ),
        Scope::Personal => {
            "Only on this device. It adds your own steps before you click Merge.".into()
        }
    };
    line("Saved", control, note)
}

fn mode_line(m: &Settings, k: &Kit) -> El {
    let current = usize::from(m.mode == Mode::Automatic);
    let mut c = SegmentedControl::new(&["Ask me", "Merge automatically"], Some(current))
        .label("Who merges")
        .fit()
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| {
            set(s, |m| {
                m.mode = if i == 0 { Mode::Ask } else { Mode::Automatic }
            })
        });
    let note = if m.scope == Scope::Personal {
        let why =
            "Personal rules are always Ask me: they only add steps before your own Merge click.";
        c = c.segment_state(1, rune_kit::State::Disabled).help(1, why);
        why.to_owned()
    } else if m.mode == Mode::Ask {
        "When it’s ready, Slice shows Merge and you click it.".to_owned()
    } else {
        "When it’s ready, the merge App merges it on its own.".to_owned()
    };
    line("Who merges", c.build(k).key("automations/merge/mode"), note)
}

fn method_line(s: &State, m: &Settings, k: &Kit) -> El {
    let allowed = methods(s);
    let labels: Vec<&str> = allowed
        .iter()
        .map(|x| github::Method::from(*x).label())
        .collect();
    let current = allowed.iter().position(|x| *x == m.method);
    let picks = allowed.clone();
    let c = SegmentedControl::new(&labels, current)
        .label("Merge method")
        .fit()
        .on_pick(move |s: &mut State, i: usize, _: &mut Tx| {
            if let Some(&x) = picks.get(i) {
                set(s, |m| m.method = x);
            }
        })
        .build(k)
        .key("automations/merge/method");
    let repo = s
        .github
        .live
        .as_ref()
        .map_or("The repository", |l| l.repo.name.as_str());
    let note = if current.is_none() {
        format!(
            "{repo} doesn’t allow {}. Pick one it allows.",
            github::Method::from(m.method).label().to_lowercase()
        )
    } else {
        format!("Only the methods {repo} allows.")
    };
    line("Merge method", c, note)
}

fn approvals_line(m: &Settings, k: &Kit) -> El {
    let c = colors();
    let n = m.approvals;
    let button = |up: bool| {
        let (icon, label, off) = if up {
            (&icons::PLUS, "More approvals", n >= MAX_APPROVALS)
        } else {
            (&icons::MINUS, "Fewer approvals", n == 0)
        };
        IconButton::new(icon)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label(label)
            .disabled(off)
            .on_press(move |s: &mut State| {
                set(s, |m| {
                    m.approvals = if up {
                        (m.approvals + 1).min(MAX_APPROVALS)
                    } else {
                        m.approvals.saturating_sub(1)
                    }
                })
            })
            .build(k)
            .key(format!(
                "automations/merge/approvals/{}",
                if up { "plus" } else { "minus" }
            ))
    };
    let stepper = row()
        .key("automations/merge/approvals")
        .center_y()
        .gap(2.0)
        .radius(size::RADIUS_MD)
        .border(1.0, c.border)
        .fill(c.bg)
        .child(button(false))
        .child(
            row().w(36.0).center().child(
                text(n.to_string())
                    .key("automations/merge/approvals/value")
                    .font(ty::LABEL_MEDIUM)
                    .color(c.fg),
            ),
        )
        .child(button(true));
    let note = match (n, m.mode) {
        (0, _) => "No approvals needed.".to_owned(),
        (_, Mode::Automatic) => "Only approvals of the latest commit count.".to_owned(),
        (_, Mode::Ask) => {
            "Approvals count as GitHub counts them: any commit, not dismissed.".to_owned()
        }
    };
    line("Approvals", row().child(stepper), note)
}

/// The floor as locked rows: a lock, muted, nothing to remove.
pub(super) fn floor() -> El {
    let m = colors();
    let mut card = col()
        .key("automations/merge/floor")
        .w_full()
        .radius(size::RADIUS_LG)
        .fill(m.bg)
        .border(1.0, m.border);
    for (i, label) in FLOOR.iter().enumerate() {
        let r = row()
            .key(format!("automations/merge/floor/{i}"))
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .help("Every merge rule checks this. It can’t be removed.")
            .child(rune::icon(&rune_kit::glyphs::LOCK, 13.0).color(m.fg_faint))
            .child(
                text(*label)
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        card = card.child(if i == 0 {
            r
        } else {
            r.border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        });
    }
    col()
        .w_full()
        .gap(8.0)
        .child(heading("Always", "Every merge rule checks these too"))
        .child(card)
}

pub(super) fn view(s: &State, ed: &Editor, m: &Settings, k: &Kit) -> El {
    let c = colors();
    let card = col()
        .key("automations/merge/settings")
        .w_full()
        .radius(size::RADIUS_LG)
        .fill(c.surface)
        .border(1.0, c.border)
        .child(scope_line(s, ed, m, k))
        .child(mode_line(m, k).border_sides([1.0, 0.0, 0.0, 0.0], c.border))
        .child(method_line(s, m, k).border_sides([1.0, 0.0, 0.0, 0.0], c.border))
        .child(approvals_line(m, k).border_sides([1.0, 0.0, 0.0, 0.0], c.border));
    let mut out = col().w_full().gap(20.0);
    if door_missing(s, m.scope, &ed.draft.conditions) {
        out = out.child(door_callout(s, k));
    }
    out.child(
        col()
            .w_full()
            .gap(8.0)
            .child(heading("Merge", "Who merges, and how"))
            .child(card),
    )
}
