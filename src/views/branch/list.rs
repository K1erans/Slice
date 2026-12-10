//! Middle list: the branch's commits, then a "Compare with main" summary.

use rune::{El, Tx, col, row, text};
use rune_kit::Kit;

use super::{CommitRow, commit_rows, compare_main, is_main};
use crate::icons;
use crate::state::*;
use crate::theme::{mila, size, ty};
use crate::ui;

pub(super) fn view(s: &State, i: usize, k: &Kit) -> El {
    let m = mila();
    let rows = commit_rows(s, i);
    let selected = s.branch_ui.selected.filter(|(b, _)| *b == i).map(|(_, r)| r);
    let n = rows.len();

    let header = ui::list_header("branch/list/header")
        .child(text(if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") }).font(ty::LABEL_MEDIUM).color(m.fg));

    let list = ui::list_body("branch/list/rows", "Commits")
        .children(rows.iter().enumerate().map(|(r, c)| commit_row(s, i, r, c, selected == Some(r), k)));

    col()
        .key("branch/list")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(header)
        .child(list)
        .child(compare(s, i))
}

/// The shared commit row. A real commit opens in History; a derived one (another
/// branch's mock tip) says how to see it.
fn commit_row(s: &State, branch: usize, r: usize, c: &CommitRow, selected: bool, k: &Kit) -> El {
    let full = c.full_sha.clone();
    let in_history = full.as_ref().is_some_and(|sha| s.history().iter().any(|&j| &s.commits[j].sha == sha));
    let name = s.branches[branch].name.clone();
    ui::commit_row(
        format!("branch/commit/{r}"),
        ui::CommitRowInfo {
            summary: &c.summary,
            author: &c.author,
            age: &c.age,
            short_sha: &c.sha,
            unpushed: c.unpushed,
            tags: &[],
        },
        selected,
        k,
    )
    .on_press(move |s: &mut State, tx: &mut Tx| {
        s.branch_ui.selected = Some((branch, r));
        match (&full, in_history) {
            (Some(sha), true) => {
                s.history_ui.selected = Some(sha.clone());
                s.history_ui.search.clear();
                s.navigate(Route::History);
            }
            _ => s.toast(format!("Switch to {name} to browse its history"), false, tx),
        }
    })
}

/// "Compare with main": ahead/behind counts against the default branch.
fn compare(s: &State, i: usize) -> El {
    let m = mila();
    let (ahead, behind) = compare_main(s, i);
    let body = if is_main(s, i) {
        text("This is the default branch").font(ty::META).color(m.fg_muted)
    } else {
        let counts = row()
            .gap(12.0)
            .center_y()
            .child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(rune::icon(&icons::ARROW_UP, 12.0).color(if ahead > 0 { m.fg } else { m.fg_faint }))
                    .child(text(format!("{ahead} ahead")).font(ty::COUNT).color(m.fg_muted)),
            )
            .child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(rune::icon(&icons::ARROW_DOWN, 12.0).color(if behind > 0 { m.warning } else { m.fg_faint }))
                    .child(text(format!("{behind} behind")).font(ty::COUNT).color(m.fg_muted)),
            );
        col().gap(4.0).child(counts).child(
            text(if ahead == 0 && behind == 0 {
                "Up to date with main".to_string()
            } else if behind == 0 {
                format!("{ahead} commit{} not in main yet", if ahead == 1 { "" } else { "s" })
            } else {
                format!("main has {behind} commit{} you don't have", if behind == 1 { "" } else { "s" })
            })
            .font(ty::META)
            .color(m.fg_faint),
        )
    };
    col()
        .key("branch/compare")
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(ui::icon(&icons::GIT_COMPARE, m.fg_muted))
                .child(text("Compare with main").font(ty::LABEL_MEDIUM).color(m.fg)),
        )
        .child(body)
}
