//! Settings → API Bot App: manage least-privilege 24/7 `slice-api` server Apps (`contents: read`,
//! `issues: write`, `metadata: read`), pre-filling the server host from `State.merge_apps`, and pipe
//! `auth_env` secrets securely over SSH stdin into `secrets.env` (mode `0600`).

use rune::{El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Field, Kit, TextInput};
use slice_core::api_bot::valid_auth_env;
use slice_core::merge_app::{AppName, Login, Service, install_url};

use super::{group, page_title};
use crate::accounts::Provider;
use crate::icons;
use crate::local::Location;
use crate::merge_app::{Reading, SetUp, Step, outdated, version_line};
use crate::remote::Host;
use crate::state::{Route, SettingsTab, State};
use crate::theme::{colors, ty};
use crate::ui;

/// View-local fields for Settings → API Bot App.
#[derive(Default)]
pub struct ApiAppUi {
    pub owner: TextEdit,
    pub host: TextEdit,
    pub secret_name: TextEdit,
    pub secret_host: TextEdit,
    pub secret_value: TextEdit,
    pub confirm_remove: Option<AppName>,
}

fn suggested_owner(s: &State) -> Option<String> {
    s.github
        .live
        .as_ref()
        .and_then(|live| live.repo.name.split_once('/').map(|(o, _)| o.to_owned()))
        .or_else(|| s.accounts.connected(Provider::GitHub).map(str::to_owned))
        .or_else(|| Some(s.repo().owner.clone()))
}

fn suggested_host(s: &State) -> Option<Host> {
    // Pre-fill from an already-configured Merge App server first so teams reuse their server effortlessly.
    if let Some(m) = s.merge_apps.list.iter().find(|a| a.replaced_by.is_none()) {
        return Some(m.host.clone());
    }
    if let Some(Location::Remote { host, .. }) = s.local.location() {
        return Some(host.clone());
    }
    None
}

pub fn prefill(s: &mut State) {
    let owner = suggested_owner(s);
    let host = suggested_host(s);
    let ui = &mut s.settings_ui.api_app;
    if ui.owner.text.trim().is_empty()
        && let Some(o) = owner
    {
        ui.owner = TextEdit::new(&o);
    }
    if ui.host.text.trim().is_empty()
        && let Some(h) = host
    {
        ui.host = TextEdit::new(h.as_str());
    }
}

pub fn view(s: &State, k: &Kit) -> El {
    let m = colors();
    let apps = &s.api_apps;
    let ui_state = &s.settings_ui.api_app;

    // 1. Installed API Bot Apps
    let mut app_rows: Vec<El> = if apps.list.is_empty() {
        vec![
            row()
                .key("settings/api-app/empty")
                .w_full()
                .px(16.0)
                .py(14.0)
                .child(
                    text("No API Bot App yet. Set one up below for 24/7 org-wide polling and automatic GitHub Issues.")
                        .font(ty::LABEL)
                        .color(m.fg_muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        ]
    } else {
        apps.list.iter().map(|a| app_row(s, a, k)).collect()
    };

    if let Some(gone) = &apps.removed {
        app_rows.push(
            row()
                .key("settings/api-app/removed")
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(12.0)
                .center_y()
                .child(
                    text(format!(
                        "Stopped {} on {}. Delete the App on GitHub too.",
                        gone.app.as_str(),
                        gone.host.as_str()
                    ))
                    .font(ty::META)
                    .color(m.fg_muted)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    Button::new("Dismiss")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.api_apps.dismiss_removed())
                        .build(k),
                ),
        );
    }
    if let Some(err) = &apps.store_error {
        app_rows.push(
            row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .child(
                    text(err)
                        .font(ty::META)
                        .color(m.danger)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    if let Some(err) = &apps.send_error {
        app_rows.push(
            row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .child(
                    text(err)
                        .font(ty::META)
                        .color(m.danger)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    // 2. Server secrets (`auth_env`) for private partner OpenAPI specs
    let active_app = apps.list.iter().find(|a| a.replaced_by.is_none());
    let secrets_section = active_app.map(|a| {
        let app_name = a.app.clone();
        let host_label = a.host.as_str().to_string();
        let saved_names: Vec<String> = match apps.secrets.get(&a.app) {
            Some(Reading::Read { value, .. }) => value.clone(),
            _ => Vec::new(),
        };
        let name_ok = valid_auth_env(ui_state.secret_name.text.trim());
        let val_ok = !ui_state.secret_value.text.trim().is_empty();
        let can_save = name_ok && val_ok && !apps.sending;

        let mut rows = vec![
            col()
                .key("settings/api-app/secrets-form")
                .w_full()
                .px(16.0)
                .py(14.0)
                .gap(10.0)
                .child(
                    text(format!(
                        "Store private OpenAPI / partner auth tokens on {host_label} (mode 0600, piped via stdin). Only the variable name is committed to `.github/slice-apis.yml`."
                    ))
                    .font(ty::META)
                    .color(m.fg_muted)
                    .wrap(),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .flex_wrap()
                        .child(
                            Field::new()
                                .label("Variable name")
                                .control(
                                    TextInput::new(&ui_state.secret_name)
                                        .placeholder("ACME_DOCS_TOKEN")
                                        .width(None)
                                        .on_edit(|s: &mut State| &mut s.settings_ui.api_app.secret_name)
                                        .build(k),
                                )
                                .build(k)
                                .grow(1.0)
                                .min_w(160.0),
                        )
                        .child(
                            Field::new()
                                .label("Allowed host (recommended)")
                                .control(
                                    TextInput::new(&ui_state.secret_host)
                                        .placeholder("docs.partner.example")
                                        .width(None)
                                        .on_edit(|s: &mut State| &mut s.settings_ui.api_app.secret_host)
                                        .build(k),
                                )
                                .build(k)
                                .grow(1.0)
                                .min_w(160.0),
                        )
                        .child(
                            Field::new()
                                .label("Secret value")
                                .control(
                                    TextInput::new(&ui_state.secret_value)
                                        .placeholder("Bearer token")
                                        .secure()
                                        .width(None)
                                        .on_edit(|s: &mut State| &mut s.settings_ui.api_app.secret_value)
                                        .build(k),
                                )
                                .build(k)
                                .grow(1.0)
                                .min_w(160.0),
                        ),
                )
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            Button::new(format!("Save secret on {host_label}"))
                                .control_size(ControlSize::Small)
                                .disabled(!can_save)
                                .on_press(move |s: &mut State| {
                                    let name = s.settings_ui.api_app.secret_name.text.trim().to_string();
                                    let allowed = s.settings_ui.api_app.secret_host.text.trim().to_string();
                                    let allowed = (!allowed.is_empty()).then_some(allowed);
                                    let val = s.settings_ui.api_app.secret_value.text.trim().to_string();
                                    s.settings_ui.api_app.secret_value.clear();
                                    s.api_apps.secret_set(&app_name, &name, allowed, val);
                                })
                                .build(k),
                        )
                        .children(apps.secret_notice.as_ref().map(|n| {
                            text(n).font(ty::META).color(m.success).wrap()
                        })),
                ),
        ];

        if !saved_names.is_empty() {
            let mut badges = row().gap(6.0).flex_wrap().center_y();
            for name in saved_names {
                badges = badges.child(Badge::new(name).variant(BadgeVariant::Neutral).build(k));
            }
            rows.push(
                col()
                    .w_full()
                    .px(16.0)
                    .py(12.0)
                    .gap(6.0)
                    .child(ui::eyebrow("Saved secrets on server"))
                    .child(badges),
            );
        }
        group("settings/api-app/secrets", "Server secrets (auth_env)", rows)
    });

    // 3. Set up API Bot App form
    let owner_ok = Login::parse(ui_state.owner.text.trim()).ok();
    let host_ok = Host::parse(ui_state.host.text.trim()).ok();
    let can_create = owner_ok.is_some() && host_ok.is_some() && !apps.busy();

    let mut setup_rows = vec![
        col()
            .key("settings/api-app/setup-form")
            .w_full()
            .px(16.0)
            .py(14.0)
            .gap(12.0)
            .child(
                text("Creates a separate, least-privilege GitHub App (`contents: read`, `issues: write`, `metadata: read`) so untrusted external spec polling stays isolated from Merge App's write/merge permissions.")
                    .font(ty::META)
                    .color(m.fg_muted)
                    .wrap(),
            )
            .child(
                Field::new()
                    .label("GitHub account or organization")
                    .control(
                        TextInput::new(&ui_state.owner)
                            .placeholder("acme")
                            .width(None)
                            .on_edit(|s: &mut State| &mut s.settings_ui.api_app.owner)
                            .build(k)
                            .key("settings/api-app/owner"),
                    )
                    .build(k),
            )
            .child(
                Field::new()
                    .label("SSH server host (reuses your Merge App host when available)")
                    .control(
                        TextInput::new(&ui_state.host)
                            .placeholder("devbox")
                            .width(None)
                            .on_edit(|s: &mut State| &mut s.settings_ui.api_app.host)
                            .build(k)
                            .key("settings/api-app/host"),
                    )
                    .build(k),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Create API Bot App on GitHub")
                            .variant(ButtonVariant::Contrast)
                            .disabled(!can_create)
                            .on_press(|s: &mut State| {
                                let o = s.settings_ui.api_app.owner.text.trim().to_string();
                                let h = s.settings_ui.api_app.host.text.trim().to_string();
                                if let (Ok(login), Ok(host)) = (Login::parse(&o), Host::parse(&h)) {
                                    s.api_apps.start_setup(login.as_str().to_string(), host);
                                }
                            })
                            .build(&crate::theme::primary_kit(k))
                            .key("settings/api-app/create"),
                    ),
            ),
    ];

    if let Some(setup) = &apps.setup {
        let step_el = match &setup.step {
            Step::Preparing => text(format!(
                "Checking {} and uploading slice-api…",
                setup.host.as_str()
            ))
            .font(ty::LABEL)
            .color(m.fg_muted),
            Step::Creating { url } => {
                let u = url.clone();
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Finish creating the App in your browser…")
                            .font(ty::LABEL)
                            .color(m.fg),
                    )
                    .child(
                        Button::new("Open browser page")
                            .control_size(ControlSize::Small)
                            .on_press(move |_: &mut State, tx: &mut Tx| {
                                let _ = tx.open_url(&u);
                            })
                            .build(k),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.api_apps.cancel_setup())
                            .build(k),
                    )
            }
            Step::Deploying => text(format!("Installing on {}…", setup.host.as_str()))
                .font(ty::LABEL)
                .color(m.fg_muted),
            Step::Done { set_up, .. } => {
                let url = install_url(&set_up.app);
                row()
                    .gap(8.0)
                    .flex_wrap()
                    .center_y()
                    .child(
                        text(format!("{} is running on {}.", set_up.app.as_str(), set_up.host.as_str()))
                            .font(ty::LABEL)
                            .color(m.success),
                    )
                    .child(
                        Button::new("Install on repositories")
                            .icon(&icons::EXTERNAL_LINK)
                            .control_size(ControlSize::Small)
                            .on_press(move |_: &mut State, tx: &mut Tx| {
                                let _ = tx.open_url(&url);
                            })
                            .build(k),
                    )
            }
            Step::Unfinished {
                set_up,
                error,
                key_saved,
            } => {
                let finish_app = set_up.app.clone();
                let remove_app = set_up.app.clone();
                let mut actions = row().gap(8.0).flex_wrap().center_y();
                if *key_saved {
                    actions = actions.child(
                        Button::new("Finish install")
                            .control_size(ControlSize::Small)
                            .disabled(apps.busy())
                            .on_press(move |s: &mut State| s.api_apps.upgrade(&finish_app))
                            .build(&crate::theme::primary_kit(k)),
                    );
                }
                actions = actions
                    .child(
                        Button::new("Remove")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .disabled(apps.busy())
                            .on_press(move |s: &mut State| {
                                if let Some(by) = crate::merge_app::viewer(s) {
                                    s.api_apps.remove(&remove_app, &by);
                                }
                            })
                            .build(k),
                    )
                    .child(
                        Button::new("Dismiss")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.api_apps.cancel_setup())
                            .build(k),
                    );
                col()
                    .gap(8.0)
                    .w_full()
                    .child(text(error).font(ty::META).color(m.danger).wrap())
                    .child(actions)
            }
            Step::Failed(err) | Step::Unchecked { error: err, .. } => row()
                .gap(8.0)
                .center_y()
                .child(text(err).font(ty::META).color(m.danger).wrap().grow(1.0).min_w(0.0))
                .child(
                    Button::new("Dismiss")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.api_apps.cancel_setup())
                        .build(k),
                ),
        };
        setup_rows.push(row().w_full().px(16.0).py(12.0).child(step_el));
    }

    col()
        .key("settings/api-app")
        .w_full()
        .gap(20.0)
        .child(page_title(
            "API Bot App",
            "Self-hosted 24/7 API poller with org-wide registry support and automatic GitHub Issues.",
        ))
        .child(group("settings/api-app/installed", "Installed Apps", app_rows))
        .children(secrets_section)
        .child(group("settings/api-app/setup", "Set up API Bot App", setup_rows))
}

fn app_row(s: &State, a: &SetUp, k: &Kit) -> El {
    let m = colors();
    let app = a.app.clone();
    let app_refresh = app.clone();
    let app_pause = app.clone();
    let app_upgrade = app.clone();
    let app_remove = app.clone();
    let app_confirm = app.clone();
    let url = install_url(&a.app);

    let (status_badge, detail_line, is_paused, show_upgrade) = match s.api_apps.status.get(&a.app) {
        Some(Reading::Read { value: st, .. }) => {
            let badge = match st.service {
                Service::Running => Badge::new("Running").variant(BadgeVariant::Success).build(k),
                Service::Stopped | Service::NotInstalled => {
                    Badge::new("Stopped").variant(BadgeVariant::Warning).build(k)
                }
                Service::Failed { .. } => {
                    Badge::new("Failed").variant(BadgeVariant::Danger).build(k)
                }
                Service::Unknown { .. } => {
                    Badge::new("Unknown").variant(BadgeVariant::Neutral).build(k)
                }
            };
            let line = format!(
                "{} · {}",
                st.sentence_for("API Bot App", a.host.as_str()),
                version_line(st)
            );
            (badge, line, st.pause.all.is_some(), outdated(st))
        }
        Some(Reading::Loading) => (
            Badge::new("Checking…").variant(BadgeVariant::Neutral).build(k),
            format!("Checking {}…", a.host.as_str()),
            false,
            false,
        ),
        Some(Reading::Failed(e)) => (
            Badge::new("Unreachable").variant(BadgeVariant::Danger).build(k),
            e.clone(),
            false,
            false,
        ),
        None => (
            Badge::new("Not checked").variant(BadgeVariant::Neutral).build(k),
            format!("On {}", a.host.as_str()),
            false,
            false,
        ),
    };

    let confirming = s.settings_ui.api_app.confirm_remove.as_ref() == Some(&a.app);

    col()
        .key(format!("settings/api-app/row/{}", a.app.as_str()))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .center_y()
                .child(text(a.app.as_str()).font(ty::ROW_TITLE).color(m.fg))
                .child(Badge::new(&a.owner).variant(BadgeVariant::Neutral).build(k))
                .child(status_badge)
                .child(spacer())
                .child(text(a.host.as_str()).font(ty::MONO).color(m.fg_muted)),
        )
        .child(text(detail_line).font(ty::META).color(m.fg_muted).wrap())
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .center_y()
                .child(
                    Button::new("Refresh")
                        .icon(&icons::REFRESH_CW)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.api_apps.refresh(&app_refresh))
                        .build(k),
                )
                .child(
                    Button::new(if is_paused { "Resume all" } else { "Pause all" })
                        .control_size(ControlSize::Small)
                        .disabled(s.api_apps.sending)
                        .on_press(move |s: &mut State| {
                            let by = s
                                .accounts
                                .connected(Provider::GitHub)
                                .unwrap_or(&s.account.login)
                                .to_string();
                            if is_paused {
                                s.api_apps.resume(&app_pause, None, &by);
                            } else {
                                s.api_apps.pause(&app_pause, None, &by);
                            }
                        })
                        .build(k),
                )
                .children(show_upgrade.then(|| {
                    Button::new("Upgrade")
                        .control_size(ControlSize::Small)
                        .disabled(s.api_apps.busy())
                        .on_press(move |s: &mut State| s.api_apps.upgrade(&app_upgrade))
                        .build(k)
                }))
                .child(
                    Button::new("Install on repos")
                        .icon(&icons::EXTERNAL_LINK)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |_: &mut State, tx: &mut Tx| {
                            let _ = tx.open_url(&url);
                        })
                        .build(k),
                )
                .child(if confirming {
                    Button::new("Confirm remove")
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| {
                            s.settings_ui.api_app.confirm_remove = None;
                            let by = Login::parse(
                                s.accounts
                                    .connected(Provider::GitHub)
                                    .unwrap_or(&s.account.login),
                            )
                            .unwrap_or_else(|_| Login::parse("slice").unwrap());
                            s.api_apps.remove(&app_remove, &by);
                        })
                        .build(k)
                } else {
                    Button::new("Stop & remove")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| {
                            s.settings_ui.api_app.confirm_remove = Some(app_confirm.clone());
                        })
                        .build(k)
                }),
        )
}

pub fn scene(s: &mut State) {
    s.route = Route::Settings(SettingsTab::ApiApp);
    prefill(s);
}
