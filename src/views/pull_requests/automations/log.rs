//! The run log: each action a rule started, newest first, with when, which rule, which pull request and commit,
//! the conditions it matched, and how it ended.

use rune::{El, col, row, text};
use rune_kit::{Badge, BadgeVariant, Kit};

use super::{card, empty_row, entries, section};
use crate::automations::store::{LogEntry, Outcome};
use crate::state::State;
use crate::theme::{colors, ty};
use crate::ui;

/// The badge an outcome shows: what to read and its colour.
pub(super) fn outcome(o: &Outcome) -> (String, BadgeVariant) {
    match o {
        Outcome::Queued => ("Queued".into(), BadgeVariant::Subtle),
        Outcome::Running => ("Running".into(), BadgeVariant::Neutral),
        Outcome::Done(what) => (what.clone(), BadgeVariant::Success),
        Outcome::Failed(why) => (format!("Failed · {why}"), BadgeVariant::Danger),
        Outcome::Cancelled(why) => (format!("Cancelled · {why}"), BadgeVariant::Subtle),
        Outcome::Skipped(why) => (format!("Skipped · {why}"), BadgeVariant::Warning),
    }
}

fn entry(e: &LogEntry, now: u64, k: &Kit) -> El {
    let m = colors();
    let key = format!("automations/log/{}", e.id);
    let ago = crate::views::review::dialogs::posted::ago(now.saturating_sub(e.at) as f64);
    let short: String = e.head.chars().take(7).collect();
    let (label, variant) = outcome(&e.outcome);
    let mut info = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(3.0)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .min_w(0.0)
                .child(
                    text(e.action.clone())
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(ui::meta_dot())
                .child(
                    text(e.rule_name.clone())
                        .font(ty::LABEL)
                        .color(m.fg_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .min_w(0.0)
                .child(
                    text(format!("#{}", e.pr))
                        .font(ty::META_MONO)
                        .color(m.fg_muted),
                )
                .child(text(short).font(ty::META_MONO).color(m.fg_muted))
                .child(ui::meta_dot())
                .child(text(ago).font(ty::META).color(m.fg_muted)),
        );
    if !e.matched.is_empty() {
        info = info.child(
            text(e.matched.join(" · "))
                .key(format!("{key}/matched"))
                .font(ty::META)
                .color(m.fg_faint)
                .truncate(),
        );
    }
    row()
        .key(key.clone())
        .w_full()
        .px(16.0)
        .py(11.0)
        .gap(14.0)
        .center_y()
        .child(info)
        .child(
            row().shrink().min_w(0.0).max_w(320.0).child(
                Badge::new(label.clone())
                    .variant(variant)
                    .build(k)
                    .help(label)
                    .key(format!("{key}/outcome")),
            ),
        )
}

pub(super) fn view(s: &State, k: &Kit) -> El {
    let log = entries(s);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let rows = if log.is_empty() {
        vec![empty_row(
            "automations/log/empty",
            "No runs yet. When a rule starts a job on a pull request, it shows here.",
        )]
    } else {
        log.iter().rev().map(|e| entry(e, now, k)).collect()
    };
    section(
        "automations/log",
        "Run log",
        "Each rule runs at most once per pull request and commit. New commits cancel a run that hasn't finished.",
        None,
        card(rows),
    )
}
