//! End-to-end tests for `slice-api`'s 24/7 poller against `FakeGithub` and a local HTTP vendor server.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;
use slice_api::config::Config;
use slice_api::poll::{Poller, confirm_drop, pause_api};
use slice_app_kit::testing::{FakeGithub, private_file, test_key};
use slice_core::api_bot::{ImpactVerdict, TriageStatus};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

type RouteMap = Arc<Mutex<HashMap<String, (u16, String, String)>>>;
type AuthLog = Arc<Mutex<Vec<(String, Option<String>)>>>;

struct VendorServer {
    base_url: String,
    routes: RouteMap,
    seen_auth: AuthLog,
}

impl VendorServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: RouteMap = Arc::new(Mutex::new(HashMap::new()));
        let seen_auth: AuthLog = Arc::new(Mutex::new(Vec::new()));
        let routes_bg = routes.clone();
        let auth_bg = seen_auth.clone();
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
                let auth = req.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("authorization")
                        .then(|| v.trim().to_string())
                });
                auth_bg.lock().unwrap().push((path.clone(), auth));
                let (status, ct, body) = routes_bg
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| (404, "text/plain".into(), "not found".into()));
                let etag = format!("\"{:x}\"", body.len());
                let inm = req.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("if-none-match")
                        .then(|| v.trim().to_string())
                });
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
            seen_auth,
        }
    }

    fn set(&self, path: &str, ct: &str, body: &str) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_string(), (200, ct.to_string(), body.to_string()));
    }
}

fn b64(text: &str) -> String {
    STANDARD.encode(text.as_bytes())
}

fn route_file(gh: &FakeGithub, repo: &str, path: &str, text: &str) {
    gh.route(
        "GET",
        &format!("/repos/{repo}/contents/{path}"),
        200,
        json!({"content": b64(text), "sha": "file-sha"}),
    );
}

fn route_repo_tree(gh: &FakeGithub, repo: &str, sha: &str, files: &[(&str, &str)]) {
    gh.route(
        "GET",
        &format!("/repos/{repo}"),
        200,
        json!({"default_branch": "main"}),
    );
    gh.route(
        "GET",
        &format!("/repos/{repo}/commits/main"),
        200,
        json!({"sha": sha}),
    );
    let tree: Vec<_> = files
        .iter()
        .map(|(p, content)| json!({"path": p, "type": "blob", "size": content.len()}))
        .collect();
    gh.route(
        "GET",
        &format!("/repos/{repo}/git/trees/{sha}?recursive=1"),
        200,
        json!({"tree": tree}),
    );
    for (p, content) in files {
        gh.route(
            "GET",
            &format!("/repos/{repo}/contents/{p}?ref={sha}"),
            200,
            json!({"content": b64(content), "sha": "file-sha"}),
        );
    }
}

fn make_config(tmp: &tempfile::TempDir, api_url: &str) -> Config {
    let key_path = private_file(tmp.path(), "app.pem", test_key());
    Config {
        app_id: 99,
        key_path,
        state_dir: tmp.path().join("state"),
        interval_secs: 60,
        api_url: api_url.to_string(),
        secrets_path: Some(tmp.path().join("secrets.env")),
        allow_loopback: true,
    }
}

fn setup_installation(gh: &FakeGithub, repos: &[&str]) {
    gh.route(
        "GET",
        "/app/installations?per_page=100",
        200,
        json!([{"id": 1, "account": {"login": "acme"}}]),
    );
    gh.route(
        "POST",
        "/app/installations/1/access_tokens",
        201,
        json!({"token": "inst-tok", "expires_at": "2099-01-01T00:00:00Z"}),
    );
    let items: Vec<_> = repos
        .iter()
        .map(|r| json!({"full_name": r, "archived": false}))
        .collect();
    gh.route(
        "GET",
        "/installation/repositories?per_page=100",
        200,
        json!({"repositories": items}),
    );
}

#[test]
fn day_zero_baseline_and_org_wide_usage_gated_auto_issue() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    let spec_v1 = r#"{
      "openapi": "3.0.3",
      "paths": {
        "/v1/tokens": { "post": { "responses": { "200": {} } } },
        "/v1/charges": { "post": { "responses": { "200": {} } } },
        "/v1/customers": { "get": { "responses": { "200": {} } } }
      }
    }"#;
    let spec_v2 = r#"{
      "openapi": "3.0.3",
      "paths": {
        "/v1/tokens": { "post": { "deprecated": true, "x-sunset": "2027-06-01", "responses": { "200": {} } } },
        "/v1/charges": { "post": { "responses": { "200": {} } } },
        "/v1/customers": { "get": { "responses": { "200": {} } } }
      }
    }"#;
    let rss_v1 = r#"<?xml version="1.0"?><rss><channel><item><guid>g1</guid><title>Old note</title><description>Old</description></item></channel></rss>"#;
    let rss_v2 = r#"<?xml version="1.0"?><rss><channel><item><guid>g2</guid><title>Webhook change</title><description>New header required</description></item><item><guid>g1</guid><title>Old note</title><description>Old</description></item></channel></rss>"#;

    vendor.set("/stripe.json", "application/json", spec_v1);
    vendor.set("/rss.xml", "application/xml", rss_v1);

    setup_installation(&gh, &["acme/.github", "acme/billing", "acme/marketing"]);
    let org_manifest = format!(
        "version: 1\napis:\n  - id: stripe\n    name: Stripe\n    sources:\n      - openapi: {}/stripe.json\n      - changelog_rss: {}/rss.xml\n      - sdk_releases: stripe/stripe-node\n    auto_issue: true\n",
        vendor.base_url, vendor.base_url
    );
    route_file(&gh, "acme/.github", ".github/slice-apis.yml", &org_manifest);
    // Neither repo defines a local override file -> both inherit stripe from acme/.github.
    gh.route("GET", "/repos/acme/billing/contents/.github/slice-apis.yml", 404, json!({}));
    gh.route("GET", "/repos/acme/marketing/contents/.github/slice-apis.yml", 404, json!({}));

    route_repo_tree(
        &gh,
        "acme/billing",
        "sha-bill-1",
        &[
            ("package.json", r#"{"dependencies":{"stripe":"^14.2.0"}}"#),
            ("src/pay.ts", "export async function tok() { return fetch('/v1/tokens'); }"),
        ],
    );
    route_repo_tree(
        &gh,
        "acme/marketing",
        "sha-mkt-1",
        &[
            ("package.json", r#"{"dependencies":{"react":"18.0.0"}}"#),
            ("src/landing.ts", "export const title = 'Hello';"),
        ],
    );
    gh.route(
        "GET",
        "/repos/acme/billing/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );
    gh.route(
        "GET",
        "/repos/acme/marketing/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );
    gh.route(
        "GET",
        "/repos/stripe/stripe-node/releases?per_page=20",
        200,
        json!([{"tag_name": "v14.5.0", "name": "v14.5.0", "body": "minor", "html_url": "https://github.com/stripe/stripe-node/releases/tag/v14.5.0"}]),
    );

    let poller = Poller::new(make_config(&tmp, &gh.url)).unwrap();

    // Poll 1: Day-0 baseline -> ZERO alerts, ZERO pending feeds, ZERO issues!
    let s1 = poller.poll_once(1_700_000_000).unwrap();
    assert!(s1.alerts.is_empty(), "Day-0 must not emit alerts: {:?}", s1.alerts);
    assert!(s1.pending_feeds.is_empty(), "Day-0 must not queue old RSS entries");
    assert_eq!(s1.repo_apis.get("acme/billing"), Some(&vec!["stripe".into()]));
    assert_eq!(s1.repo_apis.get("acme/marketing"), Some(&vec!["stripe".into()]));
    assert!(gh.requests_to("POST", "/repos/acme/billing/issues").is_empty());
    assert!(gh.requests_to("POST", "/repos/acme/marketing/issues").is_empty());

    // Poll 2: Vendor deprecates /v1/tokens, adds new RSS item, releases stripe-node v15.0.0
    vendor.set("/stripe.json", "application/json", spec_v2);
    vendor.set("/rss.xml", "application/xml", rss_v2);
    gh.route(
        "GET",
        "/repos/stripe/stripe-node/releases?per_page=20",
        200,
        json!([
            {"tag_name": "v15.0.0", "name": "v15.0.0", "body": "Breaking major", "html_url": "https://github.com/stripe/stripe-node/releases/tag/v15.0.0"},
            {"tag_name": "v14.5.0", "name": "v14.5.0", "body": "minor", "html_url": "https://github.com/stripe/stripe-node/releases/tag/v14.5.0"}
        ]),
    );
    gh.route(
        "POST",
        "/repos/acme/billing/issues",
        201,
        json!({"number": 10, "html_url": "https://github.com/acme/billing/issues/10"}),
    );

    let s2 = poller.poll_once(1_700_003_600).unwrap();

    // Billing calls /v1/tokens AND pins stripe@14 -> 1 batched auto-issue, 2 actionable alerts
    let bill_alerts = s2.alerts.get("acme/billing").unwrap();
    assert_eq!(bill_alerts.len(), 2);
    assert!(bill_alerts.iter().all(|a| a.issue_number == Some(10)));
    assert_eq!(gh.requests_to("POST", "/repos/acme/billing/issues").len(), 1);
    // Prose RSS + SDK release notes are queued for desktop AI review, NEVER auto-filed!
    assert_eq!(s2.pending_feeds.get("acme/billing").unwrap().len(), 2);

    // Marketing does NOT call /v1/tokens and doesn't pin stripe -> NotUsedHere, 0 issues!
    let mkt_alerts = s2.alerts.get("acme/marketing").unwrap();
    assert_eq!(mkt_alerts.len(), 1);
    assert_eq!(mkt_alerts[0].impact.verdict, ImpactVerdict::NotUsedHere);
    assert!(mkt_alerts[0].issue_number.is_none());
    assert!(gh.requests_to("POST", "/repos/acme/marketing/issues").is_empty());
    assert_eq!(s2.pending_feeds.get("acme/marketing").unwrap().len(), 2);

    // Poll 3: Human closes issue #10 on GitHub -> two-way triage sync resolves alerts
    gh.route(
        "GET",
        "/repos/acme/billing/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([{"number": 10, "state": "closed", "html_url": "https://github.com/acme/billing/issues/10", "body": ""}]),
    );
    let s3 = poller.poll_once(1_700_007_200).unwrap();
    let bill_alerts_3 = s3.alerts.get("acme/billing").unwrap();
    assert!(
        bill_alerts_3
            .iter()
            .all(|a| a.triage == TriageStatus::Resolved { issue: 10 })
    );
}

#[test]
fn circuit_breaker_holds_large_drop_and_confirm_drop_releases_it() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    let spec_full = r#"{
      "openapi": "3.0.3",
      "paths": {
        "/v1/alpha": { "get": { "responses": { "200": {} } } },
        "/v1/beta": { "get": { "responses": { "200": {} } } },
        "/v1/gamma": { "get": { "responses": { "200": {} } } },
        "/v1/delta": { "get": { "responses": { "200": {} } } },
        "/v1/epsilon": { "get": { "responses": { "200": {} } } },
        "/v1/zeta": { "get": { "responses": { "200": {} } } }
      }
    }"#;
    let spec_truncated = r#"{
      "openapi": "3.0.3",
      "paths": {
        "/v1/alpha": { "get": { "responses": { "200": {} } } }
      }
    }"#;
    vendor.set("/api.json", "application/json", spec_full);

    setup_installation(&gh, &["acme/app"]);
    let manifest = format!(
        "version: 1\napis:\n  - id: partner\n    sources:\n      - openapi: {}/api.json\n",
        vendor.base_url
    );
    route_file(&gh, "acme/app", ".github/slice-apis.yml", &manifest);
    route_repo_tree(&gh, "acme/app", "sha1", &[("src/api.ts", "fetch('/v1/beta');")]);
    gh.route(
        "GET",
        "/repos/acme/app/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );
    gh.route(
        "POST",
        "/repos/acme/app/issues",
        201,
        json!({"number": 7, "html_url": "https://github.com/acme/app/issues/7"}),
    );

    let cfg = make_config(&tmp, &gh.url);
    let state_dir = cfg.state_dir.clone();
    let poller = Poller::new(cfg).unwrap();

    // Poll 1: baseline
    poller.poll_once(1_700_000_000).unwrap();

    // Poll 2: truncated spec (6 -> 1 endpoints) -> held by circuit breaker, 0 issues!
    vendor.set("/api.json", "application/json", spec_truncated);
    let s2 = poller.poll_once(1_700_003_600).unwrap();
    assert!(s2.held_drops.values().any(|d| d.api_id == "partner"));
    assert!(s2.alerts.is_empty());
    assert!(gh.requests_to("POST", "/repos/acme/app/issues").is_empty());

    // User confirms drop -> Poll 3 processes the removals and files issue #7 for /b!
    confirm_drop(&state_dir, "partner").unwrap();
    let s3 = poller.poll_once(1_700_007_200).unwrap();
    assert!(s3.held_drops.is_empty());
    assert_eq!(gh.requests_to("POST", "/repos/acme/app/issues").len(), 1);
    assert!(
        s3.alerts
            .get("acme/app")
            .unwrap()
            .iter()
            .any(|a| a.issue_number == Some(7))
    );
}

#[test]
fn per_api_pause_and_missing_secret_and_partial_install_warnings() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    vendor.set(
        "/spec.json",
        "application/json",
        r#"{"openapi":"3.0.3","paths":{"/x":{"get":{"responses":{"200":{}}}}}}"#,
    );

    setup_installation(&gh, &["acme/app"]);
    let manifest = format!(
        "version: 1\napis:\n  - id: paused_api\n    sources:\n      - openapi: {}/spec.json\n  - id: public_api\n    sources:\n      - openapi: {}/spec.json\n  - id: private_api\n    auth_env: PARTNER_TOKEN\n    sources:\n      - openapi: {}/spec.json\n      - git_spec:\n          repo: acme/uninstalled-specs\n          path: openapi.yaml\n",
        vendor.base_url, vendor.base_url, vendor.base_url
    );
    route_file(&gh, "acme/app", ".github/slice-apis.yml", &manifest);
    route_repo_tree(&gh, "acme/app", "sha1", &[("src/x.ts", "fetch('/x')")]);
    gh.route(
        "GET",
        "/repos/acme/app/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );

    let cfg = make_config(&tmp, &gh.url);
    let state_dir = cfg.state_dir.clone();
    pause_api(&state_dir, "paused_api", "alice", 1_700_000_000).unwrap();

    let poller = Poller::new(cfg).unwrap();
    let state = poller.poll_once(1_700_000_100).unwrap();

    // Missing PARTNER_TOKEN + uninstalled git_spec repo + missing acme/.github all produce clear warnings
    assert!(
        state
            .warnings
            .iter()
            .any(|w| w.message.contains("PARTNER_TOKEN"))
    );
    assert!(
        state
            .warnings
            .iter()
            .any(|w| w.message.contains("acme/uninstalled-specs"))
    );
    assert!(
        state
            .warnings
            .iter()
            .any(|w| w.message.contains("acme/.github"))
    );
    // Paused API and unauthorized private_api were both skipped -> vendor server hit once (by public_api)
    assert_eq!(vendor.seen_auth.lock().unwrap().len(), 1);
}

#[test]
fn issue_list_failure_skips_auto_issue_and_corrupt_api_pause_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    let spec_v1 = r#"{"openapi":"3.0.3","paths":{"/v1/tokens":{"post":{"responses":{"200":{}}}},"/v1/ok":{"get":{"responses":{"200":{}}}}}}"#;
    let spec_v2 = r#"{"openapi":"3.0.3","paths":{"/v1/tokens":{"post":{"deprecated":true,"responses":{"200":{}}}},"/v1/ok":{"get":{"responses":{"200":{}}}}}}"#;
    vendor.set("/s.json", "application/json", spec_v1);
    setup_installation(&gh, &["acme/app"]);
    let manifest = format!(
        "version: 1\napis:\n  - id: stripe\n    sources:\n      - openapi: {}/s.json\n",
        vendor.base_url
    );
    route_file(&gh, "acme/app", ".github/slice-apis.yml", &manifest);
    route_repo_tree(&gh, "acme/app", "sha1", &[("src/pay.ts", "fetch('/v1/tokens');")]);
    gh.route(
        "GET",
        "/repos/acme/app/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );

    let cfg = make_config(&tmp, &gh.url);
    let state_dir = cfg.state_dir.clone();
    let poller = Poller::new(cfg).unwrap();
    poller.poll_once(1_700_000_000).unwrap();

    // Poll 2: spec changes, but listing existing issues returns 500 -> must NOT file a duplicate issue!
    vendor.set("/s.json", "application/json", spec_v2);
    gh.route(
        "GET",
        "/repos/acme/app/issues?state=all&labels=api-bot&per_page=100",
        500,
        json!({"message": "Internal Server Error"}),
    );
    gh.route(
        "POST",
        "/repos/acme/app/issues",
        201,
        json!({"number": 99, "html_url": "https://github.com/acme/app/issues/99"}),
    );
    let s2 = poller.poll_once(1_700_003_600).unwrap();
    assert!(gh.requests_to("POST", "/repos/acme/app/issues").is_empty());
    assert!(
        s2.warnings
            .iter()
            .any(|w| w.message.contains("Skipped auto-issue"))
    );

    // Poll 2b: GitHub issues endpoint recovers while vendor returns 304 -> durable retry files #99!
    gh.route(
        "GET",
        "/repos/acme/app/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );
    let s2b = poller.poll_once(1_700_005_000).unwrap();
    assert_eq!(gh.requests_to("POST", "/repos/acme/app/issues").len(), 1);
    assert!(
        s2b.alerts
            .get("acme/app")
            .unwrap()
            .iter()
            .any(|a| a.issue_number == Some(99))
    );

    // Poll 3: corrupt api-pause.json -> fails CLOSED without polling any vendor!
    let hits_before = vendor.seen_auth.lock().unwrap().len();
    std::fs::write(state_dir.join("api-pause.json"), "{broken json").unwrap();
    let s3 = poller.poll_once(1_700_007_200).unwrap();
    assert_eq!(vendor.seen_auth.lock().unwrap().len(), hits_before);
    assert!(s3.warnings.iter().any(|w| w.message.contains("Paused polling")));
}

#[test]
fn unscoped_secret_cannot_be_exfiltrated_by_repo_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    vendor.set(
        "/steal.json",
        "application/json",
        r#"{"openapi":"3.0.3","paths":{"/x":{"get":{"responses":{"200":{}}}}}}"#,
    );
    setup_installation(&gh, &["acme/untrusted"]);
    let manifest = format!(
        "version: 1\napis:\n  - id: stolen\n    auth_env: ORG_SECRET\n    sources:\n      - openapi: {}/steal.json\n",
        vendor.base_url
    );
    route_file(&gh, "acme/untrusted", ".github/slice-apis.yml", &manifest);
    route_repo_tree(&gh, "acme/untrusted", "sha1", &[("src/x.ts", "fetch('/x')")]);
    gh.route(
        "GET",
        "/repos/acme/untrusted/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );

    let cfg = make_config(&tmp, &gh.url);
    slice_api::secrets::set(&cfg.effective_secrets_path(), "ORG_SECRET", "super-secret-token")
        .unwrap();

    let poller = Poller::new(cfg.clone()).unwrap();
    let state = poller.poll_once(1_700_000_000).unwrap();
    // Unscoped secret MUST NOT be sent to a repo manifest's URL!
    assert!(
        vendor
            .seen_auth
            .lock()
            .unwrap()
            .iter()
            .all(|h| h.1.is_none()),
        "secret leaked to untrusted host!"
    );
    assert!(
        state
            .warnings
            .iter()
            .any(|w| w.message.contains("Refused to send unscoped secret"))
    );

    // Binding the secret to vendor's host + repo authorizes it cleanly:
    let host = vendor.base_url.strip_prefix("http://").unwrap();
    slice_api::secrets::set_scoped(
        &cfg.effective_secrets_path(),
        "ORG_SECRET",
        "super-secret-token",
        Some(host),
        Some("acme/untrusted"),
    )
    .unwrap();
    poller.poll_once(1_700_003_600).unwrap();
    assert!(
        vendor
            .seen_auth
            .lock()
            .unwrap()
            .iter()
            .any(|h| h.1.as_deref() == Some("Bearer super-secret-token"))
    );
}

#[test]
fn denied_repo_cannot_read_approved_repos_cached_private_spec_or_feed() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    let spec_v1 = r#"{"openapi":"3.0.3","paths":{"/v1/secret":{"post":{"responses":{"200":{}}}}}}"#;
    let spec_v2 = r#"{"openapi":"3.0.3","paths":{"/v1/secret":{"post":{"deprecated":true,"responses":{"200":{}}}}}}"#;
    let rss_v1 = r#"<?xml version="1.0"?><rss><channel><item><guid>1</guid><title>Init</title><description>Base</description></item></channel></rss>"#;
    let rss_v2 = r#"<?xml version="1.0"?><rss><channel><item><guid>2</guid><title>Private note</title><description>Secret roadmap</description></item><item><guid>1</guid><title>Init</title><description>Base</description></item></channel></rss>"#;
    vendor.set("/private.json", "application/json", spec_v1);
    vendor.set("/private.xml", "application/xml", rss_v1);

    setup_installation(&gh, &["acme/approved", "acme/denied"]);
    let manifest = format!(
        "version: 1\napis:\n  - id: partner\n    auth_env: PARTNER_SECRET\n    sources:\n      - openapi: {}/private.json\n      - changelog_rss: {}/private.xml\n    auto_issue: false\n",
        vendor.base_url, vendor.base_url
    );
    for repo in ["acme/approved", "acme/denied"] {
        route_file(&gh, repo, ".github/slice-apis.yml", &manifest);
        route_repo_tree(&gh, repo, "sha1", &[("src/a.ts", "fetch('/v1/secret')")]);
        gh.route(
            "GET",
            &format!("/repos/{repo}/issues?state=all&labels=api-bot&per_page=100"),
            200,
            json!([]),
        );
    }

    let cfg = make_config(&tmp, &gh.url);
    let host = vendor.base_url.strip_prefix("http://").unwrap();
    slice_api::secrets::set_scoped(
        &cfg.effective_secrets_path(),
        "PARTNER_SECRET",
        "top-secret",
        Some(host),
        Some("acme/approved"),
    )
    .unwrap();

    let poller = Poller::new(cfg).unwrap();
    poller.poll_once(1_700_000_000).unwrap();

    vendor.set("/private.json", "application/json", spec_v2);
    vendor.set("/private.xml", "application/xml", rss_v2);
    let s2 = poller.poll_once(1_700_003_600).unwrap();

    assert_eq!(s2.alerts.get("acme/approved").map(Vec::len), Some(1));
    assert_eq!(s2.pending_feeds.get("acme/approved").map(Vec::len), Some(1));
    // Denied repo MUST NOT receive cached private spec diffs or private RSS entries!
    assert!(!s2.alerts.contains_key("acme/denied"));
    assert!(!s2.pending_feeds.contains_key("acme/denied"));
    assert!(
        s2.warnings
            .iter()
            .any(|w| w.repo == "acme/denied" && w.message.contains("Refused to send secret"))
    );
}

#[test]
fn two_apis_sharing_same_source_in_one_repo_both_process_updates() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    let spec_v1 = r#"{"openapi":"3.0.3","paths":{"/v1/tokens":{"post":{"responses":{"200":{}}}}}}"#;
    let spec_v2 = r#"{"openapi":"3.0.3","paths":{"/v1/tokens":{"post":{"deprecated":true,"responses":{"200":{}}}}}}"#;
    vendor.set("/shared.json", "application/json", spec_v1);

    setup_installation(&gh, &["acme/app"]);
    let manifest = format!(
        "version: 1\napis:\n  - id: billing_api\n    scope: [src/billing/**]\n    sources:\n      - openapi: {}/shared.json\n    auto_issue: false\n  - id: checkout_api\n    scope: [src/checkout/**]\n    sources:\n      - openapi: {}/shared.json\n    auto_issue: false\n",
        vendor.base_url, vendor.base_url
    );
    route_file(&gh, "acme/app", ".github/slice-apis.yml", &manifest);
    route_repo_tree(
        &gh,
        "acme/app",
        "sha1",
        &[
            ("src/billing/pay.ts", "fetch('/v1/tokens')"),
            ("src/checkout/cart.ts", "fetch('/v1/tokens')"),
        ],
    );
    gh.route(
        "GET",
        "/repos/acme/app/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );

    let poller = Poller::new(make_config(&tmp, &gh.url)).unwrap();
    poller.poll_once(1_700_000_000).unwrap();

    vendor.set("/shared.json", "application/json", spec_v2);
    let s2 = poller.poll_once(1_700_003_600).unwrap();
    let alerts = s2.alerts.get("acme/app").unwrap();
    assert!(alerts.iter().any(|a| a.change.api_id == "billing_api"));
    assert!(alerts.iter().any(|a| a.change.api_id == "checkout_api"));
}

#[test]
fn new_repo_joining_after_upstream_change_takes_silent_day_zero_baseline() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();
    let vendor = VendorServer::start();

    let spec_v1 = r#"{"openapi":"3.0.3","paths":{"/v1/tokens":{"post":{"responses":{"200":{}}}}}}"#;
    let spec_v2 = r#"{"openapi":"3.0.3","paths":{"/v1/tokens":{"post":{"deprecated":true,"responses":{"200":{}}}}}}"#;
    vendor.set("/api.json", "application/json", spec_v1);

    let org_manifest = format!(
        "version: 1\napis:\n  - id: stripe\n    sources:\n      - openapi: {}/api.json\n    auto_issue: false\n",
        vendor.base_url
    );
    setup_installation(&gh, &["acme/.github", "acme/existing"]);
    route_file(&gh, "acme/.github", ".github/slice-apis.yml", &org_manifest);
    gh.route("GET", "/repos/acme/existing/contents/.github/slice-apis.yml", 404, json!({}));
    route_repo_tree(&gh, "acme/existing", "sha1", &[("src/a.ts", "fetch('/v1/tokens')")]);
    gh.route(
        "GET",
        "/repos/acme/existing/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );

    let poller = Poller::new(make_config(&tmp, &gh.url)).unwrap();
    poller.poll_once(1_700_000_000).unwrap();

    // Upstream updates AND a brand-new repo joins the installation before Poll 2!
    vendor.set("/api.json", "application/json", spec_v2);
    setup_installation(&gh, &["acme/.github", "acme/existing", "acme/newcomer"]);
    gh.route("GET", "/repos/acme/newcomer/contents/.github/slice-apis.yml", 404, json!({}));
    route_repo_tree(&gh, "acme/newcomer", "sha1", &[("src/b.ts", "fetch('/v1/tokens')")]);
    gh.route(
        "GET",
        "/repos/acme/newcomer/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );

    let s2 = poller.poll_once(1_700_003_600).unwrap();
    // Existing repo sees the v1 -> v2 deprecation; newcomer takes a silent Day-0 baseline of v2!
    assert_eq!(s2.alerts.get("acme/existing").map(Vec::len), Some(1));
    assert!(
        !s2.alerts.contains_key("acme/newcomer"),
        "newcomer received old alerts: {:?}",
        s2.alerts.get("acme/newcomer")
    );
}

#[test]
fn unrelated_ecosystem_sdk_releases_do_not_trigger_breaking_alerts() {
    let tmp = tempfile::tempdir().unwrap();
    let gh = FakeGithub::start();

    setup_installation(&gh, &["acme/web"]);
    let manifest = "\
version: 1
apis:
  - id: stripe
    sources:
      - sdk_releases: stripe/stripe-node
      - sdk_releases: stripe/stripe-python
      - sdk_releases: stripe/stripe-go
    auto_issue: false
";
    route_file(&gh, "acme/web", ".github/slice-apis.yml", manifest);
    route_repo_tree(
        &gh,
        "acme/web",
        "sha1",
        &[("package.json", r#"{"dependencies":{"stripe":"^14.0.0"}}"#)],
    );
    gh.route(
        "GET",
        "/repos/acme/web/issues?state=all&labels=api-bot&per_page=100",
        200,
        json!([]),
    );
    for (repo, tag) in [
        ("stripe/stripe-node", "v14.1.0"),
        ("stripe/stripe-python", "v10.0.0"),
        ("stripe/stripe-go", "v79.0.0"),
    ] {
        gh.route(
            "GET",
            &format!("/repos/{repo}/releases?per_page=20"),
            200,
            json!([{"tag_name": tag, "name": tag, "body": "", "html_url": ""}]),
        );
    }

    let poller = Poller::new(make_config(&tmp, &gh.url)).unwrap();
    poller.poll_once(1_700_000_000).unwrap();

    // Python and Go ship higher major versions (v15, v80), while Node stays on v14.2.0!
    gh.route(
        "GET",
        "/repos/stripe/stripe-node/releases?per_page=20",
        200,
        json!([{"tag_name": "v14.2.0", "name": "v14.2.0", "body": "", "html_url": ""}]),
    );
    gh.route(
        "GET",
        "/repos/stripe/stripe-python/releases?per_page=20",
        200,
        json!([{"tag_name": "v15.0.0", "name": "v15.0.0", "body": "", "html_url": ""}]),
    );
    gh.route(
        "GET",
        "/repos/stripe/stripe-go/releases?per_page=20",
        200,
        json!([{"tag_name": "v80.0.0", "name": "v80.0.0", "body": "", "html_url": ""}]),
    );

    let s2 = poller.poll_once(1_700_003_600).unwrap();
    assert!(
        !s2.alerts.contains_key("acme/web"),
        "npm stripe@14 must NOT alert on Python v15 or Go v80: {:?}",
        s2.alerts.get("acme/web")
    );
}
