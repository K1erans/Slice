//! Browse branches without checking them out. The briefing owns checkout and comparison.
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{El, GrowthSpec, Key, KeyEvent, ScrollSpec, Tx, col, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit, TextInput};

use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

const BRANCH_ROW_H: f32 = 56.0;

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
    let vis: Vec<usize> = s
        .branches
        .iter()
        .enumerate()
        .filter(|(_, b)| b.name.to_lowercase().contains(&query))
        .map(|(i, _)| i)
        .collect();
    if vis.is_empty() {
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

    let mut keys_hasher = std::collections::hash_map::DefaultHasher::new();
    vis.len().hash(&mut keys_hasher);
    for &i in &vis {
        i.hash(&mut keys_hasher);
    }
    let keys_version = keys_hasher.finish();
    let vis_len = vis.len();
    let vis_rc = Rc::new(vis);
    let key_vis = Rc::clone(&vis_rc);
    let build_vis = Rc::clone(&vis_rc);
    let kit = k.clone();

    let rows = ui::pages_listbox("branch/list/rows", "Branches")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .py(8.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("branch/list/virtual")
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    vis_len,
                    BRANCH_ROW_H,
                    move |_s: &State, idx: usize| Cow::Owned(format!("branch/row/{}", key_vis[idx])),
                    move |s: &State, idx: usize| {
                        let i = build_vis[idx];
                        let b = &s.branches[i];
                        let current = i == s.current_branch;
                        let selected = index == i;
                        let key = format!("branch/row/{i}");
                        let version = (
                            &b.name,
                            b.ahead,
                            b.behind,
                            &b.author,
                            &b.last_commit_age,
                            current,
                            selected,
                            crate::theme::generation(),
                        );
                        rune::memo(key.clone(), version, || {
                            let m = colors();
                            let mut title = row()
                                .w_full()
                                .center_y()
                                .gap(8.0)
                                .child(if current {
                                    ui::icon(&icons::CHECK, m.success).label("Checked out")
                                } else {
                                    ui::icon(&icons::GIT_BRANCH, m.fg_muted)
                                })
                                .child(
                                    text(b.name.clone())
                                        .font(ty::LABEL_MEDIUM)
                                        .color(m.fg)
                                        .truncate()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .shrink(),
                                );
                            for (n, direction) in [(b.ahead, "↑"), (b.behind, "↓")] {
                                if n > 0 {
                                    title = title.child(text(format!("{direction}{n}")).font(ty::COUNT).color(m.fg_muted));
                                }
                            }
                            let meta = format!("{} · {}", if current { "Current" } else { &b.author }, b.last_commit_age);
                            ui::list_row(key.clone(), b.name.clone(), selected, &kit)
                                .h(BRANCH_ROW_H)
                                .child(title)
                                .child(text(meta).font(ty::META).color(m.fg_muted).pl(24.0))
                                .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
                                    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
                                        return false;
                                    }
                                    let q = s.branch_ui.search.text.trim().to_lowercase();
                                    let nav: Vec<usize> = s
                                        .branches
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, b)| b.name.to_lowercase().contains(&q))
                                        .map(|(bi, _)| bi)
                                        .collect();
                                    if nav.is_empty() {
                                        return false;
                                    }
                                    let pos = nav.iter().position(|&bi| bi == i).unwrap_or(0);
                                    let next = match ev.key {
                                        Key::Home => 0,
                                        Key::End => nav.len() - 1,
                                        Key::Up => (pos + nav.len() - 1) % nav.len(),
                                        Key::Down => (pos + 1) % nav.len(),
                                        Key::PageUp => pos.saturating_sub(10),
                                        Key::PageDown => (pos + 10).min(nav.len() - 1),
                                        _ => return false,
                                    };
                                    let target_i = nav[next];
                                    let target_key = format!("branch/row/{target_i}");
                                    s.branch_ui.renaming = false;
                                    s.branch_ui.details_open = false;
                                    s.navigate(Route::Branch(target_i));
                                    tx.scroll_into_view(target_key.clone());
                                    tx.focus_when_shown(target_key, true);
                                    true
                                })
                                .on_press(move |s: &mut State| {
                                    s.branch_ui.renaming = false;
                                    s.branch_ui.details_open = false;
                                    s.navigate(Route::Branch(i));
                                })
                        })
                    },
                )
                .virtual_row_heights(|_s: &State, _idx: usize| Some(BRANCH_ROW_H))
                .virtual_rows_version(keys_version)
                .virtual_overscan(0.75, 0.35),
        );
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
