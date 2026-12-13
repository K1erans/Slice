use super::*;
use std::{cell::RefCell, fs, os::unix::fs::PermissionsExt, time::Instant};
use tempfile::TempDir;

fn script(dir: &TempDir, name: &str, body: &str) {
    let path = dir.path().join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn status(name: &str, body: &str, provider: Provider) -> Result<Option<String>, String> {
    let dir = TempDir::new().unwrap();
    script(&dir, name, body);
    Tools::fixture(dir.path()).status(provider, &AtomicBool::new(false))
}

#[test]
fn codex_distinguishes_chatgpt_from_keys_and_configuration_errors() {
    let check = |body| status("codex", body, Provider::Codex);
    assert_eq!(
        check("echo Logged in using ChatGPT >&2")
            .unwrap()
            .as_deref(),
        Some("ChatGPT")
    );
    assert_eq!(check("echo Not logged in >&2; exit 1").unwrap(), None);
    for response in [
        "echo 'API key configured - SECRET_VALUE' >&2",
        "echo 'Logged in using an API key - SECRET_VALUE' >&2",
        "echo 'Error checking login status: SECRET_VALUE' >&2; exit 1",
        "echo 'Logged in using ChatGPT'; exit 1",
        "echo 'unknown status'",
        "echo 'API key configured - SECRET_VALUE'; echo 'Logged in using ChatGPT'",
        "echo 'Error checking login status'; echo 'Not logged in'; exit 1",
    ] {
        assert!(!check(response).unwrap_err().contains("SECRET_VALUE"));
    }
}

#[test]
fn claude_requires_structured_status_and_never_displays_raw_output() {
    let check = |body| status("claude", body, Provider::Claude);
    assert_eq!(check(r#"test "$*" = 'auth status'
        echo '{"loggedIn":true,"authMethod":"claude.ai","email":"you@example.org","other":"SECRET"}'"#).unwrap().as_deref(),Some("you@example.org"));
    assert_eq!(
        check(r#"echo '{"loggedIn":false,"authMethod":"none"}'; exit 1"#).unwrap(),
        None
    );
    for body in [
        "echo SECRET",
        r#"echo '{"loggedIn":true,"authMethod":"claude.ai","email":"https://user@example.org/?token=SECRET"}'"#,
        r#"echo '{"loggedIn":true,"authMethod":"claude.ai","email":"user@example.org?token=SECRET"}'"#,
        r#"echo '{"loggedIn":true,"email":"bad\nSECRET"}'"#,
        r#"echo '{"loggedIn":true,"authMethod":"none"}'"#,
        r#"echo '{"loggedIn":false,"authMethod":"api_key"}'; exit 1"#,
        "echo ERROR >&2; exit 1",
    ] {
        assert!(!check(body).unwrap_err().contains("SECRET"));
    }
}

#[test]
fn github_status_identifies_no_session_without_turning_network_errors_into_logins() {
    let check = |body| status("gh", body, Provider::GitHub);
    assert_eq!(
        check(
            r#"test "$*" = 'api --hostname github.com user'
        echo '{"login":"octo-cat","name":"SECRET"}'"#
        )
        .unwrap()
        .as_deref(),
        Some("octo-cat")
    );
    assert_eq!(check("exit 4").unwrap(), None);
    for body in [
        "echo 'unexpected error SECRET' >&2; exit 1",
        r#"echo '{"login":"bad/path"}'"#,
        r#"echo '{"login":" "}'"#,
        "echo 'invalid json'",
    ] {
        assert!(!check(body).unwrap_err().contains("SECRET"));
    }
}

#[test]
fn github_reports_the_actual_code_before_approval_and_only_opens_the_fixed_url() {
    let dir = TempDir::new().unwrap();
    let tools = Tools::fixture(dir.path());
    let cancel = AtomicBool::new(false);
    script(
        &dir,
        "gh",
        r#"
        test "$*" = 'auth login --hostname github.com --web --skip-ssh-key'
        printf '! First copy your one-time code: ABCD-' >&2
        sleep 0.03
        printf '1234\nOpen this URL to continue in your web browser: https://example.org/evil\n' >&2
        for i in 1 2 3 4 5 6 7 8 9 10; do
            test ! -f "$HOME/opened" || exit 0
            sleep 0.05
        done
        exit 1"#,
    );
    script(
        &dir,
        if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        },
        r#"
        test "$#" = 1
        test "$1" = 'https://github.com/login/device'
        touch "$HOME/opened""#,
    );
    let codes = RefCell::new(Vec::new());
    tools
        .login(Provider::GitHub, &cancel, |value| {
            codes.borrow_mut().push(value);
            tools.open_device().unwrap();
        })
        .unwrap();
    assert_eq!(*codes.borrow(), ["ABCD-1234"]);
}

#[test]
fn harness_login_uses_the_provider_browser_command_without_exposing_urls() {
    let dir = TempDir::new().unwrap();
    let tools = Tools::fixture(dir.path());
    for (name, command, provider) in [
        ("codex", "login", Provider::Codex),
        ("claude", "auth login", Provider::Claude),
    ] {
        script(
            &dir,
            name,
            &format!(
                r#"
        test "$*" = '{command}'
        test "$HOME" = "$PWD"
        echo 'https://example.org/?token=SECRET' >&2
        "#
            ),
        );
        tools
            .login(provider, &AtomicBool::new(false), |_| panic!())
            .unwrap();
    }
}

#[test]
fn invalid_device_codes_and_denied_logins_stay_private() {
    let dir = TempDir::new().unwrap();
    script(
        &dir,
        "gh",
        r#"echo '! First copy your one-time code: SECRET@1234' >&2
        echo 'HTTPS_ERROR SECRET'; exit 1"#,
    );
    let result =
        Tools::fixture(dir.path()).login(Provider::GitHub, &AtomicBool::new(false), |_| panic!());
    assert!(!result.unwrap_err().contains("SECRET"));
}

#[test]
fn repository_pages_require_the_expected_viewer_and_valid_names() {
    let dir = TempDir::new().unwrap();
    let tools = Tools::fixture(dir.path());
    let page = |user, name| serde_json::json!({"data":{"viewer":{"login":user,"repositories":{"nodes":[{"nameWithOwner":name}]}}}});
    let list = |pages: serde_json::Value| {
        script(&dir, "gh", &format!("echo '{pages}'"));
        tools.repos("octo", &AtomicBool::new(false))
    };
    let first = page("octo", "org/repo");
    let mut mixed = page("octo", "org/-flag");
    mixed["data"]["viewer"]["repositories"]["nodes"] = serde_json::json!([
        {"nameWithOwner": "org/-flag"},
        {"nameWithOwner": "org/.."},
        {"nameWithOwner": "org/another"}
    ]);
    assert_eq!(
        list(serde_json::json!([first, mixed, page("octo", "octo/last")])).unwrap(),
        Listing::Names(vec![
            "org/repo".into(),
            "org/another".into(),
            "octo/last".into()
        ])
    );
    assert_eq!(
        list(serde_json::json!([mixed, page("other", "other/private")])).unwrap(),
        Listing::AccountChanged
    );
    assert_eq!(
        list(serde_json::json!([first, page("octo", "octo/test.v1")])).unwrap(),
        Listing::Names(vec!["org/repo".into(), "octo/test.v1".into()])
    );
    assert_eq!(
        list(serde_json::json!([first, page("other", "other/private")])).unwrap(),
        Listing::AccountChanged
    );
    for invalid in [
        "org/..",
        "https://evil.com/repo",
        "org/one/two",
        "org/./",
        "org/-flag",
        "org/a b",
    ] {
        assert!(list(serde_json::json!([page("octo", invalid)])).is_err());
    }
    assert!(list(serde_json::json!([])).is_err());
    assert!(list(serde_json::json!([{"errors":[{"message":"SECRET"}]}])).is_err());
}

#[test]
fn a_fixture_with_no_executables_cannot_fall_back_to_installed_tools() {
    let dir = TempDir::new().unwrap();
    let tools = Tools::fixture(dir.path());
    for provider in [Provider::GitHub, Provider::Codex, Provider::Claude] {
        let error = tools.status(provider, &AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("Install"));
    }
}

#[test]
fn cancellation_stops_the_login_and_its_helpers() {
    let dir = TempDir::new().unwrap();
    script(
        &dir,
        "gh",
        r#"(sleep .45; touch "$HOME/late") &
        echo '! First copy your one-time code: ABCD-1234' >&2
        wait"#,
    );
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let result = Tools::fixture(dir.path()).login(Provider::GitHub, &cancel, |_| {
        cancel.store(true, std::sync::atomic::Ordering::Release)
    });
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_secs(1));
    std::thread::sleep(Duration::from_millis(550));
    assert!(!dir.path().join("late").exists());
}

#[test]
fn output_limits_and_closed_streams_do_not_hang() {
    let dir = TempDir::new().unwrap();
    let tools = Tools::fixture(dir.path());
    for body in ["yes SECRET", "exec 1>&- 2>&-; sleep 4"] {
        script(&dir, "codex", body);
        let start = Instant::now();
        let result = tools.status(Provider::Codex, &AtomicBool::new(false));
        assert!(!result.unwrap_err().contains("SECRET"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}

#[test]
fn a_browser_that_waits_for_its_window_is_not_killed_like_a_login_tool() {
    let dir = TempDir::new().unwrap();
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    script(
        &dir,
        opener,
        r#"
        sleep 1.2
        touch "$HOME/browser-finished"
    "#,
    );
    let start = Instant::now();
    Tools::fixture(dir.path()).open_device().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    while !dir.path().join("browser-finished").exists() {
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(20));
    }
}
