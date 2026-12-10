//! Toolbar (52pt, spans list + detail): show-sidebar button, branch switcher,
//! Split | Unified diff toggle and the ONE sync button. See docs/DESIGN.md "Toolbar".
//!
//! The sync button and the global Ctrl+P / Ctrl+Shift+P / Ctrl+Shift+T shortcuts
//! start mock network ops (`State::run_op`); `state::poll` calls [`complete_op`]
//! when they are due, which mutates the mock state and toasts the result.

mod ops;

use rune::{El, Tx, col, row, text};
use rune_kit::{
    Button, ButtonSkin, ButtonVariant, Combobox, ComboboxEvent, ComboboxOption, ComboboxState, IconButton,
    IconButtonVariant, Kit, SegmentedControl, SegmentedMetrics, Spinner, State as Look,
};

use crate::app::keys;
use crate::icons;
use crate::state::*;
use crate::theme::{mila, size, ty};
use crate::ui;

pub use ops::complete_op;

/// Key of the branch switcher combobox.
const BRANCH_PICKER: &str = "toolbar/branch-picker";
/// Fixed width of the sync button, sized for its longest state, so nothing beside it
/// shifts when the state changes.
const SYNC_W: f32 = 232.0;

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct ToolbarUi {
    /// The branch switcher: open state and filter text.
    pub branch_picker: ComboboxState,
    /// Completed mock fetches (drives the deterministic "new commit on origin" reveal).
    pub fetches: u32,
    /// Fake commits created by mock pulls (for unique SHAs).
    pub pulled: u32,
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = mila();
    let mut bar = row()
        .key("toolbar")
        .role("toolbar")
        .w_full()
        .h(size::TOOLBAR_H)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .fill(m.bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border);

    if !s.sidebar_visible {
        bar = bar.child(
            IconButton::new(&icons::PANEL_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Large)
                .label("Show sidebar")
                .shortcut(keys::TOGGLE_SIDEBAR)
                .on_press(|s: &mut State| s.sidebar_visible = true)
                .build(k)
                .key("toolbar/show-sidebar"),
        );
    }
    bar = bar.child(branch_switcher(s, k, layer));
    bar = bar.child(row().key("toolbar/spacer").grow(1.0).a11y_hidden());
    if shows_diff(s) {
        bar = bar.child(diff_toggle(s, k));
    }
    bar.child(sync_button(s, k))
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
/// `Button` can't lay out (two-line labels, the 32pt toolbar height).
fn skin_button(k: &Kit, variant: ButtonVariant, key: &str, label: &str, h: f32, content: El) -> El {
    let skin = ButtonSkin::for_variant(k, variant);
    let base = row().key(key).h(h).px(8.0).gap(8.0).center_y().radius(size::RADIUS_MD).role("button").label(label);
    let b = skin.paint(k, base, Look::Rest, variant != ButtonVariant::Loading).child(content);
    k.focus_ring(b.focusable(variant != ButtonVariant::Loading).press_on_return(), 2.0, 1.0)
}

// ---------------------------------------------------------------------------
// Branch switcher

fn branch_switcher(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = mila();
    let open = s.toolbar_ui.branch_picker.is_open();
    let content = row()
        .gap(8.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .child(ui::icon(&icons::GIT_BRANCH, m.fg_muted))
        .child(text(s.branch().name.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
        .child(rune::icon(&icons::CHEVRON_DOWN, 14.0).color(m.fg_faint));
    let mut trigger = skin_button(k, ButtonVariant::Ghost, "toolbar/branch", "Current branch", size::BUTTON_H, content)
        .max_w(360.0)
        .help(format!("Switch branch  {}", keys::BRANCHES));
    if open {
        trigger = trigger.fill(m.muted);
    }

    let options: Vec<ComboboxOption> =
        s.branches.iter().enumerate().map(|(i, b)| ComboboxOption::new(i.to_string(), b.name.clone())).collect();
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
                crate::views::sidebar::start_new_branch(s, tx);
            })
            .build(k)
            .key("toolbar/branches/new")
            .w_full(),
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
            let m = mila();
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
                switch_branch(s, i, tx);
            }
        })
        .build(k, layer)
}

/// Check out branch `i` (mock) and close the picker.
fn switch_branch(s: &mut State, i: usize, tx: &mut Tx) {
    s.toolbar_ui.branch_picker.close();
    if i == s.current_branch || i >= s.branches.len() {
        return;
    }
    if s.op.is_some() {
        s.toast("Wait for the current operation to finish", true, tx);
        return;
    }
    s.current_branch = i;
    let name = s.branches[i].name.clone();
    s.toast(format!("Switched to {name}"), false, tx);
}

// ---------------------------------------------------------------------------
// Diff mode

fn diff_toggle(s: &State, k: &Kit) -> El {
    let selected = match s.diff_mode {
        DiffMode::Split => 0,
        DiffMode::Unified => 1,
    };
    // Same 32pt height as the branch switcher and the sync button; the selected pill on
    // `raised` so it doesn't dissolve into the page.
    let mut tk = k.clone();
    tk.metrics.segmented = Some(SegmentedMetrics { height: size::BUTTON_H, ..SegmentedMetrics::kit(k) });
    tk.c.bg_base = mila().raised;
    SegmentedControl::new(&["Split", "Unified"], Some(selected))
        .label("Diff layout")
        .icons(&[Some(&icons::COLUMNS_2), Some(&icons::ROWS_2)])
        .shortcut(0, keys::DIFF_MODE)
        .shortcut(1, keys::DIFF_MODE)
        .fit()
        .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| {
            s.diff_mode = if i == 0 { DiffMode::Split } else { DiffMode::Unified };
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
            icon: Some(&icons::ARROW_UP),
            title: format!("Push origin ↑{n}"),
            meta: format!("{} to push", plural(*n, "commit")),
            shortcut: Some(keys::PUSH),
        },
        SyncState::Behind(n) => SyncLook {
            icon: Some(&icons::ARROW_DOWN),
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

/// Whether the sync button is the screen's one cherry button: syncing is the next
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

fn sync_button(s: &State, k: &Kit) -> El {
    let m = mila();
    let sync = s.sync_state();
    let busy = matches!(sync, SyncState::InProgress(_));
    let primary = !busy && sync_is_primary(s);
    let look = sync_look(&sync);

    let (kit, variant) = if busy {
        (k.clone(), ButtonVariant::Loading)
    } else if primary {
        (crate::theme::cherry_kit(k), ButtonVariant::Contrast)
    } else {
        (k.clone(), ButtonVariant::Neutral)
    };
    // Secondary ink on cherry stays near-opaque so it keeps ~4.5:1.
    let (ink, sub, cap) =
        if primary { (m.primary_fg, m.primary_fg.alpha(0.9), m.primary_fg.alpha(0.85)) } else { (m.fg, m.fg_muted, m.fg_faint) };

    let lead = match look.icon {
        Some(i) => ui::icon(i, ink),
        None => Spinner::new().size(16.0).color(m.fg_muted).build(k),
    };
    let lines = col()
        .key("toolbar/sync/lines")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(text(look.title.clone()).key("toolbar/sync/title").font(ty::LABEL_MEDIUM.lh(16.0)).color(ink).truncate())
        .child(text(look.meta.clone()).key("toolbar/sync/meta").font(ty::META.lh(14.0)).color(sub).truncate());
    let mut content = row().w_full().gap(8.0).center_y().child(lead).child(lines);
    if let Some(sc) = look.shortcut {
        content = content.child(text(sc).key("toolbar/sync/shortcut").font(ty::COUNT).color(cap).a11y_hidden());
    }

    let mut b = skin_button(&kit, variant, "toolbar/sync", &look.title, size::BUTTON_H, content).px(12.0).w(SYNC_W);
    if let Some(sc) = look.shortcut {
        b = b.help(format!("{}  {sc}", look.title));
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
// Mock ops (global shortcuts call these; keep signatures)

/// Fake network latency for every mock op, in seconds.
const OP_SECS: f64 = 1.2;

/// Ctrl+P (mock): push the current branch, or publish it if it isn't on origin.
pub fn push(s: &mut State, tx: &mut Tx) {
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

/// Ctrl+Shift+P (mock).
pub fn pull(s: &mut State, tx: &mut Tx) {
    if s.op.is_some() {
        return;
    }
    if !s.branch().published {
        s.toast("Publish this branch before pulling", true, tx);
        return;
    }
    s.run_op(MockOp::Pull, OP_SECS, tx);
}

/// Ctrl+Shift+T (mock).
pub fn fetch(s: &mut State, tx: &mut Tx) {
    s.run_op(MockOp::Fetch, OP_SECS, tx);
}

/// Publish the current branch to origin (mock).
pub fn publish(s: &mut State, tx: &mut Tx) {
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

/// Nothing staged and the branch ahead: the sync button is the cherry next action.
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
