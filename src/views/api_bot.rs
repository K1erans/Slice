//! API Bot (`Route::ApiBot`): Dependabot for external APIs.
//!
//! Three-pane layout matching Slice's design rules (`docs/DESIGN.md`):
//! - Middle list (`size::LIST_W` = 320px, `m.pane`): segmented **Alerts | APIs | Org** switch, search filter,
//!   and grouped items with icon+word badges (never color alone).
//! - Detail pane (`grow(1.0)`, `min_w(0.0)`, `m.bg`): top server/desktop status strip (Check now, Pause, History,
//!   Set up server App), held suspicious-drop confirmation cards, and contextual detail for the selected alert,
//!   pending prose entry, registered API, scan wizard, add/edit editor, or org-wide blast radius table.

mod alerts;
mod apis;
mod editor;
mod org;

use rune::{El, ScrollSpec, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, SegmentedControl, TextInput,
};
use slice_core::api_bot::ImpactVerdict;
use slice_core::merge_app::Service;

use crate::accounts::Provider;
use crate::api_bot::Busy;
use crate::api_bot::ai_jobs::AiRunner;
use crate::icons;
use crate::local::Location;
use crate::merge_app::Reading;
use crate::state::{Route, State};
use crate::theme::{colors, size, ty};
use crate::ui;
use slice_core::harness::Tools;

/// Which middle-list tab is active on the API Bot page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Alerts,
    Apis,
    Org,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Alerts, Self::Apis, Self::Org];

    fn index(self) -> usize {
        match self {
            Self::Alerts => 0,
            Self::Apis => 1,
            Self::Org => 2,
        }
    }

    fn from_index(i: usize) -> Self {
        match i {
            1 => Self::Apis,
            2 => Self::Org,
            _ => Self::Alerts,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Alerts => "Alerts",
            Self::Apis => "APIs",
            Self::Org => "Org",
        }
    }
}

/// What is selected inside the Alerts tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlertSelection {
    Alert(String),
    PendingFeed(String),
}

/// View-local UI state for API Bot, embedded in `State`.
#[derive(Default)]
pub struct ApiBotUi {
    pub tab: Tab,
    pub search: TextEdit,
    pub selected_alert: Option<AlertSelection>,
    pub selected_api: Option<String>,
    pub selected_org_api: Option<String>,
    pub show_unused: bool,
    pub show_resolved: bool,
    pub show_history: bool,
    pub dismissing: Option<String>,
    pub dismiss_also_close: bool,
    pub scan_selected: std::collections::HashSet<String>,
    pub editor: Option<editor::ApiEditor>,
    pub manual_drop_api: Option<String>,
    pub manual_title: TextEdit,
    pub manual_body: TextEdit,
    pub show_share: bool,
}

pub fn view(s: &State, k: &Kit, _layer: &mut Vec<El>) -> El {
    let m = colors();
    row()
        .key("api-bot")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .child(middle_list(s, k))
        .child(
            col()
                .key("api-bot/detail")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .fill(m.bg)
                .child(status_strip(s, k))
                .child(detail_body(s, k)),
        )
}

fn middle_list(s: &State, k: &Kit) -> El {
    let m = colors();
    let seg = SegmentedControl::new(
        &Tab::ALL.map(Tab::label),
        Some(s.api_bot_ui.tab.index()),
    )
    .label("API Bot views")
    .as_tabs()
    .on_pick(|s: &mut State, i: usize, _: &mut Tx| {
        s.api_bot_ui.tab = Tab::from_index(i);
        s.api_bot_ui.dismissing = None;
    })
    .build(k)
    .key("api-bot/tabs");

    let header = ui::list_header("api-bot/list-header")
        .px(10.0)
        .child(seg);

    let mut search = TextInput::new(&s.api_bot_ui.search)
        .placeholder(match s.api_bot_ui.tab {
            Tab::Alerts => "Filter alerts",
            Tab::Apis => "Filter APIs",
            Tab::Org => "Filter org APIs",
        })
        .label("Filter API Bot items")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .on_edit(|s: &mut State| &mut s.api_bot_ui.search);
    if !s.api_bot_ui.search.text.is_empty() {
        search = search.clear_button();
    }

    let search_bar = row()
        .key("api-bot/search-row")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(
            search
                .build(k)
                .key("api-bot/search")
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children((s.api_bot_ui.tab == Tab::Apis).then(|| {
            Button::new("Add")
                .icon(&icons::PLUS)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    s.api_bot_ui.editor = Some(editor::ApiEditor::new_blank());
                    s.api_bot_ui.show_share = false;
                    s.api_bot_ui.manual_drop_api = None;
                })
                .build(k)
                .key("api-bot/add-api")
        }));

    let body = match s.api_bot_ui.tab {
        Tab::Alerts => alerts::list(s, k),
        Tab::Apis => apis::list(s, k),
        Tab::Org => org::list(s, k),
    };

    col()
        .key("api-bot/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(header)
        .child(search_bar)
        .child(body)
}

fn status_strip(s: &State, k: &Kit) -> El {
    let m = colors();
    let repo_slug = crate::api_bot::github_repo(s).unwrap_or_default();
    let owner = crate::api_bot::github_owner(s).unwrap_or_default();
    let server_app = (!owner.is_empty())
        .then(|| s.api_apps.for_owner(&owner))
        .flatten();
    let busy = s.api_bot.busy.as_ref();

    let mut strip = row()
        .key("api-bot/status-strip")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .fill(m.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border);

    if let Some(app) = server_app {
        let app_name = app.app.clone();
        let (icon, tone, label) = match s.api_apps.status.get(&app.app) {
            Some(Reading::Read { value: st, .. }) => match st.service {
                Service::Running => (
                    &icons::CIRCLE_CHECK,
                    m.success,
                    format!("API Bot App running on {}", app.host.as_str()),
                ),
                Service::Stopped | Service::NotInstalled => (
                    &icons::CIRCLE_ALERT,
                    m.warning,
                    format!("API Bot App stopped on {}", app.host.as_str()),
                ),
                Service::Failed { .. } => (
                    &icons::CIRCLE_X,
                    m.danger,
                    format!("API Bot App failed on {}", app.host.as_str()),
                ),
                Service::Unknown { .. } => (
                    &icons::CIRCLE_DOT,
                    m.fg_muted,
                    format!("API Bot App on {}", app.host.as_str()),
                ),
            },
            Some(Reading::Failed(_)) => (
                &icons::CIRCLE_X,
                m.danger,
                format!("Can't reach API Bot App on {}", app.host.as_str()),
            ),
            _ => (
                &icons::BOT,
                m.fg_muted,
                format!("Checking API Bot App on {}…", app.host.as_str()),
            ),
        };
        let is_paused = matches!(
            s.api_apps.status.get(&app.app),
            Some(Reading::Read { value: st, .. }) if st.pause.for_repo(&repo_slug).is_some()
        );
        let check_app = app_name.clone();
        let pause_app = app_name.clone();
        let hist_app = app_name.clone();
        let repo_for_pause = repo_slug.clone();
        let repo_for_log = repo_slug.clone();

        strip = strip
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(ui::icon(icon, tone))
                    .child(text(label).font(ty::LABEL).color(m.fg)),
            )
            .children((!s.api_bot.server_warnings.is_empty()).then(|| {
                Badge::new(format!("{} warning(s)", s.api_bot.server_warnings.len()))
                    .variant(BadgeVariant::Warning)
                    .build(k)
            }))
            .child(spacer())
            .child(
                Button::new("Check now")
                    .icon(&icons::REFRESH_CW)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| s.api_apps.poll_now(&check_app))
                    .build(k)
                    .key("api-bot/check-now"),
            )
            .child(
                Button::new(if is_paused { "Resume" } else { "Pause" })
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| {
                        let by = viewer_login(s);
                        if is_paused {
                            s.api_apps.resume(&pause_app, Some(&repo_for_pause), &by);
                        } else {
                            s.api_apps.pause(&pause_app, Some(&repo_for_pause), &by);
                        }
                    })
                    .build(k)
                    .key("api-bot/pause-repo"),
            )
            .child(
                Button::new("History")
                    .icon(&icons::HISTORY)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| {
                        s.api_bot_ui.show_history = !s.api_bot_ui.show_history;
                        if s.api_bot_ui.show_history {
                            s.api_apps.read_log(&hist_app, &repo_for_log);
                        }
                    })
                    .build(k)
                    .key("api-bot/history-toggle"),
            )
            .child(
                Button::new("App settings")
                    .icon(&icons::SETTINGS)
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        crate::views::settings::open_server_apps(
                            s,
                            crate::views::settings::server_apps::AppKind::ApiBot,
                        );
                    })
                    .build(k)
                    .key("api-bot/app-settings"),
            );
    } else {
        let status_label = match busy {
            Some(Busy::Scanning) => "Scanning repository for external APIs…",
            Some(Busy::Checking) => "Checking registered APIs…",
            Some(Busy::ExtractingProse(_)) => "Running quote-verified AI changelog review…",
            Some(Busy::MappingImpact(_)) => "Mapping affected call sites with AI…",
            Some(Busy::Sharing) => "Sharing .github/slice-apis.yml…",
            Some(Busy::IssueAction) => "Updating GitHub Issue…",
            None => "Desktop mode · polls while Slice is open",
        };
        strip = strip
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(ui::icon(&icons::BOT, m.fg_muted))
                    .child(text(status_label).font(ty::LABEL).color(m.fg_muted)),
            )
            .child(spacer())
            .child(
                Button::new("Scan repo")
                    .icon(&icons::SEARCH)
                    .control_size(ControlSize::Small)
                    .disabled(busy.is_some())
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        s.api_bot_ui.tab = Tab::Apis;
                        s.api_bot_ui.editor = None;
                        if let Some(Location::Local(root)) = s.local.location() {
                            s.api_bot.start_scan(root.clone());
                        } else if s.is_local() {
                            s.toast(
                                "Auto-scan is currently available for local checkouts; add APIs manually or commit .github/slice-apis.yml.",
                                false,
                                tx,
                            );
                        } else {
                            // Demo workspace sample discovery
                            s.api_bot.discovered = Some(vec![
                                slice_core::api_bot::DiscoveredApi {
                                    id: "resend".into(),
                                    name: "Resend".into(),
                                    preset: Some("resend".into()),
                                    reason: "Found `resend` in package.json".into(),
                                    detected_pin: None,
                                    detected_sdk_version: Some("4.0.0".into()),
                                },
                                slice_core::api_bot::DiscoveredApi {
                                    id: "sentry".into(),
                                    name: "Sentry".into(),
                                    preset: Some("sentry".into()),
                                    reason: "Found `@sentry/node` in package.json".into(),
                                    detected_pin: None,
                                    detected_sdk_version: Some("8.12.0".into()),
                                },
                            ]);
                            s.toast("Scanned workspace for external APIs.", false, tx);
                        }
                    })
                    .build(k)
                    .key("api-bot/scan-repo"),
            )
            .child(
                Button::new("Check now")
                    .icon(&icons::REFRESH_CW)
                    .control_size(ControlSize::Small)
                    .disabled(busy.is_some())
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        if s.is_local() {
                            let root = match s.local.location() {
                                Some(Location::Local(p)) => Some(p.clone()),
                                _ => None,
                            };
                            s.api_bot.start_desktop_check(root);
                        } else {
                            s.toast("Demo workspace APIs are up to date.", false, tx);
                        }
                    })
                    .build(k)
                    .key("api-bot/check-now"),
            )
            .child(
                Button::new("Set up server App")
                    .icon(&icons::CLOUD_UPLOAD)
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        crate::views::settings::open_server_apps(
                            s,
                            crate::views::settings::server_apps::AppKind::ApiBot,
                        );
                    })
                    .build(k)
                    .key("api-bot/setup-server"),
            );
    }

    strip
}

fn detail_body(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut content = col()
        .key("api-bot/detail-content")
        .w_full()
        .max_w(860.0)
        .px(24.0)
        .py(20.0)
        .gap(16.0);

    // Error / notice banners
    if let Some(err) = &s.api_bot.last_error {
        content = content.child(banner(
            "api-bot/error",
            &icons::CIRCLE_X,
            m.danger,
            err,
            k,
            true,
        ));
    }
    if let Some(notice) = &s.api_bot.last_notice {
        content = content.child(banner(
            "api-bot/notice",
            &icons::CIRCLE_CHECK,
            m.success,
            notice,
            k,
            false,
        ));
    }

    // Held >50% suspicious drop confirmation cards
    for (drop_key, drop) in &s.api_bot.held_drops {
        let id = drop_key.clone();
        let display_id = drop.api_id.clone();
        let owner = crate::api_bot::github_owner(s).unwrap_or_default();
        content = content.child(
            col()
                .key(format!("api-bot/held-drop/{drop_key}"))
                .w_full()
                .px(14.0)
                .py(14.0)
                .gap(8.0)
                .radius(size::RADIUS_MD)
                .fill(m.surface)
                .border(1.0, m.warning)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(ui::icon(&icons::SHIELD_ALERT, m.warning))
                        .child(
                            text(format!("Held suspicious spec drop for `{display_id}`"))
                                .font(ty::ROW_TITLE)
                                .color(m.fg),
                        ),
                )
                .child(text(&drop.reason).font(ty::BODY).color(m.fg_muted).wrap())
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::new("Confirm intentional drop")
                                .control_size(ControlSize::Small)
                                .disabled(s.api_bot.busy.is_some())
                                .on_press(move |s: &mut State, tx: &mut Tx| {
                                    if let Some(app) = s.api_apps.for_owner(&owner).map(|a| a.app.clone()) {
                                        // Pass the 16-hex source-specific drop_key_id so confirming Partner A never
                                        // disarms Partner B's circuit breaker.
                                        s.api_apps.confirm_drop(&app, &id);
                                    } else {
                                        let root = match s.local.location() {
                                            Some(Location::Local(p)) => Some(p.clone()),
                                            _ => None,
                                        };
                                        s.api_bot.confirm_desktop_drop(&id, root);
                                        s.toast(format!("Confirming drop for {display_id}…"), false, tx);
                                    }
                                })
                                .build(k),
                        ),
                ),
        );
    }

    // Server warnings (partial App installs, missing secrets, broken manifests)
    for (i, w) in s.api_bot.server_warnings.iter().enumerate() {
        content = content.child(
            row()
                .key(format!("api-bot/warning/{i}"))
                .w_full()
                .px(12.0)
                .py(12.0)
                .gap(8.0)
                .center_y()
                .radius(size::RADIUS_SM)
                .fill(m.surface)
                .border(1.0, m.warning)
                .child(ui::icon(&icons::CIRCLE_ALERT, m.warning))
                .child(
                    text(&w.message)
                        .font(ty::LABEL)
                        .color(m.fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    // Optional server history log card
    if s.api_bot_ui.show_history {
        content = content.child(history_panel(s, k));
    }

    // Main tab detail
    let main_view = match s.api_bot_ui.tab {
        Tab::Alerts => alerts::detail(s, k),
        Tab::Apis => {
            if s.api_bot_ui.editor.is_some() {
                editor::view(s, k)
            } else {
                apis::detail(s, k)
            }
        }
        Tab::Org => org::detail(s, k),
    };
    content = content.child(main_view);

    col()
        .key("api-bot/detail-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(content)
}

fn history_panel(s: &State, k: &Kit) -> El {
    let m = colors();
    let owner = crate::api_bot::github_owner(s).unwrap_or_default();
    let repo_slug = crate::api_bot::github_repo(s).unwrap_or_default();
    let mut card = col()
        .key("api-bot/history-panel")
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(8.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(
            row()
                .w_full()
                .center_y()
                .child(ui::eyebrow("Server poll history"))
                .child(spacer())
                .child(
                    Button::new("Close")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.api_bot_ui.show_history = false)
                        .build(k),
                ),
        );

    if let Some(app) = s.api_apps.for_owner(&owner) {
        match s.api_apps.logs.get(&(app.app.clone(), repo_slug)) {
            Some(Reading::Read { value: entries, .. }) if !entries.is_empty() => {
                for entry in entries.iter().rev().take(25) {
                    card = card.child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .child(text(&entry.kind).font(ty::MONO).color(m.primary))
                            .child(
                                text(&entry.message)
                                    .font(ty::META)
                                    .color(m.fg_muted)
                                    .wrap()
                                    .grow(1.0)
                                    .min_w(0.0),
                            ),
                    );
                }
            }
            Some(Reading::Loading) => {
                card = card.child(text("Loading history…").font(ty::META).color(m.fg_muted));
            }
            Some(Reading::Failed(e)) => {
                card = card.child(text(e).font(ty::META).color(m.danger).wrap());
            }
            _ => {
                card = card.child(
                    text("No server events recorded for this repository yet.")
                        .font(ty::META)
                        .color(m.fg_muted),
                );
            }
        }
    }
    card
}

fn banner(
    key: &str,
    icon: &'static rune::Icon,
    tone: rune::Color,
    msg: &str,
    k: &Kit,
    is_error: bool,
) -> El {
    let m = colors();
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .fill(m.surface)
        .border(1.0, tone)
        .child(ui::icon(icon, tone))
        .child(
            text(msg)
                .font(ty::LABEL)
                .color(m.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    if is_error {
                        s.api_bot.last_error = None;
                    } else {
                        s.api_bot.last_notice = None;
                    }
                })
                .build(k),
        )
}

pub(super) fn verdict_badge(v: ImpactVerdict, k: &Kit) -> El {
    let (label, variant) = match v {
        ImpactVerdict::AffectsBreaking => ("Breaking", BadgeVariant::Danger),
        ImpactVerdict::AffectsDeprecation => ("Deprecation", BadgeVariant::Warning),
        ImpactVerdict::NeedsCheck => ("Needs check", BadgeVariant::Warning),
        ImpactVerdict::Relevant => ("Relevant", BadgeVariant::Subtle),
        ImpactVerdict::NotUsedHere => ("Not used here", BadgeVariant::Neutral),
    };
    Badge::new(label).variant(variant).build(k)
}

pub(super) fn verdict_icon(v: ImpactVerdict) -> (&'static rune::Icon, rune::Color) {
    let m = colors();
    match v {
        ImpactVerdict::AffectsBreaking => (&icons::CIRCLE_X, m.danger),
        ImpactVerdict::AffectsDeprecation | ImpactVerdict::NeedsCheck => {
            (&icons::CIRCLE_ALERT, m.warning)
        }
        ImpactVerdict::Relevant => (&icons::CIRCLE_DOT, m.primary),
        ImpactVerdict::NotUsedHere => (&icons::CIRCLE_CHECK, m.fg_muted),
    }
}

pub(super) fn primary_btn(b: Button, k: &Kit) -> El {
    b.variant(ButtonVariant::Contrast)
        .build(&crate::theme::primary_kit(k))
}

pub(super) fn build_ai_runner(s: &State) -> Option<AiRunner> {
    let location = s.local.location()?;
    let target = s.local.target.as_ref()?;
    let harness = match s.accounts.preferred {
        Some(Provider::Codex) => slice_core::harness::Harness::Codex,
        _ => slice_core::harness::Harness::Claude,
    };
    let choice = s.settings.guide.choice(harness);
    // Note: for local repositories, `ai_jobs::map_impact` always replaces `cwd` with a clean `0700`
    // `DefaultBranchSnapshot` checkout so impact analysis never runs against an unmerged feature branch.
    Some(AiRunner {
        backend: location.backend(),
        tools: Tools::system(),
        harness,
        model: choice.model.clone(),
        effort: choice.effort.clone(),
        cwd: target.root.clone(),
    })
}

pub(super) fn viewer_login(s: &State) -> String {
    s.accounts
        .connected(Provider::GitHub)
        .map(str::to_string)
        .unwrap_or_else(|| s.account.login.clone())
}

// ---------------------------------------------------------------------------
// Headless scenes

pub fn scene(s: &mut State) {
    s.route = Route::ApiBot;
    s.api_bot = crate::api_bot::ApiBot::demo();
    s.api_bot_ui = ApiBotUi::default();
}

pub fn scene_apis(s: &mut State) {
    scene(s);
    s.api_bot_ui.tab = Tab::Apis;
}

pub fn scene_org(s: &mut State) {
    scene(s);
    s.api_bot_ui.tab = Tab::Org;
}

pub fn scene_prose(s: &mut State) {
    scene(s);
    s.api_bot_ui.selected_alert = Some(AlertSelection::PendingFeed("demo-feed-hash-1".into()));
}

pub fn scene_empty(s: &mut State) {
    s.route = Route::ApiBot;
    s.api_bot = crate::api_bot::ApiBot::open(None, "acme/empty-service".into());
    s.api_bot_ui = ApiBotUi::default();
}

pub fn scene_editor(s: &mut State) {
    scene_apis(s);
    s.api_bot_ui.editor = Some(editor::ApiEditor::new_blank());
}
