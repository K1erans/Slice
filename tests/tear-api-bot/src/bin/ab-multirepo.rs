//! Tear model: multi-repo / multi-API edge cases in `slice-api`:
//! - Two repos registering DIFFERENT OpenAPI URLs under the SAME `api_id` (circuit breaker & `held_drops` isolation)
//! - Calling `confirm_drop` when NO drop is currently held (must NOT silently arm a future >50% drop bypass!)
//! - Monorepo nested `apps/web/package.json` behind >300 alphabetical source files + SDK major release detection
//! - Cross-repo `git_spec` installed vs uninstalled warning & breaking-change detection
//! - `ensure_batch_issue` with a newly-added change alongside a previously-closed sibling change

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::json;
use slice_api::config::Config;
use slice_api::issues::{BatchIssue, IssueOutcome, TrackedIssue, ensure_batch_issue, issue_marker};
use slice_api::poll::{Poller, confirm_drop, export_view};
use slice_app_kit::github::{Github, Token};
use slice_app_kit::testing::{FakeGithub, private_file, test_key};
use slice_core::api_bot::{ApiChange, ChangeKind, Detection, Evidence};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

type RouteMap = Arc<Mutex<HashMap<String, (u16, String, String)>>>;

struct VendorServer {
    base_url: String,
    routes: RouteMap,
}

impl VendorServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: RouteMap = Arc::new(Mutex::new(HashMap::new()));
        let routes_bg = routes.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 8192];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let inm = req.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("if-none-match")
                        .then(|| v.trim().to_string())
                });
                let (status, ct, body) = routes_bg
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| (404, "text/plain".into(), "not found".into()));
                let mut h = DefaultHasher::new();
                body.hash(&mut h);
                let etag = format!("\"{:016x}\"", h.finish());
                let resp = if status == 200 && inm.as_deref() == Some(etag.as_str()) {
                    "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: {ct}\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        Self {
            base_url: format!("http://{addr}"),
            routes,
        }
    }

    fn set(&self, path: &str, body: &str) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_string(), (200, "application/json".into(), body.to_string()));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    Poll,
    TruncatePartnerAAndMutatePartnerB,
    RestorePartnerA,
    ConfirmPartnerWhenIdleThenTruncate,
    ReleaseStripeMajorSdk,
    ToggleSpecsRepoInstalled,
    BreakGitSpecEndpoint,
    CheckBatchWithClosedSibling,
}

struct MultiRepoApp {
    _tmp: tempfile::TempDir,
    state_dir: PathBuf,
    gh: FakeGithub,
    vendor: VendorServer,
    poller: Poller,
    now: i64,
    polled_once: bool,
    partner_a_truncated: bool,
    partner_b_rev: u32,
    sdk_major: u32,
    specs_installed: bool,
    git_spec_broken: bool,
    next_issue: u64,
}

impl MultiRepoApp {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("state");
        let key_path = private_file(tmp.path(), "key.pem", test_key());
        let vendor = VendorServer::start();
        let gh = FakeGithub::start();

        gh.route(
            "GET",
            "/app/installations",
            200,
            json!([{"id": 1, "account": {"login": "acme"}}]),
        );
        gh.route(
            "POST",
            "/app/installations/1/access_tokens",
            201,
            json!({"token": "tok_multi", "expires_at": "2099-01-01T00:00:00Z"}),
        );

        let poller = Poller::new(Config {
            app_id: 1,
            key_path,
            state_dir: state_dir.clone(),
            interval_secs: 60,
            api_url: gh.url.clone(),
            secrets_path: None,
            allow_loopback: true,
        })
        .unwrap();

        let app = Self {
            _tmp: tmp,
            state_dir,
            gh,
            vendor,
            poller,
            now: 1_750_000_000,
            polled_once: false,
            partner_a_truncated: false,
            partner_b_rev: 0,
            sdk_major: 14,
            specs_installed: false,
            git_spec_broken: false,
            next_issue: 10,
        };
        app.install_routes();
        app
    }

    fn install_routes(&self) {
        let mut repos = vec![
            json!({"full_name": "acme/billing", "archived": false}),
            json!({"full_name": "acme/payments", "archived": false}),
        ];
        if self.specs_installed {
            repos.push(json!({"full_name": "acme/specs", "archived": false}));
        }
        self.gh.route(
            "GET",
            "/installation/repositories",
            200,
            json!({"repositories": repos}),
        );

        let billing_yaml = format!(
            "version: 1\napis:\n  - id: partner\n    name: Partner A\n    sources:\n      - openapi: {}/partner-a.json\n  - id: stripe\n    name: Stripe\n    sources:\n      - sdk_releases: github:stripe/stripe-node\n",
            self.vendor.base_url
        );
        self.gh.route(
            "GET",
            "/repos/acme/billing/contents/.github/slice-apis.yml",
            200,
            json!({"content": STANDARD.encode(&billing_yaml)}),
        );

        let payments_yaml = format!(
            "version: 1\napis:\n  - id: partner\n    name: Partner B\n    sources:\n      - openapi: {}/partner-b.json\n  - id: internal\n    name: Internal API\n    sources:\n      - git_spec:\n          repo: acme/specs\n          path: openapi.yaml\n",
            self.vendor.base_url
        );
        self.gh.route(
            "GET",
            "/repos/acme/payments/contents/.github/slice-apis.yml",
            200,
            json!({"content": STANDARD.encode(&payments_yaml)}),
        );

        self.gh
            .route("GET", "/repos/acme/billing", 200, json!({"default_branch": "main"}));
        self.gh.route(
            "GET",
            "/repos/acme/billing/commits/main",
            200,
            json!({"sha": "sha_billing_1"}),
        );
        let mut billing_tree = Vec::new();
        for i in 0..305 {
            billing_tree.push(json!({
                "path": format!("apps/a/file_{i:03}.ts"),
                "type": "blob",
                "size": 20
            }));
        }
        billing_tree.push(json!({
            "path": "apps/web/package.json",
            "type": "blob",
            "size": 80
        }));
        billing_tree.push(json!({
            "path": "apps/web/client.ts",
            "type": "blob",
            "size": 80
        }));
        self.gh.route(
            "GET",
            "/repos/acme/billing/git/trees/sha_billing_1?recursive=1",
            200,
            json!({"tree": billing_tree}),
        );
        self.gh.route(
            "GET",
            "/repos/acme/billing/contents/apps/web/package.json?ref=sha_billing_1",
            200,
            json!({"content": STANDARD.encode(r#"{"dependencies":{"stripe":"^14.2.0"}}"#)}),
        );
        self.gh.route(
            "GET",
            "/repos/acme/billing/contents/apps/web/client.ts?ref=sha_billing_1",
            200,
            json!({"content": STANDARD.encode("fetch('/v1/a1');")}),
        );

        self.gh
            .route("GET", "/repos/acme/payments", 200, json!({"default_branch": "main"}));
        self.gh.route(
            "GET",
            "/repos/acme/payments/commits/main",
            200,
            json!({"sha": "sha_payments_1"}),
        );
        self.gh.route(
            "GET",
            "/repos/acme/payments/git/trees/sha_payments_1?recursive=1",
            200,
            json!({"tree": [{"path": "src/pay.ts", "type": "blob", "size": 60}]}),
        );
        self.gh.route(
            "GET",
            "/repos/acme/payments/contents/src/pay.ts?ref=sha_payments_1",
            200,
            json!({"content": STANDARD.encode("fetch('/v1/b1'); fetch('/v1/internal/orders');")}),
        );

        let internal_spec = if self.git_spec_broken {
            r#"{"openapi":"3.0.3","paths":{"/v1/internal/health":{"get":{"responses":{"200":{}}}}}}"#
        } else {
            r#"{"openapi":"3.0.3","paths":{"/v1/internal/orders":{"post":{"responses":{"200":{}}}},"/v1/internal/health":{"get":{"responses":{"200":{}}}}}}"#
        };
        self.gh.route(
            "GET",
            "/repos/acme/specs/contents/openapi.yaml",
            200,
            json!({"content": STANDARD.encode(internal_spec)}),
        );

        let partner_a = if self.partner_a_truncated {
            r#"{"openapi":"3.0.3","paths":{"/v1/a1":{"post":{"responses":{"200":{}}}}}}"#
        } else {
            r#"{"openapi":"3.0.3","paths":{"/v1/a1":{"post":{"responses":{"200":{}}}},"/v1/a2":{"post":{"responses":{"200":{}}}},"/v1/a3":{"post":{"responses":{"200":{}}}},"/v1/a4":{"post":{"responses":{"200":{}}}}}}"#
        };
        self.vendor.set("/partner-a.json", partner_a);

        let partner_b = format!(
            r#"{{"openapi":"3.0.3","paths":{{"/v1/b1":{{"post":{{"description":"rev {}","responses":{{"200":{{}}}}}}}},"/v1/b2":{{"post":{{"responses":{{"200":{{}}}}}}}},"/v1/b3":{{"post":{{"responses":{{"200":{{}}}}}}}},"/v1/b4":{{"post":{{"responses":{{"200":{{}}}}}}}}{}}}}}"#,
            self.partner_b_rev,
            if self.partner_b_rev > 0 {
                format!(
                    r#","/v1/b_new_{}":{{"get":{{"responses":{{"200":{{}}}}}}}}"#,
                    self.partner_b_rev
                )
            } else {
                String::new()
            }
        );
        self.vendor.set("/partner-b.json", &partner_b);

        let mut rels = vec![json!({
            "tag_name": "v14.2.0",
            "html_url": "https://github.com/stripe/stripe-node/releases/tag/v14.2.0",
            "published_at": "2026-01-01T00:00:00Z"
        })];
        for m in 15..=self.sdk_major {
            rels.push(json!({
                "tag_name": format!("v{m}.0.0"),
                "html_url": format!("https://github.com/stripe/stripe-node/releases/tag/v{m}.0.0"),
                "published_at": "2026-06-01T00:00:00Z"
            }));
        }
        self.gh.route(
            "GET",
            "/repos/stripe/stripe-node/releases?per_page=20",
            200,
            json!(rels),
        );

        self.install_issue_routes("acme/billing");
        self.install_issue_routes("acme/payments");
    }

    fn install_issue_routes(&self, repo: &str) {
        self.gh.route(
            "GET",
            &format!("/repos/{repo}/issues?state=all&labels=api-bot&per_page=100"),
            200,
            json!([]),
        );
        self.gh.route(
            "POST",
            &format!("/repos/{repo}/issues"),
            201,
            json!({"number": self.next_issue, "html_url": format!("https://github.com/{repo}/issues/{}", self.next_issue)}),
        );
    }
}

struct Model;

impl Host for Model {
    type App = MultiRepoApp;
    type Action = Action;
    type Reply = ();
    type Snap = usize;

    fn open(&self, _: &HostCtx) -> Result<MultiRepoApp, Failure> {
        Ok(MultiRepoApp::new())
    }

    fn act(&self, app: &mut MultiRepoApp, action: Action, ctx: &HostCtx) -> Result<(), Failure> {
        app.now += 3600;
        match action {
            Action::Poll => {
                app.poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-ok", e))?;
                app.polled_once = true;
                let view = export_view(&app.state_dir);
                if !app.specs_installed {
                    let has_warn = ctx.bug.as_deref() != Some("drop-git-spec-warn")
                        && view.warnings.iter().any(|w| w.message.contains("acme/specs"));
                    if !has_warn {
                        return Err(Failure::assert(
                            "uninstalled-git-spec-warns",
                            format!(
                                "expected warning for uninstalled acme/specs, got {:?}",
                                view.warnings
                            ),
                        ));
                    }
                }
            }
            Action::TruncatePartnerAAndMutatePartnerB => {
                app.partner_a_truncated = true;
                app.partner_b_rev += 1;
                app.install_routes();
                app.poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-truncate-ok", e))?;
                let view = export_view(&app.state_dir);
                let held_a = view
                    .held_drops
                    .values()
                    .any(|d| d.before_operations == 4 && d.after_operations == 1);
                if !held_a {
                    return Err(Failure::assert(
                        "held-drop-not-clobbered-by-other-url",
                        format!(
                            "Partner A's >50% drop vanished from held_drops (clobbered by Partner B sharing api_id='partner'): {:?}",
                            view.held_drops
                        ),
                    ));
                }
            }
            Action::RestorePartnerA => {
                app.partner_a_truncated = false;
                app.install_routes();
                app.poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-restore-ok", e))?;
            }
            Action::ConfirmPartnerWhenIdleThenTruncate => {
                let before_view = export_view(&app.state_dir);
                if before_view.held_drops.is_empty() {
                    let _ = confirm_drop(&app.state_dir, "partner");
                    app.poller
                        .poll_once(app.now)
                        .map_err(|e| Failure::assert("poll-idle-ok", e))?;
                    app.partner_a_truncated = true;
                    app.install_routes();
                    app.now += 60;
                    app.poller
                        .poll_once(app.now)
                        .map_err(|e| Failure::assert("poll-after-idle-confirm-ok", e))?;
                    let after_view = export_view(&app.state_dir);
                    if after_view.held_drops.is_empty() {
                        return Err(Failure::assert(
                            "confirm-drop-does-not-bypass-future-drop",
                            "Idle confirm_drop stayed armed and silently bypassed a later unconfirmed >50% drop!",
                        ));
                    }
                }
            }
            Action::ReleaseStripeMajorSdk => {
                app.sdk_major += 1;
                app.install_routes();
                app.poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-sdk-ok", e))?;
                let view = export_view(&app.state_dir);
                let found = view
                    .alerts
                    .get("acme/billing")
                    .into_iter()
                    .flatten()
                    .any(|a| {
                        a.change.api_id == "stripe"
                            && a.change.summary.contains(&format!("v{}.0.0", app.sdk_major))
                    });
                if !found {
                    return Err(Failure::assert(
                        "monorepo-nested-manifest-detects-sdk-bump",
                        format!(
                            "Expected SDK major bump v{}.0.0 detected from apps/web/package.json (after 305 files), got alerts: {:?}",
                            app.sdk_major,
                            view.alerts.get("acme/billing")
                        ),
                    ));
                }
            }
            Action::ToggleSpecsRepoInstalled => {
                app.specs_installed = !app.specs_installed;
                app.install_routes();
                app.poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-specs-toggle-ok", e))?;
            }
            Action::BreakGitSpecEndpoint => {
                app.poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-specs-base-ok", e))?;
                app.git_spec_broken = true;
                app.install_routes();
                app.now += 60;
                app.poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-specs-break-ok", e))?;
                let view = export_view(&app.state_dir);
                let found = view
                    .alerts
                    .get("acme/payments")
                    .into_iter()
                    .flatten()
                    .any(|a| {
                        a.change.api_id == "internal"
                            && a.change.summary.contains("/v1/internal/orders")
                    });
                if !found {
                    return Err(Failure::assert(
                        "installed-git-spec-detects-breaking",
                        format!(
                            "Expected breaking alert for removed /v1/internal/orders, got {:?}",
                            view.alerts.get("acme/payments")
                        ),
                    ));
                }
            }
            Action::CheckBatchWithClosedSibling => {
                let change_a = ApiChange {
                    id: "change_a_old_0001".into(),
                    api_id: "stripe".into(),
                    source_label: "OpenAPI".into(),
                    kind: ChangeKind::Breaking,
                    summary: "Old change A".into(),
                    targets: vec!["/v1/old".into()],
                    sunset_date: None,
                    evidence: Evidence::SpecDiff {
                        before: "a".into(),
                        after: "removed".into(),
                    },
                    detection: Detection::Deterministic,
                    detected_at: app.now,
                };
                let change_b = ApiChange {
                    id: "change_b_new_0002".into(),
                    api_id: "stripe".into(),
                    source_label: "OpenAPI".into(),
                    kind: ChangeKind::Breaking,
                    summary: "Brand new breaking change B".into(),
                    targets: vec!["/v1/new".into()],
                    sunset_date: None,
                    evidence: Evidence::SpecDiff {
                        before: "b".into(),
                        after: "removed".into(),
                    },
                    detection: Detection::Deterministic,
                    detected_at: app.now,
                };
                let closed_a = vec![TrackedIssue {
                    number: 77,
                    html_url: "https://github.com/acme/billing/issues/77".into(),
                    state: "closed".into(),
                    body: format!("Old issue\n{}", issue_marker(&change_a.id)),
                }];
                let client = Github::new(&app.gh.url);
                let token = Token::new("tok_multi", 0);
                let outcome = ensure_batch_issue(
                    &client,
                    &token,
                    &BatchIssue {
                        repo: "acme/billing",
                        api_name: "Stripe",
                        api_id: "stripe",
                        changes: &[change_a, change_b],
                        matches: &[],
                        existing: &closed_a,
                    },
                )
                .map_err(|e| Failure::assert("batch-issue-ok", e))?;
                if matches!(outcome, IssueOutcome::ClosedByHuman { .. }) {
                    return Err(Failure::assert(
                        "new-change-not-suppressed-by-closed-sibling",
                        "Brand-new change_b was silently suppressed as ClosedByHuman because sibling change_a matched closed issue #77!",
                    ));
                }
            }
        }
        Ok(())
    }

    fn observe(&self, app: &MultiRepoApp, _: &HostCtx) -> Option<usize> {
        let view = export_view(&app.state_dir);
        Some(view.alerts.values().map(Vec::len).sum())
    }
}

impl Test for Model {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "ab-multirepo".into(),
            description: Some("Multi-repo api_id collision, confirm-drop, monorepo SDK & batch issue".into()),
            max_steps: Some(14),
            hosts: vec!["multi".into()],
            bug: Some("drop-git-spec-warn".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("multi", Model)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let app = w.app::<MultiRepoApp>("multi");
        if !app.polled_once {
            return vec![Choice::exact(Action::Poll)];
        }
        let mut out = vec![
            Choice::exact(Action::Poll),
            Choice::exact(Action::CheckBatchWithClosedSibling).weight(2),
            Choice::exact(Action::ToggleSpecsRepoInstalled),
        ];
        if !app.partner_a_truncated {
            out.push(Choice::exact(Action::TruncatePartnerAAndMutatePartnerB).weight(2));
            out.push(Choice::exact(Action::ConfirmPartnerWhenIdleThenTruncate).weight(2));
        } else {
            out.push(Choice::exact(Action::RestorePartnerA).weight(2));
        }
        if app.sdk_major < 16 {
            out.push(Choice::exact(Action::ReleaseStripeMajorSdk).weight(2));
        }
        if app.specs_installed && !app.git_spec_broken {
            out.push(Choice::exact(Action::BreakGitSpecEndpoint).weight(2));
        }
        out
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("multi", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Model)]).unwrap();
}
