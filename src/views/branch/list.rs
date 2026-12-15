//! Browse branches without checking them out. The briefing owns checkout and comparison.
use rune::{El, Key, Tx, col, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit, TextInput};

use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

pub(super) fn view(s: &State, index: usize, k: &Kit) -> El {
    let m = colors();
    let query = s.branch_ui.search.text.trim().to_lowercase();
    let header = ui::list_header("branch/list/header")
        .px(10.0)
        .child(
            TextInput::new(&s.branch_ui.search)
                .label("Filter branches")
                .placeholder("Filter branches")
                .leading_icon(&icons::SEARCH)
                .width(None)
                .clear_button()
                .on_edit(|s: &mut State| &mut s.branch_ui.search)
                .build(k)
                .key("branch/search")
                .grow(1.0),
        )
        .child(
            IconButton::new(&icons::PLUS)
                .variant(IconButtonVariant::Ghost)
                .label("New branch")
                .shortcut(crate::app::keys::NEW_BRANCH)
                .on_press(super::start_new_branch)
                .build(k)
                .key("branch/new"),
        );
    let mut pane = col()
        .key("branch/list")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(header);
    if let Some(edit) = &s.branch_ui.new_branch {
        pane = pane.child(
            col()
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .child(text(format!("From {}", s.branch().name)).font(ty::META).color(m.fg_muted).truncate())
                .child(
                    TextInput::new(edit)
                        .label("New branch name")
                        .placeholder("New branch name")
                        .leading_icon(&icons::GIT_BRANCH)
                        .width(None)
                        .on_edit_opt(|s: &mut State| s.branch_ui.new_branch.as_mut())
                        .on_submit(super::create_branch)
                        .on_key(|s: &mut State, ev, _tx| {
                            if ev.key == Key::Escape {
                                s.branch_ui.new_branch = None;
                                return true;
                            }
                            false
                        })
                        .build(k)
                        .key("branch/new-name")
                        .w_full(),
                )
                .child(text("Enter to create and switch · Esc to cancel").font(ty::META).color(m.fg_muted)),
        );
    }
    let mut rows = ui::list_body("branch/list/rows", "Branches");
    let mut found = false;
    for (i, b) in s.branches.iter().enumerate() {
        if !b.name.to_lowercase().contains(&query) {
            continue;
        }
        found = true;
        let current = i == s.current_branch;
        let mut title = row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(if current {
                ui::icon(&icons::CHECK, m.success).label("Checked out")
            } else {
                ui::icon(&icons::GIT_BRANCH, m.fg_muted)
            })
            .child(text(b.name.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate().grow(1.0).min_w(0.0).shrink());
        for (n, direction) in [(b.ahead, "↑"), (b.behind, "↓")] {
            if n > 0 {
                title = title.child(text(format!("{direction}{n}")).font(ty::COUNT).color(m.fg_muted));
            }
        }
        let meta = format!("{} · {}", if current { "Current" } else { &b.author }, b.last_commit_age);
        rows = rows.child(
            ui::list_row(format!("branch/row/{i}"), b.name.clone(), index == i, k)
                .child(title)
                .child(text(meta).font(ty::META).color(m.fg_muted).pl(24.0))
                .on_press(move |s: &mut State| {
                    s.branch_ui.renaming = false;
                    s.branch_ui.details_open = false;
                    s.navigate(Route::Branch(i));
                }),
        );
    }
    if !found {
        // The shared empty state grows to fill the pane, so it sits outside the scrolling rows.
        return pane.child(ui::empty_state(
            "branch/list-empty",
            ui::EmptyKind::List,
            &icons::SEARCH,
            "No matching branches",
            "",
            None,
        ));
    }
    pane.child(rows)
}

/// The shared commit row. A real commit opens in History; a derived one (another
/// branch's mock tip) says how to see it.
pub(super) fn commit_row(s: &State, branch: usize, r: usize, c: &super::CommitRow, k: &Kit) -> El {
    let full = c.full_sha.clone();
    let in_history = full.as_ref().is_some_and(|sha| s.history().iter().any(|&j| &s.commits[j].sha == sha));
    let name = s.branches[branch].name.clone();
    ui::commit_row(
        format!("branch/commit/{r}"),
        ui::CommitRowInfo { summary: &c.summary, author: &c.author, age: &c.age, short_sha: &c.sha, unpushed: c.unpushed, tags: &[] },
        false,
        k,
    )
    .on_press(move |s: &mut State, tx: &mut Tx| match (&full, in_history) {
        (Some(sha), true) => {
            crate::views::history::show_commit(s, sha.clone());
        }
        _ => s.toast(format!("Switch to {name} to browse its history"), false, tx),
    })
}
