//! Org-wide (`<org>/.github`) + repository manifest inheritance, preset expansion, and broken-file isolation.

use crate::api_bot::manifest::{
    ApiEntry, ApiRegistry, ApiSource, DEFAULT_POLL_HOURS, NotifyLevel,
};
use crate::api_bot::presets::find_preset;
use crate::rules::ParseError;
use crate::rules::glob::glob_ignoring_case;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The state of one `.github/slice-apis.yml` file (org-wide or per-repo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryFile {
    Missing,
    Loaded(ApiRegistry),
    Broken(ParseError),
}

/// Where a resolved API definition originated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Org,
    OrgOverriddenByRepo,
    Repo,
    Local,
}

/// One effective API configuration after merging `<org>/.github`, repo overrides, and built-in presets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedApi {
    pub id: String,
    pub name: String,
    pub origin: Origin,
    pub preset: Option<String>,
    pub pin: Option<String>,
    pub scope: Vec<String>,
    pub notify: NotifyLevel,
    pub auto_issue: bool,
    pub sources: Vec<ApiSource>,
    pub auth_env: Option<String>,
}

/// Non-fatal warnings surfaced while resolving org + repo registries (e.g. a broken org file).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveWarning {
    pub file: String,
    pub message: String,
}

/// The effective resolved API list for one repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRegistry {
    pub poll_interval_hours: u32,
    pub auto_issue: bool,
    pub apis: Vec<ResolvedApi>,
    pub warnings: Vec<ResolveWarning>,
}

/// BLAKE3 hex hash of a manifest file's contents, used to track user approval when shared files change.
pub fn content_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// Resolves the effective APIs for `repo_short_name` (e.g. `"billing-api"` or `"acme/billing-api"`) by combining an
/// optional `<org>/.github` registry with the repository's own registry (`repo_origin` is [`Origin::Repo`] or
/// [`Origin::Local`]).
///
/// A broken org file is isolated: its error is returned in `warnings`, and valid repo entries still resolve.
pub fn resolve(
    org: &RegistryFile,
    repo: &RegistryFile,
    repo_name: &str,
    repo_origin: Origin,
) -> ResolvedRegistry {
    let mut warnings = Vec::new();
    let short_name = repo_name.rsplit('/').next().unwrap_or(repo_name);

    let (org_poll, org_auto, org_apis): (Option<u32>, Option<bool>, Vec<&ApiEntry>) = match org {
        RegistryFile::Missing => (None, None, Vec::new()),
        RegistryFile::Broken(err) => {
            warnings.push(ResolveWarning {
                file: "<org>/.github/.github/slice-apis.yml".into(),
                message: err.to_string(),
            });
            (None, None, Vec::new())
        }
        RegistryFile::Loaded(reg) => (
            Some(reg.poll_interval_hours),
            Some(reg.auto_issue),
            reg.apis
                .iter()
                .filter(|a| !a.disabled && repo_matches(&a.repos, short_name, repo_name))
                .collect(),
        ),
    };

    let (repo_poll, repo_auto, repo_apis): (Option<u32>, Option<bool>, Vec<&ApiEntry>) = match repo
    {
        RegistryFile::Missing => (None, None, Vec::new()),
        RegistryFile::Broken(err) => {
            warnings.push(ResolveWarning {
                file: crate::api_bot::APIS_PATH.into(),
                message: err.to_string(),
            });
            (None, None, Vec::new())
        }
        RegistryFile::Loaded(reg) => (
            Some(reg.poll_interval_hours),
            Some(reg.auto_issue),
            reg.apis.iter().collect(),
        ),
    };

    let poll_interval_hours = repo_poll.or(org_poll).unwrap_or(DEFAULT_POLL_HOURS);
    let default_auto_issue = repo_auto.or(org_auto).unwrap_or(true);

    // Index repo entries by ID for override lookup.
    let mut repo_by_id: BTreeMap<&str, &ApiEntry> = BTreeMap::new();
    for entry in &repo_apis {
        repo_by_id.insert(entry.id.as_str(), *entry);
    }

    let mut apis = Vec::new();
    let mut handled = BTreeMap::new();

    for org_api in org_apis {
        if let Some(override_api) = repo_by_id.get(org_api.id.as_str()) {
            handled.insert(org_api.id.as_str(), ());
            if override_api.disabled {
                continue;
            }
            apis.push(merge_org_and_repo(org_api, override_api, default_auto_issue));
        } else {
            apis.push(expand_entry(org_api, Origin::Org, default_auto_issue));
        }
    }

    for repo_api in repo_apis {
        if handled.contains_key(repo_api.id.as_str()) || repo_api.disabled {
            continue;
        }
        if repo_api.preset.is_none() && repo_api.sources.is_empty() {
            warnings.push(ResolveWarning {
                file: crate::api_bot::APIS_PATH.into(),
                message: format!(
                    "Override `{}` has no preset or sources and did not match any org API for `{repo_name}`.",
                    repo_api.id
                ),
            });
            continue;
        }
        apis.push(expand_entry(repo_api, repo_origin, default_auto_issue));
    }

    ResolvedRegistry {
        poll_interval_hours,
        auto_issue: default_auto_issue,
        apis,
        warnings,
    }
}

/// Evaluates `repos` include/exclude patterns (e.g. `["billing-*", "!*-archive"]`). Empty matches every repository.
fn repo_matches(patterns: &[String], short_name: &str, full_name: &str) -> bool {
    if patterns.is_empty() {
        return true;
    }
    let has_positive = patterns.iter().any(|p| !p.starts_with('!'));
    let mut matched = !has_positive;
    for raw in patterns {
        if let Some(neg) = raw.strip_prefix('!') {
            if glob_ignoring_case(neg, short_name) || glob_ignoring_case(neg, full_name) {
                return false;
            }
        } else if glob_ignoring_case(raw, short_name) || glob_ignoring_case(raw, full_name) {
            matched = true;
        }
    }
    matched
}

fn expand_entry(entry: &ApiEntry, origin: Origin, default_auto_issue: bool) -> ResolvedApi {
    let preset_def = entry.preset.as_deref().and_then(find_preset);
    let mut sources = preset_def.map(|p| p.sources()).unwrap_or_default();
    for src in &entry.sources {
        if !sources.contains(src) {
            sources.push(src.clone());
        }
    }
    let name = entry
        .name
        .clone()
        .or_else(|| preset_def.map(|p| p.name.to_string()))
        .unwrap_or_else(|| entry.id.clone());

    ResolvedApi {
        id: entry.id.clone(),
        name,
        origin,
        preset: entry.preset.clone(),
        pin: entry.pin.clone(),
        scope: entry.scope.clone(),
        notify: entry.notify.unwrap_or_default(),
        auto_issue: entry.auto_issue.unwrap_or(default_auto_issue),
        sources,
        auth_env: entry.auth_env.clone(),
    }
}

fn merge_org_and_repo(
    org: &ApiEntry,
    repo: &ApiEntry,
    default_auto_issue: bool,
) -> ResolvedApi {
    let preset_slug = repo.preset.clone().or_else(|| org.preset.clone());
    let preset_def = preset_slug.as_deref().and_then(find_preset);
    let mut sources = preset_def.map(|p| p.sources()).unwrap_or_default();
    for src in org.sources.iter().chain(repo.sources.iter()) {
        if !sources.contains(src) {
            sources.push(src.clone());
        }
    }
    let name = repo
        .name
        .clone()
        .or_else(|| org.name.clone())
        .or_else(|| preset_def.map(|p| p.name.to_string()))
        .unwrap_or_else(|| org.id.clone());
    let scope = if repo.scope.is_empty() {
        org.scope.clone()
    } else {
        repo.scope.clone()
    };

    ResolvedApi {
        id: org.id.clone(),
        name,
        origin: Origin::OrgOverriddenByRepo,
        preset: preset_slug,
        pin: repo.pin.clone().or_else(|| org.pin.clone()),
        scope,
        notify: repo.notify.or(org.notify).unwrap_or_default(),
        auto_issue: repo
            .auto_issue
            .or(org.auto_issue)
            .unwrap_or(default_auto_issue),
        sources,
        auth_env: repo.auth_env.clone().or_else(|| org.auth_env.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_bot::parse_registry;

    #[test]
    fn org_inheritance_overrides_disabling_and_repo_globs() {
        let org = parse_registry(
            r#"
version: 1
apis:
  - id: stripe
    preset: stripe
    repos: ["billing-*", "!*-archive"]
  - id: openai
    preset: openai
  - id: resend
    preset: resend
"#,
        )
        .unwrap();
        let repo = parse_registry(
            r#"
version: 1
apis:
  - id: stripe
    pin: "2025-03-31.basil"
    scope: ["src/billing/**"]
  - id: openai
    disabled: true
  - id: local-partner
    sources:
      - openapi: https://partner.example/openapi.yaml
"#,
        )
        .unwrap();

        let res = resolve(
            &RegistryFile::Loaded(org.clone()),
            &RegistryFile::Loaded(repo),
            "acme/billing-api",
            Origin::Repo,
        );
        assert!(res.warnings.is_empty());
        let ids: Vec<&str> = res.apis.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["stripe", "resend", "local-partner"]);
        assert_eq!(res.apis[0].origin, Origin::OrgOverriddenByRepo);
        assert_eq!(res.apis[0].pin.as_deref(), Some("2025-03-31.basil"));
        assert!(!res.apis[0].sources.is_empty());

        // Excluded by `!*-archive`
        let archived = resolve(
            &RegistryFile::Loaded(org),
            &RegistryFile::Missing,
            "acme/billing-archive",
            Origin::Repo,
        );
        let ids: Vec<&str> = archived.apis.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["openai", "resend"]);
    }

    #[test]
    fn broken_org_file_warns_without_blocking_repo_apis() {
        let err = parse_registry("version: 99\n").unwrap_err();
        let repo = parse_registry("version: 1\napis:\n  - id: resend\n    preset: resend\n").unwrap();
        let res = resolve(
            &RegistryFile::Broken(err),
            &RegistryFile::Loaded(repo),
            "acme/app",
            Origin::Repo,
        );
        assert_eq!(res.warnings.len(), 1);
        assert_eq!(res.apis.len(), 1);
        assert_eq!(res.apis[0].id, "resend");
    }

    #[test]
    fn orphan_repo_override_for_excluded_org_api_warns_instead_of_leaking_ghost_api() {
        let org = parse_registry(
            "version: 1\napis:\n  - id: stripe\n    preset: stripe\n    repos: [\"billing-*\", \"!*-archive\"]\n",
        )
        .unwrap();
        let repo = parse_registry(
            "version: 1\napis:\n  - id: stripe\n    pin: \"2025-03-31.basil\"\n",
        )
        .unwrap();
        let res = resolve(
            &RegistryFile::Loaded(org),
            &RegistryFile::Loaded(repo),
            "acme/billing-archive",
            Origin::Repo,
        );
        assert!(res.apis.is_empty(), "excluded org api must not leak as 0-source ghost");
        assert_eq!(res.warnings.len(), 1);
        assert!(res.warnings[0].message.contains("stripe"));
    }
}
