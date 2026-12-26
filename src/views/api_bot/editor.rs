//! Add / Edit API form for API Bot: starter preset chips + manual OpenAPI / RSS / SDK / `git_spec` / `auth_env`
//! inputs with live validation.

use rune::{El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Field, Kit, TextInput};
use slice_core::api_bot::{
    ApiEntry, ApiRegistry, ApiSource, GitSpec, NotifyLevel, PRESETS, ResolvedApi,
    manifest::valid_api_id, parse_registry, safe_spec_url, to_yaml, valid_auth_env,
};

use super::primary_btn;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui;

/// Editable fields for adding or editing one API entry.
pub struct ApiEditor {
    pub is_edit: bool,
    pub id: TextEdit,
    pub name: TextEdit,
    pub preset: Option<String>,
    pub pin: TextEdit,
    pub scope: TextEdit,
    pub openapi_url: TextEdit,
    pub rss_url: TextEdit,
    pub sdk_repo: TextEdit,
    pub git_spec_repo: TextEdit,
    pub git_spec_path: TextEdit,
    pub git_spec_ref: Option<String>,
    pub extra_sources: Vec<ApiSource>,
    pub preserved_notify: Option<NotifyLevel>,
    pub auth_env: TextEdit,
    pub auto_issue: bool,
}

impl ApiEditor {
    pub fn new_blank() -> Self {
        Self {
            is_edit: false,
            id: TextEdit::default(),
            name: TextEdit::default(),
            preset: None,
            pin: TextEdit::default(),
            scope: TextEdit::default(),
            openapi_url: TextEdit::default(),
            rss_url: TextEdit::default(),
            sdk_repo: TextEdit::default(),
            git_spec_repo: TextEdit::default(),
            git_spec_path: TextEdit::default(),
            git_spec_ref: None,
            extra_sources: Vec::new(),
            preserved_notify: None,
            auth_env: TextEdit::default(),
            auto_issue: true,
        }
    }

    pub fn from_resolved(api: &ResolvedApi) -> Self {
        let mut ed = Self::new_blank();
        ed.is_edit = true;
        ed.id = TextEdit::new(&api.id);
        ed.name = TextEdit::new(&api.name);
        ed.preset = api.preset.clone();
        ed.preserved_notify = Some(api.notify);
        if let Some(p) = &api.pin {
            ed.pin = TextEdit::new(p);
        }
        if !api.scope.is_empty() {
            ed.scope = TextEdit::new(api.scope.join(", "));
        }
        if let Some(env) = &api.auth_env {
            ed.auth_env = TextEdit::new(env);
        }
        ed.auto_issue = api.auto_issue;
        for src in &api.sources {
            match src {
                ApiSource::Openapi(u) if ed.openapi_url.text.is_empty() => {
                    ed.openapi_url = TextEdit::new(u);
                }
                ApiSource::ChangelogRss(u) if ed.rss_url.text.is_empty() => {
                    ed.rss_url = TextEdit::new(u);
                }
                ApiSource::SdkReleases(r) if ed.sdk_repo.text.is_empty() => {
                    ed.sdk_repo = TextEdit::new(r);
                }
                ApiSource::GitSpec(gs) if ed.git_spec_path.text.is_empty() => {
                    if let Some(r) = &gs.repo {
                        ed.git_spec_repo = TextEdit::new(r);
                    }
                    ed.git_spec_path = TextEdit::new(&gs.path);
                    ed.git_spec_ref = gs.git_ref.clone();
                }
                other => ed.extra_sources.push(other.clone()),
            }
        }
        ed
    }

    fn validate(&self) -> Result<ApiEntry, String> {
        let id = self.id.text.trim().to_ascii_lowercase();
        if !valid_api_id(&id) {
            return Err("API ID must use lowercase letters, digits, `-` or `_`.".into());
        }
        let openapi = self.openapi_url.text.trim();
        if !openapi.is_empty() && !safe_spec_url(openapi, true) {
            return Err("OpenAPI URL must start with https://.".into());
        }
        let rss = self.rss_url.text.trim();
        if !rss.is_empty() && !safe_spec_url(rss, true) {
            return Err("Changelog RSS URL must start with https://.".into());
        }
        let auth_env = self.auth_env.text.trim();
        if !auth_env.is_empty() && !valid_auth_env(auth_env) {
            return Err(
                "auth_env must be an environment variable name like ACME_DOCS_TOKEN (never paste a literal secret here).".into(),
            );
        }
        let mut sources = Vec::new();
        if !openapi.is_empty() {
            sources.push(ApiSource::Openapi(openapi.to_string()));
        }
        if !rss.is_empty() {
            sources.push(ApiSource::ChangelogRss(rss.to_string()));
        }
        let sdk = self.sdk_repo.text.trim();
        if !sdk.is_empty() {
            sources.push(ApiSource::SdkReleases(sdk.to_string()));
        }
        let gs_path = self.git_spec_path.text.trim();
        if !gs_path.is_empty() {
            let gs_repo = self.git_spec_repo.text.trim();
            sources.push(ApiSource::GitSpec(GitSpec {
                repo: (!gs_repo.is_empty()).then(|| gs_repo.to_string()),
                path: gs_path.to_string(),
                git_ref: self.git_spec_ref.clone(),
            }));
        }
        for extra in &self.extra_sources {
            if !sources.contains(extra) {
                sources.push(extra.clone());
            }
        }
        if self.preset.is_none() && sources.is_empty() {
            return Err("Pick a preset or enter at least one change source (OpenAPI, RSS, GitHub Releases, or git_spec).".into());
        }
        let scope: Vec<String> = self
            .scope
            .text
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let name = self.name.text.trim();
        let pin = self.pin.text.trim();
        let entry = ApiEntry {
            id,
            name: (!name.is_empty()).then(|| name.to_string()),
            preset: self.preset.clone(),
            pin: (!pin.is_empty()).then(|| pin.to_string()),
            scope,
            notify: self.preserved_notify,
            auto_issue: Some(self.auto_issue),
            disabled: false,
            repos: vec![],
            sources,
            auth_env: (!auth_env.is_empty()).then(|| auth_env.to_string()),
        };
        // Round-trip through the exact manifest parser so invalid globs, bad sdk_repo names, or unsafe URLs can
        // never corrupt local apis.yml on reload.
        let yaml = to_yaml(&ApiRegistry {
            apis: vec![entry.clone()],
            ..Default::default()
        });
        parse_registry(&yaml).map_err(|e| e.message)?;
        Ok(entry)
    }
}

pub fn view(s: &State, k: &Kit) -> El {
    let m = colors();
    let Some(ed) = &s.api_bot_ui.editor else {
        return col();
    };
    let validation = ed.validate();

    // Quick preset chips
    let mut preset_row = row().gap(6.0).flex_wrap();
    for preset in PRESETS.iter().take(10) {
        let slug = preset.slug.to_string();
        let display = preset.name.to_string();
        let active = ed.preset.as_deref() == Some(preset.slug);
        let btn = Button::new(preset.name)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State| {
                if let Some(e) = &mut s.api_bot_ui.editor {
                    e.preset = Some(slug.clone());
                    if !e.is_edit {
                        e.id = TextEdit::new(&slug);
                        e.name = TextEdit::new(&display);
                    }
                }
            });
        preset_row = preset_row.child(if active {
            btn.variant(ButtonVariant::Contrast).build(k)
        } else {
            btn.variant(ButtonVariant::Neutral).build(k)
        });
    }

    col()
        .key("api-bot/editor")
        .w_full()
        .px(18.0)
        .py(18.0)
        .gap(14.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(if ed.is_edit { "Edit API" } else { "Add external API" })
                        .font(ty::TITLE)
                        .color(m.fg),
                )
                .child(spacer())
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.api_bot_ui.editor = None)
                        .build(k),
                ),
        )
        .child(
            col()
                .gap(6.0)
                .child(ui::eyebrow("Starter presets"))
                .child(preset_row),
        )
        .child(
            Field::new()
                .label("API ID")
                .control(
                    TextInput::new(&ed.id)
                        .placeholder("stripe")
                        .read_only(ed.is_edit)
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.api_bot_ui.editor.as_mut().unwrap().id)
                        .build(k)
                        .key("api-bot/ed-id"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Display name")
                .control(
                    TextInput::new(&ed.name)
                        .placeholder("Stripe")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.api_bot_ui.editor.as_mut().unwrap().name)
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("OpenAPI / Swagger URL (optional with preset)")
                .control(
                    TextInput::new(&ed.openapi_url)
                        .placeholder("https://api.example.com/openapi.yaml")
                        .width(None)
                        .on_edit(|s: &mut State| {
                            &mut s.api_bot_ui.editor.as_mut().unwrap().openapi_url
                        })
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Changelog RSS / Atom URL (optional)")
                .control(
                    TextInput::new(&ed.rss_url)
                        .placeholder("https://status.example.com/changelog.xml")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.api_bot_ui.editor.as_mut().unwrap().rss_url)
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("GitHub Releases SDK repo (optional)")
                .control(
                    TextInput::new(&ed.sdk_repo)
                        .placeholder("stripe/stripe-node")
                        .width(None)
                        .on_edit(|s: &mut State| {
                            &mut s.api_bot_ui.editor.as_mut().unwrap().sdk_repo
                        })
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Git spec repo (optional — omit for this repo)")
                .control(
                    TextInput::new(&ed.git_spec_repo)
                        .placeholder("acme/partner-specs")
                        .width(None)
                        .on_edit(|s: &mut State| {
                            &mut s.api_bot_ui.editor.as_mut().unwrap().git_spec_repo
                        })
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Git spec file path (optional)")
                .control(
                    TextInput::new(&ed.git_spec_path)
                        .placeholder("docs/partner-openapi.yaml")
                        .width(None)
                        .on_edit(|s: &mut State| {
                            &mut s.api_bot_ui.editor.as_mut().unwrap().git_spec_path
                        })
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Pinned version (optional)")
                .control(
                    TextInput::new(&ed.pin)
                        .placeholder("2025-03-31.basil")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.api_bot_ui.editor.as_mut().unwrap().pin)
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Auth env var name (never paste a secret)")
                .control(
                    TextInput::new(&ed.auth_env)
                        .placeholder("ACME_DOCS_TOKEN")
                        .width(None)
                        .on_edit(|s: &mut State| {
                            &mut s.api_bot_ui.editor.as_mut().unwrap().auth_env
                        })
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Code scope globs (comma-separated, optional)")
                .control(
                    TextInput::new(&ed.scope)
                        .placeholder("src/billing/**, services/payments/**")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.api_bot_ui.editor.as_mut().unwrap().scope)
                        .build(k),
                )
                .build(k),
        )
        .child(
            Checkbox::new(ed.auto_issue)
                .label("Auto-file GitHub Issues for matched changes")
                .on_toggle(|s: &mut State| {
                    if let Some(e) = &mut s.api_bot_ui.editor {
                        e.auto_issue = !e.auto_issue;
                    }
                })
                .build(k),
        )
        .children(validation.as_ref().err().map(|e| {
            text(e).font(ty::META).color(m.danger).wrap()
        }))
        .child(
            row()
                .gap(8.0)
                .child(
                    primary_btn(
                        Button::new("Save API")
                            .disabled(validation.is_err())
                            .on_press(|s: &mut State, tx: &mut Tx| {
                                if let Some(ed) = &s.api_bot_ui.editor
                                    && let Ok(entry) = ed.validate()
                                {
                                    let id = entry.id.clone();
                                    s.api_bot.upsert_local_api(entry);
                                    s.api_bot_ui.selected_api = Some(id.clone());
                                    s.api_bot_ui.editor = None;
                                    s.toast(format!("Saved API `{id}`."), false, tx);
                                }
                            }),
                        k,
                    )
                    .key("api-bot/ed-save"),
                ),
        )
}
