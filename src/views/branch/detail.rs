//! Detail pane: the Briefing for one branch.

use rune::{El, Key, ScrollSpec, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Collapsible, DescriptionList, IconButton, IconButtonVariant, Kit, Menu, MenuItem,
    TextInput,
};

use super::{
    Next, actions, commit_rows, compare_main, files_touched, is_main, is_waiting, meta_line, next_actions, own_commits, pr_of,
};
use crate::icons;
use crate::local::actions::REMOTE_PREFIX;
use crate::state::*;
use crate::theme::{colors, size, ty};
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
        .child(title(s, i, k, layer));
    let body = if s.is_local() {
        local_briefing(body, s, i, k)
    } else {
        body.child(intent(s, i))
            .child(next_action(s, i, k))
            .child(sections(s, i, k))
            .child(details(s, i, k))
    };
    col()
        .key("branch/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(colors().bg)
        .scroll(ScrollSpec::default())
        .child(body)
}

fn local_briefing(body: El, s: &State, i: usize, k: &Kit) -> El {
    let b = &s.branches[i];
    let mut body = body
        .child(text(b.last_commit_summary.clone()).key("branch/intent").font(ty::ROW_TITLE).color(colors().fg).wrap())
        .child(next_action(s, i, k));
    if i == s.current_branch && !s.commits.is_empty() {
        body = body.child(sections(s, i, k));
    }
    if b.published && !b.name.starts_with(REMOTE_PREFIX) {
        let count = format!("{} ahead · {} behind", b.ahead, b.behind);
        let comparison = row()
            .key("branch/comparison")
            .gap(8.0)
            .center_y()
            .child(ui::icon(&icons::GIT_BRANCH, colors().fg_muted))
            .child(text(count).font(ty::LABEL).color(colors().fg));
        body = body.child(section("Compared with upstream", None, comparison));
    }
    body.child(details(s, i, k))
}

fn local_status(s: &State, i: usize) -> String {
    let b = &s.branches[i];
    if b.name.starts_with(REMOTE_PREFIX) {
        return format!("Remote-tracking branch · {} · {}", b.author, b.last_commit_age);
    }
    if i != s.current_branch {
        return format!("Local branch · {} · {}", b.author, b.last_commit_age);
    }
    let Some(t) = &s.local.target else { return "Opening repository…".into() };
    if t.detached { return "Detached HEAD · Create or switch to a branch to commit".into(); }
    if t.head.is_empty() { return "Current branch · No commits yet".into(); }
    match (&t.remote, &t.upstream) {
        (Some(remote), Some(upstream)) if b.published => format!("Current branch · {remote}/{upstream}"),
        (Some(remote), Some(upstream)) => format!("Current branch · {remote}/{upstream} unavailable"),
        _ => "Current branch · No upstream".into(),
    }
}

// 1 — title + status line ----------------------------------------------------

fn title(s: &State, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let b = &s.branches[i];
    let ui = &s.branch_ui;

    let name: El = if ui.renaming {
        TextInput::new(&ui.rename)
            .label("Branch name")
            .text_style(ty::TITLE_MONO)
            .height(28.0)
            .width(None)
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
            .key("branch/rename").grow(1.0).min_w(0.0)
    } else {
        text(b.name.clone()).key("branch/title").font(ty::TITLE_MONO).color(m.fg).help(b.name.clone()).truncate().shrink().min_w(0.0).selectable(true)
    };

    let mut head = row()
        .w_full()
        .h(32.0)
        .gap(8.0)
        .center_y()
        .child(ui::icon(&icons::GIT_BRANCH, m.fg_muted))
        .child(name);
    // While renaming, the input takes the free width and the hint sits in the status line's slot.
    if !ui.renaming {
        head = head.child(spacer());
    }
    if !s.is_local() || !(b.name.starts_with(REMOTE_PREFIX)
        || i == s.current_branch && s.local.target.as_ref().is_some_and(|t| t.detached)) {
        head = head.child(more_menu(s, i, k, layer));
    }

    let under = if ui.renaming {
        text("Enter to rename · Esc to cancel").key("branch/rename-hint").pl(24.0).font(ty::META).color(m.fg_muted)
    } else {
        status_line(s, i)
    };
    col().key("branch/head").w_full().gap(6.0).child(head).child(under)
}

fn status_line(s: &State, i: usize) -> El {
    let m = colors();
    let b = &s.branches[i];
    if s.is_local() {
        return text(local_status(s, i)).key("branch/status").pl(24.0).font(ty::META).color(m.fg_muted).wrap();
    }
    let meta = |t: String| text(t).font(ty::META).color(m.fg_muted);
    let mut parts = Vec::new();
    if i == s.current_branch {
        parts.push(meta("Current branch".into()));
    }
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
    let m = colors();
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

fn label(s: &State, a: Next) -> String {
    if let Some(t) = &s.local.target {
        let remote = t.remote.as_deref().unwrap_or("remote");
        match a {
            Next::Push(n) => return format!("Push {remote} ↑{n}"),
            Next::Pull(n) => return format!("Pull {remote} ↓{n}"),
            _ => {}
        }
    }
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
        Next::Push(_) => &icons::CLOUD_UPLOAD,
        Next::Pull(_) => &icons::CLOUD_DOWNLOAD,
        Next::Publish => &icons::CLOUD_UPLOAD,
        Next::CreatePr | Next::ViewPr(_) => &icons::GIT_PULL_REQUEST,
        Next::Switch => &icons::GIT_BRANCH,
        Next::History => &icons::HISTORY,
        Next::Merge => &icons::GIT_MERGE,
    }
}

fn next_action(s: &State, i: usize, k: &Kit) -> El {
    let (primary, secondary) = next_actions(s, i);
    // Use the accent only when something is waiting on the user; "View PR" / "View history" stay secondary.
    let use_accent = is_waiting(primary);
    let primary_btn = if use_accent {
        Button::new(label(s, primary))
            .icon(icon_for(primary))
            .variant(ButtonVariant::Contrast)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| actions::run(s, i, primary, tx))
            .build(&crate::theme::primary_kit(k))
    } else {
        Button::new(label(s, primary))
            .icon(icon_for(primary))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| actions::run(s, i, primary, tx))
            .build(k)
    };
    let mut r = row().key("branch/actions").w_full().flex_wrap().gap(8.0).center_y().child(primary_btn.key("branch/action/primary"));
    if secondary != primary && secondary != Next::History {
        r = r.child(
            Button::new(label(s, secondary))
                .icon(icon_for(secondary))
                .disabled(secondary == Next::CreatePr && s.local.busy())
                .variant(if use_accent { ButtonVariant::Neutral } else { ButtonVariant::Ghost })
                .on_press(move |s: &mut State, tx: &mut rune::Tx| actions::run(s, i, secondary, tx))
                .build(k)
                .key("branch/action/secondary"),
        );
    }
    if i == s.current_branch {
        r = r.child(
            Button::new("Review branch")
                .icon(&icons::BOOK_OPEN)
                .variant(if use_accent { ButtonVariant::Neutral } else { ButtonVariant::Ghost })
                .disabled(s.local.busy() || s.local.target.as_ref().is_some_and(|t| t.head.is_empty()))
                .help("Review committed changes on the current branch")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    crate::views::review::start(s, crate::guide::ReviewTarget::Branch, tx)
                })
                .build(k)
                .key("branch/review"),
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
    let m = colors();
    let rows = commit_rows(s, i);


    let mut recent = card("branch/section/commits").padding(4.0);
    for (n, c) in rows.iter().take(3).enumerate() {
        recent = recent.child(super::list::commit_row(s, i, n, c, k));
    }
    let unpushed = rows.iter().filter(|c| c.unpushed).count();
    let commits_title = if unpushed > 0 { format!("Recent commits · {unpushed} not pushed") } else { "Recent commits".into() };
    let view_all = (i == s.current_branch && next_actions(s, i).0 != Next::History).then(|| {
        Button::new("View history")
            .variant(ButtonVariant::Ghost)
            .control_size(rune_kit::ControlSize::Small)
            .on_press(|s: &mut State| {
                s.history_ui.search.clear();
                s.navigate(Route::History);
            })
            .build(k)
            .key("branch/recent/all")
    });

    let mut out = col().key("branch/sections").w_full().gap(24.0).child(section(&commits_title, view_all, recent));

    if s.is_local() { return out; }
    if !is_main(s, i) {
        let (files, adds, dels) = files_touched(s, i);
        // A static summary line, not a card: nothing to press here.
        let files_body = row()
            .key("branch/section/files")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(ui::icon(&icons::FILE_DIFF, m.fg_muted))
            .child(
                text(format!("{files} file{} changed", if files == 1 { "" } else { "s" }))
                    .font(ty::LABEL)
                    .color(m.fg),
            )
            .child(spacer())
            .child(crate::views::diff::stats(adds, dels));
        let (ahead, behind) = compare_main(s, i);
        let comparison = format!("Compared with main · {ahead} ahead · {behind} behind");
        out = out.child(section(&comparison, None, files_body));
    }

    if let Some(pr) = pr_of(s, i) {
        let checks = match pr.checks {
            ChecksState::Passing => (&icons::CIRCLE_CHECK, m.success, "Checks passing"),
            ChecksState::Failing => (&icons::CIRCLE_X, m.danger, "Checks failing"),
            ChecksState::Pending => (&icons::CIRCLE_DOT, m.warning, "Checks pending"),
            ChecksState::Unavailable => (&icons::CIRCLE_HELP, m.fg_faint, "Checks unavailable"),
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
    let m = colors();
    col()
        .key(key.to_owned())
        .w_full()
        .fill(m.surface)
        .border(1.0, m.border)
        .radius(size::RADIUS_LG)
        .clip_rounded(size::RADIUS_LG)
}

// 5 — collapsed details -------------------------------------------------------

fn demo_details(s: &State, i: usize, list: DescriptionList) -> DescriptionList {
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
    // A tracking line names a ref, so it reads in mono like Upstream; the plain sentence stays sans.
    let list = list.item_mono("Upstream", upstream);
    let list = if b.published { list.item_mono("Tracking", tracking) } else { list.item("Tracking", tracking) };
    list
        .item("Created", created)
        .item("Author", b.author.clone())
}

fn details(s: &State, i: usize, k: &Kit) -> El {
    let mut list = DescriptionList::new().key("branch/details/list").label_width(110.0);
    if let Some(target) = &s.local.target {
        let b = &s.branches[i];
        list = list.item_mono("Repository", target.root.display().to_string());
        if i == s.current_branch {
            if let (Some(remote), Some(upstream)) = (&target.remote, &target.upstream) {
                list = list.item_mono("Upstream", format!("{remote}/{upstream}"));
            }
            if !target.head.is_empty() {
                list = list.item_mono("Commit", target.head.clone());
            }
        }
        if !b.last_commit_age.is_empty() {
            list = list.item("Last commit", b.last_commit_age.clone()).item("Author", b.author.clone());
        }
    } else {
        list = demo_details(s, i, list);
    }
    Collapsible::new("Details", s.branch_ui.details_open)
        .arrow_always()
        .on_toggle(|s: &mut State| s.branch_ui.details_open = !s.branch_ui.details_open)
        .child(col().w_full().pt(8.0).child(list.build(k)))
        .build(k)
        .key("branch/details")
}
