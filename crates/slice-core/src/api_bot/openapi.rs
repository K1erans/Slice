//! Deterministic OpenAPI 3.x and Swagger 2.0 canonicalizer, structural differ, and >50% endpoint-drop circuit
//! breaker.
//!
//! Ignores cosmetic-only changes (descriptions, examples, tag ordering, key ordering) so regenerating docs never
//! produces false-positive alerts.

use crate::api_bot::change::{ApiChange, ChangeKind, Detection, Evidence, SuspiciousDrop};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const HTTP_METHODS: &[&str] = &[
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// Canonical, cosmetic-free representation of an OpenAPI 3.x or Swagger 2.0 document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalSpec {
    pub spec_version: String,
    /// `METHOD /path` -> canonical operation.
    pub operations: BTreeMap<String, Operation>,
    /// Named security schemes -> canonical type/in/scheme summary.
    pub security_schemes: BTreeMap<String, String>,
}

/// One security requirement group (`scheme -> required scopes`), combined with AND within the map.
pub type SecurityGroup = BTreeMap<String, BTreeSet<String>>;

/// One canonical HTTP operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub method: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub deprecated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sunset: Option<String>,
    /// `in:name` -> parameter shape.
    pub params: BTreeMap<String, Param>,
    /// Whether the request body itself is marked `required: true`.
    #[serde(default)]
    pub request_body_required: bool,
    /// Request body content types -> canonical property map.
    pub request_bodies: BTreeMap<String, BTreeMap<String, Field>>,
    /// Status code -> response property map (flattened across JSON/primary media type).
    pub responses: BTreeMap<String, BTreeMap<String, Field>>,
    /// Accepted security requirement alternatives (OR across set, AND within each map).
    pub security: BTreeSet<SecurityGroup>,
}

/// One canonical query/header/path/cookie parameter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub location: String,
    pub required: bool,
    pub deprecated: bool,
    pub field_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<BTreeSet<String>>,
}

/// One canonical request or response object property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub required: bool,
    pub nullable: bool,
    pub deprecated: bool,
    pub field_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<BTreeSet<String>>,
}

/// Result of diffing two [`CanonicalSpec`] snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffOutcome {
    Changes(Vec<ApiChange>),
    SuspiciousDrop(SuspiciousDrop),
}

/// Parses JSON or YAML OpenAPI 3.x / Swagger 2.0 text into a [`CanonicalSpec`].
pub fn parse_openapi(raw: &str) -> Result<CanonicalSpec, String> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("OpenAPI document is empty".into());
    }
    let doc: Value = if trimmed.starts_with('{') {
        serde_json::from_str(trimmed).map_err(|e| format!("Invalid OpenAPI JSON: {e}"))?
    } else {
        serde_saphyr::from_str(trimmed).map_err(|e| format!("Invalid OpenAPI YAML: {e}"))?
    };
    let obj = doc
        .as_object()
        .ok_or_else(|| "OpenAPI document must be a JSON/YAML object".to_string())?;

    let spec_version = obj
        .get("openapi")
        .or_else(|| obj.get("swagger"))
        .and_then(Value::as_str)
        .filter(|v| v.starts_with("3.") || v.starts_with("2."))
        .ok_or_else(|| "Document has no valid `openapi` (3.x) or `swagger` (2.0) version".to_string())?
        .to_string();

    let paths = obj
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| "OpenAPI document has no `paths` object".to_string())?;

    let global_security = extract_security(obj.get("security"));
    let security_schemes = extract_security_schemes(&doc);

    let mut operations = BTreeMap::new();
    for (path, path_item_raw) in paths {
        let path_item = resolve_ref(&doc, path_item_raw, 0);
        let Some(path_obj) = path_item.as_object() else {
            continue;
        };
        let path_params = path_obj
            .get("parameters")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        for &method in HTTP_METHODS {
            let Some(op_raw) = path_obj.get(method) else {
                continue;
            };
            let op_val = resolve_ref(&doc, op_raw, 0);
            let Some(op_obj) = op_val.as_object() else {
                continue;
            };

            let method_upper = method.to_ascii_uppercase();
            let key = format!("{method_upper} {path}");
            let mut params = BTreeMap::new();

            for raw_p in path_params.iter().chain(
                op_obj
                    .get("parameters")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten(),
            ) {
                let p = resolve_ref(&doc, raw_p, 0);
                let Some(p_obj) = p.as_object() else {
                    continue;
                };
                let loc = p_obj.get("in").and_then(Value::as_str).unwrap_or("");
                if loc == "body" {
                    // Swagger 2.0 body parameter handled below.
                    continue;
                }
                let Some(name) = p_obj.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let schema = p_obj
                    .get("schema")
                    .map(|s| resolve_ref(&doc, s, 0))
                    .unwrap_or(p);
                let param = Param {
                    name: name.to_string(),
                    location: loc.to_string(),
                    required: p_obj
                        .get("required")
                        .and_then(Value::as_bool)
                        .unwrap_or(loc == "path"),
                    deprecated: p_obj
                        .get("deprecated")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    field_type: schema_type(schema),
                    format: schema
                        .get("format")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    enum_values: extract_enum(schema),
                };
                params.insert(format!("{loc}:{name}"), param);
            }

            let mut request_bodies = BTreeMap::new();
            let mut request_body_required = false;
            // OpenAPI 3.x requestBody
            if let Some(rb_raw) = op_obj.get("requestBody") {
                let rb = resolve_ref(&doc, rb_raw, 0);
                request_body_required = rb
                    .get("required")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(content) = rb.get("content").and_then(Value::as_object) {
                    for (media, media_obj) in content {
                        if let Some(schema) = media_obj.get("schema") {
                            let fields = extract_object_fields(&doc, schema, 0);
                            request_bodies.insert(media.clone(), fields);
                        }
                    }
                }
            }
            // Swagger 2.0 body parameter (path or operation level)
            for raw_p in path_params.iter().chain(
                op_obj
                    .get("parameters")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten(),
            ) {
                let p = resolve_ref(&doc, raw_p, 0);
                if p.get("in").and_then(Value::as_str) == Some("body")
                    && let Some(schema) = p.get("schema")
                {
                    if p.get("required").and_then(Value::as_bool).unwrap_or(false) {
                        request_body_required = true;
                    }
                    let fields = extract_object_fields(&doc, schema, 0);
                    request_bodies.insert("application/json".into(), fields);
                }
            }

            let mut responses = BTreeMap::new();
            if let Some(resps) = op_obj.get("responses").and_then(Value::as_object) {
                for (status, resp_raw) in resps {
                    let resp = resolve_ref(&doc, resp_raw, 0);
                    let mut fields = BTreeMap::new();
                    if let Some(content) = resp.get("content").and_then(Value::as_object) {
                        let primary = content
                            .get("application/json")
                            .or_else(|| content.values().next());
                        if let Some(schema) = primary.and_then(|m| m.get("schema")) {
                            fields = extract_object_fields(&doc, schema, 0);
                        }
                    } else if let Some(schema) = resp.get("schema") {
                        fields = extract_object_fields(&doc, schema, 0);
                    }
                    responses.insert(status.clone(), fields);
                }
            }

            let security = if op_obj.contains_key("security") {
                extract_security(op_obj.get("security"))
            } else {
                global_security.clone()
            };

            let sunset = op_obj
                .get("x-sunset")
                .or_else(|| op_obj.get("x-deprecation-date"))
                .or_else(|| op_obj.get("x-deprecated-sunset"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            operations.insert(
                key,
                Operation {
                    method: method_upper,
                    path: path.clone(),
                    operation_id: op_obj
                        .get("operationId")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    deprecated: op_obj
                        .get("deprecated")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    sunset,
                    params,
                    request_body_required,
                    request_bodies,
                    responses,
                    security,
                },
            );
        }
    }

    Ok(CanonicalSpec {
        spec_version,
        operations,
        security_schemes,
    })
}

/// Diffs two canonical specs and produces deterministic [`ApiChange`] items.
///
/// Unless `force_confirm` is true, if `old` has at least 4 operations and more than 50% of operations vanish in
/// `new`, returns [`DiffOutcome::SuspiciousDrop`] instead of emitting a storm of fake breaking changes.
pub fn diff_openapi(
    api_id: &str,
    source_label: &str,
    old: &CanonicalSpec,
    new: &CanonicalSpec,
    now: i64,
    force_confirm: bool,
) -> DiffOutcome {
    if !force_confirm && old.operations.len() >= 4 {
        let removed_count = old
            .operations
            .keys()
            .filter(|k| !new.operations.contains_key(*k))
            .count();
        if removed_count * 2 > old.operations.len() {
            return DiffOutcome::SuspiciousDrop(SuspiciousDrop {
                api_id: api_id.to_string(),
                before_operations: old.operations.len(),
                after_operations: new.operations.len(),
                reason: format!(
                    "Spec dropped from {} to {} operations ({removed_count} vanished in one poll) — held for confirmation.",
                    old.operations.len(),
                    new.operations.len()
                ),
            });
        }
    }

    let mut ctx = DiffCtx {
        api_id,
        source_label,
        now,
        out: Vec::new(),
    };

    // 1. Security scheme changes
    for (name, old_scheme) in &old.security_schemes {
        match new.security_schemes.get(name) {
            None => ctx.push(
                ChangeKind::Breaking,
                format!("security:{name}:removed"),
                format!("Auth scheme `{name}` was removed"),
                vec![name.clone()],
                None,
                format!("{name}: {old_scheme}"),
                "removed",
            ),
            Some(new_scheme) if new_scheme != old_scheme => ctx.push(
                ChangeKind::Breaking,
                format!("security:{name}:changed"),
                format!("Auth scheme `{name}` changed from {old_scheme} to {new_scheme}"),
                vec![name.clone()],
                None,
                format!("{name}: {old_scheme}"),
                format!("{name}: {new_scheme}"),
            ),
            _ => {}
        }
    }

    // 2. Removed or changed operations
    for (op_key, old_op) in &old.operations {
        let Some(new_op) = new.operations.get(op_key) else {
            ctx.push_op(
                old_op,
                None,
                ChangeKind::Breaking,
                format!("op:{op_key}:removed"),
                format!("Endpoint `{op_key}` was removed"),
                op_key.clone(),
                "removed",
            );
            continue;
        };

        // Newly deprecated operation or newly announced sunset
        if (!old_op.deprecated && new_op.deprecated)
            || (new_op.sunset.is_some() && new_op.sunset != old_op.sunset)
        {
            let suffix = new_op
                .sunset
                .as_deref()
                .map(|s| format!(" (sunset {s})"))
                .unwrap_or_default();
            ctx.push(
                ChangeKind::Deprecation,
                format!("op:{op_key}:deprecated:{:?}", new_op.sunset),
                format!("Endpoint `{op_key}` is deprecated{suffix}"),
                op_targets(new_op, None),
                new_op.sunset.clone(),
                format!("deprecated={}, sunset={:?}", old_op.deprecated, old_op.sunset),
                format!("deprecated={}, sunset={:?}", new_op.deprecated, new_op.sunset),
            );
        }

        // Parameters
        for (p_key, new_p) in &new_op.params {
            match old_op.params.get(p_key) {
                None if new_p.required => ctx.push_op(
                    new_op,
                    Some(&new_p.name),
                    ChangeKind::Breaking,
                    format!("param:{op_key}:{p_key}:req_added"),
                    format!("Required {} parameter `{}` added to `{op_key}`", new_p.location, new_p.name),
                    "absent",
                    format!("required {} {} ({})", new_p.location, new_p.name, new_p.field_type),
                ),
                None => ctx.push_op(
                    new_op,
                    Some(&new_p.name),
                    ChangeKind::Additive,
                    format!("param:{op_key}:{p_key}:opt_added"),
                    format!("Optional {} parameter `{}` added to `{op_key}`", new_p.location, new_p.name),
                    "absent",
                    format!("optional {} {} ({})", new_p.location, new_p.name, new_p.field_type),
                ),
                Some(old_p) => {
                    if !old_p.required && new_p.required {
                        ctx.push_op(
                            new_op,
                            Some(&new_p.name),
                            ChangeKind::Breaking,
                            format!("param:{op_key}:{p_key}:became_req"),
                            format!("Parameter `{}` on `{op_key}` became required", new_p.name),
                            "required: false",
                            "required: true",
                        );
                    }
                    if old_p.field_type != new_p.field_type {
                        ctx.push_op(
                            new_op,
                            Some(&new_p.name),
                            ChangeKind::Breaking,
                            format!("param:{op_key}:{p_key}:type"),
                            format!(
                                "Parameter `{}` on `{op_key}` changed type from `{}` to `{}`",
                                new_p.name, old_p.field_type, new_p.field_type
                            ),
                            old_p.field_type.clone(),
                            new_p.field_type.clone(),
                        );
                    }
                    if new_p.format.is_some() && new_p.format != old_p.format {
                        ctx.push_op(
                            new_op,
                            Some(&new_p.name),
                            ChangeKind::Breaking,
                            format!("param:{op_key}:{p_key}:format"),
                            format!(
                                "Parameter `{}` on `{op_key}` changed format from {:?} to {:?}",
                                new_p.name, old_p.format, new_p.format
                            ),
                            format!("{:?}", old_p.format),
                            format!("{:?}", new_p.format),
                        );
                    }
                    match (&old_p.enum_values, &new_p.enum_values) {
                        (None, Some(new_vals)) => ctx.push_op(
                            new_op,
                            Some(&new_p.name),
                            ChangeKind::Breaking,
                            format!("param:{op_key}:{p_key}:enum:restricted"),
                            format!(
                                "Parameter `{}` on `{op_key}` is now restricted to an enum",
                                new_p.name
                            ),
                            "unrestricted",
                            format!("enum {new_vals:?}"),
                        ),
                        (Some(old_vals), Some(new_vals)) => {
                            for removed_val in old_vals.difference(new_vals) {
                                ctx.push_op(
                                    new_op,
                                    Some(removed_val),
                                    ChangeKind::Breaking,
                                    format!("param:{op_key}:{p_key}:enum:{removed_val}"),
                                    format!(
                                        "Enum value `{removed_val}` removed from parameter `{}` on `{op_key}`",
                                        new_p.name
                                    ),
                                    format!("enum includes `{removed_val}`"),
                                    "enum value removed",
                                );
                            }
                        }
                        _ => {}
                    }
                    if !old_p.deprecated && new_p.deprecated {
                        ctx.push_op(
                            new_op,
                            Some(&new_p.name),
                            ChangeKind::Deprecation,
                            format!("param:{op_key}:{p_key}:deprecated"),
                            format!("Parameter `{}` on `{op_key}` is deprecated", new_p.name),
                            "deprecated: false",
                            "deprecated: true",
                        );
                    }
                }
            }
        }
        for (p_key, old_p) in &old_op.params {
            if !new_op.params.contains_key(p_key) {
                ctx.push_op(
                    new_op,
                    Some(&old_p.name),
                    ChangeKind::Breaking,
                    format!("param:{op_key}:{p_key}:removed"),
                    format!("{} parameter `{}` removed from `{op_key}`", old_p.location, old_p.name),
                    format!("{} {} ({})", old_p.location, old_p.name, old_p.field_type),
                    "removed",
                );
            }
        }

        // Request body requirement & media types / fields
        if !old_op.request_body_required && new_op.request_body_required {
            ctx.push_op(
                new_op,
                None,
                ChangeKind::Breaking,
                format!("reqbody:{op_key}:required"),
                format!("Request body on `{op_key}` became required"),
                "required: false",
                "required: true",
            );
        }
        for (media, old_fields) in &old_op.request_bodies {
            let Some(new_fields) = new_op.request_bodies.get(media) else {
                ctx.push_op(
                    new_op,
                    Some(media),
                    ChangeKind::Breaking,
                    format!("reqbody:{op_key}:{media}:removed"),
                    format!("Request content type `{media}` removed from `{op_key}`"),
                    media.clone(),
                    "removed",
                );
                continue;
            };
            diff_request_fields(&mut ctx, new_op, media, old_fields, new_fields);
        }
        if old_op.request_bodies.is_empty() && !new_op.request_bodies.is_empty() {
            let empty = BTreeMap::new();
            for (media, new_fields) in &new_op.request_bodies {
                for (name, f) in new_fields {
                    if f.required
                        && new_op.request_body_required
                        && !has_new_optional_ancestor(name, &empty, new_fields)
                    {
                        ctx.push_op(
                            new_op,
                            Some(name),
                            ChangeKind::Breaking,
                            format!("req:{op_key}:{media}:{name}:req_added"),
                            format!("Required request field `{name}` added to `{op_key}`"),
                            "absent",
                            format!("required {name}: {}", f.field_type),
                        );
                    }
                }
            }
        }

        // Response status codes & fields
        for (status, old_fields) in &old_op.responses {
            let Some(new_fields) = new_op.responses.get(status) else {
                if status.starts_with('2') {
                    ctx.push_op(
                        new_op,
                        None,
                        ChangeKind::Breaking,
                        format!("resp:{op_key}:{status}:removed"),
                        format!("Success response `{status}` removed from `{op_key}`"),
                        format!("HTTP {status}"),
                        "removed",
                    );
                }
                continue;
            };
            diff_response_fields(&mut ctx, new_op, status, old_fields, new_fields);
        }

        // Operation security tightened (new required auth, removed alternative, combined requirement, or scope change)
        if security_narrowed(&old_op.security, &new_op.security) {
            ctx.push_op(
                new_op,
                None,
                ChangeKind::Breaking,
                format!("op:{op_key}:security"),
                format!("Auth requirements changed on `{op_key}`"),
                format!("{:?}", old_op.security),
                format!("{:?}", new_op.security),
            );
        }
    }

    // 3. New operations (additive)
    for (op_key, new_op) in &new.operations {
        if !old.operations.contains_key(op_key) {
            ctx.push_op(
                new_op,
                None,
                ChangeKind::Additive,
                format!("op:{op_key}:added"),
                format!("New endpoint `{op_key}` added"),
                "absent",
                op_key.clone(),
            );
        }
    }

    DiffOutcome::Changes(ctx.out)
}

struct DiffCtx<'a> {
    api_id: &'a str,
    source_label: &'a str,
    now: i64,
    out: Vec<ApiChange>,
}

impl DiffCtx<'_> {
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        kind: ChangeKind,
        key: String,
        summary: String,
        targets: Vec<String>,
        sunset_date: Option<String>,
        before: impl Into<String>,
        after: impl Into<String>,
    ) {
        self.out.push(ApiChange {
            id: ApiChange::make_id(self.api_id, self.source_label, kind, &key),
            api_id: self.api_id.to_string(),
            source_label: self.source_label.to_string(),
            kind,
            summary,
            targets,
            sunset_date,
            evidence: Evidence::SpecDiff {
                before: before.into(),
                after: after.into(),
            },
            detection: Detection::Deterministic,
            detected_at: self.now,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_op(
        &mut self,
        op: &Operation,
        extra: Option<&str>,
        kind: ChangeKind,
        key: String,
        summary: String,
        before: impl Into<String>,
        after: impl Into<String>,
    ) {
        self.push(kind, key, summary, op_targets(op, extra), None, before, after);
    }
}

fn has_new_optional_ancestor(
    name: &str,
    old_fields: &BTreeMap<String, Field>,
    new_fields: &BTreeMap<String, Field>,
) -> bool {
    for (idx, ch) in name.char_indices() {
        if ch != '.' {
            continue;
        }
        let prefix = &name[..idx];
        let parent = prefix.strip_suffix("[]").unwrap_or(prefix);
        if parent.is_empty() {
            continue;
        }
        if !old_fields.contains_key(parent) && new_fields.get(parent).is_some_and(|f| !f.required) {
            return true;
        }
    }
    false
}

fn diff_request_fields(
    ctx: &mut DiffCtx<'_>,
    op: &Operation,
    media: &str,
    old_fields: &BTreeMap<String, Field>,
    new_fields: &BTreeMap<String, Field>,
) {
    let op_key = format!("{} {}", op.method, op.path);
    for (name, new_f) in new_fields {
        match old_fields.get(name) {
            None if new_f.required && !has_new_optional_ancestor(name, old_fields, new_fields) => {
                ctx.push_op(
                    op,
                    Some(name),
                    ChangeKind::Breaking,
                    format!("req:{op_key}:{media}:{name}:req_added"),
                    format!("Required request field `{name}` added to `{op_key}`"),
                    "absent",
                    format!("required {name}: {}", new_f.field_type),
                )
            }
            None => ctx.push_op(
                op,
                Some(name),
                ChangeKind::Additive,
                format!("req:{op_key}:{media}:{name}:opt_added"),
                format!("Optional request field `{name}` added to `{op_key}`"),
                "absent",
                format!("optional {name}: {}", new_f.field_type),
            ),
            Some(old_f) => {
                if !old_f.required && new_f.required {
                    ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Breaking,
                        format!("req:{op_key}:{media}:{name}:became_req"),
                        format!("Request field `{name}` on `{op_key}` became required"),
                        "required: false",
                        "required: true",
                    );
                }
                if old_f.field_type != new_f.field_type {
                    ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Breaking,
                        format!("req:{op_key}:{media}:{name}:type"),
                        format!(
                            "Request field `{name}` on `{op_key}` changed type from `{}` to `{}`",
                            old_f.field_type, new_f.field_type
                        ),
                        old_f.field_type.clone(),
                        new_f.field_type.clone(),
                    );
                }
                if new_f.format.is_some() && new_f.format != old_f.format {
                    ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Breaking,
                        format!("req:{op_key}:{media}:{name}:format"),
                        format!(
                            "Request field `{name}` on `{op_key}` changed format from {:?} to {:?}",
                            old_f.format, new_f.format
                        ),
                        format!("{:?}", old_f.format),
                        format!("{:?}", new_f.format),
                    );
                }
                match (&old_f.enum_values, &new_f.enum_values) {
                    (None, Some(new_vals)) => ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Breaking,
                        format!("req:{op_key}:{media}:{name}:enum:restricted"),
                        format!("Request field `{name}` on `{op_key}` is now restricted to an enum"),
                        "unrestricted",
                        format!("enum {new_vals:?}"),
                    ),
                    (Some(old_vals), Some(new_vals)) => {
                        for removed_val in old_vals.difference(new_vals) {
                            ctx.push_op(
                                op,
                                Some(removed_val),
                                ChangeKind::Breaking,
                                format!("req:{op_key}:{media}:{name}:enum:{removed_val}"),
                                format!(
                                    "Enum value `{removed_val}` removed from request field `{name}` on `{op_key}`"
                                ),
                                format!("enum includes `{removed_val}`"),
                                "enum value removed",
                            );
                        }
                    }
                    _ => {}
                }
                if !old_f.deprecated && new_f.deprecated {
                    ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Deprecation,
                        format!("req:{op_key}:{media}:{name}:deprecated"),
                        format!("Request field `{name}` on `{op_key}` is deprecated"),
                        "deprecated: false",
                        "deprecated: true",
                    );
                }
            }
        }
    }
    for (name, old_f) in old_fields {
        if !new_fields.contains_key(name) {
            ctx.push_op(
                op,
                Some(name),
                ChangeKind::Breaking,
                format!("req:{op_key}:{media}:{name}:removed"),
                format!("Request field `{name}` removed from `{op_key}`"),
                format!("{name}: {}", old_f.field_type),
                "removed",
            );
        }
    }
}

fn diff_response_fields(
    ctx: &mut DiffCtx<'_>,
    op: &Operation,
    status: &str,
    old_fields: &BTreeMap<String, Field>,
    new_fields: &BTreeMap<String, Field>,
) {
    let op_key = format!("{} {}", op.method, op.path);
    for (name, old_f) in old_fields {
        match new_fields.get(name) {
            None => ctx.push_op(
                op,
                Some(name),
                ChangeKind::Breaking,
                format!("resp:{op_key}:{status}:{name}:removed"),
                format!("Response field `{name}` removed from `{op_key}` ({status})"),
                format!("{name}: {}", old_f.field_type),
                "removed",
            ),
            Some(new_f) => {
                if old_f.field_type != new_f.field_type {
                    ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Breaking,
                        format!("resp:{op_key}:{status}:{name}:type"),
                        format!(
                            "Response field `{name}` on `{op_key}` changed type from `{}` to `{}`",
                            old_f.field_type, new_f.field_type
                        ),
                        old_f.field_type.clone(),
                        new_f.field_type.clone(),
                    );
                }
                if !old_f.nullable && new_f.nullable {
                    ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Breaking,
                        format!("resp:{op_key}:{status}:{name}:nullable"),
                        format!("Response field `{name}` on `{op_key}` became nullable"),
                        "nullable: false",
                        "nullable: true",
                    );
                }
                if !old_f.deprecated && new_f.deprecated {
                    ctx.push_op(
                        op,
                        Some(name),
                        ChangeKind::Deprecation,
                        format!("resp:{op_key}:{status}:{name}:deprecated"),
                        format!("Response field `{name}` on `{op_key}` is deprecated"),
                        "deprecated: false",
                        "deprecated: true",
                    );
                }
            }
        }
    }
}

fn op_targets(op: &Operation, extra: Option<&str>) -> Vec<String> {
    let mut targets = Vec::new();
    // Static path prefix (before first `{param}`) is the most reliable grep target.
    let static_path = op
        .path
        .split('{')
        .next()
        .unwrap_or(&op.path)
        .trim_end_matches('/');
    if !static_path.is_empty() && static_path != "/" {
        targets.push(static_path.to_string());
    }
    if op.path != static_path {
        targets.push(op.path.clone());
    }
    if let Some(op_id) = &op.operation_id
        && !op_id.is_empty()
    {
        targets.push(op_id.clone());
    }
    if let Some(extra) = extra
        && !extra.is_empty()
        && !targets.iter().any(|t| t == extra)
    {
        targets.push(extra.to_string());
    }
    targets
}

fn resolve_ref<'a>(doc: &'a Value, value: &'a Value, depth: usize) -> &'a Value {
    if depth >= 16 {
        return value;
    }
    let Some(pointer) = value
        .as_object()
        .and_then(|o| o.get("$ref"))
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix('#'))
    else {
        return value;
    };
    match doc.pointer(pointer) {
        Some(target) => resolve_ref(doc, target, depth + 1),
        None => value,
    }
}

const MAX_SCHEMA_VISITS: usize = 256;

fn extract_object_fields(doc: &Value, raw_schema: &Value, depth: usize) -> BTreeMap<String, Field> {
    let mut visits = 0usize;
    let mut visiting = BTreeSet::new();
    let (mut fields, required) =
        extract_object_fields_inner(doc, raw_schema, depth, &mut visits, &mut visiting);
    for req in required {
        if let Some(f) = fields.get_mut(&req) {
            f.required = true;
        }
    }
    fields
}

fn extract_object_fields_inner(
    doc: &Value,
    raw_schema: &Value,
    depth: usize,
    visits: &mut usize,
    visiting: &mut BTreeSet<String>,
) -> (BTreeMap<String, Field>, BTreeSet<String>) {
    let mut fields = BTreeMap::new();
    let mut all_required = BTreeSet::new();
    if depth >= 10 || *visits >= MAX_SCHEMA_VISITS {
        return (fields, all_required);
    }
    *visits += 1;

    let ref_ptr = raw_schema
        .as_object()
        .and_then(|o| o.get("$ref"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(ref ptr) = ref_ptr
        && !visiting.insert(ptr.clone())
    {
        return (fields, all_required);
    }

    let schema = resolve_ref(doc, raw_schema, 0);
    let Some(obj) = schema.as_object() else {
        if let Some(ptr) = ref_ptr {
            visiting.remove(&ptr);
        }
        return (fields, all_required);
    };
    if let Some(all_of) = obj.get("allOf").and_then(Value::as_array) {
        for sub in all_of {
            if *visits >= MAX_SCHEMA_VISITS {
                break;
            }
            let (sub_fields, sub_req) =
                extract_object_fields_inner(doc, sub, depth + 1, visits, visiting);
            fields.extend(sub_fields);
            all_required.extend(sub_req);
        }
    }
    for req in obj
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        all_required.insert(req.to_string());
    }
    if let Some(items_raw) = obj.get("items") {
        let item_prop = resolve_ref(doc, items_raw, 0);
        fields.insert("[]".into(), field_from_schema(item_prop, false));
        let (child_fields, _) =
            extract_object_fields_inner(doc, items_raw, depth + 1, visits, visiting);
        for (ck, cv) in child_fields {
            fields.insert(format!("[].{ck}"), cv);
        }
    }
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        for (name, prop_raw) in props {
            let prop = resolve_ref(doc, prop_raw, 0);
            fields.insert(
                name.clone(),
                field_from_schema(prop, all_required.contains(name.as_str())),
            );
            // Flatten nested object properties (`customer.id`) and array item schemas (`items[]`, `items[].id`).
            if prop.get("properties").is_some() || prop.get("allOf").is_some() {
                let (child_fields, _) =
                    extract_object_fields_inner(doc, prop_raw, depth + 1, visits, visiting);
                for (ck, cv) in child_fields {
                    fields.insert(format!("{name}.{ck}"), cv);
                }
            }
            if let Some(items_raw) = prop.get("items") {
                let item_prop = resolve_ref(doc, items_raw, 0);
                fields.insert(format!("{name}[]"), field_from_schema(item_prop, false));
                if item_prop.get("properties").is_some() || item_prop.get("allOf").is_some() {
                    let (child_fields, _) =
                        extract_object_fields_inner(doc, items_raw, depth + 1, visits, visiting);
                    for (ck, cv) in child_fields {
                        fields.insert(format!("{name}[].{ck}"), cv);
                    }
                }
            }
        }
    }
    for req in &all_required {
        if let Some(f) = fields.get_mut(req) {
            f.required = true;
        }
    }
    if let Some(ptr) = ref_ptr {
        visiting.remove(&ptr);
    }
    (fields, all_required)
}

fn field_from_schema(prop: &Value, required: bool) -> Field {
    let nullable = prop
        .get("nullable")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || prop
            .get("type")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("null")));
    Field {
        required,
        nullable,
        deprecated: prop
            .get("deprecated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        field_type: schema_type(prop),
        format: prop
            .get("format")
            .and_then(Value::as_str)
            .map(str::to_string),
        enum_values: extract_enum(prop),
    }
}

fn security_narrowed(old: &BTreeSet<SecurityGroup>, new: &BTreeSet<SecurityGroup>) -> bool {
    if new.is_empty() {
        return false;
    }
    if old.is_empty() {
        return true;
    }
    old.iter().any(|old_group| {
        !new.iter().any(|new_group| {
            new_group.iter().all(|(scheme, new_scopes)| {
                old_group
                    .get(scheme)
                    .is_some_and(|old_scopes| new_scopes.is_subset(old_scopes))
            })
        })
    })
}

fn schema_type(schema: &Value) -> String {
    match schema.get("type") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| *s != "null")
                .collect();
            if parts.is_empty() {
                "null".into()
            } else {
                parts.join("|")
            }
        }
        _ if schema.get("properties").is_some() => "object".into(),
        _ if schema.get("items").is_some() => "array".into(),
        _ => "any".into(),
    }
}

fn extract_enum(schema: &Value) -> Option<BTreeSet<String>> {
    let arr = schema.get("enum")?.as_array()?;
    Some(
        arr.iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
    )
}

fn extract_security(val: Option<&Value>) -> BTreeSet<SecurityGroup> {
    val.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|obj| {
            obj.iter()
                .map(|(scheme, scopes)| {
                    let set: BTreeSet<String> = scopes
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    (scheme.clone(), set)
                })
                .collect()
        })
        .collect()
}

fn extract_security_schemes(doc: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let schemes = doc
        .pointer("/components/securitySchemes")
        .or_else(|| doc.get("securityDefinitions"))
        .and_then(Value::as_object);
    if let Some(map) = schemes {
        for (name, raw) in map {
            let s = resolve_ref(doc, raw, 0);
            let kind = s.get("type").and_then(Value::as_str).unwrap_or("unknown");
            let scheme = s.get("scheme").and_then(Value::as_str).unwrap_or("");
            let loc = s.get("in").and_then(Value::as_str).unwrap_or("");
            out.insert(name.clone(), format!("{kind}:{scheme}:{loc}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_SPEC: &str = r#"
openapi: "3.0.3"
info:
  title: Billing API
  version: "1.0"
paths:
  /v1/charges:
    post:
      operationId: createCharge
      description: Creates a charge
      requestBody:
        content:
          application/json:
            schema:
              type: object
              required: [amount]
              properties:
                amount: { type: integer }
                currency: { type: string, enum: [usd, eur, gbp] }
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                type: object
                properties:
                  id: { type: string }
                  source: { type: string }
  /v1/tokens:
    post:
      operationId: createToken
      responses:
        "200": { description: ok }
"#;

    #[test]
    fn cosmetic_changes_emit_zero_diffs() {
        let old = parse_openapi(BASE_SPEC).unwrap();
        let cosmetic = BASE_SPEC.replace("Creates a charge", "Creates a brand new billing charge!");
        let new = parse_openapi(&cosmetic).unwrap();
        assert_eq!(
            diff_openapi("stripe", "openapi", &old, &new, 100, false),
            DiffOutcome::Changes(Vec::new())
        );
    }

    #[test]
    fn detects_breaking_changes_deprecations_and_sunsets() {
        let old = parse_openapi(BASE_SPEC).unwrap();
        let updated = r#"
openapi: "3.0.3"
info: { title: Billing API, version: "2.0" }
paths:
  /v1/charges:
    post:
      operationId: createCharge
      requestBody:
        content:
          application/json:
            schema:
              type: object
              required: [amount, idempotency_key]
              properties:
                amount: { type: string }
                currency: { type: string, enum: [usd, eur] }
                idempotency_key: { type: string }
      responses:
        "200":
          content:
            application/json:
              schema:
                type: object
                properties:
                  id: { type: string, nullable: true }
  /v1/tokens:
    post:
      operationId: createToken
      deprecated: true
      x-sunset: "2027-06-01"
      responses:
        "200": { description: ok }
"#;
        let new = parse_openapi(updated).unwrap();
        let DiffOutcome::Changes(changes) =
            diff_openapi("stripe", "openapi", &old, &new, 100, false)
        else {
            panic!("expected changes");
        };
        let summaries: Vec<&str> = changes.iter().map(|c| c.summary.as_str()).collect();
        assert!(summaries.iter().any(|s| s.contains("idempotency_key")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("amount") && s.contains("changed type")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("gbp")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("source") && s.contains("removed")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("id") && s.contains("nullable")), "{summaries:?}");
        let dep = changes.iter().find(|c| c.kind == ChangeKind::Deprecation).unwrap();
        assert_eq!(dep.sunset_date.as_deref(), Some("2027-06-01"));
    }

    #[test]
    fn circuit_breaker_holds_sudden_fifty_percent_drop() {
        let old = parse_openapi(
            r#"{
              "openapi": "3.0.0",
              "paths": {
                "/a": { "get": { "responses": { "200": {} } } },
                "/b": { "get": { "responses": { "200": {} } } },
                "/c": { "get": { "responses": { "200": {} } } },
                "/d": { "get": { "responses": { "200": {} } } }
              }
            }"#,
        )
        .unwrap();
        let truncated = parse_openapi(
            r#"{
              "openapi": "3.0.0",
              "paths": {
                "/a": { "get": { "responses": { "200": {} } } }
              }
            }"#,
        )
        .unwrap();
        match diff_openapi("stripe", "openapi", &old, &truncated, 100, false) {
            DiffOutcome::SuspiciousDrop(drop) => {
                assert_eq!(drop.before_operations, 4);
                assert_eq!(drop.after_operations, 1);
            }
            other => panic!("expected SuspiciousDrop, got {other:?}"),
        }
        // force_confirm = true bypasses the breaker once a human confirms.
        match diff_openapi("stripe", "openapi", &old, &truncated, 100, true) {
            DiffOutcome::Changes(changes) => assert_eq!(changes.len(), 3),
            other => panic!("expected Changes, got {other:?}"),
        }
    }

    #[test]
    fn cyclic_all_of_ref_terminates_fast() {
        let evil = r##"{
          "openapi": "3.0.3",
          "paths": {
            "/boom": {
              "post": {
                "requestBody": {
                  "content": {
                    "application/json": { "schema": { "$ref": "#/components/schemas/Loop" } }
                  }
                },
                "responses": { "200": {} }
              }
            }
          },
          "components": {
            "schemas": {
              "Loop": {
                "allOf": [
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" },
                  { "$ref": "#/components/schemas/Loop" }
                ],
                "properties": { "id": { "type": "string" } }
              }
            }
          }
        }"##;
        let spec = parse_openapi(evil).unwrap();
        assert_eq!(spec.operations.len(), 1);
    }

    #[test]
    fn detects_allof_outer_required_removed_fields_enum_restriction_and_dropped_auth() {
        let old = parse_openapi(
            r##"{
              "openapi": "3.0.3",
              "paths": {
                "/v1/pay": {
                  "post": {
                    "security": [{ "apiKey": [] }, { "oauth2": [] }],
                    "parameters": [
                      { "name": "trace_id", "in": "header", "required": false, "schema": { "type": "string" } }
                    ],
                    "requestBody": {
                      "content": {
                        "application/json": {
                          "schema": {
                            "allOf": [{ "$ref": "#/components/schemas/Base" }]
                          }
                        }
                      }
                    },
                    "responses": { "200": {} }
                  }
                }
              },
              "components": {
                "schemas": {
                  "Base": {
                    "type": "object",
                    "properties": {
                      "amount": { "type": "integer" },
                      "currency": { "type": "string" },
                      "legacy_note": { "type": "string" }
                    }
                  }
                }
              }
            }"##,
        )
        .unwrap();
        let new = parse_openapi(
            r##"{
              "openapi": "3.0.3",
              "paths": {
                "/v1/pay": {
                  "post": {
                    "security": [{ "oauth2": [] }],
                    "parameters": [],
                    "requestBody": {
                      "content": {
                        "application/json": {
                          "schema": {
                            "allOf": [{ "$ref": "#/components/schemas/BaseNew" }],
                            "required": ["amount"]
                          }
                        }
                      }
                    },
                    "responses": { "200": {} }
                  }
                }
              },
              "components": {
                "schemas": {
                  "BaseNew": {
                    "type": "object",
                    "properties": {
                      "amount": { "type": "integer" },
                      "currency": { "type": "string", "enum": ["usd", "eur"] }
                    }
                  }
                }
              }
            }"##,
        )
        .unwrap();
        let DiffOutcome::Changes(changes) =
            diff_openapi("api", "OpenAPI", &old, &new, 100, false)
        else {
            panic!("expected changes");
        };
        let summaries: Vec<&str> = changes.iter().map(|c| c.summary.as_str()).collect();
        assert!(summaries.iter().any(|s| s.contains("amount") && s.contains("required")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("legacy_note") && s.contains("removed")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("currency") && s.contains("enum")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("trace_id") && s.contains("removed")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("Auth requirements changed")), "{summaries:?}");
    }

    #[test]
    fn detects_nested_array_required_body_format_scope_and_ignores_relaxed_enum() {
        let old = parse_openapi(
            r##"{
              "openapi": "3.0.3",
              "paths": {
                "/v1/orders": {
                  "post": {
                    "security": [{ "oauth2": ["read"] }],
                    "requestBody": {
                      "required": false,
                      "content": {
                        "application/json": {
                          "schema": {
                            "type": "object",
                            "properties": {
                              "code": { "type": "string", "enum": ["a", "b"] },
                              "ref_id": { "type": "string" },
                              "customer": {
                                "type": "object",
                                "properties": { "id": { "type": "string" } }
                              },
                              "items": {
                                "type": "array",
                                "items": { "type": "integer" }
                              }
                            }
                          }
                        }
                      }
                    },
                    "responses": {
                      "200": {
                        "content": {
                          "application/json": {
                            "schema": {
                              "type": "object",
                              "properties": {
                                "customer": {
                                  "type": "object",
                                  "properties": { "id": { "type": "string" } }
                                }
                              }
                            }
                          }
                        }
                      }
                    }
                  }
                }
              }
            }"##,
        )
        .unwrap();
        let new = parse_openapi(
            r##"{
              "openapi": "3.0.3",
              "paths": {
                "/v1/orders": {
                  "post": {
                    "security": [{ "oauth2": ["write"] }],
                    "requestBody": {
                      "required": true,
                      "content": {
                        "application/json": {
                          "schema": {
                            "type": "object",
                            "properties": {
                              "code": { "type": "string" },
                              "ref_id": { "type": "string", "format": "uuid" },
                              "customer": {
                                "type": "object",
                                "required": ["email"],
                                "properties": { "id": { "type": "string" }, "email": { "type": "string" } }
                              },
                              "items": {
                                "type": "array",
                                "items": { "type": "string" }
                              }
                            }
                          }
                        }
                      }
                    },
                    "responses": {
                      "200": {
                        "content": {
                          "application/json": {
                            "schema": {
                              "type": "object",
                              "properties": {
                                "customer": {
                                  "type": "object",
                                  "properties": {}
                                }
                              }
                            }
                          }
                        }
                      }
                    }
                  }
                }
              }
            }"##,
        )
        .unwrap();
        let DiffOutcome::Changes(changes) =
            diff_openapi("api", "OpenAPI", &old, &new, 100, false)
        else {
            panic!("expected changes");
        };
        let summaries: Vec<&str> = changes.iter().map(|c| c.summary.as_str()).collect();
        assert!(summaries.iter().any(|s| s.contains("Request body") && s.contains("required")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("ref_id") && s.contains("format")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("customer.email") && s.contains("Required")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("items[]") && s.contains("changed type")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("customer.id") && s.contains("removed")), "{summaries:?}");
        assert!(summaries.iter().any(|s| s.contains("Auth requirements changed")), "{summaries:?}");
        // Relaxed enum (`code`: enum [a, b] -> unrestricted string) must NOT emit a breaking alert!
        assert!(!summaries.iter().any(|s| s.contains("code")), "relaxed enum falsely alerted: {summaries:?}");
    }

    #[test]
    fn adding_optional_object_or_array_with_required_children_is_additive_not_breaking() {
        let old = parse_openapi(
            r#"{
              "openapi": "3.0.3",
              "paths": {
                "/v1/orders": {
                  "post": {
                    "requestBody": {
                      "required": true,
                      "content": {
                        "application/json": {
                          "schema": {
                            "type": "object",
                            "required": ["amount"],
                            "properties": {
                              "amount": { "type": "integer" },
                              "existing_meta": {
                                "type": "object",
                                "properties": { "tag": { "type": "string" } }
                              }
                            }
                          }
                        }
                      }
                    },
                    "responses": { "200": {} }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        let new = parse_openapi(
            r#"{
              "openapi": "3.0.3",
              "paths": {
                "/v1/orders": {
                  "post": {
                    "requestBody": {
                      "required": true,
                      "content": {
                        "application/json": {
                          "schema": {
                            "type": "object",
                            "required": ["amount"],
                            "properties": {
                              "amount": { "type": "integer" },
                              "customer": {
                                "type": "object",
                                "required": ["id"],
                                "properties": {
                                  "id": { "type": "string" }
                                }
                              },
                              "items": {
                                "type": "array",
                                "items": {
                                  "type": "object",
                                  "required": ["sku"],
                                  "properties": { "sku": { "type": "string" } }
                                }
                              },
                              "existing_meta": {
                                "type": "object",
                                "required": ["owner"],
                                "properties": {
                                  "tag": { "type": "string" },
                                  "owner": { "type": "string" }
                                }
                              }
                            }
                          }
                        }
                      }
                    },
                    "responses": { "200": {} }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        let DiffOutcome::Changes(changes) =
            diff_openapi("api", "OpenAPI", &old, &new, 100, false)
        else {
            panic!("expected changes");
        };
        let breaking: Vec<&str> = changes
            .iter()
            .filter(|c| c.kind == ChangeKind::Breaking)
            .map(|c| c.summary.as_str())
            .collect();
        // Brand-new optional `customer.id` and `items[].sku` must NOT be breaking!
        assert!(
            !breaking.iter().any(|s| s.contains("customer.id") || s.contains("items[].sku")),
            "optional object/array children falsely flagged as breaking: {breaking:?}"
        );
        // Existing object `existing_meta` gaining required `owner` MUST still be breaking!
        assert!(
            breaking.iter().any(|s| s.contains("existing_meta.owner")),
            "expected existing_meta.owner breaking change: {breaking:?}"
        );
    }
}
