//! Dialogs of the Branch overview: create pull request, confirm delete. Both use the
//! shared `ui::confirm_dialog` anatomy.

use rune::{El, Tx, text};
use rune_kit::{Field, Kit, Select, SelectAppearance, TextArea, TextInput};

use super::{actions, compare_main};
use crate::state::*;
use crate::theme::{colors, ty};
use crate::ui;

/// Create-PR dialog: title + body inputs and a base-branch select.
pub(crate) fn create_pr(s: &State, i: usize, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.branch_ui;
    if s.is_local() || !ui.create_pr_open {
        return;
    }
    let b = &s.branches[i];
    let bases: Vec<&str> = s.branches.iter().filter(|o| o.name != b.name).map(|o| o.name.as_str()).collect();

    let title = Field::new()
        .label("Title")
        .control(
            TextInput::new(&ui.pr_title)
                .label("Title")
                .placeholder("Title (required)")
                .width(None)
                .autofocus()
                .on_edit(|s: &mut State| &mut s.branch_ui.pr_title)
                .on_submit(move |s: &mut State, tx: &mut Tx| actions::create_pr(s, i, tx))
                .build(k)
                .key("branch/pr/title"),
        )
        .build(k);
    let body = Field::new()
        .label("Description")
        .control(
            TextArea::new(&ui.pr_body)
                .label("Description")
                .placeholder("What does this change, and why?")
                .width(None)
                .rows(5)
                .on_edit(|s: &mut State| &mut s.branch_ui.pr_body)
                .build(k)
                .key("branch/pr/body"),
        )
        .build(k);
    let base = Field::new()
        .label("Base branch")
        .control(
            Select::new("branch/pr/base", &bases)
                .current(Some(ui.pr_base.as_str()))
                .label("Base branch")
                .appearance(SelectAppearance::Field)
                .fill()
                .open(ui.base_open)
                .on_toggle(|s: &mut State| s.branch_ui.base_open = !s.branch_ui.base_open)
                .on_close(|s: &mut State| s.branch_ui.base_open = false)
                .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
                    s.branch_ui.pr_base = v.to_owned();
                    s.branch_ui.base_open = false;
                })
                .build(k, layer),
        )
        .build(k);

    let m = colors();
    let can_create = !ui.pr_title.text.trim().is_empty();
    ui::confirm_dialog("branch/pr", "Create pull request", "Create pull request", ui::ConfirmTone::Primary)
        .description(format!("Open a pull request from {} on {}.", b.name, s.repo().full_name()))
        .width(520.0)
        .enabled(can_create)
        .child(title)
        .child(body)
        .child(base)
        .footer_lead(text(format!("{} → {}", b.name, ui.pr_base)).font(ty::META).color(m.fg_muted).truncate())
        .on_confirm(move |s: &mut State, tx: &mut Tx| actions::create_pr(s, i, tx))
        .build(
            |s: &mut State| {
                s.branch_ui.create_pr_open = false;
                s.branch_ui.base_open = false;
            },
            k,
            layer,
        );
}

/// Delete-confirmation dialog. It is a local delete: say what it does not touch, and warn
/// when work would be lost.
pub(super) fn delete(s: &State, i: usize, k: &Kit, layer: &mut Vec<El>) {
    if !s.branch_ui.confirm_delete {
        return;
    }
    let b = &s.branches[i];
    let mut detail = "Deletes the local branch.".to_string();
    if s.is_local() {
        detail.push_str(" Git checks that it has been merged. Remote branches are unaffected.");
    } else {
        match (b.published, b.pull_request) {
            (true, Some(n)) => detail.push_str(&format!(" origin/{} and pull request #{n} are not affected.", b.name)),
            (true, None) => detail.push_str(&format!(" origin/{} is not affected.", b.name)),
            (false, _) => {}
        }
        if b.ahead > 0 || !b.published {
            detail.push_str(" It has commits that are not on origin; they will be lost.");
        } else {
            let (ahead, _) = compare_main(s, i);
            if ahead > 0 {
                detail.push_str(&format!(
                    " {ahead} commit{} not merged into main yet.",
                    if ahead == 1 { " is" } else { "s are" }
                ));
            }
        }
    }
    ui::confirm_dialog("branch/delete", format!("Delete {}?", b.name), "Delete branch", ui::ConfirmTone::Danger)
        .description(detail)
        .on_confirm(move |s: &mut State, tx: &mut Tx| actions::delete(s, i, tx))
        .build(|s: &mut State| s.branch_ui.confirm_delete = false, k, layer);
}
