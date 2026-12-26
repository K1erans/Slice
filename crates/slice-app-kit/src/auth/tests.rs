use super::*;
use crate::testing::{FakeGithub, Response, private_file, test_key};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const NOW: i64 = 1_766_000_000;

fn key() -> AppKey {
    AppKey::from_pem(test_key()).expect("the test key parses")
}

/// Runs `openssl args`, feeding it `input`, and returns its stdout.
fn openssl(args: &[&str], input: &str) -> String {
    let mut child = Command::new("openssl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run openssl");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("feed openssl");
    let out = child.wait_with_output().expect("openssl finishes");
    assert!(out.status.success(), "openssl {args:?} failed");
    String::from_utf8(out.stdout).expect("PEM is text")
}

/// The JWT's three parts, its header and claims decoded.
fn parts(jwt: &str) -> (Value, Value, Vec<u8>) {
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3, "a JWT has three parts");
    let decode = |p: &str| {
        URL_SAFE_NO_PAD
            .decode(p)
            .expect("base64url without padding")
    };
    (
        serde_json::from_slice(&decode(parts[0])).expect("header JSON"),
        serde_json::from_slice(&decode(parts[1])).expect("claims JSON"),
        decode(parts[2]),
    )
}

/// The key body lines of a PEM (everything but the armor), which no message may contain.
fn body_lines(pem: &str) -> Vec<&str> {
    pem.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("-----"))
        .collect()
}

fn assert_no_key_text(message: &str, pem: &str) {
    for line in body_lines(pem) {
        assert!(!message.contains(line), "message leaks key text: {message}");
    }
}

fn assert_verifies(key: &AppKey, jwt: &str) {
    let (_, _, signature) = parts(jwt);
    let signed = jwt.rsplit_once('.').expect("three parts").0;
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.pair.public_key().as_ref())
        .verify(signed.as_bytes(), &signature)
        .expect("the signature verifies with the key's public half");
}

#[test]
fn the_jwt_is_rs256_with_the_apps_claims_and_a_valid_signature() {
    let key = key();
    let jwt = jwt(123_456, &key, NOW).expect("signed");
    let (header, claims, _) = parts(&jwt);
    assert_eq!(header, json!({"alg": "RS256", "typ": "JWT"}));
    assert_eq!(
        claims,
        json!({"iat": NOW - 60, "exp": NOW + 540, "iss": "123456"})
    );
    assert!(!jwt.contains('='), "no padding");
    assert_verifies(&key, &jwt);
}

#[test]
fn a_pkcs8_key_signs_too() {
    let pkcs8 = openssl(&["pkcs8", "-topk8", "-nocrypt"], test_key());
    assert!(pkcs8.contains("BEGIN PRIVATE KEY"));
    let key = AppKey::from_pem(&pkcs8).expect("PKCS#8 parses");
    assert_verifies(&key, &jwt(1, &key, NOW).expect("signed"));
}

#[test]
fn padding_crlf_and_text_around_the_armor_are_ignored() {
    let padded = format!(
        "Bag Attributes: from a download\r\n\r\n{}\r\n\n",
        test_key()
            .lines()
            .map(|l| format!("  {l}  "))
            .collect::<Vec<_>>()
            .join("\r\n")
    );
    let key = AppKey::from_pem(&padded).expect("padded PEM parses");
    assert_verifies(&key, &jwt(1, &key, NOW).expect("signed"));
}

#[test]
fn a_bad_key_is_refused_with_a_message_that_holds_no_key_text() {
    let ec_sec1 = openssl(&["ecparam", "-name", "prime256v1", "-genkey", "-noout"], "");
    let ec_pkcs8 = openssl(&["pkcs8", "-topk8", "-nocrypt"], &ec_sec1);
    let public = openssl(&["rsa", "-pubout"], test_key());
    let body = body_lines(test_key());
    let truncated = format!(
        "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n",
        body[..body.len() / 2].join("\n")
    );
    let encrypted = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nQUJD\n-----END RSA PRIVATE KEY-----\n";
    let unterminated = test_key().replace("-----END RSA PRIVATE KEY-----", "");
    let cases: Vec<(&str, String, &str)> = vec![
        ("empty", String::new(), "isn't a PEM private key"),
        ("whitespace", " \n\t\n".into(), "isn't a PEM private key"),
        (
            "garbage",
            "s3cretGarbageLine\nanother line".into(),
            "isn't a PEM private key",
        ),
        (
            "bad base64",
            "-----BEGIN RSA PRIVATE KEY-----\nnot*base64*s3cret\n-----END RSA PRIVATE KEY-----"
                .into(),
            "isn't valid PEM",
        ),
        ("truncated", truncated, "isn't a valid RSA private key"),
        ("unterminated", unterminated, "isn't valid PEM"),
        ("EC (SEC1)", ec_sec1, "isn't an RSA key"),
        ("EC (PKCS#8)", ec_pkcs8, "isn't an RSA key"),
        ("public key", public, "is a public key"),
        ("encrypted", encrypted.into(), "is encrypted"),
    ];
    for (name, pem, expected) in cases {
        let err = AppKey::from_pem(&pem).expect_err(name);
        assert!(err.contains(expected), "{name}: {err}");
        assert_no_key_text(&err, &pem);
    }
}

#[test]
fn load_checks_the_files_mode_and_reports_without_key_text() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let good = private_file(dir.path(), "good.pem", test_key());
    assert!(AppKey::load(&good).is_ok());

    std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = AppKey::load(&good).unwrap_err();
    assert!(err.contains("chmod 600"), "{err}");
    assert_no_key_text(&err, test_key());

    let garbage =
        "-----BEGIN RSA PRIVATE KEY-----\nZ2FyYmFnZXMzY3JldA==\n-----END RSA PRIVATE KEY-----\n";
    let bad = private_file(dir.path(), "bad.pem", garbage);
    let err = AppKey::load(&bad).unwrap_err();
    assert!(err.contains(&bad.display().to_string()), "{err}");
    assert!(!err.contains("Z2FyYmFnZXMzY3JldA"), "{err}");

    let binary = dir.path().join("binary.pem");
    std::fs::write(&binary, [0xff, 0xfe, 0x00, 0x80]).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(AppKey::load(&binary).is_err());

    let missing = AppKey::load(&dir.path().join("missing.pem")).unwrap_err();
    assert!(missing.contains("missing.pem"), "{missing}");
}

#[test]
fn debug_output_holds_no_key() {
    assert_eq!(format!("{:?}", key()), "AppKey(…)");
}

fn apps(fake: &FakeGithub) -> Apps {
    Apps::new(42, key(), Arc::new(Github::new(&fake.url)))
}

fn token_route(fake: &FakeGithub, installation: u64, token: &str, expires_at: &str) {
    fake.route(
        "POST",
        &format!("/app/installations/{installation}/access_tokens"),
        201,
        json!({"token": token, "expires_at": expires_at}),
    );
}

#[test]
fn tokens_are_reused_until_five_minutes_before_they_expire() {
    let fake = FakeGithub::start();
    // 2025-12-17T19:33:20Z is NOW; this one expires an hour later.
    token_route(&fake, 7, "ghs_one", "2025-12-17T20:33:20Z");
    let apps = apps(&fake);
    let first = apps.token(7, NOW).unwrap();
    assert_eq!(first.secret(), "ghs_one");
    assert_eq!(first.expires_at, NOW + 3600);

    token_route(&fake, 7, "ghs_two", "2025-12-17T21:33:20Z");
    assert_eq!(apps.token(7, NOW + 3600 - 301).unwrap().secret(), "ghs_one");
    assert_eq!(apps.token(7, NOW + 3600 - 300).unwrap().secret(), "ghs_two");

    let posts = fake.requests_to("POST", "/app/installations/7/access_tokens");
    assert_eq!(posts.len(), 2);
    let auth = posts[0].header("authorization").unwrap();
    let jwt = auth
        .strip_prefix("Bearer ")
        .expect("the App signs in with its JWT");
    assert_eq!(parts(jwt).1["iss"], "42");
}

#[test]
fn each_installation_has_its_own_token() {
    let fake = FakeGithub::start();
    token_route(&fake, 1, "ghs_a", "2025-12-17T20:33:20Z");
    token_route(&fake, 2, "ghs_b", "2025-12-17T20:33:20Z");
    let apps = apps(&fake);
    assert_eq!(apps.token(1, NOW).unwrap().secret(), "ghs_a");
    assert_eq!(apps.token(2, NOW).unwrap().secret(), "ghs_b");
    assert_eq!(apps.token(1, NOW).unwrap().secret(), "ghs_a");
    assert_eq!(fake.requests().len(), 2);
}

#[test]
fn a_refused_or_malformed_token_reply_is_an_error_without_secrets() {
    let fake = FakeGithub::start();
    fake.route(
        "POST",
        "/app/installations/7/access_tokens",
        401,
        json!({"message": "A JSON web token could not be decoded"}),
    );
    let apps = apps(&fake);
    let err = apps.token(7, NOW).unwrap_err();
    assert_eq!(
        err,
        Error::Status {
            status: 401,
            message: "A JSON web token could not be decoded".into()
        }
    );
    let jwt = fake.requests()[0].header("authorization").unwrap()[7..].to_string();
    assert!(!err.to_string().contains(&jwt));
    assert!(!format!("{err:?}").contains(&jwt));

    for body in [
        json!({"expires_at": "2025-12-17T20:33:20Z"}),
        json!({"token": "ghs_x", "expires_at": "tomorrow"}),
        json!({"token": "", "expires_at": "2025-12-17T20:33:20Z"}),
        json!([]),
    ] {
        fake.route("POST", "/app/installations/7/access_tokens", 201, body);
        let err = apps.token(7, NOW).unwrap_err();
        assert!(matches!(err, Error::Decode(_)), "{err:?}");
        assert!(!err.to_string().contains("ghs_x"), "{err}");
    }
}

#[test]
fn info_installations_and_repos_follow_every_page() {
    let fake = FakeGithub::start();
    fake.route(
        "GET",
        "/app",
        200,
        json!({"slug": "slice-merge-kk", "id": 42}),
    );
    let page2 = format!(
        "<{}/app/installations?per_page=100&page=2>; rel=\"next\"",
        fake.url
    );
    fake.route_headers(
        "GET",
        "/app/installations?per_page=100",
        200,
        json!([{"id": 1, "account": {"login": "acme"}}]),
        &[("Link", &page2)],
    );
    fake.route(
        "GET",
        "/app/installations?per_page=100&page=2",
        200,
        json!([{"id": 2, "account": {"login": "kk"}}]),
    );
    token_route(&fake, 1, "ghs_a", "2025-12-17T20:33:20Z");
    let repos2 = format!(
        "<{}/installation/repositories?per_page=100&page=2>; rel=\"next\"",
        fake.url
    );
    fake.route_headers(
        "GET",
        "/installation/repositories?per_page=100",
        200,
        json!({"total_count": 2, "repositories": [{"full_name": "acme/one"}]}),
        &[("Link", &repos2)],
    );
    fake.route(
        "GET",
        "/installation/repositories?per_page=100&page=2",
        200,
        json!({"total_count": 2, "repositories": [{"full_name": "acme/two", "archived": true}]}),
    );
    let apps = apps(&fake);
    assert_eq!(
        apps.info(NOW).unwrap(),
        AppInfo {
            slug: "slice-merge-kk".into(),
            bot_login: "slice-merge-kk[bot]".into()
        }
    );
    assert_eq!(
        apps.installations(NOW).unwrap(),
        vec![
            Installation {
                id: 1,
                account: "acme".into()
            },
            Installation {
                id: 2,
                account: "kk".into()
            }
        ]
    );
    let repo = |name: &str, archived| Repo {
        full_name: name.into(),
        archived,
    };
    assert_eq!(
        apps.repos(1, NOW).unwrap(),
        vec![repo("acme/one", false), repo("acme/two", true)],
        "a listing that doesn't say isn't archived"
    );
    let repo_reads = fake.requests_to("GET", "/installation/repositories");
    assert_eq!(repo_reads[0].header("authorization"), Some("token ghs_a"));
}

#[test]
fn malformed_listings_are_decode_errors() {
    let fake = FakeGithub::start();
    fake.route("GET", "/app", 200, json!({"name": "no slug"}));
    fake.route(
        "GET",
        "/app/installations?per_page=100",
        200,
        json!([{"id": "seven", "account": {"login": "acme"}}]),
    );
    let apps = apps(&fake);
    assert!(matches!(apps.info(NOW), Err(Error::Decode(_))));
    assert!(matches!(apps.installations(NOW), Err(Error::Decode(_))));
}

fn check_fake() -> FakeGithub {
    let fake = FakeGithub::start();
    fake.route("GET", "/app", 200, json!({"slug": "slice-merge-kk"}));
    fake.route(
        "GET",
        "/app/installations?per_page=100",
        200,
        json!([
            {"id": 1, "account": {"login": "acme"}},
            {"id": 2, "account": {"login": "kk"}}
        ]),
    );
    token_route(&fake, 1, "ghs_a", "2025-12-17T20:33:20Z");
    token_route(&fake, 2, "ghs_b", "2025-12-17T20:33:20Z");
    fake.route_with("GET", "/installation/repositories", |req| {
        let repos = match req.header("authorization") {
            Some("token ghs_a") => {
                json!([{"full_name": "acme/one"}, {"full_name": "acme/two", "archived": true}])
            }
            _ => json!([]),
        };
        Response::json(200, json!({"repositories": repos}))
    });
    fake
}

fn run_check(dir: &Path, api_url: &str) -> Result<String, String> {
    let key_path = private_file(dir, "app.pem", test_key());
    check(1, &key_path, api_url, "slice-app", NOW)
}

#[test]
fn check_lists_each_installation_and_its_repositories_archived_ones_too() {
    let fake = check_fake();
    let dir = tempfile::tempdir().unwrap();
    let text = run_check(dir.path(), &fake.url).unwrap();
    assert_eq!(
        text,
        "App: slice-merge-kk\n\
         Installation 1 on acme:\n  acme/one\n  acme/two\n\
         Installation 2 on kk:\n  (no repositories)\n"
    );
}

#[test]
fn check_with_no_installations_says_where_to_install() {
    let fake = check_fake();
    fake.route("GET", "/app/installations?per_page=100", 200, json!([]));
    let dir = tempfile::tempdir().unwrap();
    let text = run_check(dir.path(), &fake.url).unwrap();
    assert!(text.starts_with("App: slice-merge-kk\n"), "{text}");
    assert!(
        text.contains("https://github.com/apps/slice-merge-kk/installations/new"),
        "{text}"
    );
}

#[test]
fn check_explains_an_unreachable_github() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let dir = tempfile::tempdir().unwrap();
    let err = run_check(dir.path(), &url).unwrap_err();
    assert!(err.contains("Couldn't reach GitHub"), "{err}");
    assert!(err.contains(&url), "{err}");
    assert!(err.contains("api_url"), "{err}");
}

#[test]
fn check_names_an_installation_github_wont_give_a_token_for() {
    let fake = check_fake();
    fake.route(
        "POST",
        "/app/installations/2/access_tokens",
        403,
        json!({"message": "This installation has been suspended"}),
    );
    let dir = tempfile::tempdir().unwrap();
    let err = run_check(dir.path(), &fake.url).unwrap_err();
    assert!(err.contains("installation 2"), "{err}");
    assert!(err.contains("kk"), "{err}");
    assert!(err.contains("suspended"), "{err}");
}
