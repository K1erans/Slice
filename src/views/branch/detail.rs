//! Detail pane: the Briefing for one branch.

use rune::{El, Key, ScrollSpec, col, row, spacer, text};
use rune_kit::{
    Badge, Button, ButtonVariant, Collapsible, DescriptionList, IconButton, IconButtonVariant, Kit, Menu, MenuItem,
    TextInput,
};

use super::{
    Next, actions, commit_rows, compare_main, files_touched, is_main, is_waiting, meta_line, next_actions, own_commits, pr_of,
};
use crate::icons;
use crate::state::*;
use crate::theme::{mila, size, ty};
use crate::ui;

pub(super) fn view(s: &State, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let body = col()
        .key("branch/briefing")
        .w_full()
        .max_w(size::READING_W + 2.0 * size::DETAIL_PX)
        .px(size::DETAIL_PX)
        .pt(size::DETAIL_PT)
        .pb(48.0)
        .gap(28.0)
        .child(title(s, i, k, layer))
        .child(intent(s, i))
        .child(next_action(s, i, k))
        .child(sections(s, i, k))
        .child(details(s, i, k));
    col()
        .key("branch/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(mila().bg)
        .scroll(ScrollSpec::default())
        .child(body)
}

// 1 — title + status line ----------------------------------------------------

fn title(s: &State, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = mila();
    let b = &s.branches[i];
    let ui = &s.branch_ui;

    let name: El = if ui.renaming {
        TextInput::new(&ui.rename)
            .label("Branch name")
            .text_style(ty::TITLE_MONO)
            .height(28.0)
            .width(Some(420.0))
            .autofocus()
            .select_all_on_focus(true)
            .on_edit(|s: &mut State| &mut s.branch_ui.rename)
            .on_submit(move |s: &mut State, tx: &mut rune::Tx| actions::apply_rename(s, i, tx))
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _tx: &mut rune::Tx| {
                if ev.key == Key::Escape {
                    s.branch_ui.renaming = false;
                    true
                } else {
                    false
                }
            })
            .build(k)
            .key("branch/rename")
    } else {
        text(b.name.clone()).key("branch/title").font(ty::TITLE_MONO).color(m.fg).truncate().selectable(true)
    };

    let mut head = row()
        .w_full()
        .h(32.0)
        .gap(8.0)
        .center_y()
        .child(ui::icon(&icons::GIT_BRANCH, m.fg_muted))
        .child(name);
    if i == s.current_branch && !ui.renaming {
        head = head.child(Badge::new("Current").build(k).key("branch/current-badge"));
    }
    if ui.renaming {
        head = head.child(text("Enter to rename · Esc to cancel").font(ty::META).color(m.fg_faint));
    }
    head = head.child(spacer());
    if i == s.current_branch {
        head = head.child(
            Button::new("Review branch")
                .icon(&icons::BOOK_OPEN)
                .variant(ButtonVariant::Ghost)
                .help("Guided review of everything on this branch")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    crate::views::review::start(s, crate::guide::ReviewTarget::Branch, tx)
                })
                .build(k)
                .key("branch/review"),
        );
    }
    head = head.child(more_menu(s, i, k, layer));

    col().key("branch/head").w_full().gap(6.0).child(head).child(status_line(s, i))
}

fn status_line(s: &State, i: usize) -> El {
    let m = mila();
    let b = &s.branches[i];
    let meta = |t: String| text(t).font(ty::META).color(m.fg_muted);
    let mut parts = Vec::new();
    if b.published {
        if b.ahead > 0 {
            parts.push(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(ui::unpushed_marker())
                    .child(text(format!("{} not pushed", b.ahead)).font(ty::META).color(m.warning)),
            );
        }
        if b.behind > 0 {
            parts.push(meta(format!("↓{} behind origin", b.behind)));
        }
        if b.ahead == 0 && b.behind == 0 {
            parts.push(meta("In sync with origin".into()));
        }
        parts.push(
            row()
                .gap(4.0)
                .center_y()
                .child(rune::icon(&icons::CLOUD, 12.0).color(m.fg_muted))
                .child(meta("Published".into())),
        );
    } else {
        parts.push(text("Not published").font(ty::META).color(m.warning));
    }
    parts.push(meta(format!("Last commit {} by {}", b.last_commit_age, b.author)));
    meta_line(parts).key("branch/status").pl(24.0).flex_wrap()
}

// 2 — intent headline -------------------------------------------------------

fn intent(s: &State, i: usize) -> El {
    let m = mila();
    let b = &s.branches[i];
    let (ahead, behind) = compare_main(s, i);
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });

    let headline = match pr_of(s, i) {
        Some(pr) => pr.title.clone(),
        None if i == s.current_branch && !is_main(s, i) => {
            own_commits(s).first().map(|c| c.summary.clone()).unwrap_or_else(|| b.last_commit_summary.clone())
        }
        None => b.last_commit_summary.clone(),
    };
    let commits = |n: usize| plural(n, "commit");
    let sentence = if i == s.current_branch {
        let pr = pr_of(s, i);
        match s.next_action() {
            NextAction::Commit => format!(
                "You have {} on top of {}. Commit them to keep going.",
                plural(s.changes.len(), "uncommitted change"),
                commits(ahead),
            ),
            NextAction::Push(n) => match pr {
                Some(pr) => format!("{} not on origin yet. Push to update pull request #{}.", commits(n), pr.number),
                None => format!("{} not on origin yet. Push so others can see your work.", commits(n)),
            },
            NextAction::Pull(n) => format!("Origin has {} you don't have. Pull to catch up.", commits(n)),
            NextAction::Publish => "This branch isn't on origin yet. Publish it to share your work.".to_string(),
            NextAction::CreatePr => {
                format!("{} pushed and no pull request yet. Open one to get it reviewed.", commits(ahead))
            }
            NextAction::None => match pr {
                Some(pr) => {
                    format!("Pull request #{} is open against {}. Nothing else is waiting on you here.", pr.number, pr.base)
                }
                None if is_main(s, i) => "You're on the default branch. Start a new branch to make changes.".to_string(),
                None => "Nothing here yet. Make some changes and commit them.".to_string(),
            },
        }
    } else if is_main(s, i) {
        format!("The default branch, last updated {} by {}.", b.last_commit_age, b.author)
    } else {
        let mut t = format!("{}'s work, {} ahead of main", b.author, plural(ahead, "commit"));
        if behind > 0 {
            t.push_str(&format!(" and {behind} behind"));
        }
        t.push_str(&format!(". You're on {}.", s.branch().name));
        t
    };
    col()
        .key("branch/intent")
        .w_full()
        .gap(4.0)
        .child(text(headline).font(ty::ROW_TITLE).color(m.fg).wrap())
        .child(text(sentence).font(ty::BODY).color(m.fg_muted).wrap())
}

// 3 — one next action + one secondary ----------------------------------------

fn label(a: Next) -> String {
    match a {
        Next::Commit => "Commit changes".into(),
        Next::Push(n) => format!("Push origin ↑{n}"),
        Next::Pull(n) => format!("Pull origin ↓{n}"),
        Next::Publish => "Publish branch".into(),
        Next::CreatePr => "Create pull request".into(),
        Next::ViewPr(n) => format!("View pull request #{n}"),
        Next::Switch => "Switch to branch".into(),
        Next::History => "View history".into(),
        Next::Merge => "Merge into current".into(),
    }
}

fn icon_for(a: Next) -> &'static rune::Icon {
    match a {
        Next::Commit => &icons::GIT_COMMIT_HORIZONTAL,
        Next::Push(_) => &icons::ARROW_UP,
        Next::Pull(_) => &icons::ARROW_DOWN,
        Next::Publish => &icons::CLOUD_UPLOAD,
        Next::CreatePr | Next::ViewPr(_) => &icons::GIT_PULL_REQUEST,
        Next::Switch => &icons::GIT_BRANCH,
        Next::History => &icons::HISTORY,
        Next::Merge => &icons::GIT_MERGE,
    }
}

fn next_action(s: &State, i: usize, k: &Kit) -> El {
    let (primary, secondary) = next_actions(s, i);
    // Cherry only when something is waiting on the user; "View PR" / "View history" stay secondary.
    let cherry = is_waiting(primary);
    let primary_btn = if cherry {
        Button::new(label(primary))
            .icon(icon_for(primary))
            .variant(ButtonVariant::Contrast)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| actions::run(s, i, primary, tx))
            .build(&crate::theme::cherry_kit(k))
    } else {
        Button::new(label(primary))
            .icon(icon_for(primary))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| actions::run(s, i, primary, tx))
            .build(k)
    };
    let mut r = row().key("branch/actions").gap(8.0).center_y().child(primary_btn.key("branch/action/primary"));
    if secondary != primary {
        r = r.child(
            Button::new(label(secondary))
                .icon(icon_for(secondary))
                .variant(if cherry { ButtonVariant::Neutral } else { ButtonVariant::Ghost })
                .on_press(move |s: &mut State, tx: &mut rune::Tx| actions::run(s, i, secondary, tx))
                .build(k)
                .key("branch/action/secondary"),
        );
    }
    r
}

/// The "more" menu: Rename, Delete, Merge into current.
fn more_menu(s: &State, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let open = s.branch_ui.menu_open;
    let is_current = i == s.current_branch;
    let trigger = IconButton::new(&icons::ELLIPSIS)
        .variant(IconButtonVariant::Ghost)
        .label("More branch actions")
        .expanded(open)
        .on_press(|s: &mut State| s.branch_ui.menu_open = !s.branch_ui.menu_open)
        .build(k);
    let merge_label = format!("Merge into {}", s.branch().name);
    Menu::new("branch/more")
        .label("Branch actions")
        .trigger(trigger)
        .placement(rune_kit::Placement::BottomEnd)
        .min_width(200.0)
        .item(
            MenuItem::new("Rename…")
                .key("rename")
                .icon(&icons::FILE_PEN)
                .on_select(move |s: &mut State| actions::start_rename(s, i)),
        )
        .item(
            MenuItem::new(merge_label)
                .key("merge")
                .icon(&icons::GIT_MERGE)
                .disabled(is_current)
                .on_select_tx(move |s: &mut State, tx: &mut rune::Tx| actions::merge_into_current(s, i, tx)),
        )
        .separator()
        .item(
            MenuItem::new("Delete…")
                .key("delete")
                .icon(&icons::TRASH_2)
                .danger(true)
                .disabled(!actions::can_delete(s, i))
                .on_select(|s: &mut State| {
                    s.branch_ui.menu_open = false;
                    s.branch_ui.confirm_delete = true;
                }),
        )
        .open(open)
        .on_close(|s: &mut State| s.branch_ui.menu_open = false)
        .build(k, layer)
}

// 4 — sections ----------------------------------------------------------------

fn sections(s: &State, i: usize, k: &Kit) -> El {
    let m = mila();
    let rows = commit_rows(s, i);
    let (files, adds, dels) = files_touched(s, i);

    let mut recent = card("branch/section/commits");
    for (n, c) in rows.iter().take(3).enumerate() {
        let mut line = row().key(format!("branch/recent/{n}")).w_full().h(32.0).px(12.0).gap(8.0).center_y();
        if n > 0 {
            line = line.border_sides([1.0, 0.0, 0.0, 0.0], m.border);
        }
        line = line
            .child(rune::icon(&icons::GIT_COMMIT_HORIZONTAL, 14.0).color(m.fg_faint))
            .child(text(c.summary.clone()).font(ty::LABEL).color(m.fg).truncate().shrink().min_w(0.0))
            .children(c.unpushed.then(ui::unpushed_marker))
            .child(spacer())
            .child(text(c.age.clone()).font(ty::META).color(m.fg_muted));
        recent = recent.child(line);
    }
    let unpushed = rows.iter().filter(|c| c.unpushed).count();
    let commits_title = if unpushed > 0 { format!("Recent commits · {unpushed} not pushed") } else { "Recent commits".into() };
    let view_all = (rows.len() > 3 && i == s.current_branch).then(|| {
        Button::new(format!("View all {}", rows.len()))
            .variant(ButtonVariant::Ghost)
            .control_size(rune_kit::ControlSize::Small)
            .on_press(|s: &mut State| s.navigate(Route::History))
            .build(k)
            .key("branch/recent/all")
    });

    let mut out = col().key("branch/sections").w_full().gap(24.0).child(section(&commits_title, view_all, recent));

    if !is_main(s, i) {
        // A static summary line, not a card: nothing to press here.
        let files_body = row()
            .key("branch/section/files")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(ui::icon(&icons::FILE_DIFF, m.fg_muted))
            .child(
                text(format!("{files} file{} changed vs main", if files == 1 { "" } else { "s" }))
                    .font(ty::LABEL)
                    .color(m.fg),
            )
            .child(spacer())
            .child(crate::views::diff::stats(adds, dels));
        out = out.child(section("Files touched", None, files_body));
    }

    if let Some(pr) = pr_of(s, i) {
        let checks = match pr.checks {
            ChecksState::Passing => (&icons::CIRCLE_CHECK, m.success, "Checks passing"),
            ChecksState::Failing => (&icons::CIRCLE_X, m.danger, "Checks failing"),
            ChecksState::Pending => (&icons::CIRCLE_DOT, m.warning, "Checks pending"),
        };
        let number = pr.number;
        let pr_row = row()
            .key("branch/pr-row")
            .role("button")
            .label(pr.title.clone())
            .w_full()
            .px(12.0)
            .py(12.0)
            .gap(12.0)
            .center_y()
            .on_press(move |s: &mut State| s.open_pull_request(number))
            .child(ui::icon(&icons::GIT_PULL_REQUEST, m.success))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(pr.title.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                    .child(meta_line(vec![
                        text(format!("#{}", pr.number)).font(ty::META).color(m.fg_muted),
                        text(format!("into {}", pr.base)).font(ty::META).color(m.fg_muted),
                        text(pr.age.clone()).font(ty::META).color(m.fg_muted),
                    ])),
            )
            .child(rune::icon(checks.0, 14.0).color(checks.1))
            .child(text(checks.2).font(ty::META).color(m.fg_muted))
            .child(rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(m.fg_faint));
        let pr_card = card("branch/section/pr").child(ui::pressable(pr_row, k));
        out = out.child(section("Pull request", None, pr_card));
    }
    out
}

fn section(title: &str, action: Option<El>, body: El) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(row().w_full().h(24.0).gap(8.0).center_y().child(ui::eyebrow(title)).child(spacer()).children(action))
        .child(body)
}

fn card(key: &str) -> El {
    let m = mila();
    col()
        .key(key.to_owned())
        .w_full()
        .fill(m.surface)
        .border(1.0, m.border)
        .radius(size::RADIUS_LG)
        .clip_rounded(size::RADIUS_LG)
}

// 5 — collapsed details -------------------------------------------------------

fn details(s: &State, i: usize, k: &Kit) -> El {
    let b = &s.branches[i];
    let upstream = if b.published { format!("origin/{}", b.name) } else { "None".into() };
    let tracking = if b.published {
        format!("↑{} ↓{} vs origin/{}", b.ahead, b.behind, b.name)
    } else {
        "Not tracking a remote branch".into()
    };
    let created = if is_main(s, i) {
        "Repository default".to_string()
    } else {
        let age = if i == s.current_branch {
            own_commits(s).last().map(|c| c.age.clone()).unwrap_or_else(|| "just now".into())
        } else {
            commit_rows(s, i).last().map(|c| c.age.clone()).unwrap_or_default()
        };
        format!("from main, {age}")
    };
    let list = DescriptionList::new()
        .key("branch/details/list")
        .label_width(110.0)
        .item_mono("Upstream", upstream)
        .item("Tracking", tracking)
        .item("Created", created)
        .item("Author", b.author.clone())
        .build(k);
    Collapsible::new("Details", s.branch_ui.details_open)
        .arrow_always()
        .on_toggle(|s: &mut State| s.branch_ui.details_open = !s.branch_ui.details_open)
        .child(col().w_full().pt(8.0).child(list))
        .build(k)
        .key("branch/details")
}
