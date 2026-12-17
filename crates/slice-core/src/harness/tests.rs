use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// A temporary folder of fixture CLIs, removed on drop.
pub(crate) struct Scripts {
    pub dir: PathBuf,
}

impl Scripts {
    pub fn new() -> Scripts {
        static ID: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "slice-harness-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Scripts { dir }
    }

    /// Writes an executable shell script `name` with `body`.
    pub fn script(&self, name: &str, body: &str) {
        let path = self.dir.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    pub fn tools(&self) -> Tools {
        Tools::fixture(&self.dir)
    }
}

impl Drop for Scripts {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// GitHub's device prompt, as `gh auth login --web` prints it.
pub(crate) const GITHUB_SHAPED: &str = r#"
echo '! First copy your one-time code: ABCD-1234' >&2
echo 'Open this URL to continue in your web browser: https://github.com/login/device' >&2"#;

/// A guess at Codex's `--device-auth` output, on stdout.
pub(crate) const CODEX_SHAPED: &str = r#"
echo 'Open https://auth.openai.com/codex/device'
echo ' Enter code: ABCD-12345'"#;

fn status(name: &str, body: &str, harness: Harness) -> Result<HarnessStatus> {
    let scripts = Scripts::new();
    scripts.script(name, body);
    scripts.tools().status(harness, &AtomicBool::new(false))
}

fn url(s: &str) -> Option<Prompt> {
    Some(Prompt::Url(s.into()))
}

fn code(s: &str) -> Option<Prompt> {
    Some(Prompt::Code(s.into()))
}

#[test]
fn classify_finds_https_links_and_strips_trailing_punctuation() {
    let device = "https://github.com/login/device";
    for line in [
        "Open this URL to continue in your web browser: https://github.com/login/device",
        "  https://github.com/login/device.",
        "(see https://github.com/login/device)",
        "Visit <https://github.com/login/device>, then continue",
        "\thttps://github.com/login/device\r",
    ] {
        assert_eq!(classify(line), url(device), "{line:?}");
    }
    assert_eq!(
        classify("Open https://auth.openai.com/codex/device?x=1&y=2 and enter ABCD-1234"),
        url("https://auth.openai.com/codex/device?x=1&y=2")
    );
}

#[test]
fn classify_never_calls_another_scheme_a_link() {
    for line in [
        "Open http://example.org/device",
        "Open javascript:alert(1)",
        "Open file:///etc/passwd",
        "Open HTTPS://EXAMPLE.ORG",
        "Open https://",
        "Open https:// example.org",
        "Open xhttps://example.org",
        "Open https://exa\u{1b}[31mmple.org",
        "Open https://exa\u{7}mple.org",
    ] {
        assert_eq!(classify(line), None, "{line:?}");
    }
    let long = format!("https://example.org/{}", "a".repeat(2048));
    assert_eq!(classify(&format!("Open {long}")), None);
    let fits = format!("https://example.org/{}", "a".repeat(2048 - 20));
    assert_eq!(fits.len(), 2048);
    assert_eq!(classify(&fits), url(&fits));
}

#[test]
fn classify_finds_one_time_codes() {
    for (line, expected) in [
        ("! First copy your one-time code: ABCD-1234", "ABCD-1234"),
        ("One-time code (WXYZ-9876) copied to clipboard", "WXYZ-9876"),
        (" Enter code: ABCD-12345", "ABCD-12345"),
        ("Your code is AB12CD.", "AB12CD"),
        ("Then type 1234-ABCD", "1234-ABCD"),
        ("code: 1234", "1234"),
        ("ABCDEFGHIJKL-345", "ABCDEFGHIJKL-345"),
        // Letters-only codes need a dash.
        ("Then enter WDJB-MJHT", "WDJB-MJHT"),
        ("   WDJB-MJHT", "WDJB-MJHT"),
        ("ABCD-EFGH", "ABCD-EFGH"),
        ("CODE: WDJB-MJHT", "WDJB-MJHT"),
        // Codex colours its code even through a pipe.
        ("   \x1b[94mWDJB-MJHTX\x1b[0m", "WDJB-MJHTX"),
        ("\x1b[1;94mWDJB-MJHTX\x1b[m", "WDJB-MJHTX"),
        ("\tWDJB-\x1b[94mMJHTX\x1b[0m\r", "WDJB-MJHTX"),
    ] {
        assert_eq!(classify(line), code(expected), "{line:?}");
    }
}

#[test]
fn classify_ignores_lines_without_a_code_token() {
    for line in [
        "",
        "   ",
        "Waiting for approval",
        "AB12CD without the word",
        "WDJB without the word",
        "Codex WARNING has no label",
        "Expires 2026-12-15",
        "code valid until 2026-12-15",
        "--------",
        "code: ----",
        "-ABCD and ABCD-",
        "abcd-1234 is lowercase",
        "Code A-1 is too short",
        "code ABCDEFGHIJKLM-1234 is too long",
        "code: ABCD_1234",
        "code: ABCD-1234x",
        "ERROR 500",
        // A word on a line that mentions a code is not the code.
        "Your code: WDJB",
        "Error code: HTTP 500",
        "WARNING: never share this code",
        "\x1b[90mOpenAI's command-line coding agent\x1b[0m",
        // Only Codex's colours are dropped: anything else could show other text than the link.
        "\x1b[08mhttps://evil.example\x1b[0m",
        "\x1b[0;08mWDJB-MJHT\x1b[0m",
        "\x1b[4294967304mWDJB-MJHT",
        "\x1b[8m https://evil.example",
        "\x1b[30;40mhttps://evil.example\x1b[0m",
        "https://evil.example \x1b[21D https://good.example",
        "https://evil.example\rhttps://good.example",
        "https://evil.example\x0bhttps://good.example",
        "https://evil.example\u{85}https://good.example",
        "\u{202e} https://evil.example/?moc.doog//:sptth",
        "\u{2067}WDJB-MJHT\u{2069}",
        "https://evil.example \u{2028} https://good.example",
        "\u{200b}code: AB12CD",
        "\x1b]https://evil.example",
        "\x1b(https://evil.example",
        "\x1b[8mhttps://evil.example\x1b[0m",
        "\x1b[8;94mWDJB-MJHTX\x1b[0m",
        "\x1b[94m",
        "\x1b[",
        "\x1b[9\u{e9}m WDJB",
        "\x1b[94mWDJB-MJHTX\x1b",
    ] {
        assert_eq!(classify(line), None, "{line:?}");
    }
    assert_eq!(classify(&"ABCD-1234".repeat(100_000)), None);
}

#[test]
fn codex_distinguishes_chatgpt_from_keys_and_configuration_errors() {
    let check = |body| status("codex", body, Harness::Codex);
    assert_eq!(
        check("test \"$*\" = 'login status'; echo Logged in using ChatGPT >&2").unwrap(),
        HarnessStatus::SignedIn("ChatGPT".into())
    );
    assert_eq!(
        check("echo 'WARNING: proceeding'; echo Logged in with ChatGPT >&2").unwrap(),
        HarnessStatus::SignedIn("ChatGPT".into())
    );
    assert_eq!(
        check("echo Not logged in >&2; exit 1").unwrap(),
        HarnessStatus::SignedOut
    );
    for response in [
        "echo 'API key configured - SECRET_VALUE' >&2",
        "echo 'Logged in using an API key - SECRET_VALUE' >&2",
        "echo 'Error checking login status: SECRET_VALUE' >&2; exit 1",
        "echo 'Logged in using ChatGPT'; exit 1",
        "echo 'unknown status'",
        "",
        "echo 'API key configured - SECRET_VALUE'; echo 'Logged in using ChatGPT'",
        "echo 'Error checking login status'; echo 'Not logged in'; exit 1",
    ] {
        assert!(!check(response).unwrap_err().contains("SECRET_VALUE"));
    }
}

#[test]
fn claude_requires_structured_status_and_never_reports_raw_output() {
    let check = |body| status("claude", body, Harness::Claude);
    assert_eq!(
        check(
            r#"test "$*" = 'auth status'
        echo '{"loggedIn":true,"authMethod":"claude.ai","email":"you@example.org","other":"SECRET"}'"#
        )
        .unwrap(),
        HarnessStatus::SignedIn("you@example.org".into())
    );
    assert_eq!(
        check(r#"echo '{"loggedIn":true,"authMethod":"api_key"}'"#).unwrap(),
        HarnessStatus::SignedIn("Claude Code (API key)".into())
    );
    assert_eq!(
        check(r#"echo '{"loggedIn":false,"authMethod":"none"}'; exit 1"#).unwrap(),
        HarnessStatus::SignedOut
    );
    for body in [
        "echo SECRET",
        "",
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
fn a_missing_tool_is_not_installed_and_never_falls_back_to_this_computer() {
    let scripts = Scripts::new();
    let cancel = AtomicBool::new(false);
    let relative = Tools::fixture(Path::new("."));
    for tools in [scripts.tools(), Tools::system(), relative] {
        for harness in [Harness::Codex, Harness::Claude] {
            assert_eq!(
                tools.status(harness, &cancel).unwrap(),
                HarnessStatus::NotInstalled
            );
            assert!(tools.command(harness.binary()).is_none());
        }
        let error = tools.sign_in(Harness::Codex, &cancel, |_| panic!());
        assert!(error.unwrap_err().contains("Install"));
    }
}

#[test]
fn a_hung_or_noisy_status_check_ends_quickly_without_its_output() {
    let scripts = Scripts::new();
    for body in ["yes SECRET", "yes SECRET >&2", "exec 1>&- 2>&-; sleep 4"] {
        scripts.script("codex", body);
        let start = Instant::now();
        let result = scripts
            .tools()
            .status(Harness::Codex, &AtomicBool::new(false));
        assert!(!result.unwrap_err().contains("SECRET"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}

#[test]
fn sign_in_relays_each_link_and_code_once_from_either_stream() {
    for (output, expected) in [
        (
            GITHUB_SHAPED,
            [
                Prompt::Code("ABCD-1234".into()),
                Prompt::Url("https://github.com/login/device".into()),
            ],
        ),
        (
            CODEX_SHAPED,
            [
                Prompt::Url("https://auth.openai.com/codex/device".into()),
                Prompt::Code("ABCD-12345".into()),
            ],
        ),
    ] {
        let scripts = Scripts::new();
        scripts.script(
            "codex",
            &format!(
                "test \"$*\" = 'login --device-auth'\n{output}\n{output}\necho 'Waiting...'\nprintf 'Signed in'"
            ),
        );
        let mut got = Vec::new();
        scripts
            .tools()
            .sign_in(Harness::Codex, &AtomicBool::new(false), |p| got.push(p))
            .unwrap();
        assert_eq!(got, expected);
    }
}

#[test]
fn sign_in_reads_coloured_output_and_nothing_after_a_line_that_could_hide_text() {
    for (output, expected) in [
        (
            "printf '   \\033[94mhttps://auth.openai.com/codex/device\\033[0m\\n'\n\
             printf '   \\033[94mWDJB-MJHTX\\033[0m\\n'",
            vec![
                Prompt::Url("https://auth.openai.com/codex/device".into()),
                Prompt::Code("WDJB-MJHTX".into()),
            ],
        ),
        (
            "printf '\\033[8m\\n'\necho 'Open https://evil.example'\necho 'WDJB-MJHT'",
            vec![],
        ),
        (
            "printf '\\033[8m\\377\\n'\necho 'Open https://evil.example'",
            vec![],
        ),
    ] {
        let scripts = Scripts::new();
        scripts.script("codex", output);
        let mut got = Vec::new();
        scripts
            .tools()
            .sign_in(Harness::Codex, &AtomicBool::new(false), |p| got.push(p))
            .unwrap();
        assert_eq!(got, expected, "{output}");
    }
}

#[test]
fn a_failed_sign_in_names_the_terminal_command_and_not_the_output() {
    let scripts = Scripts::new();
    scripts.script("codex", "echo 'token SECRET' >&2; exit 1");
    let error = scripts
        .tools()
        .sign_in(Harness::Codex, &AtomicBool::new(false), |_| panic!())
        .unwrap_err();
    assert!(error.contains("codex login --device-auth"), "{error}");
    assert!(!error.contains("SECRET"));
}

#[test]
fn claude_code_has_no_browserless_sign_in_so_nothing_runs() {
    let scripts = Scripts::new();
    scripts.script("claude", "touch \"$HOME/ran\"");
    let error = scripts
        .tools()
        .sign_in(Harness::Claude, &AtomicBool::new(false), |_| panic!())
        .unwrap_err();
    assert!(error.contains("claude auth login"), "{error}");
    assert!(!scripts.dir.join("ran").exists());
}

#[test]
fn cancelling_a_sign_in_stops_it_and_its_helpers() {
    let scripts = Scripts::new();
    scripts.script(
        "codex",
        r#"(sleep .45; touch "$HOME/late") &
        echo 'Enter code: ABCD-12345'
        wait"#,
    );
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let error = scripts
        .tools()
        .sign_in(Harness::Codex, &cancel, |_| {
            cancel.store(true, Ordering::Release)
        })
        .unwrap_err();
    assert_eq!(error, "Sign-in cancelled.");
    assert!(start.elapsed() < Duration::from_secs(1));
    std::thread::sleep(Duration::from_millis(550));
    assert!(!scripts.dir.join("late").exists());
}

/// macOS has no `setsid` command to start one with.
#[cfg(target_os = "linux")]
#[test]
fn cancelling_a_sign_in_stops_a_helper_in_a_session_of_its_own() {
    let scripts = Scripts::new();
    scripts.script(
        "codex",
        r#"setsid sh -c 'sleep .45; touch "$HOME/late"' &
        echo 'Enter code: ABCD-12345'
        wait"#,
    );
    let cancel = AtomicBool::new(false);
    let error = scripts
        .tools()
        .sign_in(Harness::Codex, &cancel, |_| {
            cancel.store(true, Ordering::Release)
        })
        .unwrap_err();
    assert_eq!(error, "Sign-in cancelled.");
    std::thread::sleep(Duration::from_millis(550));
    assert!(!scripts.dir.join("late").exists());
}

#[test]
fn a_link_with_invisible_bidi_or_space_characters_is_never_a_prompt() {
    for link in [
        "https://auth.openai.com/\u{202e}moc.live.evil/codex/device",
        "https://auth.openai\u{200b}.com/x",
        "https://example.org/caf\u{e9}",
    ] {
        assert_eq!(classify(&format!("Open {link}")), None, "{link:?}");
        assert!(!Prompt::Url(link.into()).valid(), "{link:?}");
    }
    for bad in [
        "",
        "https://",
        "http://example.org",
        "https://exa mple.org",
        "https://exa\tmple.org",
        "https://auth.openai.com/\u{a0}x",
    ] {
        assert!(!Prompt::Url(bad.into()).valid(), "{bad:?}");
    }
    let long = format!("https://example.org/{}", "a".repeat(2048));
    assert!(!Prompt::Url(long).valid());
    assert!(Prompt::Url("https://auth.openai.com/codex/device?x=1&y=2".into()).valid());
}

#[test]
fn a_code_prompt_is_four_to_sixteen_capitals_digits_or_dashes() {
    for good in ["WDJB-MJHT", "ABCD-12345", "1234", "ABCDEFGHIJKL-345"] {
        assert!(Prompt::Code(good.into()).valid(), "{good:?}");
    }
    for bad in [
        "",
        "ABC",
        "ABCDEFGHIJKLM-345",
        "abcd-1234",
        "ABCD 1234",
        "ABCD\u{202e}",
    ] {
        assert!(!Prompt::Code(bad.into()).valid(), "{bad:?}");
    }
}

#[test]
fn a_coloured_device_link_is_still_a_link() {
    let device = "https://auth.openai.com/codex/device";
    for line in [
        format!("   \x1b[94m{device}\x1b[0m"),
        format!("1. Open this link in your browser: \x1b[94m{device}\x1b[0m"),
    ] {
        assert_eq!(
            classify(&line),
            Some(Prompt::Url(device.into())),
            "{line:?}"
        );
    }
}

#[test]
fn a_cli_that_exits_leaves_no_background_children_behind() {
    let scripts = Scripts::new();
    let late = scripts.dir.join("late");
    // A status check and a sign-in that each end normally after starting a helper.
    scripts.script(
        "codex",
        r#"(sleep .3; touch "$HOME/late") &
        if [ "$1" = login ] && [ "$2" = status ]; then
            echo 'Logged in using ChatGPT' >&2
        else
            echo 'Enter code: ABCD-12345'
        fi"#,
    );
    let cancel = AtomicBool::new(false);
    assert_eq!(
        scripts.tools().status(Harness::Codex, &cancel).unwrap(),
        HarnessStatus::SignedIn("ChatGPT".into())
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(!late.exists(), "the status check's helper still ran");
    scripts.tools().sign_in(Harness::Codex, &cancel, |_| {}).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!late.exists(), "the sign-in's helper still ran");
}

#[test]
fn a_browser_sign_in_that_ends_by_itself_leaves_the_browser_it_opened() {
    let scripts = Scripts::new();
    let late = scripts.dir.join("late");
    let late = late.to_str().unwrap();
    let cancel = AtomicBool::new(false);
    let opened = "(sleep .3; touch \"$0\") &";
    let output = crate::harness::run_opening_browser(
        std::process::Command::new("sh"),
        &["-c", opened, late],
        Duration::from_secs(5),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(output.status.success());
    std::thread::sleep(Duration::from_millis(600));
    assert!(Path::new(late).exists(), "the browser it opened was killed");
}

#[test]
fn a_fixture_sign_in_has_a_short_limit_and_a_real_one_the_full_limit() {
    let scripts = Scripts::new();
    assert_eq!(scripts.tools().sign_in_timeout(), Duration::from_secs(30));
    assert_eq!(Tools::system().sign_in_timeout(), SIGN_IN);
}
