//! Settings page (`Route::Settings(tab)`): its own 52pt header with Done, a left
//! tab list and a content column (max 640pt) of grouped rows: label and helper
//! text on the left, the control on the right. Everything binds to
//! `s.settings` and persists in `State` while the app runs.
//!
//! Appearance and Shortcuts live here. Account, Git and Guided review live
//! in `settings/{account,git,guide}.rs`, and the theme picker and editor in
//! `settings/theme.rs`.

mod account;
mod connectors;
mod git;
mod guide;
pub(crate) mod remotes;
pub(crate) mod server_apps;
mod theme;

use rune::{Color, El, Icon, ScrollSpec, TextEdit, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Keybind, Kit, NumberField, NumberFieldState, Switch};

use crate::app::keys;
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

/// Width of the tab list (narrow enough to leave room for the rows at 960pt).
const TABS_W: f32 = 180.0;
/// Max width of the content column.
const CONTENT_MAX_W: f32 = 640.0;
/// Diff font size bounds (points).
pub const DIFF_FONT_MIN: u32 = 10;
pub const DIFF_FONT_MAX: u32 = 16;

/// View-local state (embedded in `State`).
#[derive(Default)]
pub struct SettingsUi {
    /// Where Done goes back to (set by [`open`]); Changes when unset.
    pub back: Option<Route>,
    /// Git identity edits, saved into `s.settings` by Save.
    pub git_name: TextEdit,
    pub git_email: TextEdit,
    /// Clone folder (applied as you type, flushed to disk on submit/blur/leave/quit).
    pub clone_dir: TextEdit,
    pub clone_dir_dirty: bool,
    /// Standing instructions (applied as you type).
    pub instructions: TextEdit,
    /// The open Select, by key.
    pub open_select: Option<&'static str>,
    /// Diff font size field (applied to `s.settings.diff_font_size` on every valid change).
    pub diff_font: NumberFieldState,
    /// The custom theme's name field (applied on Enter or leaving it).
    pub theme_name: TextEdit,
    /// Guided review: the Jev key, Codex's model, and a key save in flight.
    pub guide: guide::GuideUi,
    /// Connectors: the one being edited and its fields.
    pub connectors: connectors::ConnectorsUi,
    /// Server Apps: unified Set up form, host confirmation, and API Bot secrets fields.
    pub server_apps: server_apps::ServerAppsUi,
    /// The theme colour selected for the picker (a `theme::ROLES` key), and its colour.
    pub color: Option<(&'static str, rune_kit::Hsv)>,
    /// The colour group tab shown (index into `theme::RoleGroup::ALL`).
    pub color_group: usize,
    /// The open picker's hex field.
    pub color_hex: TextEdit,
}

const TABS: &[(SettingsTab, &str, &Icon)] = &[
    (SettingsTab::Account, "Account", &icons::USER),
    (SettingsTab::Git, "Git", &icons::GIT_BRANCH),
    (SettingsTab::Remotes, "Remotes", &icons::SERVER),
    (SettingsTab::GuidedReview, "Guided review", &icons::SPARKLES),
    (SettingsTab::Connectors, "Connectors", &icons::SEND),
    (SettingsTab::ServerApps, "Server Apps", &icons::CLOUD),
    (SettingsTab::Appearance, "Appearance", &icons::PALETTE),
    (SettingsTab::Shortcuts, "Shortcuts", &icons::KEYBOARD),
    #[cfg(any(target_os = "macos", all(test, unix)))]
    (SettingsTab::Updates, "Updates", &icons::REFRESH_CW),
];

fn tab_slug(t: SettingsTab) -> &'static str {
    match t {
        SettingsTab::Account => "account",
        SettingsTab::Git => "git",
        SettingsTab::Remotes => "remotes",
        SettingsTab::GuidedReview => "guide",
        SettingsTab::Connectors => "connectors",
        SettingsTab::ServerApps => "server-apps",
        SettingsTab::Appearance => "appearance",
        SettingsTab::Shortcuts => "shortcuts",
        #[cfg(any(target_os = "macos", all(test, unix)))]
        SettingsTab::Updates => "updates",
    }
}

// ---------------------------------------------------------------------------
// Actions

/// Open Settings on `tab`, remembering the page to go back to.
pub fn open(s: &mut State, tab: SettingsTab) {
    flush(s);
    if !matches!(s.route, Route::Settings(_) | Route::Welcome) {
        s.settings_ui.back = Some(s.route.clone());
    }
    sync_edits(s);
    if tab == SettingsTab::ServerApps {
        server_apps::prefill(s);
    }
    s.route = Route::Settings(tab);
}

/// Open Settings → Server Apps with the Set up form pre-selected to `kind`.
pub fn open_server_apps(s: &mut State, kind: server_apps::AppKind) {
    s.settings_ui.server_apps.setup_kind = kind;
    open(s, SettingsTab::ServerApps);
}

fn switch_tab(s: &mut State, tab: SettingsTab) {
    flush(s);
    s.settings_ui.open_select = None;
    sync_edits(s);
    if tab == SettingsTab::ServerApps {
        server_apps::prefill(s);
    }
    s.route = Route::Settings(tab);
}

/// Flushes any buffered Settings edits (such as the clone folder) to disk.
pub fn flush(s: &mut State) {
    git::flush_clone_dir(s);
}

/// Load the text edits from `s.settings` (after outside changes, or to drop unsaved edits).
pub fn sync_edits(s: &mut State) {
    let (st, ui) = (&s.settings, &mut s.settings_ui);
    if ui.git_name.text != st.git_name {
        ui.git_name = TextEdit::new(&st.git_name);
    }
    if ui.git_email.text != st.git_email {
        ui.git_email = TextEdit::new(&st.git_email);
    }
    if !ui.clone_dir_dirty && ui.clone_dir.text != st.clone_dir {
        ui.clone_dir = TextEdit::new(&st.clone_dir);
    }
    if ui.instructions.text != st.guide.instructions {
        ui.instructions = TextEdit::new(&st.guide.instructions);
    }
    guide::sync_edits(s);
    let (st, ui) = (&s.settings, &mut s.settings_ui);
    if ui.theme_name.text != st.theme().name {
        ui.theme_name = TextEdit::new(&st.theme().name);
    }
    if ui.diff_font.value() != Some(st.diff_font_size as f64) {
        ui.diff_font = NumberFieldState::new(Some(st.diff_font_size as f64));
    }
}

/// Background work the pages started (saving the Jev key), and a connector send in flight.
pub fn poll(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool {
    guide::poll(s, now, tx) | crate::connectors::poll(s)
}

/// Done: back to where Settings was opened from.
fn done(s: &mut State) {
    flush(s);
    s.settings_ui.open_select = None;
    let back = s.settings_ui.back.take().unwrap_or(Route::Changes);
    s.route = back;
    crate::views::pull_requests::auto_merge::live::app::refreshed(s);
}

fn set_font_size(s: &mut State, v: Option<f64>) {
    if let Some(v) = v {
        s.settings.diff_font_size = (v.round() as u32).clamp(DIFF_FONT_MIN, DIFF_FONT_MAX);
        s.save_prefs();
    }
}

// ---------------------------------------------------------------------------
// Frame

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let Route::Settings(tab) = s.route else { return col().key("settings") };

    let content = match tab {
        SettingsTab::Account => account::view(s, k),
        SettingsTab::Git => git::view(s, k, layer),
        SettingsTab::Remotes => remotes::view(s, k),
        SettingsTab::GuidedReview => guide::view(s, k, layer),
        SettingsTab::Connectors => connectors::view(s, k),
        SettingsTab::ServerApps => server_apps::view(s, k, layer),
        SettingsTab::Appearance => appearance(s, k),
        SettingsTab::Shortcuts => shortcuts(s,k),
        #[cfg(any(target_os = "macos", all(test, unix)))]
        SettingsTab::Updates => updates(k),
    };

    col()
        .key("settings")
        .w_full()
        .h_full()
        .min_h(0.0)
        // Esc leaves Settings, like Done (an open Select hears it first).
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| done(s))
        .child(header(crate::views::sidebar::visible(s), k))
        .child(
            row()
                .key("settings/body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(tab_list(tab, k))
                .child(
                    col()
                        .key(format!("settings/content/{}", tab_slug(tab)))
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .min_h(0.0)
                        .fill(m.bg)
                        .scroll(ScrollSpec::default())
                        .child(col().w_full().max_w(CONTENT_MAX_W).px(32.0).pt(32.0).pb(48.0).gap(28.0).child(content)),
                ),
        )
}

/// 52pt header: "Settings" and Done. Without navigation beside it, it starts at the
/// window's left edge and clears the macOS traffic lights.
fn header(navigation: bool, k: &Kit) -> El {
    let m = colors();
    row()
        .key("settings/header")
        .w_full()
        .h(size::TOOLBAR_H)
        .pl(if navigation { 20.0 } else { ui::leading(20.0) })
        .pr(20.0)
        .center_y()
        .justify_between()
        .fill(m.pane)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .window_drag()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(ui::icon(&icons::SETTINGS, m.fg_muted))
                .child(text("Settings").font(ty::H2).color(m.fg)),
        )
        .child(
            Button::new("Done")
                .variant(ButtonVariant::Neutral)
                .shortcut("Esc")
                .show_shortcut()
                .on_press(done)
                .build(k)
                .key("settings/done"),
        )
}

fn tab_list(current: SettingsTab, k: &Kit) -> El {
    let m = colors();
    let mut list = col()
        .key("settings/tabs")
        .w(TABS_W)
        .h_full()
        .px(8.0)
        .pt(16.0)
        .gap(2.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .role("tablist")
        .focus_group();
    for &(tab, label, icon) in TABS {
        #[cfg(any(target_os = "macos", all(test, unix)))]
        if tab == SettingsTab::Updates && crate::updates::info().is_none() { continue; }
        let active = tab == current;
        let (fill, hover) = if active { (m.muted, m.muted) } else { (Color::TRANSPARENT, m.hover) };
        list = list.child(
            row()
                .key(format!("settings/tab/{}", tab_slug(tab)))
                .label(label)
                .role("tab")
                .w_full()
                .h(size::ROW_H)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(size::RADIUS_MD)
                .fill(fill)
                .hover_fill(hover)
                .press_fill(m.muted)
                .focusable(true)
                .focus_selected(active)
                .focus_ring(2.0, 0.0, k.c.border_focus)
                .on_press(move |s: &mut State| switch_tab(s, tab))
                .child(ui::icon(icon, if active { m.fg } else { m.fg_muted }))
                .child(
                    text(label)
                        .font(if active { ty::LABEL_MEDIUM } else { ty::LABEL })
                        .color(if active { m.fg } else { m.fg_muted }),
                ),
        );
    }
    list
}

// ---------------------------------------------------------------------------
// Shared building blocks (used by the tab modules too)

/// Tab title and one-line description.
fn page_title(title: &str, description: &str) -> El {
    let m = colors();
    col()
        .w_full()
        .gap(4.0)
        .child(text(title.to_owned()).font(ty::TITLE).color(m.fg))
        .child(text(description.to_owned()).font(ty::BODY).color(m.fg_muted).wrap().w_full())
}

/// An eyebrow heading and a bordered group of rows.
fn group(key: &str, heading: &str, rows: Vec<El>) -> El {
    col().key(key.to_owned()).w_full().gap(8.0).child(ui::eyebrow(heading)).child(panel(rows))
}

/// The bordered card of a [`group`], for rows that sit in a card without a heading.
fn panel(rows: Vec<El>) -> El {
    let m = colors();
    let mut body = col().w_full().radius(size::RADIUS_LG).fill(m.surface).border(1.0, m.border);
    for (i, r) in rows.into_iter().enumerate() {
        body = body.child(if i == 0 { r } else { r.border_sides([1.0, 0.0, 0.0, 0.0], m.border) });
    }
    body
}

/// One setting: label (+ optional CLI flag) and helper text on the left, control on the right.
fn setting_row(key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El) -> El {
    setting_row_ext(key, label, flag, helper, control, None)
}

/// A setting Slice can't act on yet: its control is built disabled by the caller, and the
/// label says so with a "Coming later" badge instead of pretending to work.
fn setting_row_later(k: &Kit, key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El) -> El {
    setting_row_ext(key, label, flag, helper, control, Some(later_badge(k)))
}

/// The "Coming later" badge for settings that aren't wired yet.
fn later_badge(k: &Kit) -> El {
    Badge::new("Coming later").variant(BadgeVariant::Subtle).build(k)
}

fn setting_row_ext(key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El, badge: Option<El>) -> El {
    let m = colors();
    let mut title = row().gap(8.0).center_y().child(text(label.to_owned()).font(ty::LABEL_MEDIUM).color(m.fg));
    if let Some(f) = flag {
        title = title.child(flag_chip(f));
    }
    if let Some(b) = badge {
        title = title.child(b);
    }
    row()
        .key(key.to_owned())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(24.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(title)
                .children(helper.map(|h| text(h.to_owned()).font(ty::LABEL).color(m.fg_muted).wrap().w_full())),
        )
        .child(control)
}

/// A setting whose control sits below the label (text areas, cards).
fn setting_block(key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El) -> El {
    setting_block_ext(key, label, flag, helper, control, None)
}

fn setting_block_ext(key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El, badge: Option<El>) -> El {
    let m = colors();
    let mut title = row().gap(8.0).center_y().child(text(label.to_owned()).font(ty::LABEL_MEDIUM).color(m.fg));
    if let Some(f) = flag {
        title = title.child(flag_chip(f));
    }
    if let Some(b) = badge {
        title = title.child(b);
    }
    col()
        .key(key.to_owned())
        .w_full()
        .px(16.0)
        .py(16.0)
        .gap(12.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(title)
                .children(helper.map(|h| text(h.to_owned()).font(ty::LABEL).color(m.fg_muted).wrap().w_full())),
        )
        .child(control)
}

/// The CLI flag a setting mirrors, in mono.
fn flag_chip(flag: &str) -> El {
    let m = colors();
    row()
        .px(4.0)
        .radius(size::RADIUS_SM)
        .fill(m.muted)
        .child(text(flag.to_owned()).font(ty::META_MONO).color(m.fg_muted))
}

/// A switch bound to a `bool` in State.
fn switch(k: &Kit, key: &str, label: &str, on: bool, toggle: fn(&mut State)) -> El {
    Switch::new(on).label(label.to_owned()).hide_label().on_toggle(toggle).build(k).key(key.to_owned())
}

/// A switch for a setting that isn't wired yet: shown, disabled.
fn switch_later(k: &Kit, key: &str, label: &str, on: bool) -> El {
    Switch::new(on).label(label.to_owned()).hide_label().disabled(true).build(k).key(key.to_owned())
}

// ---------------------------------------------------------------------------
// Appearance

/// Small live diagrams of where navigation sits relative to the list and detail.
fn layout_picker(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut cards = row().w_full().padding(14.0).gap(10.0);
    for layout in Layout::ALL {
        let selected = s.settings.layout == layout;
        let (name, width) = match layout {
            Layout::Sidebar => ("Sidebar", 36.0),
            Layout::Rail => ("Icon rail", 13.0),
            Layout::Tabs => ("Top tabs", 0.0),
        };
        let mut nav = if layout == Layout::Tabs {
            row().w_full().h(13.0)
        } else {
            col().w(width).h_full()
        }.padding(4.0).gap(4.0).fill(m.raised);
        for i in 0..4 {
            nav = nav.child(row().h(5.0).w(if layout == Layout::Tabs { 19.0 } else { width - 8.0 })
                .radius(1.5).fill(if i == 0 { m.primary } else { m.border_strong }));
        }
        let preview = if layout == Layout::Tabs { col() } else { row() }
            .w_full().h(60.0).fill(m.bg).radius(4.0).clip_rounded(4.0).child(nav)
            .child(row().grow(1.0).min_w(0.0).min_h(0.0)
                .child(col().w(32.0).h_full().fill(m.pane).padding(5.0).gap(5.0)
                    .child(row().w_full().h(6.0).radius(1.0).fill(m.muted))
                    .child(row().w_full().h(6.0).radius(1.0).fill(m.muted)))
                .child(col().grow(1.0).padding(7.0).gap(5.0)
                    .child(row().w(24.0).h(4.0).radius(2.0).fill(m.fg_muted))
                    .child(row().w_full().h(4.0).radius(2.0).fill(m.border_strong))
                    .child(row().w_full().h(4.0).radius(2.0).fill(m.border_strong))));
        let card = col().key(format!("settings/appearance/layout/{}", layout.id()))
            .role("radio").label(name).focus_selected(selected)
            .w(0.0).min_w(0.0).grow(1.0).padding(8.0).gap(8.0).radius(size::RADIUS_LG)
            .border(1.0, if selected { m.primary } else { m.border })
            .fill(if selected { m.muted } else { m.surface })
            .child(preview)
            .child(row().w_full().center_y()
                .child(text(name).font(ty::LABEL_MEDIUM).color(m.fg))
                .child(rune::spacer()).children(selected.then(|| ui::icon(&icons::CHECK, m.fg))));
        cards = cards.child(ui::pressable(card, k).on_press(move |s: &mut State| {
            s.settings.layout = layout;
            if !s.sidebar_visible {
                s.sidebar_visible = true;
                s.save_prefs();
            }
            s.settings.save_layout();
        }));
    }
    let density = setting_row(
        "settings/appearance/compact-row", "Compact file list", None,
        Some("Show each changed file on one line."),
        switch(k, "settings/appearance/compact", "Compact file list", s.settings.compact_files, |s| {
            s.settings.toggle_compact_files();
        }),
    );
    let review = s.settings.review_layout;
    let options = rune_kit::SegmentedControl::new(&["Paired", "Sidebar", "Side by side"],
        ReviewLayout::ALL.iter().position(|&v| v == review))
        .label("Review layout")
        .fit()
        .on_pick(|s: &mut State, i: usize, _: &mut rune::Tx| {
            s.settings.review_layout = ReviewLayout::ALL[i];
            s.settings.save_layout();
        })
        .build(k)
        .key("settings/appearance/review");
    let hint = match review {
        ReviewLayout::Paired => "Pair the PR tabs and show code beside the guide.",
        ReviewLayout::Shortcut => "Add a review picker to the grouped sidebar.",
        ReviewLayout::SideBySide => "Show code beside every guide, including local changes.",
    };
    let review = setting_row("settings/appearance/review-row", "Review layout", None, Some(hint), options);
    group("settings/appearance/layout", "Workspace layout", vec![cards, review, density])
}

fn appearance(s: &State, k: &Kit) -> El {
    let m = colors();
    let font = NumberField::new(&s.settings_ui.diff_font)
        .label("Diff font size")
        .range(DIFF_FONT_MIN as f64..=DIFF_FONT_MAX as f64)
        .step(1.0)
        .integer()
        .allow_empty(false)
        .suffix("pt")
        .stepper(true)
        .width(Some(120.0))
        .on_edit(|s: &mut State| &mut s.settings_ui.diff_font)
        .on_change(set_font_size)
        .build(k)
        .key("settings/appearance/font-size");
    // The real diff renderer, so the preview is exactly what Changes and History show.
    let sample_diff = FileDiff::new(
        "src/config/ledger.ts",
        "@@ -12,2 +12,2 @@\n-\tlet timeout = 30;\n+\tlet timeout = config.ledger_timeout;\n",
    );
    let sample = col()
        .key("settings/appearance/sample")
        .w_full()
        .radius(size::RADIUS_MD)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_MD)
        // Reads the same font size and whitespace settings, set for this frame by `app::view`.
        .child(crate::views::diff::file_diff(s, "settings/appearance/sample-diff", &sample_diff, DiffMode::Unified, k));

    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Appearance", "Choose where navigation sits and how files and code look."))
        .child(layout_picker(s, k))
        .child(theme::picker(s, k))
        .children(theme::editor(s, k))
        .child(group(
            "settings/appearance/diffs",
            "Diffs",
            vec![
                setting_row("settings/appearance/font-row", "Diff font size", None, Some("Text size of diffs, 10 to 16 points."), font),
                setting_row(
                    "settings/appearance/whitespace-row",
                    "Show whitespace",
                    None,
                    Some("Draws spaces as · and tabs as → in diffs."),
                    switch(k, "settings/appearance/whitespace", "Show whitespace", s.settings.show_whitespace, |s| {
                        s.settings.show_whitespace = !s.settings.show_whitespace;
                        s.save_prefs();
                    }),
                ),
                setting_block("settings/appearance/sample-row", "Preview", None, None, sample),
            ],
        ))
}

// ---------------------------------------------------------------------------
// Shortcuts

/// Every global shortcut routed by `app::on_key`, grouped.
pub const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Navigate",
        &[
            ("Changes", keys::CHANGES),
            ("History", keys::HISTORY),
            ("Review requests", keys::WAITING_PRS),
            ("My pull requests", keys::YOUR_PRS),
            ("Guided review", keys::REVIEW),
            ("Settings", keys::SETTINGS),
            ("Show or hide navigation", keys::TOGGLE_SIDEBAR),
        ],
    ),
    (
        "Repository",
        &[
            ("Switch repository", keys::SWITCH_REPO),
            ("Show branches", keys::BRANCHES),
            ("New branch", keys::NEW_BRANCH),
            ("Commit", keys::COMMIT),
            ("Push", keys::PUSH),
            ("Pull", keys::PULL),
            ("Fetch", keys::FETCH),
        ],
    ),
    ("View", &[("Split or unified diff", keys::DIFF_MODE)]),
    (
        "AutoWiki",
        &[
            ("Edit the page", keys::AUTOWIKI_EDIT),
            ("Page history", keys::AUTOWIKI_HISTORY),
            ("Find a page", keys::AUTOWIKI_FIND),
            ("Save the page", keys::AUTOWIKI_SAVE),
            ("Cancel editing, or back to the page", keys::AUTOWIKI_CANCEL),
        ],
    ),
    ("General", &[("Toggle profiler", keys::PROFILER), ("Quit Slice", "Ctrl Q")]),
];

fn shortcuts(s:&State,k: &Kit) -> El {
    let m = colors();
    let mut page = col()
        .w_full()
        .gap(28.0)
        .child(page_title("Shortcuts", "Keyboard shortcuts work everywhere in Slice."));
    for (gi, (heading, items)) in SHORTCUTS.iter().enumerate() {
        let rows = items
            .iter()
            .enumerate()
            .map(|(i, (label, key))| {
                let parts: Vec<&str> = key.split(' ').collect();
                row()
                    .key(format!("settings/shortcuts/{gi}/{i}"))
                    .w_full()
                    .h(40.0)
                    .px(16.0)
                    .center_y()
                    .justify_between()
                    .child(text(if s.is_local() && *key==keys::REVIEW {"Refresh repository"} else {*label}).font(ty::LABEL).color(m.fg))
                    .child(Keybind::new(&parts).build(k))
            })
            .collect();
        page = page.child(group(&format!("settings/shortcuts/{gi}"), heading, rows));
    }
    page
}

// ---------------------------------------------------------------------------
// Scenes

fn scene(s: &mut State, tab: SettingsTab) {
    open(s, tab);
}

pub fn scene_account(s: &mut State) {
    scene(s, SettingsTab::Account);
}
/// Identity not set yet: the warning shows.
pub fn scene_git(s: &mut State) {
    s.settings.git_name.clear();
    s.settings.git_email.clear();
    scene(s, SettingsTab::Git);
}
pub fn scene_guide(s: &mut State) {
    s.settings.guide.instructions =
        "Call the ledger \"the book\". Put migrations first. Flag anything that touches idempotency keys.".into();
    scene(s, SettingsTab::GuidedReview);
}
/// A real repository open, Claude Code preferred, with an effort chosen.
pub fn scene_guide_real(s: &mut State) {
    guide::open_real(s);
    s.accounts.preferred = Some(crate::accounts::Provider::Claude);
    s.settings.guide.claude.effort = Some("high".into());
    scene_guide(s);
}
/// Jev connected on a computer with no keychain: the key is in a private file.
pub fn scene_guide_jev(s: &mut State) {
    s.settings.guide.jev_key = Some(crate::jev::KeyStore::File);
    scene_guide_real(s);
    s.settings_ui.guide.reveal = true;
}
/// The connectors of the connector scenes, without opening Settings.
pub fn scene_connector_list(s: &mut State) {
    connectors::scene(s, false);
}
/// Two connectors from the templates and a custom one whose command doesn't parse.
pub fn scene_connectors(s: &mut State) {
    connectors::scene(s, false);
    scene(s, SettingsTab::Connectors);
}
/// Editing the Claude Code connector, with a send in its log.
pub fn scene_connectors_edit(s: &mut State) {
    connectors::scene(s, true);
    scene(s, SettingsTab::Connectors);
}
pub fn scene_appearance(s: &mut State) {
    scene(s, SettingsTab::Appearance);
}
/// A custom theme (a copy of Midnight, not saved), editing its accent.
pub fn scene_theme_editor(s: &mut State) {
    let base = crate::theme::preset("midnight").expect("midnight").clone();
    s.settings.custom_themes.push(crate::theme::Theme { id: "ocean".into(), name: "Ocean".into(), custom: true, ..base });
    s.settings.theme_id = "ocean".into();
    scene(s, SettingsTab::Appearance);
    theme::pick_group(s, 2);
    theme::select_color(s, "primary");
}
pub fn scene_shortcuts(s: &mut State) {
    scene(s, SettingsTab::Shortcuts);
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn updates(k: &Kit) -> El {
    let Some(info) = crate::updates::info() else { return col() };
    let check = Button::new("Check now")
        .variant(ButtonVariant::Neutral)
        .disabled(!info.available)
        .on_press(|_: &mut State| crate::updates::check())
        .build(k)
        .key("updates/check");
    let auto = Switch::new(info.enabled)
        .label("Automatic updates")
        .hide_label()
        .disabled(!info.installed)
        .on_toggle(|_: &mut State| crate::updates::toggle())
        .build(k)
        .key("updates/auto");
    let logs = Button::new("Open folder")
        .variant(ButtonVariant::Neutral)
        .on_press(|s: &mut State, tx: &mut rune::Tx| if crate::crash::open_folder().is_err() {
            s.toast("Slice couldn’t open the crash logs folder.", true, tx);
        })
        .build(k)
        .key("updates/logs/open");
    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Updates", "Slice keeps itself up to date from its GitHub releases."))
        .child(group("updates/build", "Slice for Mac", vec![
            setting_row("updates/version", &info.version, None, Some(&info.message), check),
            setting_row("updates/preference", "Automatic updates", None,
                Some("Check on launch and every hour. Verified updates install when you quit Slice."), auto),
        ]))
        .child(group("updates/crashes", "Troubleshooting", vec![
            setting_row("updates/logs", "Crash logs", None,
                Some("Slice saves a log here when something in it crashes. Logs stay on this computer."), logs),
        ]))
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn sign_out_leads_to_welcome() {
        let mut rt = app();
        rt.state.route = Route::History;
        rt.update(|s, _| open(s, SettingsTab::Account));
        run(&mut rt, 0.2);
        for provider in ["github", "codex", "claude"] {
            assert!(rt.find(&format!("settings/account/{provider}/connect")).is_some());
        }
        rt.click("settings/account/sign-out");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.route, Route::Welcome);
        assert!(rt.find("welcome/sign-in").is_some(), "the Welcome page shows");
    }

    #[test]
    fn guide_settings_show_and_toggle() {
        // Tall enough that the Reading group is on screen.
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 1800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| open(s, SettingsTab::GuidedReview));
        run(&mut rt, 0.2);
        assert_eq!(rt.state.settings.guide.tests, crate::guide::TestsMode::Last);
        assert!(rt.find("settings/guide/effort-row").is_some());
        assert!(rt.find("settings/guide/tests").is_some());
        assert!(rt.state.settings.guide.use_plan);
        rt.click("settings/guide/plan");
        run(&mut rt, 0.2);
        assert!(!rt.state.settings.guide.use_plan);
        let jev = rt.state.settings.guide.jev;
        rt.click("settings/guide/jev");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.settings.guide.jev, !jev);
    }

    /// The Guided review page with a real repository open, tall enough to show every group.
    fn real_guide(preferred: crate::accounts::Provider) -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 2400.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| {
            guide::open_real(s);
            s.accounts.preferred = Some(preferred);
            open(s, SettingsTab::GuidedReview);
        });
        run(&mut rt, 0.2);
        rt
    }

    /// Opens `select` and picks its `option`th option (the open list keys them `option<i>`).
    fn choose(rt: &mut Runtime<State>, select: &str, option: usize) {
        rt.click(&format!("{select}-trigger"));
        run(rt, 0.2);
        rt.click(&format!("option{option}"));
        run(rt, 0.2);
    }

    #[test]
    fn guide_settings_real_page_shows_the_real_controls() {
        let mut rt = real_guide(crate::accounts::Provider::Claude);
        for key in [
            "settings/guide/model-row",
            "settings/guide/effort-row",
            "settings/guide/instructions",
            "settings/guide/plan",
            "settings/guide/fold",
            "settings/guide/tests",
            "settings/guide/jev-key",
            "settings/guide/jev-connect",
        ] {
            assert!(rt.find(key).is_some(), "{key}");
        }
        // Read my plan is the real switch, off by default; the demo's sample-plan switch is untouched.
        assert!(!rt.state.settings.guide.read_plan);
        let sample = rt.state.settings.guide.use_plan;
        rt.click("settings/guide/plan");
        run(&mut rt, 0.2);
        assert!(rt.state.settings.guide.read_plan);
        assert_eq!(rt.state.settings.guide.use_plan, sample);

        // Where test files go is active and updates `settings.guide.tests`.
        assert_eq!(rt.state.settings.guide.tests, crate::guide::TestsMode::Last);
        let hit = |rt: &mut Runtime<State>, needle: &str| {
            let (x, y) = rt
                .elements()
                .iter()
                .find(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
                .map(|e| (e.rect[0] + e.rect[2] * 0.5, e.rect[1] + e.rect[3] * 0.5))
                .unwrap_or_else(|| panic!("missing radio option {needle}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            run(rt, 0.2);
        };
        hit(&mut rt, "--tests hide");
        assert_eq!(rt.state.settings.guide.tests, crate::guide::TestsMode::Hide);
        hit(&mut rt, "--tests inline");
        assert_eq!(rt.state.settings.guide.tests, crate::guide::TestsMode::Inline);
        hit(&mut rt, "--tests last");
        assert_eq!(rt.state.settings.guide.tests, crate::guide::TestsMode::Last);
    }

    #[test]
    fn guide_settings_model_and_effort_go_to_the_preferred_harness() {
        let mut rt = real_guide(crate::accounts::Provider::Claude);
        choose(&mut rt, "settings/guide/model", 1); // sonnet, opus, haiku
        choose(&mut rt, "settings/guide/effort", 4); // Tool default, low, medium, high, xhigh, max
        let g = &rt.state.settings.guide;
        assert_eq!(g.claude.model.as_deref(), Some("opus"));
        assert_eq!(g.claude.effort.as_deref(), Some("xhigh"));
        assert_eq!(g.codex, crate::guide::HarnessChoice::default(), "Codex untouched");
        choose(&mut rt, "settings/guide/effort", 0);
        assert_eq!(rt.state.settings.guide.claude.effort, None);

        let mut rt = real_guide(crate::accounts::Provider::Codex);
        // Codex takes no xhigh.
        rt.click("settings/guide/effort-trigger");
        run(&mut rt, 0.2);
        assert!(rt.find("option3").is_some());
        assert!(rt.find("option4").is_none());
        rt.click("option3"); // Tool default, low, medium, high
        run(&mut rt, 0.2);
        // The model is typed; padding is trimmed and empty means Codex's default.
        rt.click("settings/guide/model");
        run(&mut rt, 0.1);
        rt.key(rune::KeyEvent { key: rune::Key::Text("  gpt-5.5 ".into()), mods: Default::default() });
        run(&mut rt, 0.1);
        let g = &rt.state.settings.guide;
        assert_eq!(g.codex.effort.as_deref(), Some("high"));
        assert_eq!(g.codex.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(g.claude.model.as_deref(), Some("sonnet"), "Claude untouched");
    }

    #[test]
    fn guide_settings_connect_jev_saves_through_the_key_store() {
        let mut rt = real_guide(crate::accounts::Provider::Claude);
        rt.state.settings_ui.guide.save_key = |key| {
            if key == "ts_good" { Ok(crate::jev::KeyStore::File) } else { Err("That doesn't look like a Typesafe API key.".into()) }
        };
        rt.state.settings_ui.guide.forget_key = || {};
        // Nothing typed: Connect does nothing.
        rt.click("settings/guide/jev-connect");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.settings.guide.jev_key, None);

        rt.state.settings_ui.guide.jev_key = TextEdit::new("bad key");
        run(&mut rt, 0.1);
        rt.click("settings/guide/jev-connect");
        run(&mut rt, 0.3);
        assert_eq!(rt.state.settings.guide.jev_key, None);
        assert!(rt.state.settings_ui.guide.jev_error.is_some(), "the error shows");

        rt.state.settings_ui.guide.jev_key = TextEdit::new("  ts_good\n");
        run(&mut rt, 0.1);
        rt.click("settings/guide/jev-connect");
        run(&mut rt, 0.3);
        assert_eq!(rt.state.settings.guide.jev_key, Some(crate::jev::KeyStore::File));
        assert_eq!(rt.state.settings_ui.guide.jev_error, None);
        assert!(rt.state.settings_ui.guide.jev_key.text.is_empty(), "the key isn't kept in the field");
        assert!(rt.find("settings/guide/jev-key").is_none());

        rt.click("settings/guide/jev-disconnect");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.settings.guide.jev_key, None);
        assert!(rt.find("settings/guide/jev-key").is_some());
    }

    #[test]
    fn done_returns_to_the_previous_page() {
        let mut rt = app();
        rt.state.route = Route::History;
        open(&mut rt.state, SettingsTab::Appearance);
        run(&mut rt, 0.2);
        set_font_size(&mut rt.state, Some(13.0));
        run(&mut rt, 0.2);
        assert_eq!(rt.state.settings.diff_font_size, 13);
        set_font_size(&mut rt.state, Some(40.0));
        assert_eq!(rt.state.settings.diff_font_size, DIFF_FONT_MAX, "clamped");
        rt.click("settings/done");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.route, Route::History);
    }

    #[test]
    fn upcoming_git_settings_are_visible_but_disabled() {
        let mut rt = app();
        rt.update(|s, _| open(s, SettingsTab::Git));
        run(&mut rt, 0.2);
        assert!(rt.find("settings/git/confirm-force-push").is_some());
        rt.click("settings/git/confirm-force-push");
        assert!(rt.state.settings.confirm_force_push);
    }

    #[test]
    fn git_auto_fetch_is_opt_in_and_toggles() {
        let mut rt = app();
        assert!(!rt.state.settings.auto_fetch, "opt-in by default");
        rt.update(|s, _| open(s, SettingsTab::Git));
        run(&mut rt, 0.2);
        assert!(rt.find("settings/git/auto-fetch").is_some());
        rt.click("settings/git/auto-fetch");
        run(&mut rt, 0.1);
        assert!(rt.state.settings.auto_fetch);
        rt.click("settings/git/auto-fetch");
        run(&mut rt, 0.1);
        assert!(!rt.state.settings.auto_fetch);
    }

    #[test]
    fn settings_persist_across_restart_through_ui() {
        if std::env::var_os("SLICE_PREFS_RESTART_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            let exe = std::env::current_exe().unwrap();
            let out = std::process::Command::new(exe)
                .args(["--exact", "views::settings::tests::settings_persist_across_restart_through_ui", "--nocapture"])
                .env("SLICE_PREFS_RESTART_CHILD", "1")
                .env("SLICE_INBOX_FIXTURE", "1")
                .env("SLICE_CONFIG_DIR", dir.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "child failed:\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        // Session 1: change settings through the UI, leaving Git settings via shortcut navigate().
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 1400.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| open(s, SettingsTab::Git));
        run(&mut rt, 0.2);
        choose(&mut rt, "settings/git/default-branch", 2); // trunk
        rt.state.settings_ui.clone_dir = TextEdit::new("  /srv/clones  ");
        rt.state.settings_ui.clone_dir_dirty = true;
        rt.click("settings/git/auto-fetch");
        run(&mut rt, 0.1);
        // Leave Settings via Ctrl+1 / navigate() without hitting Done, Enter or blur first.
        rt.update(|s, _| s.navigate(Route::Changes));
        run(&mut rt, 0.1);
        rt.update(|s, _| {
            s.set_diff_mode(DiffMode::Split);
            crate::views::sidebar::set_visible(s, false);
            s.local.set_separate(true);
        });
        rt.update(|s, _| open(s, SettingsTab::Git));
        run(&mut rt, 0.2);
        rt.click("settings/git/confirm-discard");
        run(&mut rt, 0.1);
        rt.update(|s, _| open(s, SettingsTab::Appearance));
        run(&mut rt, 0.2);
        rt.click("settings/appearance/theme/slice-light");
        run(&mut rt, 0.1);
        set_font_size(&mut rt.state, Some(15.0));
        rt.click("settings/appearance/whitespace");
        run(&mut rt, 0.1);
        rt.click("settings/done");
        run(&mut rt, 0.1);

        // Session 2: fresh State::new() reloads every persisted setting from disk.
        let restarted = State::new();
        assert_eq!(restarted.settings.default_branch, "trunk");
        assert_eq!(restarted.settings.clone_dir, "/srv/clones");
        assert!(restarted.settings.auto_fetch);
        assert!(!restarted.settings.confirm_discard);
        assert_eq!(restarted.settings.diff_font_size, 15);
        assert!(restarted.settings.show_whitespace);
        assert_eq!(restarted.diff_mode, DiffMode::Split);
        assert!(!restarted.sidebar_visible);
        assert_eq!(restarted.settings.theme_id, "slice-light");
        assert!(restarted.local.separate);
    }

    #[test]
    fn git_identity_saves() {
        let mut rt = app();
        rt.update(|s, _| open(s, SettingsTab::Git));
        run(&mut rt, 0.2);
        let mut tx = rune::Tx::default();
        // A bad email stays in its field (inline error) and isn't applied.
        let before = rt.state.settings.git_email.clone();
        rt.state.settings_ui.git_email = TextEdit::new("kk.example.com");
        git::apply_identity(&mut rt.state, &mut tx);
        assert_eq!(rt.state.settings.git_email, before);
        rt.state.settings_ui.git_name = TextEdit::new("Kim K");
        rt.state.settings_ui.git_email = TextEdit::new("kk@example.com");
        git::apply_identity(&mut rt.state, &mut tx);
        run(&mut rt, 0.1);
        assert_eq!(rt.state.settings.git_name, "Kim K");
        assert_eq!(rt.state.settings.git_email, "kk@example.com");
    }
}
