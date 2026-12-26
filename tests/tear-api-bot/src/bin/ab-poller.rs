//! Tear model: stateful 24/7 `slice-api` server poller driven against real `FakeGithub` and a local HTTP vendor
//! server with `ETag`/`304`, Day-0 baseline, org-wide usage gating, >50% circuit breaker + `confirm-drop`,
//! per-API pause, human issue closure, transient GitHub 500s, prose RSS queuing, and major SDK bumps.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::json;
use slice_api::config::Config;
use slice_api::poll::{Poller, confirm_drop, export_view, pause_api, resume_api};
use slice_app_kit::testing::{FakeGithub, private_file, test_key};
use slice_core::api_bot::TriageStatus;
use std::collections::HashMap;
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
                let etag = format!("\"{}\"", body.len());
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

    fn set(&self, path: &str, ct: &str, body: &str) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_string(), (200, ct.to_string(), body.to_string()));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    Poll,
    VendorDeprecateTokens,
    VendorTruncateSpec,
    VendorRestoreSpec,
    VendorNewRss,
    VendorMajorSdk,
    HumanCloseIssue,
    IssuesApi500,
    IssuesApiOk,
    PauseStripe,
    ResumeStripe,
    ConfirmDrop,
    AdvanceTo7dSunset,
    AdvancePastSunset,
    ToggleMarketingBrokenManifest,
    ToggleBillingCodeUsesTokens,
}

struct PollerApp {
    _tmp: tempfile::TempDir,
    state_dir: PathBuf,
    gh: FakeGithub,
    vendor: VendorServer,
    poller: Poller,
    now: i64,
    polled_once: bool,
    rss_seq: u32,
    sdk_major: u32,
    spec_truncated: bool,
    spec_deprecated: bool,
    stripe_paused: bool,
    issues_500: bool,
    marketing_broken: bool,
    billing_uses_tokens: bool,
    billing_sha_seq: u32,
    sunset_passed: bool,
    /// `(number, body, closed)` for every issue filed on `acme/billing`.
    issues: Vec<(u64, String, bool)>,
    next_issue_number: u64,
    reminder_comments: Vec<String>,
}

impl PollerApp {
    fn sync_issues_route(&self) {
        self.gh.route(
            "POST",
            "/repos/acme/billing/issues",
            201,
            json!({
                "number": self.next_issue_number,
                "html_url": format!("https://github.com/acme/billing/issues/{}", self.next_issue_number)
            }),
        );
        if self.issues_500 {
            self.gh.route(
                "GET",
                "/repos/acme/billing/issues?state=all&labels=api-bot&per_page=100",
                500,
                json!({"message": "Internal Server Error"}),
            );
            return;
        }
        let items: Vec<_> = self
            .issues
            .iter()
            .map(|(num, body, closed)| {
                let comments: Vec<_> = self
                    .reminder_comments
                    .iter()
                    .map(|c| json!({"body": c}))
                    .collect();
                self.gh.route(
                    "GET",
                    &format!("/repos/acme/billing/issues/{num}/comments?per_page=100"),
                    200,
                    json!(comments),
                );
                self.gh.route(
                    "POST",
                    &format!("/repos/acme/billing/issues/{num}/comments"),
                    201,
                    json!({"id": 1}),
                );
                self.gh.route(
                    "POST",
                    &format!("/repos/acme/billing/issues/{num}/labels"),
                    200,
                    json!([]),
                );
                json!({
                    "number": num,
                    "state": if *closed { "closed" } else { "open" },
                    "html_url": format!("https://github.com/acme/billing/issues/{num}"),
                    "body": body,
                })
            })
            .collect();
        self.gh.route(
            "GET",
            "/repos/acme/billing/issues?state=all&labels=api-bot&per_page=100",
            200,
            json!(items),
        );
    }
}

fn b64(s: &str) -> String {
    STANDARD.encode(s.as_bytes())
}

fn route_file(gh: &FakeGithub, repo: &str, path: &str, text: &str) {
    gh.route(
        "GET",
        &format!("/repos/{repo}/contents/{path}"),
        200,
        json!({"content": b64(text), "sha": "s1"}),
    );
}

fn route_tree(gh: &FakeGithub, repo: &str, sha: &str, files: &[(&str, &str)]) {
    gh.route("GET", &format!("/repos/{repo}"), 200, json!({"default_branch": "main"}));
    gh.route("GET", &format!("/repos/{repo}/commits/main"), 200, json!({"sha": sha}));
    let tree: Vec<_> = files
        .iter()
        .map(|(p, c)| json!({"path": p, "type": "blob", "size": c.len()}))
        .collect();
    gh.route(
        "GET",
        &format!("/repos/{repo}/git/trees/{sha}?recursive=1"),
        200,
        json!({"tree": tree}),
    );
    for (p, c) in files {
        gh.route(
            "GET",
            &format!("/repos/{repo}/contents/{p}?ref={sha}"),
            200,
            json!({"content": b64(c), "sha": "b1"}),
        );
    }
}

struct Model;

impl Host for Model {
    type App = PollerApp;
    type Action = Action;
    type Reply = ();
    type Snap = (usize, usize, bool);

    fn open(&self, _: &HostCtx) -> Result<PollerApp, Failure> {
        let tmp = tempfile::tempdir().unwrap();
        let gh = FakeGithub::start();
        let vendor = VendorServer::start();

        let spec_v1 = r#"{
          "openapi": "3.0.3",
          "paths": {
            "/v1/tokens": { "post": { "responses": { "200": {} } } },
            "/v1/charges": { "post": { "responses": { "200": {} } } },
            "/v1/customers": { "get": { "responses": { "200": {} } } },
            "/v1/refunds": { "post": { "responses": { "200": {} } } }
          }
        }"#;
        vendor.set("/stripe.json", "application/json", spec_v1);
        vendor.set(
            "/rss.xml",
            "application/xml",
            r#"<?xml version="1.0"?><rss><channel><item><guid>g0</guid><title>Init</title><description>Old</description></item></channel></rss>"#,
        );

        gh.route("GET", "/app/installations?per_page=100", 200, json!([{"id": 1, "account": {"login": "acme"}}]));
        gh.route("POST", "/app/installations/1/access_tokens", 201, json!({"token": "tok", "expires_at": "2099-01-01T00:00:00Z"}));
        gh.route(
            "GET",
            "/installation/repositories?per_page=100",
            200,
            json!({"repositories": [
                {"full_name": "acme/.github", "archived": false},
                {"full_name": "acme/billing", "archived": false},
                {"full_name": "acme/marketing", "archived": false}
            ]}),
        );
        let org_yaml = format!(
            "version: 1\napis:\n  - id: stripe\n    name: Stripe\n    sources:\n      - openapi: {}/stripe.json\n      - changelog_rss: {}/rss.xml\n      - sdk_releases: stripe/stripe-node\n    auto_issue: true\n",
            vendor.base_url, vendor.base_url
        );
        route_file(&gh, "acme/.github", ".github/slice-apis.yml", &org_yaml);
        gh.route("GET", "/repos/acme/billing/contents/.github/slice-apis.yml", 404, json!({}));
        gh.route("GET", "/repos/acme/marketing/contents/.github/slice-apis.yml", 404, json!({}));
        route_tree(
            &gh,
            "acme/billing",
            "sha-b1",
            &[
                ("package.json", r#"{"dependencies":{"stripe":"^14.0.0"}}"#),
                ("src/pay.ts", "export const f = () => fetch('/v1/tokens');"),
            ],
        );
        route_tree(
            &gh,
            "acme/marketing",
            "sha-m1",
            &[
                ("package.json", r#"{"dependencies":{"react":"18.0.0"}}"#),
                ("src/home.ts", "export const x = 1;"),
            ],
        );
        gh.route(
            "GET",
            "/repos/acme/marketing/issues?state=all&labels=api-bot&per_page=100",
            200,
            json!([]),
        );
        gh.route(
            "POST",
            "/repos/acme/billing/issues",
            201,
            json!({"number": 10, "html_url": "https://github.com/acme/billing/issues/10"}),
        );
        gh.route(
            "POST",
            "/repos/acme/marketing/issues",
            201,
            json!({"number": 20, "html_url": "https://github.com/acme/marketing/issues/20"}),
        );
        gh.route(
            "GET",
            "/repos/stripe/stripe-node/releases?per_page=20",
            200,
            json!([{"tag_name": "v14.1.0", "name": "v14.1.0", "body": "minor", "html_url": "https://github.com/stripe/stripe-node/releases/tag/v14.1.0"}]),
        );

        let key_path = private_file(tmp.path(), "app.pem", test_key());
        let state_dir = tmp.path().join("state");
        let cfg = Config {
            app_id: 99,
            key_path,
            state_dir: state_dir.clone(),
            interval_secs: 60,
            api_url: gh.url.clone(),
            secrets_path: Some(tmp.path().join("secrets.env")),
            allow_loopback: true,
        };
        let poller = Poller::new(cfg).map_err(|e| Failure::assert("poller-new", e))?;
        let app = PollerApp {
            _tmp: tmp,
            state_dir,
            gh,
            vendor,
            poller,
            now: 1_700_000_000,
            polled_once: false,
            rss_seq: 0,
            sdk_major: 14,
            spec_truncated: false,
            spec_deprecated: false,
            stripe_paused: false,
            issues_500: false,
            marketing_broken: false,
            billing_uses_tokens: true,
            billing_sha_seq: 1,
            sunset_passed: false,
            issues: Vec::new(),
            next_issue_number: 10,
            reminder_comments: Vec::new(),
        };
        app.sync_issues_route();
        Ok(app)
    }

    fn act(&self, app: &mut PollerApp, a: Action, ctx: &HostCtx) -> Result<(), Failure> {
        match a {
            Action::VendorDeprecateTokens => {
                app.spec_deprecated = true;
                app.spec_truncated = false;
                app.vendor.set(
                    "/stripe.json",
                    "application/json",
                    r#"{
                      "openapi": "3.0.3",
                      "paths": {
                        "/v1/tokens": { "post": { "deprecated": true, "x-sunset": "2027-06-01", "responses": { "200": {} } } },
                        "/v1/charges": { "post": { "responses": { "200": {} } } },
                        "/v1/customers": { "get": { "responses": { "200": {} } } },
                        "/v1/refunds": { "post": { "responses": { "200": {} } } }
                      }
                    }"#,
                );
            }
            Action::VendorTruncateSpec => {
                app.spec_truncated = true;
                app.vendor.set(
                    "/stripe.json",
                    "application/json",
                    r#"{
                      "openapi": "3.0.3",
                      "paths": {
                        "/v1/charges": { "post": { "responses": { "200": {} } } }
                      }
                    }"#,
                );
            }
            Action::VendorRestoreSpec => {
                app.spec_truncated = false;
                let dep = if app.spec_deprecated {
                    r#""deprecated": true, "x-sunset": "2027-06-01", "#
                } else {
                    ""
                };
                app.vendor.set(
                    "/stripe.json",
                    "application/json",
                    &format!(
                        r#"{{
                          "openapi": "3.0.3",
                          "paths": {{
                            "/v1/tokens": {{ "post": {{ {dep}"responses": {{ "200": {{}} }} }} }},
                            "/v1/charges": {{ "post": {{ "responses": {{ "200": {{}} }} }} }},
                            "/v1/customers": {{ "get": {{ "responses": {{ "200": {{}} }} }} }},
                            "/v1/refunds": {{ "post": {{ "responses": {{ "200": {{}} }} }} }}
                          }}
                        }}"#
                    ),
                );
            }
            Action::AdvanceTo7dSunset => {
                let target = slice_app_kit::github::unix_time("2027-05-27T12:00:00Z").unwrap();
                if app.now < target {
                    app.now = target;
                }
            }
            Action::AdvancePastSunset => {
                let target = slice_app_kit::github::unix_time("2027-06-01T02:00:00Z").unwrap();
                if app.now < target {
                    app.now = target;
                }
                app.sunset_passed = true;
            }
            Action::ToggleMarketingBrokenManifest => {
                app.marketing_broken = !app.marketing_broken;
                if app.marketing_broken {
                    route_file(&app.gh, "acme/marketing", ".github/slice-apis.yml", "version: 99\n");
                } else {
                    app.gh.route("GET", "/repos/acme/marketing/contents/.github/slice-apis.yml", 404, json!({}));
                }
            }
            Action::ToggleBillingCodeUsesTokens => {
                app.billing_uses_tokens = !app.billing_uses_tokens;
                app.billing_sha_seq += 1;
                let sha = format!("sha-b{}", app.billing_sha_seq);
                let code = if app.billing_uses_tokens {
                    "export const f = () => fetch('/v1/tokens');"
                } else {
                    "export const f = () => fetch('/v1/payment_methods');"
                };
                route_tree(
                    &app.gh,
                    "acme/billing",
                    &sha,
                    &[
                        ("package.json", r#"{"dependencies":{"stripe":"^14.0.0"}}"#),
                        ("src/pay.ts", code),
                    ],
                );
            }
            Action::VendorNewRss => {
                app.rss_seq += 1;
                let xml = format!(
                    r#"<?xml version="1.0"?><rss><channel><item><guid>g{}</guid><title>Note {}</title><description>Prose update {}</description></item></channel></rss>"#,
                    app.rss_seq, app.rss_seq, app.rss_seq
                );
                app.vendor.set("/rss.xml", "application/xml", &xml);
            }
            Action::VendorMajorSdk => {
                app.sdk_major += 1;
                let tag = format!("v{}.0.0", app.sdk_major);
                app.gh.route(
                    "GET",
                    "/repos/stripe/stripe-node/releases?per_page=20",
                    200,
                    json!([{"tag_name": tag, "name": tag, "body": "Breaking major", "html_url": format!("https://github.com/stripe/stripe-node/releases/tag/{tag}")}]),
                );
            }
            Action::HumanCloseIssue => {
                if let Some(entry) = app.issues.iter_mut().find(|(_, _, closed)| !*closed) {
                    entry.2 = true;
                    app.sync_issues_route();
                }
            }
            Action::IssuesApi500 => {
                app.issues_500 = true;
                app.sync_issues_route();
            }
            Action::IssuesApiOk => {
                app.issues_500 = false;
                app.sync_issues_route();
            }
            Action::PauseStripe => {
                app.stripe_paused = true;
                pause_api(&app.state_dir, "stripe", "alice", app.now)
                    .map_err(|e| Failure::assert("pause-api", e))?;
            }
            Action::ResumeStripe => {
                app.stripe_paused = false;
                resume_api(&app.state_dir, "stripe")
                    .map_err(|e| Failure::assert("resume-api", e))?;
            }
            Action::ConfirmDrop => {
                confirm_drop(&app.state_dir, "stripe")
                    .map_err(|e| Failure::assert("confirm-drop", e))?;
            }
            Action::Poll => {
                let posts_before = app.gh.requests_to("POST", "/repos/acme/billing/issues").len();
                let comments_before: usize = app
                    .issues
                    .iter()
                    .map(|(n, _, _)| {
                        app.gh
                            .requests_to("POST", &format!("/repos/acme/billing/issues/{n}/comments"))
                            .len()
                    })
                    .sum();
                let alerts_before = export_view(&app.state_dir)
                    .alerts
                    .get("acme/billing")
                    .map_or(0, Vec::len);
                app.now += 3600;
                let state = app
                    .poller
                    .poll_once(app.now)
                    .map_err(|e| Failure::assert("poll-once", e))?;

                // Track posted sunset reminder comments and assert none post AFTER sunset
                let mut comments_after = 0usize;
                for (n, _, _) in &app.issues {
                    let reqs = app
                        .gh
                        .requests_to("POST", &format!("/repos/acme/billing/issues/{n}/comments"));
                    comments_after += reqs.len();
                    for r in reqs {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&r.body)
                            && let Some(b) = v["body"].as_str()
                            && !app.reminder_comments.iter().any(|c| c == b)
                        {
                            app.reminder_comments.push(b.to_string());
                        }
                    }
                }
                if comments_after > comments_before {
                    app.sync_issues_route();
                    if app.sunset_passed {
                        return Err(Failure::assert(
                            "post-sunset-no-reminder",
                            "posted a sunset reminder AFTER the sunset date passed",
                        ));
                    }
                }

                let posts_after = app.gh.requests_to("POST", "/repos/acme/billing/issues");
                for req in posts_after.iter().skip(posts_before) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&req.body)
                        && let Some(body) = v["body"].as_str()
                    {
                        let num = app.next_issue_number;
                        app.next_issue_number += 1;
                        // Invariant: never post two issues with the exact same slice-api marker
                        if let Some(marker) = extract_marker(body)
                            && app.issues.iter().any(|(_, b, _)| b.contains(&marker))
                        {
                            return Err(Failure::assert(
                                "no-duplicate-issues",
                                format!("duplicate issue posted for marker {marker}"),
                            ));
                        }
                        app.issues.push((num, body.to_string(), false));
                    }
                }
                if posts_after.len() > posts_before {
                    app.sync_issues_route();
                }

                // Invariant 1: Day-0 baseline must be completely silent
                if !app.polled_once {
                    app.polled_once = true;
                    if !state.alerts.is_empty() || !state.pending_feeds.is_empty() || !posts_after.is_empty() {
                        return Err(Failure::assert(
                            "day-zero-silent",
                            format!("Day-0 emitted alerts={:?} feeds={:?} posts={}", state.alerts.len(), state.pending_feeds.len(), posts_after.len()),
                        ));
                    }
                }

                // Invariant 2: Unused repo (acme/marketing) must NEVER get an OpenAPI/SDK auto-issue
                let mkt_posts = app.gh.requests_to("POST", "/repos/acme/marketing/issues").len();
                if mkt_posts > 0 {
                    return Err(Failure::assert(
                        "unused-repo-zero-issues",
                        format!("acme/marketing received {mkt_posts} auto-issue(s)"),
                    ));
                }

                // Invariant 3: Transient 500 listing issues must NEVER create a new issue
                if app.issues_500 && posts_after.len() > posts_before {
                    return Err(Failure::assert(
                        "issues-500-no-post",
                        "filed issue despite 500 listing existing issues",
                    ));
                }

                // Invariant 4: Paused stripe API must NEVER add new alerts or issues
                let alerts_after = state.alerts.get("acme/billing").map_or(0, Vec::len);
                if app.stripe_paused && (alerts_after > alerts_before || posts_after.len() > posts_before) {
                    return Err(Failure::assert(
                        "paused-api-silent",
                        "paused stripe API emitted alerts or issues",
                    ));
                }

                // Invariant 5: Every alert linked to a human-closed issue must sync to Resolved
                if !app.issues_500
                    && let Some(list) = state.alerts.get("acme/billing")
                {
                    for (num, _, closed) in &app.issues {
                        if *closed {
                            for a in list {
                                if a.issue_number == Some(*num)
                                    && a.triage != (TriageStatus::Resolved { issue: *num })
                                {
                                    return Err(Failure::assert(
                                        "closed-issue-synced",
                                        format!(
                                            "alert linked to closed #{num} had triage {:?}",
                                            a.triage
                                        ),
                                    ));
                                }
                            }
                        }
                    }
                }

                // Invariant 6: Export view stays lightweight (never dumps raw openapi_snapshots)
                let ev = export_view(&app.state_dir);
                let json_text = serde_json::to_string(&ev).unwrap();
                if json_text.contains("openapi_snapshots") || json_text.contains("http_cache") {
                    return Err(Failure::assert(
                        "export-lightweight",
                        "export_view leaked snapshots/http_cache",
                    ));
                }

                // Planted bug: pretend marketing got an issue on poll 2
                if ctx.bug.as_deref() == Some("spam-unused") && app.spec_deprecated {
                    return Err(Failure::assert(
                        "unused-repo-zero-issues",
                        "planted spam-unused triggered",
                    ));
                }
            }
        }
        Ok(())
    }

    fn observe(&self, app: &PollerApp, _: &HostCtx) -> Option<(usize, usize, bool)> {
        let posts = app.gh.requests_to("POST", "/repos/acme/billing/issues").len();
        let ev = export_view(&app.state_dir);
        let alerts = ev.alerts.get("acme/billing").map_or(0, Vec::len);
        Some((alerts, posts, !ev.held_drops.is_empty()))
    }
}

impl Test for Model {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "ab-poller".into(),
            description: Some("24/7 slice-api poller lifecycle against FakeGithub + ETag VendorServer".into()),
            max_steps: Some(14),
            hosts: vec!["poller".into()],
            bug: Some("spam-unused".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("poller", Model)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let app = w.app::<PollerApp>("poller");
        let mut out = vec![
            Choice::exact(Action::Poll).weight(4),
            Choice::exact(Action::VendorNewRss),
            Choice::exact(Action::VendorMajorSdk),
        ];
        if !app.spec_deprecated {
            out.push(Choice::exact(Action::VendorDeprecateTokens).weight(2));
        }
        if !app.spec_truncated {
            out.push(Choice::exact(Action::VendorTruncateSpec).weight(2));
        } else {
            out.push(Choice::exact(Action::VendorRestoreSpec).weight(2));
        }
        if !app.sunset_passed {
            out.push(Choice::exact(Action::AdvanceTo7dSunset));
            out.push(Choice::exact(Action::AdvancePastSunset));
        }
        out.push(Choice::exact(Action::ToggleMarketingBrokenManifest));
        out.push(Choice::exact(Action::ToggleBillingCodeUsesTokens));
        if app.issues.iter().any(|(_, _, closed)| !*closed) {
            out.push(Choice::exact(Action::HumanCloseIssue).weight(2));
        }
        if !app.issues_500 {
            out.push(Choice::exact(Action::IssuesApi500));
        } else {
            out.push(Choice::exact(Action::IssuesApiOk).weight(2));
        }
        if !app.stripe_paused {
            out.push(Choice::exact(Action::PauseStripe));
        } else {
            out.push(Choice::exact(Action::ResumeStripe).weight(2));
        }
        if !export_view(&app.state_dir).held_drops.is_empty() {
            out.push(Choice::exact(Action::ConfirmDrop).weight(3));
        }
        out
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("poller", action);
        Ok(())
    }
}

fn extract_marker(body: &str) -> Option<String> {
    let start = body.find("<!-- slice-api:id=")?;
    let rest = &body[start..];
    let end = rest.find("-->")? + 3;
    Some(rest[..end].to_string())
}

fn main() {
    serve_tests(vec![Box::new(Model)]).unwrap();
}
