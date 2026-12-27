//! Toolbar (52pt, spans list + detail): show-sidebar button, branch switcher,
//! Split | Unified diff toggle and the ONE sync button. See docs/DESIGN.md "Toolbar".
//!
//! The sync button and the global Ctrl+P / Ctrl+Shift+P / Ctrl+Shift+T shortcuts
//! share local Git actions. In a demo, `state::poll` calls [`complete_op`]
//! when the simulation finishes.

mod ops;

use rune::{El, Tx, row, text};
use rune_kit::{
    Button, ButtonSkin, ButtonVariant, Combobox, ComboboxEvent, ComboboxOption, ComboboxState, IconButton,
    IconButtonVariant, Kit, SegmentedControl, SegmentedMetrics, Spinner, State as Look,
};

use crate::app::keys;
use crate::icons;
use crate::local::{self,Action};
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

pub use ops::complete_op;

/// Key of the branch switcher combobox.
const BRANCH_PICKER: &str = "toolbar/branch-picker";
/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct ToolbarUi {
    /// The branch switcher: open state and filter text.
    pub branch_picker: ComboboxState,
    width: f32,
    /// Completed mock fetches (drives the deterministic "new commit on origin" reveal).
    pub fetches: u32,
    /// Fake commits created by mock pulls (for unique SHAs).
    pub pulled: u32,
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let nav = crate::views::sidebar::visible(s);
    let commit = crate::views::history::focused(s);
    let mut bar = row()
        .key("toolbar")
        .on_layout(|s: &mut State, rect: [f32; 4]| s.toolbar_ui.width = rect[2])
        .role("toolbar")
        .w_full()
        .h(size::TOOLBAR_H)
        // With navigation hidden the toolbar reaches the window's left edge.
        .pl(if nav { 20.0 } else { ui::leading(if commit { 12.0 } else { 20.0 }) }).pr(14.0)
        .gap(12.0)
        .center_y()
        .fill(m.pane)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .window_drag();

    // An open History commit hides navigation on purpose: its Back button leads out.
    if !nav && !commit {
        bar = bar.child(
            IconButton::new(&icons::PANEL_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Large)
                .label("Show navigation")
                .shortcut(keys::TOGGLE_SIDEBAR)
                .on_press(|s: &mut State| crate::views::sidebar::set_visible(s, true))
                .build(k)
                .key("toolbar/show-sidebar"),
        );
    }
    if s.route == Route::AutoMerge {
        return bar
            .child(text("Auto-merge").font(ty::H2).color(m.fg))
            .children(demo_label(s, nav))
            .child(row().w(1.0).h(18.0).fill(m.border_strong))
            .child(text(s.local.demo().unwrap_or(s).repo().full_name()).font(ty::LABEL_MEDIUM).color(m.fg_muted).shrink().truncate().min_w(0.0))
            .child(rune::spacer())
            .child(crate::views::pull_requests::auto_merge::button(s, k));
    }
    let title = match s.route {
        Route::Changes => "Changes",
        Route::History => "History",
        Route::Branch(_) => "Branches",
        Route::PullRequests(_) if s.settings.layout == Layout::Sidebar && s.sidebar_visible => "Pull requests",
        Route::PullRequests(filter) => filter.label(),
        Route::AutoWiki => "AutoWiki",
        Route::Automations => "Automations",
        Route::ApiBot => "API Bot",
        Route::Tags => "Tags",
        Route::Stashes => "Stashes",
        Route::Conflicts => "Conflicts",
        _ => unreachable!("this page has its own header"),
    };
    if let Some(lead) = crate::views::history::toolbar_lead(s, k) {
        bar = bar.child(lead);
    } else {
        bar = bar.child(text(title).font(ty::H2).color(m.fg))
            .children(demo_label(s, nav).filter(|_| !matches!(s.route, Route::PullRequests(_))))
            .child(row().w(1.0).h(18.0).fill(m.border_strong))
            .child(branch_switcher(s, k, layer).min_w(0.0).shrink());
    }
    bar = bar.child(row().key("toolbar/spacer").grow(1.0).a11y_hidden());
    bar = bar.children(crate::views::history::toolbar_steps(s, k));
    if s.is_local() {
        bar = bar.child(IconButton::new(&icons::REFRESH_CW).label("Refresh local repository · Ctrl R")
            .variant(IconButtonVariant::GhostMuted).disabled(s.local.busy()).on_press(local::refresh)
            .build(k).key("toolbar/refresh"));
    }
    if shows_diff(s) {
        bar = bar.child(diff_toggle(s, k)).child(row().w(1.0).h(18.0).fill(m.border_strong));
    }
    // The checked-out branch briefing already offers this exact sync action.
    if s.route == Route::Branch(s.current_branch)
        && matches!(s.next_action(), NextAction::Push(_) | NextAction::Pull(_) | NextAction::Publish)
    {
        return bar.children(fetch_status(s, k));
    }
    if matches!(s.route, Route::PullRequests(_)) {
        return bar
            .child(crate::views::pull_requests::auto_merge::button(s, k))
            .children((!s.is_local()).then(|| text("Demo").font(ty::META).color(m.fg_muted)))
            .child(crate::views::pull_requests::connect_button(s,k));
    }
    if !s.local.busy() && let Some(t)=&s.local.target {
        if t.remote.is_none() {return bar.child(text("No remote").font(ty::META).color(m.fg_muted));}
        if t.detached || t.head.is_empty() {return bar.children(fetch_status(s, k));}
    }
    bar.children(fetch_status(s, k)).child(sync_button(s, k))
}

/// Whether a diff is on screen right now (so the Split | Unified toggle applies).
fn shows_diff(s: &State) -> bool {
    match s.route {
        Route::Changes => !s.changes.is_empty(),
        Route::History => crate::views::history::shows_diff(s),
        Route::PullRequests(f) => crate::views::pull_requests::shows_diff(s, f),
        Route::AutoWiki => crate::views::autowiki::shows_diff(s),
        _ => false,
    }
}

/// A custom button painted with a rune-kit `ButtonSkin`, for content the stock
/// `Button` can't lay out (branch chevron and sync progress).
fn skin_button(k: &Kit, variant: ButtonVariant, key: &str, label: &str, h: f32, content: El) -> El {
    let skin = ButtonSkin::for_variant(k, variant);
    let base = row().key(key).h(h).px(8.0).gap(8.0).center_y().radius(size::RADIUS_MD).role("button").label(label);
    let b = skin.paint(k, base, Look::Rest, variant != ButtonVariant::Loading).child(content);
    k.focus_ring(b.focusable(variant != ButtonVariant::Loading).press_on_return(), 2.0, 1.0)
}

// ---------------------------------------------------------------------------
// Branch switcher

fn compact_pr_diff(s: &State) -> bool {
    matches!(s.route, Route::PullRequests(_)) && s.github.live.is_none()
        && s.toolbar_ui.width < 990.0 && shows_diff(s)
}

fn branch_switcher(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let open = s.toolbar_ui.branch_picker.is_open();
    let content = row()
        .gap(8.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .child(ui::icon(&icons::GIT_BRANCH, m.fg_muted))
        .children((!compact_pr_diff(s)).then(|| {
            text(s.branch().name.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate().shrink().min_w(0.0)
        }))
        .child(rune::icon(&icons::CHEVRON_DOWN, 14.0).color(m.fg_faint));
    let mut trigger = skin_button(k, ButtonVariant::Ghost, "toolbar/branch", "Current branch", size::BUTTON_H, content)
        .min_w(0.0)
        .shrink()
        .max_w(300.0)
        .help(format!("Switch branch · {}", s.branch().name));
    if open {
        trigger = trigger.fill(m.muted);
    }

    let options: Vec<ComboboxOption> =
        s.branches.iter().enumerate().filter(|(_,b)|!s.is_local() || !b.name.starts_with(local::actions::REMOTE_PREFIX)).map(|(i, b)| ComboboxOption::new(i.to_string(), b.name.clone())).collect();
    let counts: Vec<(usize, usize)> = s.branches.iter().map(|b| (b.ahead, b.behind)).collect();
    let current = s.current_branch.to_string();

    let footer = row().w_full().padding(4.0).border_sides([1.0, 0.0, 0.0, 0.0], m.border).child(
        Button::new("New branch…")
            .variant(ButtonVariant::Ghost)
            .icon(&icons::PLUS)
            .shortcut(keys::NEW_BRANCH)
            .show_shortcut()
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.toolbar_ui.branch_picker.close();
                crate::views::branch::start_new_branch(s, tx);
            })
            .build(k)
            .key("toolbar/branches/new"),
    );

    Combobox::new(BRANCH_PICKER, &s.toolbar_ui.branch_picker, &options, |s: &mut State| &mut s.toolbar_ui.branch_picker)
        .label("Switch branch")
        .search_placeholder("Filter branches")
        .empty_message("No matching branches")
        .current(Some(&current))
        .trigger(trigger)
        .menu_width(300.0)
        .footer(footer)
        .option_trailing(move |o, _| {
            let i: usize = o.id.parse().ok()?;
            let (ahead, behind) = *counts.get(i)?;
            if ahead == 0 && behind == 0 {
                return None;
            }
            let m = colors();
            let mut r = row().gap(6.0).center_y();
            if ahead > 0 {
                r = r.child(text(format!("↑{ahead}")).font(ty::COUNT).color(m.fg_muted));
            }
            if behind > 0 {
                r = r.child(text(format!("↓{behind}")).font(ty::COUNT).color(m.fg_muted));
            }
            Some(r)
        })
        .on_choose(|s: &mut State, id: &str, tx: &mut Tx| {
            s.toolbar_ui.branch_picker.close();
            if let Ok(i) = id.parse::<usize>() {
                crate::views::branch::switch_to(s, i, tx);
                if matches!(s.route, Route::Branch(_)) {
                    crate::views::branch::show_branches(s, tx);
                }
            }
        })
        .build(k, layer)
}

// Diff mode

pub(super) fn diff_toggle(s: &State, k: &Kit) -> El {
    let selected = match s.diff_mode {
        DiffMode::Split => 0,
        DiffMode::Unified => 1,
    };
    // Same 32pt height as the branch switcher and the sync button; the selected pill on
    // `raised` so it doesn't dissolve into the page.
    let mut tk = k.clone();
    tk.metrics.segmented = Some(SegmentedMetrics { height: size::BUTTON_H, ..SegmentedMetrics::kit(k) });
    tk.c.bg_base = colors().raised;
    SegmentedControl::new(&["Split", "Unified"], Some(selected))
        .label("Diff layout")
        .icon_only(compact_pr_diff(s))
        .icons(&[Some(&icons::COLUMNS_2), Some(&icons::ROWS_2)])
        .shortcut(0, keys::DIFF_MODE)
        .shortcut(1, keys::DIFF_MODE)
        .fit()
        .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| {
            s.set_diff_mode(if i == 0 { DiffMode::Split } else { DiffMode::Unified });
        })
        .build(&tk)
        .key("toolbar/diff-mode")
}

// ---------------------------------------------------------------------------
// Sync button

/// What the sync button shows for one `SyncState`.
struct SyncLook {
    icon: Option<&'static rune::Icon>,
    title: String,
    meta: String,
    shortcut: Option<&'static str>,
}

fn sync_look(sync: &SyncState) -> SyncLook {
    let plural = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
    match sync {
        SyncState::Idle { last_fetched } => SyncLook {
            icon: Some(&icons::REFRESH_CW),
            title: "Fetch origin".into(),
            meta: format!("Last fetched {last_fetched}"),
            shortcut: Some(keys::FETCH),
        },
        SyncState::Ahead(n) => SyncLook {
            icon: Some(&icons::CLOUD_UPLOAD),
            title: format!("Push origin ↑{n}"),
            meta: format!("{} to push", plural(*n, "commit")),
            shortcut: Some(keys::PUSH),
        },
        SyncState::Behind(n) => SyncLook {
            icon: Some(&icons::CLOUD_DOWNLOAD),
            title: format!("Pull origin ↓{n}"),
            meta: format!("{} on origin", plural(*n, "new commit")),
            shortcut: Some(keys::PULL),
        },
        SyncState::Unpublished => SyncLook {
            icon: Some(&icons::CLOUD_UPLOAD),
            title: "Publish branch".into(),
            meta: "Not on origin yet".into(),
            shortcut: Some(keys::PUSH),
        },
        SyncState::InProgress(label) => SyncLook {
            icon: None,
            title: (*label).into(),
            meta: "Talking to origin".into(),
            shortcut: None,
        },
    }
}

/// Whether the sync button is the screen's one primary button: syncing is the next
/// action (`State::next_action`) and the page doesn't show that action itself (the
/// Branch Briefing does) or own a different primary (Submit review, guided review…).
fn sync_is_primary(s: &State) -> bool {
    if !matches!(s.next_action(), NextAction::Push(_) | NextAction::Pull(_) | NextAction::Publish) {
        return false;
    }
    match s.route {
        Route::Changes | Route::History => true,
        Route::PullRequests(f) => !crate::views::pull_requests::has_primary(s, f),
        _ => false,
    }
}

fn fetch_status(s: &State, k: &Kit) -> Option<El> {
    if s.local.progress == Some("Fetching…") {
        return None;
    }
    let remote = s.local.target.as_ref()?.remote.as_deref()?;
    let running = s.local.auto_fetch.running_for(s.local.location());
    let (label, failed) = s.local.auto_fetch.toolbar_status(s.settings.auto_fetch, running)?;
    let narrow = s.toolbar_ui.width > 0.0
        && s.toolbar_ui.width < if shows_diff(s) { 860.0 } else { 700.0 };
    if !failed && narrow {
        return None;
    }
    let m = colors();
    let can_retry = failed && !s.local.busy();
    let tip = s
        .local
        .auto_fetch
        .tooltip(remote, s.settings.auto_fetch, running, can_retry)
        .unwrap_or_default();
    if failed {
        let mut pill = row()
            .key("toolbar/fetch-status")
            .h(24.0)
            .px(if narrow { 5.0 } else { 6.0 })
            .gap(5.0)
            .center_y()
            .radius(size::RADIUS_SM)
            .help(tip)
            .child(rune::icon(&icons::CIRCLE_ALERT, 13.0).color(m.warning));
        if !narrow {
            pill = pill.child(text(label).font(ty::META).color(m.warning));
        }
        if can_retry {
            pill = k
                .focus_ring(
                    pill.hover_fill(m.hover)
                        .press_fill(m.muted)
                        .role("button")
                        .label("Fetch failed — click to retry")
                        .focusable(true)
                        .press_on_return(),
                    2.0,
                    1.0,
                )
                .on_press(fetch);
        } else {
            pill = pill.label("Fetch failed");
        }
        Some(pill)
    } else {
        Some(
            text(label)
                .key("toolbar/fetch-status")
                .font(ty::META)
                .color(m.fg_muted)
                .help(tip),
        )
    }
}

fn sync_button(s: &State, k: &Kit) -> El {
    let m = colors();
    let sync = s.sync_state();
    let busy = matches!(sync, SyncState::InProgress(_));
    let primary = !busy && sync_is_primary(s);
    let mut look = sync_look(&sync);
    if let Some(t)=&s.local.target && let Some(remote)=&t.remote {
        look.title=look.title.replace("origin",remote);
        let base = format!("{remote}/{}",t.upstream.as_ref().unwrap_or(&t.branch));
        look.meta = match (&sync, s.local.auto_fetch.last_fetched_age()) {
            (SyncState::Idle { .. }, Some(age)) => format!("{base} · Last fetched {age}"),
            _ => base,
        };
    }

    let (kit, variant) = if busy {
        (k.clone(), ButtonVariant::Loading)
    } else if primary {
        (crate::theme::primary_kit(k), ButtonVariant::Contrast)
    } else {
        (k.clone(), ButtonVariant::Neutral)
    };
    let ink = if primary { m.primary_fg } else { m.fg };
    let lead = match look.icon {
        Some(i) => ui::icon(i, ink),
        None => Spinner::new().size(16.0).color(m.fg_muted).build(k),
    };
    let content = row().gap(8.0).center_y().child(lead)
        .child(text(look.title.clone()).key("toolbar/sync/title").font(ty::LABEL_MEDIUM).color(ink));
    let mut b = skin_button(&kit, variant, "toolbar/sync", &look.title, size::BUTTON_H, content).px(12.0);
    if let Some(sc) = look.shortcut {
        b = b.help(format!("{}  {sc}", look.meta));
    }
    if busy {
        return b;
    }
    b.on_press(move |s: &mut State, tx: &mut Tx| match s.sync_state() {
        SyncState::Idle { .. } => fetch(s, tx),
        SyncState::Ahead(_) => push(s, tx),
        SyncState::Behind(_) => pull(s, tx),
        SyncState::Unpublished => publish(s, tx),
        SyncState::InProgress(_) => {}
    })
}

// ---------------------------------------------------------------------------
// Sync handlers shared with the global shortcuts

/// Fake network latency for every mock op, in seconds.
const OP_SECS: f64 = 1.2;

/// Ctrl+P: push the current branch, or publish it if it isn't on origin.
pub fn push(s: &mut State, tx: &mut Tx) {
    if let Some(t)=&s.local.target {
        if let Some(remote)=&t.remote {
            let dest=t.upstream.as_ref().unwrap_or(&t.branch);
            let action=if t.upstream.is_none(){Action::Publish}else{Action::Push};
            local::confirm(s,action,format!("Push {} to {remote}/{dest}?", t.branch));
        } else {s.toast("No remote is configured for this branch.",true,tx);}
        return;
    }
    if s.op.is_some() {
        return;
    }
    let b = s.branch();
    if !b.published {
        publish(s, tx);
    } else if b.behind > 0 {
        let n = b.behind;
        s.toast(format!("Pull first: origin has {n} new commit{}", if n == 1 { "" } else { "s" }), true, tx);
    } else if b.ahead == 0 {
        s.toast("Nothing to push", false, tx);
    } else {
        s.run_op(MockOp::Push, OP_SECS, tx);
    }
}

/// Ctrl+Shift+P.
pub fn pull(s: &mut State, tx: &mut Tx) {
    if s.is_local(){return local::dispatch(s, Action::Pull, tx);}
    if s.op.is_some() {
        return;
    }
    if !s.branch().published {
        s.toast("Publish this branch before pulling", true, tx);
        return;
    }
    s.run_op(MockOp::Pull, OP_SECS, tx);
}

/// Ctrl+Shift+T.
pub fn fetch(s: &mut State, tx: &mut Tx) {
    if s.is_local(){return local::dispatch(s, Action::Fetch, tx);}
    s.run_op(MockOp::Fetch, OP_SECS, tx);
}

/// Publish the current branch to its remote.
pub fn publish(s: &mut State, tx: &mut Tx) {
    if s.is_local(){return push(s, tx);}
    s.run_op(MockOp::Publish, OP_SECS, tx);
}

// ---------------------------------------------------------------------------
// Headless scenes (registered in `app::SCENES`)

/// The branch switcher popover open.
pub fn scene_branch_picker(s: &mut State) {
    let current = s.current_branch.to_string();
    s.toolbar_ui.branch_picker.step(ComboboxEvent::Toggle { current: Some(&current) });
}

/// A push in flight: spinner label on the sync button.
pub fn scene_pushing(s: &mut State) {
    s.op = Some((MockOp::Push, f64::MAX));
}

/// Nothing staged and the branch ahead: the sync button is the primary action.
pub fn scene_push_primary(s: &mut State) {
    for c in &mut s.changes {
        c.included = false;
    }
}

/// Idle "Fetch origin" on History with the sidebar hidden.
pub fn scene_idle(s: &mut State) {
    s.route = Route::History;
    s.sidebar_visible = false;
    s.current_branch = s.branches.iter().position(|b| b.name == "main").unwrap_or(0);
}

/// A success and an error toast stacked.
pub fn scene_toast(s: &mut State) {
    let until = f64::MAX;
    s.toasts.push(Toast { id: 900, message: "Pushed 1 commit to origin".into(), is_error: false, until });
    s.toasts.push(Toast { id: 901, message: "Pull first: origin has 2 new commits".into(), is_error: true, until });
}

fn scene_local_target(s: &mut State) {
    s.local.target = Some(crate::local::Target {
        root: "/home/kk/Code/ledger".into(),
        branch: s.branch().name.clone(),
        head: "0123456789abcdef".into(),
        remote: Some("origin".into()),
        upstream: Some(s.branch().name.clone()),
        stamp: String::new(),
        local_stamp: String::new(),
        detached: false,
    });
}

/// Real repository with a recent automatic fetch.
pub fn scene_fetch_ok(s: &mut State) {
    scene_local_target(s);
    s.settings.auto_fetch = true;
    s.local.auto_fetch.set_scene(
        0.0,
        crate::local::auto_fetch::LastFetch::Ok {
            at: -120.0,
            summary: "up to date".into(),
        },
    );
}

/// Real repository whose automatic fetch failed offline and is scheduled to retry.
pub fn scene_fetch_failed(s: &mut State) {
    scene_local_target(s);
    s.settings.auto_fetch = true;
    s.local.auto_fetch.set_scene(
        0.0,
        crate::local::auto_fetch::LastFetch::Failed {
            at: -60.0,
            error: "Could not resolve host: github.com".into(),
            retry_at: Some(120.0),
        },
    );
}

/// "Demo" after the page title, when the repository is a demo and the sidebar's picker
/// subtitle that already says so is hidden.
fn demo_label(s: &State, nav: bool) -> Option<El> {
    (!s.is_local() && (!nav || s.settings.layout != Layout::Sidebar))
        .then(|| text("Demo").font(ty::META).color(colors().fg_muted))
}
