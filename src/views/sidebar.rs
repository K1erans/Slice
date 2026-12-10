//! Sidebar: wordmark header, repository picker, WORKSPACE (Changes, History, Conflicts,
//! Guided review, Stashes, Tags, AutoWiki, API Bot) / BRANCHES / PULL REQUESTS sections and the
//! account footer. See docs/DESIGN.md "Sidebar".
//!
//! Everything here mutates mock `State` only.

use rune::{Color, El, Icon, Key, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{
    Combobox, ComboboxEvent, ComboboxOption, ComboboxState, ControlSize, IconButton, IconButtonVariant, Kit,
    TextInput,
};

use crate::icons;
use crate::state::*;
use crate::theme::{mila, size, ty};
use crate::ui;

/// Key of the repository picker combobox.
const REPO_PICKER: &str = "sidebar/repo-picker";
/// Key of the inline new-branch input.
const NEW_BRANCH: &str = "sidebar/new-branch";

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct SidebarUi {
    /// Repository picker popover: open state and filter text.
    pub repo_picker: ComboboxState,
    /// The inline new-branch input, while it is shown.
    pub new_branch: Option<TextEdit>,
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    col()
        .key("sidebar")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(header(k))
        .child(repo_picker(s, k, layer))
        .child(
            col()
                .key("sidebar/sections")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .px(10.0)
                .pb(16.0)
                .child(workspace_section(s))
                .child(branches_section(s, k))
                .child(pull_requests_section(s)),
        )
        .child(footer(s, k))
}

// ---------------------------------------------------------------------------
// Header, picker, footer

/// 52pt header: the Mila logo and wordmark, and the hide-sidebar button.
fn header(k: &Kit) -> El {
    let m = mila();
    row()
        .key("sidebar/header")
        .w_full()
        .h(size::TOOLBAR_H)
        .pl(20.0)
        .pr(12.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .key("sidebar/brand")
                .gap(8.0)
                .center_y()
                .child(ui::logo(20.0))
                .child(text("Mila").font(ty::LABEL_SEMIBOLD).color(m.fg)),
        )
        .child(
            IconButton::new(&icons::PANEL_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label("Hide sidebar")
                .shortcut(crate::app::keys::TOGGLE_SIDEBAR)
                .on_press(|s: &mut State| s.sidebar_visible = false)
                .build(k)
                .key("sidebar/hide"),
        )
}

/// 44pt repository picker; opens a filterable popover of repos.
fn repo_picker(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = mila();
    let repo = s.repo();
    let open = s.sidebar_ui.repo_picker.is_open();
    let trigger = row()
        .key("sidebar/repo")
        .label(format!("Repository: {}", repo.full_name()))
        .w_full()
        .h(44.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(size::RADIUS_LG)
        .fill(m.raised)
        .border(1.0, if open { m.border_strong } else { m.border })
        .hover_border(m.border_strong)
        .press_fill(m.muted)
        .focusable(true)
        .child(ui::avatar(&repo.initial(), 20.0, false))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(text(repo.full_name()).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                .child(text(repo.host.clone()).font(ty::META).color(m.fg_muted).truncate()),
        )
        .child(ui::icon(&icons::CHEVRONS_UP_DOWN, m.fg_muted));

    let options: Vec<ComboboxOption> = s
        .repos
        .iter()
        .enumerate()
        .map(|(i, r)| ComboboxOption::new(i.to_string(), r.full_name()))
        .collect();
    let initials: Vec<String> = s.repos.iter().map(Repo::initial).collect();
    let current = s.active_repo.to_string();

    let picker = Combobox::new(REPO_PICKER, &s.sidebar_ui.repo_picker, &options, |s: &mut State| {
        &mut s.sidebar_ui.repo_picker
    })
    .label("Repository")
    .search_placeholder("Filter repositories")
    .empty_message("No matching repositories")
    .current(Some(&current))
    .trigger(trigger)
    .fill()
    .menu_width(240.0)
    .footer(crate::views::add_repo::picker_footer(k))
    .option_leading(move |o| {
        let i: usize = o.id.parse().ok()?;
        Some(ui::avatar(&initials[i], 20.0, false))
    })
    .on_choose(|s: &mut State, id: &str, tx: &mut Tx| {
        s.sidebar_ui.repo_picker.close();
        let Ok(i) = id.parse::<usize>() else { return };
        if i < s.repos.len() && i != s.active_repo {
            s.active_repo = i;
            let name = s.repo().full_name();
            s.toast(format!("Switched to {name}"), false, tx);
        }
    })
    .build(k, layer);

    row().key("sidebar/repo-wrap").w_full().px(10.0).child(picker)
}

/// 56pt account footer with the appearance button.
fn footer(s: &State, k: &Kit) -> El {
    let m = mila();
    let a = &s.account;
    row()
        .key("sidebar/footer")
        .w_full()
        .h(56.0)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(ui::avatar(&a.initials, 24.0, true))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(text(format!("{} on {}", a.login, a.host)).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                .child(text(format!("Fetched {}", s.last_fetched)).font(ty::META).color(m.fg_muted).truncate()),
        )
        .child(
            IconButton::new(&icons::SETTINGS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label("Settings")
                .shortcut(crate::app::keys::SETTINGS)
                .on_press(|s: &mut State| crate::views::settings::open(s, SettingsTab::Account))
                .build(k)
                .key("sidebar/settings"),
        )
}

// ---------------------------------------------------------------------------
// Sections

/// Section header (28pt, 16pt gap above) with an optional trailing action.
fn section(key: &str, title: &str, action: Option<El>) -> El {
    let head = row()
        .key(format!("{key}/header"))
        .w_full()
        .h(size::ROW_H)
        .pl(10.0)
        .pr(4.0)
        .center_y()
        .justify_between()
        .child(ui::eyebrow(title))
        .children(action);
    col().key(key.to_owned()).w_full().pt(16.0).child(head)
}

fn workspace_section(s: &State) -> El {
    let m = mila();
    let unpushed = s.unpushed_count();
    let history_trail = (unpushed > 0).then(|| text(format!("↑{unpushed}")).font(ty::COUNT).color(m.fg_muted));
    section("sidebar/workspace", "Workspace", None)
        .child(
            nav_row("sidebar/changes", &icons::FILE_DIFF, "Changes", s.route == Route::Changes, nonzero(s.changes.len()))
                .on_press(|s: &mut State| s.navigate(Route::Changes)),
        )
        .child(
            nav_row("sidebar/history", &icons::HISTORY, "History", s.route == Route::History, history_trail)
                .on_press(|s: &mut State| s.navigate(Route::History)),
        )
        .children(s.merge.as_ref().map(|mg| {
            let left = mg.files.iter().filter(|f| !f.resolved()).count();
            nav_row("sidebar/conflicts", &icons::GIT_MERGE, "Conflicts", s.route == Route::Conflicts, nonzero(left))
                .on_press(|s: &mut State| s.navigate(Route::Conflicts))
        }))
        .child(
            nav_row(
                "sidebar/review",
                &icons::BOOK_OPEN,
                "Guided review",
                s.route == Route::Review,
                s.review.as_ref().and_then(|r| {
                    // Done: a success check instead of the progress count.
                    if r.submitted.is_some() {
                        return Some(rune::icon(&icons::CHECK, 14.0).color(m.success).label("Review submitted"));
                    }
                    let total = r.guide.as_ref()?.sections.len();
                    Some(text(format!("{}/{}", r.reviewed_count(), total)).font(ty::COUNT).color(m.fg_muted))
                }),
            )
            .on_press(|s: &mut State, tx: &mut Tx| {
                if s.review.is_some() {
                    s.navigate(Route::Review);
                } else {
                    views_review_start(s, tx);
                }
            }),
        )
        .child(
            nav_row("sidebar/stashes", &icons::ARCHIVE, "Stashes", s.route == Route::Stashes, nonzero(s.stashes.len()))
                .on_press(|s: &mut State| s.navigate(Route::Stashes)),
        )
        .child(
            nav_row("sidebar/tags", &icons::TAG, "Tags", s.route == Route::Tags, nonzero(s.tags.len()))
                .on_press(|s: &mut State| s.navigate(Route::Tags)),
        )
        .child(
            nav_row("sidebar/autowiki", &icons::BOOK_TEXT, "AutoWiki", s.route == Route::AutoWiki, nonzero(s.autowiki.len()))
                .on_press(|s: &mut State| s.navigate(Route::AutoWiki)),
        )
        .child(
            nav_row("sidebar/api-bot", &icons::BOT, "API Bot", s.route == Route::ApiBot, None)
                .on_press(|s: &mut State| s.navigate(Route::ApiBot)),
        )
}

fn views_review_start(s: &mut State, tx: &mut Tx) {
    crate::views::review::start(s, crate::guide::ReviewTarget::LocalChanges, tx);
}

fn branches_section(s: &State, k: &Kit) -> El {
    let m = mila();
    let add = IconButton::new(&icons::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("New branch")
        .shortcut(crate::app::keys::NEW_BRANCH)
        .on_press(start_new_branch)
        .build(k)
        .key("sidebar/branches/add");

    let mut list = col().key("sidebar/branches/list").w_full().role("list").focus_group();
    for (i, b) in s.branches.iter().enumerate() {
        let current = i == s.current_branch;
        let selected = s.route == Route::Branch(i);
        let mut counts = row().gap(6.0).center_y();
        if b.ahead > 0 {
            counts = counts.child(text(format!("↑{}", b.ahead)).font(ty::COUNT).color(m.fg_muted));
        }
        if b.behind > 0 {
            counts = counts.child(text(format!("↓{}", b.behind)).font(ty::COUNT).color(m.fg_muted));
        }
        let icon: &'static Icon = if current { &icons::CHECK } else { &icons::GIT_BRANCH };
        let mut r = nav_row(&branch_key(i), icon, &b.name, selected || current, Some(counts))
            .on_press(move |s: &mut State| s.navigate(Route::Branch(i)));
        if current && !selected {
            // Current branch: medium weight and a check, but no selection fill.
            r = r.fill(Color::TRANSPARENT).hover_fill(m.hover);
        }
        list = list.child(r);
    }

    if let Some(edit) = &s.sidebar_ui.new_branch {
        let base = s.branch().name.clone();
        list = list.child(
            row().key("sidebar/new-branch-row").w_full().py(2.0).child(
                TextInput::new(edit)
                    .placeholder(format!("New branch from {base}"))
                    .label("New branch name")
                    .leading_icon(&icons::GIT_BRANCH)
                    .height(size::ROW_H)
                    .on_edit_opt(|s: &mut State| s.sidebar_ui.new_branch.as_mut())
                    .on_submit(create_branch)
                    .on_key(|s: &mut State, ev, _tx| {
                        if ev.key == Key::Escape {
                            s.sidebar_ui.new_branch = None;
                            return true;
                        }
                        false
                    })
                    .on_blur(|s: &mut State, _tx: &mut Tx| {
                        if s.sidebar_ui.new_branch.as_ref().is_some_and(|e| e.text.trim().is_empty()) {
                            s.sidebar_ui.new_branch = None;
                        }
                    })
                    .build(k)
                    .key(NEW_BRANCH)
                    .w_full(),
            ),
        );
    }

    section("sidebar/branches", "Branches", Some(add)).child(list)
}

fn pull_requests_section(s: &State) -> El {
    let waiting = s.waiting_on_you().count();
    let unread = s.waiting_on_you().filter(|p| p.unread).count();
    let yours = s.your_prs().count();
    // Always the total; cherry only while one of them is unread.
    let waiting_trail = if unread > 0 { Some(ui::unread_badge(waiting)) } else { nonzero(waiting) };
    let at = |f| s.route == Route::PullRequests(f);
    section("sidebar/prs", "Pull requests", None)
        .child(
            nav_row("sidebar/prs/waiting", &icons::INBOX, "Waiting on you", at(PrFilter::WaitingOnYou), waiting_trail)
                .on_press(|s: &mut State| s.navigate(Route::PullRequests(PrFilter::WaitingOnYou))),
        )
        .child(
            nav_row("sidebar/prs/yours", &icons::GIT_PULL_REQUEST, "Your PRs", at(PrFilter::Yours), nonzero(yours))
                .on_press(|s: &mut State| s.navigate(Route::PullRequests(PrFilter::Yours))),
        )
}

/// A muted count, or nothing for zero.
fn nonzero(n: usize) -> Option<El> {
    (n > 0).then(|| ui::count(n))
}

/// A 28pt sidebar row: 16pt icon, label, optional trailing element.
/// `active` = muted fill + medium weight (the selected route).
fn nav_row(key: &str, icon: &'static Icon, label: &str, active: bool, trailing: Option<El>) -> El {
    let m = mila();
    let (fill, hover) = if active { (m.muted, m.muted) } else { (Color::TRANSPARENT, m.hover) };
    row()
        .key(key.to_owned())
        .label(label.to_owned())
        .help(label.to_owned())
        .w_full()
        .h(size::ROW_H)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .fill(fill)
        .hover_fill(hover)
        .press_fill(m.muted)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, -2.0, crate::theme::kit().c.border_focus)
        .focus_selected(active)
        .child(ui::icon(icon, if active { m.fg } else { m.fg_muted }))
        .child(
            text(label.to_owned())
                .font(if active { ty::LABEL_MEDIUM } else { ty::LABEL })
                .color(if active { m.fg } else { m.fg_muted })
                .truncate()
                .grow(1.0)
                .shrink(),
        )
        .children(trailing)
}

fn branch_key(i: usize) -> String {
    format!("sidebar/branch/{i}")
}

// ---------------------------------------------------------------------------
// Actions

/// Enter in the new-branch input: create a branch from the current one and switch to it.
fn create_branch(s: &mut State, tx: &mut Tx) {
    let Some(edit) = s.sidebar_ui.new_branch.as_ref() else { return };
    let name: String = edit.text.trim().split_whitespace().collect::<Vec<_>>().join("-");
    if name.is_empty() {
        s.sidebar_ui.new_branch = None;
        return;
    }
    if s.branches.iter().any(|b| b.name == name) {
        s.toast(format!("A branch named {name} already exists"), true, tx);
        return;
    }
    let from = s.branch().clone();
    s.branches.push(Branch {
        name: name.clone(),
        ahead: 0,
        behind: 0,
        published: false,
        last_commit_summary: from.last_commit_summary,
        last_commit_age: from.last_commit_age,
        author: s.account.login.clone(),
        pull_request: None,
    });
    let i = s.branches.len() - 1;
    s.current_branch = i;
    s.sidebar_ui.new_branch = None;
    s.navigate(Route::Branch(i));
    s.toast(format!("Created {name} from {} and switched to it", from.name), false, tx);
}

/// Open (or close) the repository picker popover.
fn toggle_repo_picker(s: &mut State) {
    let current = s.active_repo.to_string();
    s.sidebar_visible = true;
    s.sidebar_ui.repo_picker.step(ComboboxEvent::Toggle { current: Some(&current) });
}

/// Show the inline new-branch input, focused.
fn open_new_branch(s: &mut State) {
    s.sidebar_visible = true;
    let mut edit = s.sidebar_ui.new_branch.take().unwrap_or_default();
    edit.focused = true;
    s.sidebar_ui.new_branch = Some(edit);
}

/// Ctrl+T: open the repository picker.
pub fn open_repo_picker(s: &mut State, _tx: &mut rune::Tx) {
    toggle_repo_picker(s);
}

/// Ctrl+B: reveal and focus the branch list.
pub fn show_branches(s: &mut State, tx: &mut rune::Tx) {
    s.sidebar_visible = true;
    let key = branch_key(s.current_branch);
    tx.scroll_into_view(key.clone());
    tx.focus(key, true);
}

/// Ctrl+Shift+N: start creating a new branch.
pub fn start_new_branch(s: &mut State, tx: &mut rune::Tx) {
    open_new_branch(s);
    tx.scroll_into_view(NEW_BRANCH);
}

/// Headless scene setup: repository picker open.
pub fn scene_repo_picker(s: &mut State) {
    toggle_repo_picker(s);
}

/// Headless scene setup: new-branch input shown with a name typed.
pub fn scene_new_branch(s: &mut State) {
    let mut edit = TextEdit::new("kk/retry-backoff");
    edit.focused = true;
    s.sidebar_ui.new_branch = Some(edit);
}
