//! Settings page (`Route::Settings(tab)`): its own 52pt header with Done, a left
//! tab list and a content column (max 640pt) of grouped rows: label and helper
//! text on the left, the control on the right. Everything binds to
//! `s.settings` and persists in `State` while the app runs.
//!
//! Tabs: Account and Appearance and Shortcuts live here; Git and Guided review
//! in `settings/{git,guide}.rs`, and Appearance's theme picker and editor in
//! `settings/theme.rs`.

mod git;
mod guide;
mod theme;

use rune::{Color, El, Icon, ScrollSpec, TextEdit, col, row, text};
use rune_kit::{Badge, Button, ButtonVariant, Keybind, Kit, NumberField, NumberFieldState, Switch};

use crate::app::keys;
use crate::icons;
use crate::state::*;
use crate::theme::{mila, size, ty};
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
    /// Clone folder (applied as you type).
    pub clone_dir: TextEdit,
    /// Standing instructions (applied as you type).
    pub instructions: TextEdit,
    /// The open Select, by key.
    pub open_select: Option<&'static str>,
    /// Diff font size field (applied to `s.settings.diff_font_size` on every valid change).
    pub diff_font: NumberFieldState,
    /// The custom theme's name field (applied on Enter or leaving it).
    pub theme_name: TextEdit,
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
    (SettingsTab::GuidedReview, "Guided review", &icons::SPARKLES),
    (SettingsTab::Appearance, "Appearance", &icons::PALETTE),
    (SettingsTab::Shortcuts, "Shortcuts", &icons::KEYBOARD),
    #[cfg(any(target_os = "macos", all(test, unix)))]
    (SettingsTab::Updates, "Updates", &icons::REFRESH_CW),
];

fn tab_slug(t: SettingsTab) -> &'static str {
    match t {
        SettingsTab::Account => "account",
        SettingsTab::Git => "git",
        SettingsTab::GuidedReview => "guide",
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
    if !matches!(s.route, Route::Settings(_) | Route::Welcome) {
        s.settings_ui.back = Some(s.route.clone());
    }
    sync_edits(s);
    s.route = Route::Settings(tab);
}

fn switch_tab(s: &mut State, tab: SettingsTab) {
    s.settings_ui.open_select = None;
    sync_edits(s);
    s.route = Route::Settings(tab);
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
    if ui.clone_dir.text != st.clone_dir {
        ui.clone_dir = TextEdit::new(&st.clone_dir);
    }
    if ui.instructions.text != st.guide.instructions {
        ui.instructions = TextEdit::new(&st.guide.instructions);
    }
    if ui.theme_name.text != st.theme().name {
        ui.theme_name = TextEdit::new(&st.theme().name);
    }
    if ui.diff_font.value() != Some(st.diff_font_size as f64) {
        ui.diff_font = NumberFieldState::new(Some(st.diff_font_size as f64));
    }
}

/// Done: back to where Settings was opened from.
fn done(s: &mut State) {
    s.settings_ui.open_select = None;
    let back = s.settings_ui.back.take().unwrap_or(Route::Changes);
    s.route = back;
}

fn set_font_size(s: &mut State, v: Option<f64>) {
    if let Some(v) = v {
        s.settings.diff_font_size = (v.round() as u32).clamp(DIFF_FONT_MIN, DIFF_FONT_MAX);
    }
}

// ---------------------------------------------------------------------------
// Frame

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = mila();
    let Route::Settings(tab) = s.route else { return col().key("settings") };

    let content = match tab {
        SettingsTab::Account => account(s, k),
        SettingsTab::Git => git::view(s, k, layer),
        SettingsTab::GuidedReview => guide::view(s, k, layer),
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
        .child(header(k))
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

/// 52pt header: "Settings" and Done.
fn header(k: &Kit) -> El {
    let m = mila();
    row()
        .key("settings/header")
        .w_full()
        .h(size::TOOLBAR_H)
        .px(20.0)
        .center_y()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(ui::icon(&icons::SETTINGS, m.fg_muted))
                .child(text("Settings").font(ty::ROW_TITLE).color(m.fg)),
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
    let m = mila();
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
    let m = mila();
    col()
        .w_full()
        .gap(4.0)
        .child(text(title.to_owned()).font(ty::TITLE).color(m.fg))
        .child(text(description.to_owned()).font(ty::BODY).color(m.fg_muted).wrap().w_full())
}

/// An eyebrow heading and a bordered group of rows.
fn group(key: &str, heading: &str, rows: Vec<El>) -> El {
    let m = mila();
    let mut body = col().w_full().radius(size::RADIUS_LG).fill(m.surface).border(1.0, m.border);
    for (i, r) in rows.into_iter().enumerate() {
        body = body.child(if i == 0 { r } else { r.border_sides([1.0, 0.0, 0.0, 0.0], m.border) });
    }
    col().key(key.to_owned()).w_full().gap(8.0).child(ui::eyebrow(heading)).child(body)
}

/// One setting: label (+ optional CLI flag) and helper text on the left, control on the right.
fn setting_row(key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El) -> El {
    setting_row_ext(key, label, flag, helper, control, None)
}

/// A setting Mila can't act on yet: its control is built disabled by the caller, and the
/// label says so with a "Coming later" badge instead of pretending to work.
fn setting_row_later(k: &Kit, key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El) -> El {
    setting_row_ext(key, label, flag, helper, control, Some(later_badge(k)))
}

/// The "Coming later" badge for settings that aren't wired yet.
fn later_badge(k: &Kit) -> El {
    Badge::new("Coming later").build(k)
}

fn setting_row_ext(key: &str, label: &str, flag: Option<&str>, helper: Option<&str>, control: El, badge: Option<El>) -> El {
    let m = mila();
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
    let m = mila();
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
    let m = mila();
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
// Account

fn account(s: &State, k: &Kit) -> El {
    let m = mila();
    let a = &s.account;
    let local = s.welcome_ui.local_only;
    let card = if s.is_local() {
        setting_row("settings/account/card","Local repository",None,
            Some("Connect GitHub in Pull requests to review this repository online."),
            Button::new("Pull requests").variant(ButtonVariant::Neutral)
               .on_press(|s:&mut State| s.route=Route::PullRequests(PrFilter::All))
               .build(k).key("settings/account/prs"))
    } else if local {
        setting_row(
            "settings/account/card",
            "Not signed in",
            None,
            Some("Mila works with local repositories only. Sign in to see pull requests and review requests."),
            Button::new("Sign in to GitHub")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::LOG_IN)
                .on_press(|s: &mut State| {
                    s.signed_in = false;
                    s.welcome_ui = Default::default();
                    crate::views::welcome::start_sign_in(s);
                    s.route = Route::Welcome;
                })
                .build(k)
                .key("settings/account/sign-in"),
        )
    } else {
        row()
            .key("settings/account/card")
            .w_full()
            .px(16.0)
            .py(16.0)
            .gap(16.0)
            .center_y()
            .child(ui::avatar(&a.initials, 44.0, true))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text(a.login.clone()).font(ty::ROW_TITLE).color(m.fg))
                    .child(text(format!("Signed in to {}", a.host)).font(ty::LABEL).color(m.fg_muted)),
            )
            .child(
                Button::new("Sign out")
                    .variant(ButtonVariant::Neutral)
                    .on_press(crate::views::welcome::sign_out)
                    .build(k)
                    .key("settings/account/sign-out"),
            )
    };
    let host_row = setting_row(
        "settings/account/host",
        "Host",
        None,
        Some("GitHub Enterprise comes later."),
        text(a.host.clone()).font(ty::MONO).color(m.fg_muted),
    );
    let repos_row = setting_row(
        "settings/account/repos",
        "Repositories",
        None,
        Some("Added to Mila on this computer."),
        row()
            .gap(12.0)
            .center_y()
            .child(ui::count(if s.is_local(){s.local.paths.len()}else{s.repos.len()}))
            .child(
                Button::new("Add repository…")
                    .variant(ButtonVariant::Neutral)
                    .on_press(crate::views::add_repo::open)
                    .build(k)
                    .key("settings/account/add-repo"),
            ),
    );
    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Account", "The GitHub account Mila signs in with."))
        .child(group(
            "settings/account",
            "GitHub",
            if local || s.is_local() { vec![card, repos_row] } else { vec![card, host_row, repos_row] },
        ))
}

// ---------------------------------------------------------------------------
// Appearance

/// Small live diagrams of where navigation sits relative to the list and detail.
fn layout_picker(s: &State, k: &Kit) -> El {
    let m = mila();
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
            s.sidebar_visible = true;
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
    let m = mila();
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
                        s.settings.show_whitespace = !s.settings.show_whitespace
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
    ("General", &[("Quit Mila", "Ctrl Q")]),
];

fn shortcuts(s:&State,k: &Kit) -> El {
    let m = mila();
    let mut page = col()
        .w_full()
        .gap(28.0)
        .child(page_title("Shortcuts", "Keyboard shortcuts work everywhere in Mila."));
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
    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Updates", "Get private Mac builds using your GitHub CLI sign-in."))
        .child(group("updates/build", "Mila for Mac", vec![
            setting_row("updates/version", &info.version, None, Some(&info.message), check),
            setting_row("updates/preference", "Automatic updates", None,
                Some("Check on launch and every hour. Verified updates install when you quit Mila."), auto),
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
        assert!(rt.find("settings/account/host").is_some());
        rt.click("settings/account/sign-out");
        run(&mut rt, 0.2);
        assert!(!rt.state.signed_in);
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
        for key in ["settings/git/auto-fetch", "settings/git/confirm-force-push"] {
            assert!(rt.find(key).is_some());
            rt.click(key);
        }
        assert!(rt.state.settings.auto_fetch);
        assert!(rt.state.settings.confirm_force_push);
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
