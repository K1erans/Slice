//! Tear model: `.github/slice-apis.yml` YAML round-tripping, org-to-repo inheritance, repo glob filtering,
//! opt-out disabling, preset expansion, and broken-file isolation (`slice_core::api_bot::{manifest, inherit}`).

use serde::{Deserialize, Serialize};
use slice_core::api_bot::{
    ApiEntry, ApiRegistry, ApiSource, NotifyLevel, Origin, RegistryFile, content_hash,
    parse_registry, resolve, to_yaml,
};
use std::collections::BTreeSet;
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const REPOS: &[&str] = &["acme/billing-api", "acme/billing-archive", "acme/marketing"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    SetOrgApi { id: String, preset: Option<String>, scoped_globs: bool },
    SetRepoOverride { id: String, disabled: bool, with_pin: bool },
    AddRepoLocal { id: String },
    BreakOrg,
    FixOrg,
    BreakRepo,
    FixRepo,
    SwitchRepo { idx: usize },
    VerifyInvariants,
}

struct InheritApp {
    org: ApiRegistry,
    repo: ApiRegistry,
    org_broken: bool,
    repo_broken: bool,
    repo_name: String,
}

struct Model;

impl Host for Model {
    type App = InheritApp;
    type Action = Action;
    type Reply = ();
    type Snap = (usize, bool, bool);

    fn open(&self, _: &HostCtx) -> Result<InheritApp, Failure> {
        Ok(InheritApp {
            org: ApiRegistry::default(),
            repo: ApiRegistry::default(),
            org_broken: false,
            repo_broken: false,
            repo_name: REPOS[0].to_string(),
        })
    }

    fn act(&self, app: &mut InheritApp, a: Action, ctx: &HostCtx) -> Result<(), Failure> {
        match a {
            Action::SetOrgApi {
                id,
                preset,
                scoped_globs,
            } => {
                let repos = if scoped_globs {
                    vec!["billing-*".into(), "!*-archive".into()]
                } else {
                    vec![]
                };
                let sources = if preset.is_some() {
                    vec![]
                } else {
                    vec![ApiSource::Openapi(format!(
                        "https://api.{id}.example/openapi.json"
                    ))]
                };
                let entry = ApiEntry {
                    id: id.clone(),
                    name: Some(id.to_uppercase()),
                    preset,
                    pin: None,
                    scope: vec![],
                    notify: Some(NotifyLevel::BreakingAndDeprecations),
                    auto_issue: Some(true),
                    disabled: false,
                    repos,
                    sources,
                    auth_env: None,
                };
                upsert(&mut app.org, entry);
            }
            Action::SetRepoOverride {
                id,
                disabled,
                with_pin,
            } => {
                let entry = ApiEntry {
                    id: id.clone(),
                    name: None,
                    preset: None,
                    pin: with_pin.then(|| "2025-03-31.basil".into()),
                    scope: vec!["src/**".into()],
                    notify: None,
                    auto_issue: Some(true),
                    disabled,
                    repos: vec![],
                    sources: vec![],
                    auth_env: None,
                };
                upsert(&mut app.repo, entry);
            }
            Action::AddRepoLocal { id } => {
                let entry = ApiEntry {
                    id: id.clone(),
                    name: Some(format!("Repo {id}")),
                    preset: None,
                    pin: None,
                    scope: vec![],
                    notify: Some(NotifyLevel::All),
                    auto_issue: Some(false),
                    disabled: false,
                    repos: vec![],
                    sources: vec![ApiSource::Openapi(format!(
                        "https://local.{id}.example/spec.yaml"
                    ))],
                    auth_env: Some("PARTNER_KEY".into()),
                };
                upsert(&mut app.repo, entry);
            }
            Action::BreakOrg => app.org_broken = true,
            Action::FixOrg => app.org_broken = false,
            Action::BreakRepo => app.repo_broken = true,
            Action::FixRepo => app.repo_broken = false,
            Action::SwitchRepo { idx } => app.repo_name = REPOS[idx % REPOS.len()].to_string(),
            Action::VerifyInvariants => {}
        }

        // Check YAML round-trip + content_hash stability for both valid registries
        for (label, reg) in [("org", &app.org), ("repo", &app.repo)] {
            let yaml = to_yaml(reg);
            let parsed = parse_registry(&yaml).map_err(|e| {
                Failure::assert(
                    "yaml-roundtrip-parse",
                    format!("{label} to_yaml failed to parse at line {}: {}\n{yaml}", e.line, e.message),
                )
            })?;
            if &parsed != reg {
                return Err(Failure::assert(
                    "yaml-roundtrip-exact",
                    format!("{label} round-trip mismatch:\nbefore={reg:?}\nafter={parsed:?}"),
                ));
            }
            let yaml2 = to_yaml(&parsed);
            if content_hash(&yaml) != content_hash(&yaml2) {
                return Err(Failure::assert(
                    "yaml-hash-stable",
                    format!("{label} content_hash drifted across round-trip"),
                ));
            }
        }

        let org_file = if app.org_broken {
            RegistryFile::Broken(parse_registry("version: 99\n").unwrap_err())
        } else if app.org.apis.is_empty() {
            RegistryFile::Missing
        } else {
            RegistryFile::Loaded(app.org.clone())
        };
        let repo_file = if app.repo_broken {
            RegistryFile::Broken(parse_registry("version: 99\n").unwrap_err())
        } else if app.repo.apis.is_empty() {
            RegistryFile::Missing
        } else {
            RegistryFile::Loaded(app.repo.clone())
        };

        let resolved = resolve(&org_file, &repo_file, &app.repo_name, Origin::Repo);

        // Planted bug check
        let apis = if ctx.bug.as_deref() == Some("ignore-disabled") && !app.repo_broken {
            let mut v = resolved.apis.clone();
            if let Some(d) = app.repo.apis.iter().find(|a| a.disabled)
                && let Some(first) = v.first().cloned()
            {
                let mut bad = first;
                bad.id = d.id.clone();
                v.push(bad);
            }
            v
        } else {
            resolved.apis.clone()
        };

        // 1. Unique IDs
        let mut seen = BTreeSet::new();
        for a in &apis {
            if !seen.insert(a.id.clone()) {
                return Err(Failure::assert(
                    "no-duplicate-resolved-ids",
                    format!("duplicate resolved id {}", a.id),
                ));
            }
            if a.preset.is_some() && a.sources.is_empty() {
                return Err(Failure::assert(
                    "preset-expanded",
                    format!("preset {:?} expanded to 0 sources", a.preset),
                ));
            }
        }

        // 2. Disabled repo override never resolves
        if !app.repo_broken {
            for entry in &app.repo.apis {
                if entry.disabled && apis.iter().any(|a| a.id == entry.id) {
                    return Err(Failure::assert(
                        "disabled-never-resolved",
                        format!("disabled api `{}` appeared in resolved list", entry.id),
                    ));
                }
            }
        }

        // 3. Broken org file must warn AND still resolve standalone repo APIs
        if app.org_broken && !app.repo_broken {
            if resolved.warnings.is_empty() {
                return Err(Failure::assert(
                    "broken-org-warns",
                    "broken org file emitted no warning",
                ));
            }
            for entry in &app.repo.apis {
                if !entry.disabled
                    && (!entry.sources.is_empty() || entry.preset.is_some())
                    && !apis.iter().any(|a| a.id == entry.id)
                {
                    return Err(Failure::assert(
                        "broken-org-never-blocks-repo",
                        format!("repo api `{}` dropped when org file was broken", entry.id),
                    ));
                }
            }
        }

        // 4. Org glob filter (`billing-*`, `!*-archive`) honored
        if !app.org_broken && !app.repo_broken {
            for org_api in &app.org.apis {
                if !org_api.repos.is_empty() {
                    let repo_defines_own = app.repo.apis.iter().any(|r| {
                        r.id == org_api.id
                            && !r.disabled
                            && (!r.sources.is_empty() || r.preset.is_some())
                    });
                    let should_match_org = app.repo_name == "acme/billing-api";
                    let is_disabled = app
                        .repo
                        .apis
                        .iter()
                        .any(|r| r.id == org_api.id && r.disabled);
                    let present = apis.iter().any(|a| a.id == org_api.id);
                    if !should_match_org && !repo_defines_own && present {
                        return Err(Failure::assert(
                            "glob-filter-honored",
                            format!(
                                "org api `{}` with billing-* / !*-archive leaked into {}",
                                org_api.id, app.repo_name
                            ),
                        ));
                    }
                    if should_match_org && !is_disabled && !present {
                        return Err(Failure::assert(
                            "glob-filter-includes",
                            format!(
                                "org api `{}` missing from matching repo {}",
                                org_api.id, app.repo_name
                            ),
                        ));
                    }
                }
            }
        }

        Ok(())
    }

    fn observe(&self, app: &InheritApp, _: &HostCtx) -> Option<(usize, bool, bool)> {
        Some((app.org.apis.len() + app.repo.apis.len(), app.org_broken, app.repo_broken))
    }
}

fn upsert(reg: &mut ApiRegistry, entry: ApiEntry) {
    if let Some(pos) = reg.apis.iter().position(|a| a.id == entry.id) {
        reg.apis[pos] = entry;
    } else {
        reg.apis.push(entry);
    }
}

impl Test for Model {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "ab-inherit".into(),
            description: Some("Manifest YAML round-trip, org inheritance, globs, and broken-file isolation".into()),
            max_steps: Some(14),
            hosts: vec!["reg".into()],
            bug: Some("ignore-disabled".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("reg", Model)
    }

    fn state(&self) {}

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Action>> {
        vec![
            Choice::exact(Action::SetOrgApi {
                id: "stripe".into(),
                preset: Some("stripe".into()),
                scoped_globs: true,
            }),
            Choice::exact(Action::SetOrgApi {
                id: "openai".into(),
                preset: Some("openai".into()),
                scoped_globs: false,
            }),
            Choice::exact(Action::SetOrgApi {
                id: "partner".into(),
                preset: None,
                scoped_globs: true,
            }),
            Choice::exact(Action::SetRepoOverride {
                id: "stripe".into(),
                disabled: true,
                with_pin: false,
            }),
            Choice::exact(Action::SetRepoOverride {
                id: "stripe".into(),
                disabled: false,
                with_pin: true,
            }),
            Choice::exact(Action::AddRepoLocal {
                id: "custom-pay".into(),
            }),
            Choice::exact(Action::BreakOrg),
            Choice::exact(Action::FixOrg),
            Choice::exact(Action::BreakRepo),
            Choice::exact(Action::FixRepo),
            Choice::exact(Action::SwitchRepo { idx: 0 }),
            Choice::exact(Action::SwitchRepo { idx: 1 }),
            Choice::exact(Action::SwitchRepo { idx: 2 }),
            Choice::exact(Action::VerifyInvariants),
        ]
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("reg", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Model)]).unwrap();
}
