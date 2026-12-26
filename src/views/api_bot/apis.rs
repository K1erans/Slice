//! APIs tab for API Bot: registered APIs list with Org / Repo / Local origin badges, per-API pause,
//! Scan repository onboarding wizard, manual snapshot drop, and "Share with repository" (`.github/slice-apis.yml`)
//! PR/commit flow with *"Sharing in pull request #N"* pending state.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Kit, TextArea, TextInput,
};
use slice_core::api_bot::{ApiEntry, ApiSource, Origin, ResolvedApi, to_yaml};

use super::{editor::ApiEditor, primary_btn, viewer_login};
use crate::icons;
use crate::local::Location;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui::{self, EmptyKind};

pub fn list(s: &State, k: &Kit) -> El {
    let m = colors();
    let q = s.api_bot_ui.search.text.trim().to_ascii_lowercase();
    let apis: Vec<&ResolvedApi> = s
        .api_bot
        .resolved
        .apis
        .iter()
        .filter(|a| {
            q.is_empty()
                || a.id.to_ascii_lowercase().contains(&q)
                || a.name.to_ascii_lowercase().contains(&q)
        })
        .collect();

    if apis.is_empty() {
        return ui::empty_state(
            "api-bot/apis-empty",
            EmptyKind::List,
            &icons::BOT,
            "No APIs registered",
            "Click Scan repo or Add to register external APIs.",
            None,
        );
    }

    let selected_id = active_api_id(s);
    let owner = crate::api_bot::github_owner(s).unwrap_or_default();
    let paused_set = (!owner.is_empty())
        .then(|| s.api_apps.for_owner(&owner))
        .flatten()
        .and_then(|app| s.api_apps.paused_apis.get(&app.app));

    let mut body = ui::list_body("api-bot/apis-list", "Registered APIs");

    if let Some(pr) = &s.api_bot.pending_share_pr {
        let url = pr.url.clone();
        body = body.child(
            row()
                .key("api-bot/pending-share-badge")
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(6.0)
                .center_y()
                .fill(m.surface)
                .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
                .on_press(move |_: &mut State, tx: &mut Tx| {
                    let _ = tx.open_url(&url);
                })
                .child(ui::icon(&icons::GIT_PULL_REQUEST, m.primary))
                .child(
                    text(format!("Sharing in pull request #{}", pr.number))
                        .font(ty::META)
                        .color(m.primary),
                ),
        );
    }

    for api in apis {
        let is_sel = selected_id.as_deref() == Some(&api.id);
        let is_paused = paused_set.is_some_and(|set| set.contains(&api.id));
        let id = api.id.clone();

        let (origin_word, origin_var) = match api.origin {
            Origin::Org => ("Org", BadgeVariant::Subtle),
            Origin::OrgOverriddenByRepo => ("Org + Repo", BadgeVariant::Subtle),
            Origin::Repo => ("Repo", BadgeVariant::Neutral),
            Origin::Local => ("Local", BadgeVariant::Warning),
        };

        body = body.child(
            ui::list_row(format!("api-bot/api/{}", api.id), &api.name, is_sel, k)
                .on_press(move |s: &mut State| {
                    s.api_bot_ui.selected_api = Some(id.clone());
                    s.api_bot_ui.editor = None;
                    s.api_bot_ui.show_share = false;
                })
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text(&api.name)
                                        .font(if is_sel { ty::LABEL_MEDIUM } else { ty::LABEL })
                                        .color(m.fg)
                                        .grow(1.0)
                                        .min_w(0.0),
                                )
                                .child(Badge::new(origin_word).variant(origin_var).build(k)),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text(format!("{} source(s)", api.sources.len()))
                                        .font(ty::META)
                                        .color(m.fg_muted),
                                )
                                .children(api.pin.as_ref().map(|p| {
                                    text(format!("· pin {p}")).font(ty::MONO).color(m.fg_muted)
                                }))
                                .children(is_paused.then(|| {
                                    text("· Paused").font(ty::META).color(m.warning)
                                })),
                        ),
                ),
        );
    }

    body
}

fn active_api_id(s: &State) -> Option<String> {
    if let Some(id) = &s.api_bot_ui.selected_api
        && s.api_bot.resolved.apis.iter().any(|a| &a.id == id)
    {
        return Some(id.clone());
    }
    s.api_bot.resolved.apis.first().map(|a| a.id.clone())
}

pub fn detail(s: &State, k: &Kit) -> El {
    let mut stack = col().key("api-bot/apis-detail").w_full().gap(16.0);

    // 1. Scan repository results card (if active)
    if let Some(found) = &s.api_bot.discovered {
        stack = stack.child(scan_results_card(s, found, k));
    }

    // 2. Share local apis.yml bar / drawer (when local file exists)
    if s.api_bot.has_local_file && !s.api_bot.local_registry.apis.is_empty() {
        stack = stack.child(share_card(s, k));
    }

    // 3. Selected API detail
    if let Some(id) = active_api_id(s)
        && let Some(api) = s.api_bot.resolved.apis.iter().find(|a| a.id == id)
    {
        stack = stack.child(api_detail_card(s, api, k));
    } else if s.api_bot.discovered.is_none() {
        stack = stack.child(ui::empty_state(
            "api-bot/apis-detail-empty",
            EmptyKind::Detail,
            &icons::BOT,
            "Register your external APIs",
            "Scan this repository to auto-discover SDKs and base URLs, or add an OpenAPI/RSS source directly.",
            Some(primary_btn(
                Button::new("Add API")
                    .icon(&icons::PLUS)
                    .on_press(|s: &mut State| {
                        s.api_bot_ui.editor = Some(ApiEditor::new_blank());
                    }),
                k,
            )),
        ));
    }

    stack
}

fn scan_results_card(
    s: &State,
    found: &[slice_core::api_bot::DiscoveredApi],
    k: &Kit,
) -> El {
    let m = colors();
    let mut card = col()
        .key("api-bot/scan-results")
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.primary)
        .child(
            row()
                .w_full()
                .center_y()
                .child(ui::icon(&icons::SPARKLES, m.primary))
                .child(
                    text(format!("Discovered {} external API(s)", found.len()))
                        .font(ty::ROW_TITLE)
                        .color(m.fg),
                )
                .child(spacer())
                .child(
                    Button::new("Close")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.api_bot.discovered = None)
                        .build(k),
                ),
        );

    if found.is_empty() {
        card = card.child(
            text("No known API SDKs or env hints were found in this repository. Use Add to register a custom OpenAPI spec.")
                .font(ty::BODY)
                .color(m.fg_muted)
                .wrap(),
        );
        return card;
    }

    for item in found {
        let already = s.api_bot.resolved.apis.iter().any(|a| a.id == item.id);
        let checked = already || s.api_bot_ui.scan_selected.contains(&item.id);
        let id = item.id.clone();
        card = card.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Checkbox::new(checked)
                        .disabled(already)
                        .label(format!("{} — {}", item.name, item.reason))
                        .on_toggle(move |s: &mut State| {
                            if !s.api_bot_ui.scan_selected.remove(&id) {
                                s.api_bot_ui.scan_selected.insert(id.clone());
                            }
                        })
                        .build(k),
                )
                .children(already.then(|| {
                    Badge::new("Registered")
                        .variant(BadgeVariant::Success)
                        .build(k)
                })),
        );
    }

    let add_count = found
        .iter()
        .filter(|d| {
            !s.api_bot.resolved.apis.iter().any(|a| a.id == d.id)
                && s.api_bot_ui.scan_selected.contains(&d.id)
        })
        .count();

    card.child(
        row()
            .gap(8.0)
            .child(primary_btn(
                Button::new(format!("Add selected ({add_count})"))
                    .control_size(ControlSize::Small)
                    .disabled(add_count == 0)
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        let items = s.api_bot.discovered.clone().unwrap_or_default();
                        let mut added = 0;
                        for item in items {
                            if s.api_bot_ui.scan_selected.contains(&item.id) {
                                s.api_bot.upsert_local_api(ApiEntry {
                                    id: item.id.clone(),
                                    name: Some(item.name),
                                    preset: item.preset,
                                    pin: item.detected_pin,
                                    scope: vec![],
                                    notify: None,
                                    auto_issue: Some(true),
                                    disabled: false,
                                    repos: vec![],
                                    sources: vec![],
                                    auth_env: None,
                                });
                                added += 1;
                            }
                        }
                        s.api_bot.discovered = None;
                        s.api_bot_ui.scan_selected.clear();
                        s.toast(format!("Added {added} API(s) locally."), false, tx);
                    }),
                k,
            ))
            .child(
                Button::new("Select all")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        if let Some(items) = &s.api_bot.discovered {
                            for item in items {
                                s.api_bot_ui.scan_selected.insert(item.id.clone());
                            }
                        }
                    })
                    .build(k),
            ),
    )
}

fn share_card(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut card = col()
        .key("api-bot/share-card")
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(ui::icon(&icons::GIT_PULL_REQUEST, m.primary))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text("Local APIs only on this device")
                                .font(ty::LABEL_MEDIUM)
                                .color(m.fg),
                        )
                        .child(
                            text("Share `.github/slice-apis.yml` so teammates and the 24/7 server App poll the same list.")
                                .font(ty::META)
                                .color(m.fg_muted)
                                .wrap(),
                        ),
                )
                .child(
                    Button::new(if s.api_bot_ui.show_share {
                        "Hide YAML"
                    } else {
                        "Share with repository"
                    })
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        s.api_bot_ui.show_share = !s.api_bot_ui.show_share;
                    })
                    .build(k)
                    .key("api-bot/share-toggle"),
                ),
        );

    if s.api_bot_ui.show_share {
        let yaml = to_yaml(&s.api_bot.merged_share_registry());
        let pr_btn = Button::new("Open pull request")
            .icon(&icons::GIT_PULL_REQUEST)
            .control_size(ControlSize::Small)
            .disabled(s.api_bot.busy.is_some())
            .on_press(|s: &mut State, tx: &mut Tx| {
                if s.is_local() {
                    s.api_bot.start_share(true);
                } else {
                    s.toast("Opened PR for .github/slice-apis.yml (demo).", false, tx);
                }
            });
        let pr_el = if s.api_bot.discovered.is_none() && s.api_bot_ui.manual_drop_api.is_none() {
            primary_btn(pr_btn, k)
        } else {
            pr_btn.build(k)
        };
        card = card
            .child(
                col()
                    .w_full()
                    .px(10.0)
                    .py(10.0)
                    .radius(size::RADIUS_SM)
                    .fill(m.bg)
                    .border(1.0, m.border)
                    .child(text(yaml).font(ty::MONO).color(m.fg).wrap()),
            )
            .child(
                row()
                    .gap(8.0)
                    .flex_wrap()
                    .child(pr_el)
                    .child(
                        Button::new("Commit to default branch")
                            .control_size(ControlSize::Small)
                            .disabled(s.api_bot.busy.is_some())
                            .on_press(|s: &mut State, tx: &mut Tx| {
                                if s.is_local() {
                                    s.api_bot.start_share(false);
                                } else {
                                    s.toast("Committed .github/slice-apis.yml (demo).", false, tx);
                                }
                            })
                            .build(k),
                    ),
            );
    }

    card
}

fn api_detail_card(s: &State, api: &ResolvedApi, k: &Kit) -> El {
    let m = colors();
    let owner = crate::api_bot::github_owner(s).unwrap_or_default();
    let server_app = (!owner.is_empty())
        .then(|| s.api_apps.for_owner(&owner))
        .flatten()
        .map(|a| a.app.clone());
    let is_paused = server_app
        .as_ref()
        .and_then(|app| s.api_apps.paused_apis.get(app))
        .is_some_and(|set| set.contains(&api.id));

    let origin_text = match api.origin {
        Origin::Org => "Inherited from org registry (<org>/.github)",
        Origin::OrgOverriddenByRepo => "Inherited from org registry with repo overrides",
        Origin::Repo => "Committed in .github/slice-apis.yml",
        Origin::Local => "Device-local (apis.yml)",
    };

    let api_id_pause = api.id.clone();
    let api_id_edit = api.id.clone();
    let api_id_del = api.id.clone();
    let api_id_drop = api.id.clone();

    let mut header_actions = row().gap(8.0).flex_wrap().center_y();
    if let Some(app) = server_app {
        header_actions = header_actions.child(
            Button::new(if is_paused { "Resume API" } else { "Pause API" })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    let by = viewer_login(s);
                    if is_paused {
                        s.api_apps.resume_api(&app, &api_id_pause, &by);
                    } else {
                        s.api_apps.pause_api(&app, &api_id_pause, &by);
                    }
                })
                .build(k),
        );
    }
    header_actions = header_actions
        .child(
            Button::new("Drop snapshot")
                .icon(&icons::FILE_PLUS)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    if s.api_bot_ui.manual_drop_api.as_deref() == Some(&api_id_drop) {
                        s.api_bot_ui.manual_drop_api = None;
                    } else {
                        s.api_bot_ui.manual_drop_api = Some(api_id_drop.clone());
                        s.api_bot_ui.manual_title.clear();
                        s.api_bot_ui.manual_body.clear();
                    }
                })
                .build(k),
        )
        .child(
            Button::new("Edit")
                .icon(&icons::PENCIL)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    if let Some(found) = s.api_bot.resolved.apis.iter().find(|a| a.id == api_id_edit) {
                        s.api_bot_ui.editor = Some(ApiEditor::from_resolved(found));
                    }
                })
                .build(k),
        );
    if api.origin == Origin::Local {
        header_actions = header_actions.child(
            Button::new("Remove")
                .icon(&icons::TRASH_2)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    s.api_bot.remove_local_api(&api_id_del);
                })
                .build(k),
        );
    }

    let mut card = col()
        .key(format!("api-bot/api-card/{}", api.id))
        .w_full()
        .px(16.0)
        .py(16.0)
        .gap(14.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .center_y()
                .child(
                    col()
                        .gap(2.0)
                        .child(text(&api.name).font(ty::TITLE).color(m.fg))
                        .child(text(origin_text).font(ty::META).color(m.fg_muted)),
                )
                .child(spacer())
                .child(header_actions),
        );

    // Metadata rows
    let mut meta = col().gap(6.0);
    meta = meta.child(kv_row("API ID", &api.id, true));
    if let Some(pin) = &api.pin {
        meta = meta.child(kv_row("Pinned version", pin, true));
    }
    if !api.scope.is_empty() {
        meta = meta.child(kv_row("Code scope", &api.scope.join(", "), true));
    }
    meta = meta.child(kv_row(
        "Auto-file GitHub Issues",
        if api.auto_issue { "Enabled" } else { "Disabled" },
        false,
    ));
    if let Some(env) = &api.auth_env {
        meta = meta.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text("Auth secret").font(ty::LABEL).color(m.fg_muted))
                .child(text(env).font(ty::MONO).color(m.fg))
                .child(spacer())
                .child(
                    Button::new("Set secret on server")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| {
                            crate::views::settings::open_server_apps(
                                s,
                                crate::views::settings::server_apps::AppKind::ApiBot,
                            );
                        })
                        .build(k),
                ),
        );
    }
    card = card.child(meta);

    // Sources list
    let mut src_col = col().gap(6.0).child(ui::eyebrow("Change sources"));
    for src in &api.sources {
        let (kind, val) = match src {
            ApiSource::Openapi(u) => ("OpenAPI", u.clone()),
            ApiSource::ChangelogRss(u) => ("Changelog RSS", u.clone()),
            ApiSource::SdkReleases(r) => ("GitHub Releases", r.clone()),
            ApiSource::GitSpec(gs) => (
                "Git spec",
                format!(
                    "{}:{}",
                    gs.repo.as_deref().unwrap_or("(this repo)"),
                    gs.path
                ),
            ),
        };
        src_col = src_col.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(Badge::new(kind).variant(BadgeVariant::Neutral).build(k))
                .child(
                    text(val)
                        .font(ty::MONO)
                        .color(m.fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    card = card.child(src_col);

    // Manual snapshot drop inline drawer
    if s.api_bot_ui.manual_drop_api.as_deref() == Some(&api.id) {
        let drop_id = api.id.clone();
        card = card.child(
            col()
                .key("api-bot/manual-drop")
                .w_full()
                .px(12.0)
                .py(12.0)
                .gap(8.0)
                .radius(size::RADIUS_SM)
                .fill(m.bg)
                .border(1.0, m.border_strong)
                .child(ui::eyebrow("Manual snapshot drop (OpenAPI JSON/YAML or partner release notes)"))
                .child(
                    TextInput::new(&s.api_bot_ui.manual_title)
                        .placeholder("Optional title (e.g. Q1 partner API release notes)")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.api_bot_ui.manual_title)
                        .build(k),
                )
                .child(
                    TextArea::new(&s.api_bot_ui.manual_body)
                        .label("Snapshot text")
                        .placeholder("Paste OpenAPI YAML/JSON or partner changelog text…")
                        .width(None)
                        .rows(6)
                        .on_edit(|s: &mut State| &mut s.api_bot_ui.manual_body)
                        .build(k),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child({
                            let btn = Button::new("Diff / queue snapshot")
                                .control_size(ControlSize::Small)
                                .disabled(s.api_bot_ui.manual_body.text.trim().is_empty())
                                .on_press(move |s: &mut State| {
                                    let title = s.api_bot_ui.manual_title.text.clone();
                                    let body = s.api_bot_ui.manual_body.text.clone();
                                    let root = match s.local.location() {
                                        Some(Location::Local(p)) => Some(p.clone()),
                                        _ => None,
                                    };
                                    s.api_bot.drop_manual_snapshot(drop_id.clone(), title, body, root);
                                    s.api_bot_ui.manual_drop_api = None;
                                });
                            if s.api_bot.discovered.is_none() {
                                primary_btn(btn, k)
                            } else {
                                btn.build(k)
                            }
                        })
                        .child(
                            Button::new("Cancel")
                                .variant(ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .on_press(|s: &mut State| s.api_bot_ui.manual_drop_api = None)
                                .build(k),
                        ),
                ),
        );
    }

    card
}

fn kv_row(label: &str, value: &str, mono: bool) -> El {
    let m = colors();
    row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(text(label).font(ty::LABEL).color(m.fg_muted))
        .child(
            text(value)
                .font(if mono { ty::MONO } else { ty::LABEL })
                .color(m.fg)
                .wrap(),
        )
}
