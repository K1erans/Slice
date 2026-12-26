//! Tear model: stateful OpenAPI 3.0 spec evolution, cosmetic noise suppression, >50% circuit breaker, and
//! deterministic diffing in `slice_core::api_bot::openapi`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use slice_core::api_bot::{CanonicalSpec, ChangeKind, DiffOutcome, diff_openapi, parse_openapi};
use std::collections::BTreeSet;
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const PATHS: &[&str] = &[
    "/v1/tokens",
    "/v1/charges",
    "/v1/customers",
    "/v1/refunds",
    "/v1/invoices",
    "/v1/payouts",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ep {
    path: String,
    deprecated: bool,
    sunset: Option<String>,
    has_param: bool,
    param_required: bool,
    param_type: String,
    has_currency: bool,
    currency_enum: bool,
    field_required: bool,
    use_all_of: bool,
    security_both: bool,
    doc_rev: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    AddEndpoint { idx: usize },
    RemoveEndpoint { idx: usize },
    TruncateToOne,
    Deprecate { idx: usize, with_sunset: bool },
    MakeParamRequired { idx: usize },
    ChangeParamType { idx: usize },
    RemoveParam { idx: usize },
    MakeFieldRequired { idx: usize },
    RemoveRequestField { idx: usize },
    RestrictFreeformEnum { idx: usize },
    AllOfPromoteRequired { idx: usize },
    DropAuthMethod { idx: usize },
    CosmeticEdit { reverse: bool, use_ref: bool },
    ConfirmDrop,
}

struct OpenApiApp {
    endpoints: Vec<Ep>,
    baseline: CanonicalSpec,
    held_drop_json: Option<String>,
    doc_rev: u32,
}

impl OpenApiApp {
    fn render_json(&self, reverse: bool, use_ref: bool) -> String {
        let mut paths = Map::new();
        let iter: Vec<&Ep> = if reverse {
            self.endpoints.iter().rev().collect()
        } else {
            self.endpoints.iter().collect()
        };
        for ep in iter {
            let schema = if ep.use_all_of {
                let req: Vec<&str> = if ep.field_required {
                    vec!["amount", "currency"]
                } else {
                    vec!["amount"]
                };
                json!({
                    "allOf": [
                        { "$ref": format!("#/components/schemas/Base{}", ep.path.replace('/', "_")) }
                    ],
                    "required": req
                })
            } else if use_ref {
                json!({ "$ref": format!("#/components/schemas/Req{}", ep.path.replace('/', "_")) })
            } else {
                req_schema(ep)
            };
            let mut post = Map::new();
            post.insert("summary".into(), json!(format!("Rev {}", ep.doc_rev)));
            post.insert("description".into(), json!(format!("Cosmetic note {}", self.doc_rev)));
            if ep.deprecated {
                post.insert("deprecated".into(), json!(true));
            }
            if let Some(s) = &ep.sunset {
                post.insert("x-sunset".into(), json!(s));
            }
            if ep.security_both {
                post.insert("security".into(), json!([{ "apiKey": [] }, { "oauth2": [] }]));
            } else {
                post.insert("security".into(), json!([{ "oauth2": [] }]));
            }
            let params_val = if ep.has_param {
                json!([{
                    "name": "idempotency_key",
                    "in": "header",
                    "required": ep.param_required,
                    "schema": { "type": ep.param_type }
                }])
            } else {
                json!([])
            };
            post.insert("parameters".into(), params_val);
            post.insert(
                "requestBody".into(),
                json!({
                    "content": {
                        "application/json": { "schema": schema }
                    }
                }),
            );
            post.insert("responses".into(), json!({ "200": { "description": "ok" } }));
            let mut item = Map::new();
            item.insert("post".into(), Value::Object(post));
            paths.insert(ep.path.clone(), Value::Object(item));
        }

        let mut schemas = Map::new();
        for ep in &self.endpoints {
            schemas.insert(format!("Req{}", ep.path.replace('/', "_")), req_schema(ep));
            schemas.insert(format!("Base{}", ep.path.replace('/', "_")), base_props_schema(ep));
        }
        let doc = json!({
            "openapi": "3.0.3",
            "info": { "title": "Test", "version": format!("1.0.{}", self.doc_rev) },
            "paths": paths,
            "components": {
                "schemas": schemas,
                "securitySchemes": {
                    "apiKey": { "type": "apiKey", "in": "header", "name": "X-API-Key" },
                    "oauth2": { "type": "http", "scheme": "bearer" }
                }
            }
        });
        serde_json::to_string(&doc).unwrap()
    }
}

fn base_props_schema(ep: &Ep) -> Value {
    let mut props = Map::new();
    props.insert(
        "amount".into(),
        json!({ "type": "integer", "description": format!("rev {}", ep.doc_rev) }),
    );
    if ep.has_currency {
        if ep.currency_enum {
            props.insert("currency".into(), json!({ "type": "string", "enum": ["usd", "eur"] }));
        } else {
            props.insert("currency".into(), json!({ "type": "string" }));
        }
    }
    json!({
        "type": "object",
        "properties": props
    })
}

fn req_schema(ep: &Ep) -> Value {
    let req: Vec<&str> = if ep.field_required && ep.has_currency {
        vec!["amount", "currency"]
    } else {
        vec!["amount"]
    };
    let mut props = Map::new();
    props.insert(
        "amount".into(),
        json!({ "type": "integer", "description": format!("rev {}", ep.doc_rev) }),
    );
    if ep.has_currency {
        if ep.currency_enum {
            props.insert("currency".into(), json!({ "type": "string", "enum": ["usd", "eur"] }));
        } else {
            props.insert("currency".into(), json!({ "type": "string" }));
        }
    }
    json!({
        "type": "object",
        "required": req,
        "properties": props
    })
}

struct Model;

impl Host for Model {
    type App = OpenApiApp;
    type Action = Action;
    type Reply = ();
    type Snap = usize;

    fn open(&self, _: &HostCtx) -> Result<OpenApiApp, Failure> {
        let endpoints: Vec<Ep> = PATHS[..4]
            .iter()
            .map(|p| Ep {
                path: (*p).to_string(),
                deprecated: false,
                sunset: None,
                has_param: true,
                param_required: false,
                param_type: "string".into(),
                has_currency: true,
                currency_enum: false,
                field_required: false,
                use_all_of: false,
                security_both: true,
                doc_rev: 1,
            })
            .collect();
        let mut app = OpenApiApp {
            endpoints,
            baseline: CanonicalSpec::default(),
            held_drop_json: None,
            doc_rev: 1,
        };
        let raw = app.render_json(false, false);
        app.baseline =
            parse_openapi(&raw).map_err(|e| Failure::assert("parse-initial", e))?;
        Ok(app)
    }

    fn act(&self, app: &mut OpenApiApp, a: Action, ctx: &HostCtx) -> Result<(), Failure> {
        let before_count = app.baseline.operations.len();
        match a {
            Action::AddEndpoint { idx } => {
                let path = PATHS[idx % PATHS.len()].to_string();
                if app.endpoints.iter().any(|e| e.path == path) {
                    return Ok(());
                }
                app.endpoints.push(Ep {
                    path,
                    deprecated: false,
                    sunset: None,
                    has_param: true,
                    param_required: false,
                    param_type: "string".into(),
                    has_currency: true,
                    currency_enum: false,
                    field_required: false,
                    use_all_of: false,
                    security_both: true,
                    doc_rev: app.doc_rev,
                });
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-add", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        check_determinism(&app.baseline, &new_spec, &changes, false)?;
                        if changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "add-not-breaking",
                                format!("adding endpoint emitted Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert(
                            "add-no-drop",
                            format!("adding endpoint tripped circuit breaker: {d:?}"),
                        ));
                    }
                }
            }
            Action::RemoveEndpoint { idx } => {
                if app.endpoints.len() <= 2 {
                    return Ok(());
                }
                let pos = idx % app.endpoints.len();
                let removed = app.endpoints.remove(pos);
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-remove", e))?;
                let force = ctx.bug.is_some();
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, force) {
                    DiffOutcome::Changes(changes) => {
                        check_determinism(&app.baseline, &new_spec, &changes, force)?;
                        let found = changes.iter().any(|c| {
                            c.kind == ChangeKind::Breaking && c.targets.contains(&removed.path)
                        });
                        if !found {
                            return Err(Failure::assert(
                                "removal-detected",
                                format!("removed {} not reported as Breaking: {changes:?}", removed.path),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(_) => {
                        // Only allowed if removing >50% of before_count
                        if (before_count - app.endpoints.len()) * 2 <= before_count {
                            return Err(Failure::assert(
                                "false-circuit-breaker",
                                format!(
                                    "removing 1 of {before_count} tripped >50% breaker"
                                ),
                            ));
                        }
                        app.held_drop_json = Some(app.render_json(false, false));
                    }
                }
            }
            Action::TruncateToOne => {
                if before_count < 4 {
                    return Ok(());
                }
                let saved = app.endpoints.clone();
                app.endpoints.truncate(1);
                let raw = app.render_json(false, false);
                let new_spec =
                    parse_openapi(&raw).map_err(|e| Failure::assert("parse-trunc", e))?;
                let force = ctx.bug.as_deref() == Some("skip-breaker");
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, force) {
                    DiffOutcome::SuspiciousDrop(d) => {
                        if d.before_operations != before_count || d.after_operations != 1 {
                            return Err(Failure::assert(
                                "breaker-counts",
                                format!("unexpected drop counts: {d:?}"),
                            ));
                        }
                        app.held_drop_json = Some(raw);
                        app.endpoints = saved;
                    }
                    DiffOutcome::Changes(_) => {
                        return Err(Failure::assert(
                            "breaker-fires-over-half",
                            format!(
                                "dropping {before_count} -> 1 operations failed to trip circuit breaker"
                            ),
                        ));
                    }
                }
            }
            Action::ConfirmDrop => {
                let Some(raw) = app.held_drop_json.take() else {
                    return Ok(());
                };
                let new_spec =
                    parse_openapi(&raw).map_err(|e| Failure::assert("parse-confirm", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, true) {
                    DiffOutcome::Changes(changes) => {
                        let expected_removed = before_count.saturating_sub(new_spec.operations.len());
                        let breaking = changes
                            .iter()
                            .filter(|c| c.kind == ChangeKind::Breaking)
                            .count();
                        if breaking < expected_removed {
                            return Err(Failure::assert(
                                "confirm-reports-removals",
                                format!("expected >= {expected_removed} breaking, got {breaking}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.endpoints.truncate(1);
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert(
                            "confirm-bypasses-breaker",
                            format!("force_confirm=true still returned SuspiciousDrop: {d:?}"),
                        ));
                    }
                }
            }
            Action::Deprecate { idx, with_sunset } => {
                let pos = idx % app.endpoints.len();
                if app.endpoints[pos].deprecated {
                    return Ok(());
                }
                app.endpoints[pos].deprecated = true;
                if with_sunset {
                    app.endpoints[pos].sunset = Some("2027-06-01".into());
                }
                let path = app.endpoints[pos].path.clone();
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-dep", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        let ok = changes.iter().any(|c| {
                            c.kind == ChangeKind::Deprecation
                                && c.targets.contains(&path)
                                && (!with_sunset || c.sunset_date.as_deref() == Some("2027-06-01"))
                        });
                        if !ok {
                            return Err(Failure::assert(
                                "deprecation-detected",
                                format!("deprecation of {path} (sunset={with_sunset}) missed: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("dep-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::MakeParamRequired { idx } => {
                let pos = idx % app.endpoints.len();
                if app.endpoints[pos].param_required {
                    return Ok(());
                }
                app.endpoints[pos].param_required = true;
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-param", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "param-required-breaking",
                                format!("making param required was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("param-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::ChangeParamType { idx } => {
                let pos = idx % app.endpoints.len();
                if !app.endpoints[pos].has_param {
                    return Ok(());
                }
                app.endpoints[pos].param_type = if app.endpoints[pos].param_type == "string" {
                    "integer".into()
                } else {
                    "string".into()
                };
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-ptype", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "param-type-breaking",
                                format!("changing param type was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("ptype-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::RemoveParam { idx } => {
                let pos = idx % app.endpoints.len();
                if !app.endpoints[pos].has_param {
                    return Ok(());
                }
                app.endpoints[pos].has_param = false;
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-rmparam", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "param-removed-breaking",
                                format!("removing parameter was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("rmparam-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::MakeFieldRequired { idx } => {
                let pos = idx % app.endpoints.len();
                if app.endpoints[pos].field_required || !app.endpoints[pos].has_currency {
                    return Ok(());
                }
                app.endpoints[pos].field_required = true;
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-field", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "field-required-breaking",
                                format!("making request field required was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("field-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::RemoveRequestField { idx } => {
                let pos = idx % app.endpoints.len();
                if !app.endpoints[pos].has_currency {
                    return Ok(());
                }
                app.endpoints[pos].has_currency = false;
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-rmfield", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "req-field-removed-breaking",
                                format!("removing request field was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("rmfield-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::RestrictFreeformEnum { idx } => {
                let pos = idx % app.endpoints.len();
                if !app.endpoints[pos].has_currency || app.endpoints[pos].currency_enum {
                    return Ok(());
                }
                app.endpoints[pos].currency_enum = true;
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-enum", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "freeform-to-enum-breaking",
                                format!("restricting freeform string to closed enum was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("enum-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::AllOfPromoteRequired { idx } => {
                let pos = idx % app.endpoints.len();
                if app.endpoints[pos].field_required || !app.endpoints[pos].has_currency {
                    return Ok(());
                }
                app.endpoints[pos].use_all_of = true;
                app.endpoints[pos].field_required = true;
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-allof", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "allof-outer-required-breaking",
                                format!("outer required on allOf-inherited field was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("allof-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::DropAuthMethod { idx } => {
                let pos = idx % app.endpoints.len();
                if !app.endpoints[pos].security_both {
                    return Ok(());
                }
                app.endpoints[pos].security_both = false;
                let new_spec = parse_openapi(&app.render_json(false, false))
                    .map_err(|e| Failure::assert("parse-auth", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) => {
                        if !changes.iter().any(|c| c.kind == ChangeKind::Breaking) {
                            return Err(Failure::assert(
                                "security-alternative-removed-breaking",
                                format!("removing apiKey auth option was not Breaking: {changes:?}"),
                            ));
                        }
                        app.baseline = new_spec;
                        app.held_drop_json = None;
                    }
                    DiffOutcome::SuspiciousDrop(d) => {
                        return Err(Failure::assert("auth-no-drop", format!("{d:?}")));
                    }
                }
            }
            Action::CosmeticEdit { reverse, use_ref } => {
                app.doc_rev += 1;
                for ep in &mut app.endpoints {
                    ep.doc_rev = app.doc_rev;
                }
                let new_spec = parse_openapi(&app.render_json(reverse, use_ref))
                    .map_err(|e| Failure::assert("parse-cosmetic", e))?;
                match diff_openapi("api", "OpenAPI", &app.baseline, &new_spec, 100, false) {
                    DiffOutcome::Changes(changes) if changes.is_empty() => {}
                    other => {
                        return Err(Failure::assert(
                            "cosmetic-zero-diffs",
                            format!("cosmetic edit (reverse={reverse}, ref={use_ref}) emitted: {other:?}"),
                        ));
                    }
                }
                // Self-diff must always be empty
                match diff_openapi("api", "OpenAPI", &new_spec, &new_spec, 100, false) {
                    DiffOutcome::Changes(c) if c.is_empty() => {}
                    other => {
                        return Err(Failure::assert("self-diff-empty", format!("{other:?}")));
                    }
                }
            }
        }
        Ok(())
    }

    fn observe(&self, app: &OpenApiApp, _: &HostCtx) -> Option<usize> {
        Some(app.baseline.operations.len())
    }
}

fn check_determinism(
    old: &CanonicalSpec,
    new: &CanonicalSpec,
    changes: &[slice_core::api_bot::ApiChange],
    force: bool,
) -> Result<(), Failure> {
    let mut ids = BTreeSet::new();
    for c in changes {
        if !ids.insert(c.id.clone()) {
            return Err(Failure::assert(
                "unique-change-ids",
                format!("duplicate change id {}", c.id),
            ));
        }
    }
    let again = diff_openapi("api", "OpenAPI", old, new, 100, force);
    if again != DiffOutcome::Changes(changes.to_vec()) {
        return Err(Failure::assert(
            "deterministic-diff",
            "re-running diff_openapi returned different output",
        ));
    }
    Ok(())
}

impl Test for Model {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "ab-openapi".into(),
            description: Some("OpenAPI diffing, cosmetic stability, and >50% circuit breaker".into()),
            max_steps: Some(15),
            hosts: vec!["spec".into()],
            bug: Some("skip-breaker".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("spec", Model)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let app = w.app::<OpenApiApp>("spec");
        let mut out = vec![
            Choice::exact(Action::CosmeticEdit {
                reverse: true,
                use_ref: false,
            }),
            Choice::exact(Action::CosmeticEdit {
                reverse: false,
                use_ref: true,
            }),
            Choice::exact(Action::CosmeticEdit {
                reverse: true,
                use_ref: true,
            }),
        ];
        for (idx, path) in PATHS.iter().enumerate() {
            if !app.endpoints.iter().any(|e| e.path == *path) {
                out.push(Choice::exact(Action::AddEndpoint { idx }));
            }
        }
        for idx in 0..app.endpoints.len() {
            if app.endpoints.len() > 2 {
                out.push(Choice::exact(Action::RemoveEndpoint { idx }));
            }
            if !app.endpoints[idx].deprecated {
                out.push(Choice::exact(Action::Deprecate {
                    idx,
                    with_sunset: idx % 2 == 0,
                }));
            }
            if app.endpoints[idx].has_param && !app.endpoints[idx].param_required {
                out.push(Choice::exact(Action::MakeParamRequired { idx }));
            }
            if app.endpoints[idx].has_param {
                out.push(Choice::exact(Action::ChangeParamType { idx }));
                out.push(Choice::exact(Action::RemoveParam { idx }));
            }
            if app.endpoints[idx].has_currency && !app.endpoints[idx].field_required {
                out.push(Choice::exact(Action::MakeFieldRequired { idx }));
                out.push(Choice::exact(Action::AllOfPromoteRequired { idx }));
            }
            if app.endpoints[idx].has_currency {
                out.push(Choice::exact(Action::RemoveRequestField { idx }));
                if !app.endpoints[idx].currency_enum {
                    out.push(Choice::exact(Action::RestrictFreeformEnum { idx }));
                }
            }
            if app.endpoints[idx].security_both {
                out.push(Choice::exact(Action::DropAuthMethod { idx }));
            }
        }
        if app.baseline.operations.len() >= 4 {
            out.push(Choice::exact(Action::TruncateToOne).weight(2));
        }
        if app.held_drop_json.is_some() {
            out.push(Choice::exact(Action::ConfirmDrop).weight(3));
        }
        out
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("spec", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Model)]).unwrap();
}
