use super::*;
use rune::{App, Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn runtime() -> Runtime<State> {
    let mut rt =
        App::new(crate::startup_spec()).headless_runtime((1360., 820.), Env::new(true, 1.));
    rt.frame(0.);
    rt
}

#[test]
fn fresh_launch_requires_an_explicit_choice() {
    let mut rt = runtime();
    assert_eq!(rt.state.route, Route::Welcome);
    for key in ["welcome/sign-in", "welcome/local-only"] {
        assert!(rt.find(key).is_some(), "missing {key}");
    }
    for c in ['1', '2', '3', '4', 'p', 'r', 't', ','] {
        rt.key(KeyEvent {
            key: Key::Command(c),
            mods: Mods {
                cmd: true,
                ctrl: true,
                ..Default::default()
            },
        });
        rt.frame(0.1);
        assert_eq!(rt.state.route, Route::Welcome);
    }
    rt.click("welcome/local-only");
    rt.frame(0.1);
    assert!(rt.find("welcome/chatgpt").is_some());
    assert!(rt.find("welcome/claude").is_some());
    rt.click("welcome/continue");
    rt.frame(0.1);
    assert!(rt.find("welcome/add-local").is_some());
    rt.click("welcome/clone");
    rt.frame(0.1);
    assert!(rt.find("add-repo/url").is_some());
    assert!(rt.find("add-repo/your-repo/0").is_none());
}

fn settle(rt: &mut Runtime<State>) {
    let start = Instant::now();
    loop {
        rt.frame(0.06);
        if rt.state.accounts.jobs.is_empty() && !rt.state.local.busy() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "background job timed out"
        );
        std::thread::sleep(Duration::from_millis(8));
    }
    rt.frame(0.06);
}

fn isolated(dir: &TempDir) -> Runtime<State> {
    let mut rt = runtime();
    rt.update(|s, _| {
        s.accounts = Accounts::load(Some(dir.path().into()), cli::Tools::fixture(dir.path()))
    });
    settle(&mut rt);
    rt
}

#[test]
fn local_choice_survives_restart_and_sign_out_restores_start() {
    let dir = TempDir::new().unwrap();
    let mut rt = isolated(&dir);
    rt.click("welcome/local-only");
    settle(&mut rt);
    rt.click("welcome/continue");
    settle(&mut rt);
    let mut next = isolated(&dir);
    assert!(next.find("welcome/demo").is_some());
    next.click("welcome/demo");
    settle(&mut next);
    assert_eq!(next.state.route, Route::Changes);
    next.click("sidebar/settings");
    settle(&mut next);
    next.click("settings/account/sign-out");
    settle(&mut next);
    assert!(next.find("welcome/sign-in").is_some());
    assert!(isolated(&dir).find("welcome/sign-in").is_some());
}

#[cfg(unix)]
fn tool(dir: &TempDir, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.path().join(name);
    std::fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(
        rt.find(key).is_some(),
        "missing {key} with {:?}",
        rt.state.accounts.flow
    );
    rt.click(key);
    settle(rt);
}

#[cfg(unix)]
const LOGGED_IN: &str = r#"
if [ "$1" = api ] && [ "$4" = user ]; then
    echo '{"login":"octo"}'
elif [ "$1" = api ] && [ "$4" = graphql ]; then
    echo '[{"data":{"viewer":{"login":"octo","repositories":{"nodes":[{"nameWithOwner":"octo/repo"}]}}}}]'
else
    exit 23
fi
"#;

#[cfg(unix)]
#[test]
fn confirmed_github_lists_real_clone_targets_and_rechecks_account() {
    let dir = TempDir::new().unwrap();
    tool(&dir, "gh", LOGGED_IN);
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/sign-in");
    assert_eq!(
        rt.state.accounts.flow,
        Flow::Confirm(Provider::GitHub, "octo".into())
    );
    tool(&dir, "gh", r#"echo '{"login":"another"}'"#);
    click(&mut rt, "welcome/confirm");
    assert_eq!(
        rt.state.accounts.flow,
        Flow::Confirm(Provider::GitHub, "another".into())
    );
    tool(&dir, "gh", LOGGED_IN);
    click(&mut rt, "welcome/confirm");
    click(&mut rt, "welcome/confirm");
    assert_eq!(rt.state.accounts.repos, Repositories::Idle);
    click(&mut rt, "welcome/continue");
    click(&mut rt, "welcome/github/0");
    assert_eq!(
        rt.state.add_repo_ui.url.text,
        "https://github.com/octo/repo"
    );
    assert!(rt.find("add-repo/your-repo/0").is_none());
    tool(&dir, "gh", r#"echo '{"login":"another"}'"#);
    let rt = isolated(&dir);
    assert!(matches!(
        rt.state.accounts.status(Provider::GitHub),
        Status::Unavailable(_)
    ));
    assert!(rt.find("welcome/github/0").is_none());
    assert!(rt.find("welcome/add-local").is_some());
}

#[cfg(unix)]
#[test]
fn live_selection_replaces_a_sample_even_when_the_urls_match() {
    for full in ["octo/repo", "kk/dotfiles"] {
        let dir = TempDir::new().unwrap();
        tool(&dir, "gh", &LOGGED_IN.replace("octo/repo", full));
        let mut rt = isolated(&dir);
        click(&mut rt, "welcome/local-only");
        click(&mut rt, "welcome/continue");
        click(&mut rt, "welcome/demo");
        click(&mut rt, "sidebar/settings");
        rt.state
            .accounts
            .statuses
            .insert(Provider::GitHub, Status::Checking);
        click(&mut rt, "settings/account/add-repo");
        click(&mut rt, "add-repo/your-repo/0");
        let demo_label = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Clone demo"))
        };
        assert!(demo_label(&rt));
        // Finish verification with the sample still selected in the open dialog.
        rt.update(|s, _| {
            s.accounts.start(Task::Verify(Provider::GitHub), |_, _, _| {
                Ok(Reply::Verified(Status::Connected("octo".into())))
            });
        });
        settle(&mut rt);
        assert!(demo_label(&rt));
        click(&mut rt, "welcome/github/0");
        assert_eq!(
            rt.state.add_repo_ui.url.text,
            format!("https://github.com/{full}")
        );
        assert!(!demo_label(&rt));

        // Stop the real clone at the destination check, before spawning Git.
        rt.state.settings.clone_dir = dir.path().display().to_string();
        std::fs::create_dir(dir.path().join(full.split_once('/').unwrap().1)).unwrap();
        click(&mut rt, "add-repo/submit");
        assert!(
            rt.state
                .local
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("Destination already exists")
        );
    }
}

#[cfg(unix)]
#[test]
fn cancelling_a_recheck_keeps_only_a_matching_identity_connected() {
    let dir = TempDir::new().unwrap();
    let session = |email: &str| {
        tool(
            &dir,
            "claude",
            &format!(r#"echo '{{"loggedIn":true,"email":"{email}","authMethod":"claude.ai"}}'"#),
        );
    };
    let first = "first@example.test";
    let second = "second@example.test";
    session(first);
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/local-only");
    click(&mut rt, "welcome/claude");
    click(&mut rt, "welcome/confirm");
    rt.update(|s, tx| connect(s, Provider::Claude, tx));
    settle(&mut rt);
    click(&mut rt, "welcome/cancel");
    assert_eq!(rt.state.accounts.connected(Provider::Claude), Some(first));

    session(second);
    rt.update(|s, tx| connect(s, Provider::Claude, tx));
    settle(&mut rt);
    assert_eq!(
        rt.state.accounts.flow,
        Flow::Confirm(Provider::Claude, second.into())
    );
    click(&mut rt, "welcome/cancel");
    click(&mut rt, "welcome/continue");
    assert_eq!(rt.state.accounts.connected(Provider::Claude), None);
    assert_eq!(rt.state.accounts.remembered[&Provider::Claude], first);
    click(&mut rt, "welcome/back");
    click(&mut rt, "welcome/claude");
    click(&mut rt, "welcome/confirm");
    assert_eq!(rt.state.accounts.connected(Provider::Claude), Some(second));
}

#[cfg(unix)]
#[test]
fn a_device_code_cannot_self_approve_or_complete_after_cancel() {
    let dir = TempDir::new().unwrap();
    tool(&dir, "gh", LOGGED_IN);
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/sign-in");
    click(&mut rt, "welcome/confirm");
    click(&mut rt, "welcome/back");
    assert_eq!(rt.state.accounts.connected(Provider::GitHub), Some("octo"));
    tool(
        &dir,
        "gh",
        r#"
if [ "$1" = api ]; then exit 4; fi
echo '! First copy your one-time code: ABCD-1234' >&2
exec /bin/sleep 60
"#,
    );
    rt.update(|s, tx| connect(s, Provider::GitHub, tx));
    let start = Instant::now();
    while rt.find("welcome/copy-code").is_none() {
        rt.frame(0.1);
        std::thread::sleep(Duration::from_millis(5));
        assert!(
            start.elapsed().as_secs() < 4,
            "{:?}",
            rt.state.accounts.flow
        );
    }
    poll(&mut rt.state, 600., &mut Tx::default());
    assert_eq!(rt.state.accounts.flow, Flow::Device("ABCD-1234".into()));
    assert_eq!(rt.state.accounts.connected(Provider::GitHub), None);
    rt.click("welcome/cancel");
    rt.frame(0.05);
    click(&mut rt, "welcome/local-only");
    assert_eq!(rt.state.accounts.connected(Provider::GitHub), None);
    click(&mut rt, "welcome/continue");
    assert!(rt.find("welcome/demo").is_some());
    assert!(
        !std::fs::read_to_string(dir.path().join("connections.json"))
            .unwrap()
            .contains("ABCD-1234")
    );
}

#[cfg(unix)]
#[test]
fn new_login_verifies_status_after_browser_approval_and_can_retry() {
    let dir = TempDir::new().unwrap();
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/sign-in");
    assert!(matches!(rt.state.accounts.flow, Flow::Failed(..)));
    tool(
        &dir,
        "gh",
        r#"
if [ "$1" = api ]; then exit 4; fi
echo 'secret-response' >&2
exit 0
"#,
    );
    click(&mut rt, "welcome/retry");
    assert!(matches!(rt.state.accounts.flow, Flow::Failed(..)));
    assert!(!format!("{:?}", rt.state.accounts.flow).contains("secret-response"));
    tool(
        &dir,
        "gh",
        &format!(
            r#"
if [ "$1" = auth ]; then
    echo '! First copy your one-time code: EFGH-1234' >&2
    touch "$HOME/approved"
    exit 0
fi
if ! [ -f "$HOME/approved" ]; then exit 4; fi
{LOGGED_IN}
"#
        ),
    );
    click(&mut rt, "welcome/retry");
    assert_eq!(rt.state.accounts.connected(Provider::GitHub), Some("octo"));
    click(&mut rt, "welcome/continue");
    assert!(rt.find("welcome/github/0").is_some());
}

#[cfg(unix)]
#[test]
fn independent_harnesses_survive_checkout_switches_and_restart() {
    let dir = TempDir::new().unwrap();
    let checkout = crate::local::fixture::Repo::new();
    tool(
        &dir,
        "codex",
        r#"
if [ "$2" = status ]; then echo 'Logged in using ChatGPT' >&2; else exit 2; fi
"#,
    );
    tool(
        &dir,
        "claude",
        r#"
if [ "$2" = login ]; then touch "$HOME/claude-connected"; exit 0; fi
if [ -f "$HOME/claude-connected" ]; then
    echo '{"loggedIn":true,"email":"me@example.test","authMethod":"claude.ai"}'
else
    echo '{"loggedIn":false}'
    exit 1
fi
"#,
    );
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/local-only");
    click(&mut rt, "welcome/chatgpt");
    click(&mut rt, "welcome/confirm");
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Codex));
    click(&mut rt, "welcome/continue");
    click(&mut rt, "welcome/add-local");
    rt.update(|s, _| s.add_repo_ui.local_path = TextEdit::new(checkout.root.to_str().unwrap()));
    settle(&mut rt);
    click(&mut rt, "add-repo/submit");
    assert!(rt.state.is_local());
    assert_eq!(rt.state.account.login, "Slice Test");
    assert_eq!(
        rt.state.accounts.connected(Provider::Codex),
        Some("ChatGPT")
    );
    click(&mut rt, "sidebar/settings");
    click(&mut rt, "settings/account/claude/connect");
    assert_eq!(rt.state.route, Route::Settings(SettingsTab::Account));
    assert_eq!(
        rt.state.accounts.connected(Provider::Claude),
        Some("me@example.test")
    );
    click(&mut rt, "settings/account/claude/prefer");
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Claude));
    rt.update(|s, tx| crate::local::select(s, 0, tx));
    settle(&mut rt);
    assert!(!rt.state.is_local());
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Claude));
    let mut next = isolated(&dir);
    assert_eq!(next.state.accounts.preferred, Some(Provider::Claude));
    assert_eq!(next.state.accounts.connected(Provider::GitHub), None);
    click(&mut next, "welcome/demo");
    click(&mut next, "sidebar/settings");
    click(&mut next, "settings/account/claude/disconnect");
    assert_eq!(next.state.accounts.preferred, Some(Provider::Codex));
    let last = isolated(&dir);
    assert_eq!(last.state.accounts.preferred, Some(Provider::Codex));
    assert_eq!(
        last.state.accounts.status(Provider::Claude),
        &Status::Disconnected
    );
    assert!(dir.path().join("claude-connected").exists());
}

#[test]
fn bad_or_unwritable_storage_preserves_offline_access() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("connections.json");
    std::fs::write(&path, "garbage").unwrap();
    let mut rt = isolated(&dir);
    assert!(rt.find("welcome/warning").is_some());
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    rt.click("welcome/local-only");
    settle(&mut rt);
    rt.click("welcome/continue");
    settle(&mut rt);
    assert!(rt.find("welcome/warning").is_some());
    assert!(rt.find("welcome/add-local").is_some());
}

#[cfg(unix)]
#[test]
fn settings_connection_supplies_clone_targets_without_losing_workspace() {
    let dir = TempDir::new().unwrap();
    tool(&dir, "gh", LOGGED_IN);
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/local-only");
    click(&mut rt, "welcome/continue");
    click(&mut rt, "welcome/demo");
    click(&mut rt, "sidebar/settings");
    click(&mut rt, "settings/account/github/connect");
    click(&mut rt, "welcome/confirm");
    click(&mut rt, "settings/account/add-repo");
    click(&mut rt, "welcome/github/0");
    assert_eq!(
        rt.state.add_repo_ui.url.text,
        "https://github.com/octo/repo"
    );
    assert!(!rt.state.add_repo_ui.from_welcome);
    click(&mut rt, "add-repo/cancel");
    assert_eq!(rt.state.route, Route::Settings(SettingsTab::Account));
    click(&mut rt, "settings/account/github/disconnect");
    assert_eq!(rt.state.accounts.repos, Repositories::Idle);
}

#[cfg(unix)]
#[test]
fn a_different_viewer_while_listing_disables_the_previous_connection() {
    let dir = TempDir::new().unwrap();
    tool(
        &dir,
        "gh",
        &LOGGED_IN.replace("\"login\":\"octo\",", "\"login\":\"another\","),
    );
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/sign-in");
    click(&mut rt, "welcome/confirm");
    click(&mut rt, "welcome/continue");
    assert!(matches!(
        rt.state.accounts.status(Provider::GitHub),
        Status::Unavailable(_)
    ));
    assert!(rt.find("welcome/github/0").is_none());
    assert!(rt.find("welcome/add-local").is_some());
    tool(&dir, "gh", LOGGED_IN);
    click(&mut rt, "welcome/back");
    click(&mut rt, "welcome/back");
    click(&mut rt, "welcome/sign-in");
    click(&mut rt, "welcome/confirm");
    click(&mut rt, "welcome/continue");
    assert!(rt.find("welcome/github/0").is_some());
}

#[cfg(unix)]
#[test]
fn onboard_with_both_providers_and_choose_a_default() {
    let dir = TempDir::new().unwrap();
    tool(&dir, "gh", LOGGED_IN);
    tool(&dir, "codex", "echo 'Logged in using ChatGPT' >&2");
    tool(
        &dir,
        "claude",
        r#"echo '{"loggedIn":true,"email":"me@example.test","authMethod":"claude.ai"}'"#,
    );
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/sign-in");
    click(&mut rt, "welcome/confirm");
    assert_eq!(rt.state.accounts.step, Step::Providers);
    assert!(rt.state.accounts.installed(Provider::Claude));
    click(&mut rt, "welcome/chatgpt");
    click(&mut rt, "welcome/confirm");
    let mut rt = isolated(&dir);
    assert_eq!(rt.state.accounts.step, Step::Providers);
    assert_eq!(rt.state.accounts.connected(Provider::GitHub), Some("octo"));
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Codex));
    click(&mut rt, "welcome/claude");
    click(&mut rt, "welcome/confirm");
    click(&mut rt, "welcome/preferred-trigger");
    click(&mut rt, "welcome/preferred-option-claude");
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Claude));
    click(&mut rt, "welcome/continue");
    assert!(rt.find("welcome/github/0").is_some());
    let mut rt = isolated(&dir);
    assert_eq!(rt.state.accounts.step, Step::Repository);
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Claude));
    click(&mut rt, "welcome/back");
    click(&mut rt, "welcome/claude/disconnect");
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Codex));
    click(&mut rt, "welcome/back");
    click(&mut rt, "welcome/disconnect-github");
    click(&mut rt, "welcome/local-only");
    assert!(rt.find("welcome/chatgpt/disconnect").is_some());
    click(&mut rt, "welcome/continue");
    assert!(rt.find("welcome/github/0").is_none());
}

#[test]
fn existing_onboarded_user_goes_straight_to_repositories() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("connections.json"),
        r#"{"onboarded":true,"identities":{},"preferred":null}"#,
    )
    .unwrap();
    let rt = isolated(&dir);
    assert!(rt.find("welcome/choose-repo").is_some());
}

#[cfg(unix)]
#[test]
fn provider_setup_checks_installation_without_starting_tools_and_allows_retry() {
    let dir = TempDir::new().unwrap();
    tool(&dir, "codex", "touch \"$HOME/invoked\"; exit 1");
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/step/1");
    assert!(rt.state.accounts.installed(Provider::Codex));
    assert!(!dir.path().join("invoked").exists());
    click(&mut rt, "welcome/chatgpt");
    assert!(dir.path().join("invoked").exists());
    assert!(rt.find("welcome/retry").is_some());
    click(&mut rt, "welcome/cancel");
    assert!(rt.find("welcome/providers").is_some());
    click(&mut rt, "welcome/step/2");
    assert!(rt.find("welcome/add-local").is_some());
    click(&mut rt, "welcome/step/0");
    assert!(rt.find("welcome/sign-in").is_some());
}

#[cfg(unix)]
#[test]
fn temporarily_unavailable_preference_can_be_changed_explicitly() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("connections.json"),r#"{"onboarded":true,"providers_pending":true,"identities":{"codex":"ChatGPT","claude":"me@example.test"},"preferred":"claude"}"#).unwrap();
    tool(&dir, "codex", "echo 'Logged in using ChatGPT' >&2");
    let mut rt = isolated(&dir);
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Claude));
    click(&mut rt, "welcome/prefer-available");
    assert_eq!(rt.state.accounts.preferred, Some(Provider::Codex));
    click(&mut rt, "welcome/continue");
    assert_eq!(
        isolated(&dir).state.accounts.preferred,
        Some(Provider::Codex)
    );
}

// Harness per host: the open repository's host's Codex and Claude Code, in Settings → Account
// and the Providers step. These set the host's state directly; `host_server` runs it for real.

fn shows(rt: &Runtime<State>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some(text))
}

/// Settings → Account in the demo, with a remote repository on `host` open and, unless
/// `statuses` is None, the host already checked.
fn on_host(dir: &TempDir, host: &str, statuses: Option<[HostStatus; 2]>) -> (Runtime<State>, Host) {
    let host = Host::parse(host).unwrap();
    let mut rt = isolated(dir);
    click(&mut rt, "welcome/local-only");
    click(&mut rt, "welcome/continue");
    click(&mut rt, "welcome/demo");
    click(&mut rt, "sidebar/settings");
    rt.update(|s, _| {
        s.local.set_location(Some(crate::local::Location::Remote {
            host: host.clone(),
            path: "/srv/app".into(),
        }));
        if let Some([codex, claude]) = statuses {
            s.accounts.hosts.insert(
                host.clone(),
                HashMap::from([(Harness::Codex, codex), (Harness::Claude, claude)]),
            );
        }
    });
    settle(&mut rt);
    (rt, host)
}

fn checked(status: HarnessStatus) -> HostStatus {
    HostStatus::Checked(Ok(status))
}

#[test]
fn host_rows_show_the_hosts_harnesses_and_keep_github_on_this_computer() {
    let dir = TempDir::new().unwrap();
    let (mut rt, host) = on_host(
        &dir,
        "devbox",
        Some([
            checked(HarnessStatus::SignedIn("ChatGPT".into())),
            checked(HarnessStatus::SignedOut),
        ]),
    );
    rt.update(|s, _| s.accounts.preferred = Some(Provider::Codex));
    settle(&mut rt);
    assert!(shows(&rt, "On devbox · ChatGPT"));
    assert!(shows(&rt, "On devbox · Signed out"));
    assert!(rt.find("settings/account/codex/preferred").is_some());
    assert!(rt.find("settings/account/claude/host-sign-in").is_some());
    for gone in [
        "settings/account/codex/host-sign-in",
        "settings/account/codex/disconnect",
        "settings/account/codex/prefer",
        "settings/account/codex/connect",
        "settings/account/claude/connect",
        "settings/account/claude/preferred",
    ] {
        assert!(rt.find(gone).is_none(), "{gone}");
    }
    assert!(rt.find("settings/account/github/connect").is_some());
    assert!(
        rt.state.accounts.jobs.is_empty(),
        "a checked host isn't checked again"
    );

    for (status, label) in [
        (
            checked(HarnessStatus::NotInstalled),
            "On devbox · Not installed",
        ),
        (HostStatus::Checking, "On devbox · Checking…"),
        (
            HostStatus::Checked(Err("Lost connection to devbox.".into())),
            "On devbox · Lost connection to devbox.",
        ),
    ] {
        rt.update(|s, _| {
            s.accounts
                .hosts
                .get_mut(&host)
                .unwrap()
                .insert(Harness::Claude, status);
        });
        settle(&mut rt);
        assert!(shows(&rt, label), "{label}");
        assert!(rt.find("settings/account/claude/host-sign-in").is_none());
    }

    rt.update(|s, _| {
        s.route = Route::Welcome;
        s.accounts.show(Step::Providers);
        s.accounts
            .hosts
            .get_mut(&host)
            .unwrap()
            .insert(Harness::Claude, checked(HarnessStatus::SignedOut));
    });
    settle(&mut rt);
    assert!(shows(&rt, "On devbox · ChatGPT"));
    assert!(shows(&rt, "On devbox · Signed out"));
    assert!(rt.find("welcome/claude/host-sign-in").is_some());
    assert!(rt.find("welcome/chatgpt/host-sign-in").is_none());
    assert!(rt.find("welcome/chatgpt/disconnect").is_none());
    assert!(rt.find("welcome/chatgpt").is_none());
}

#[test]
fn claude_code_on_a_host_shows_the_terminal_command_and_runs_nothing() {
    let dir = TempDir::new().unwrap();
    let (mut rt, host) = on_host(
        &dir,
        "devbox",
        Some([
            checked(HarnessStatus::SignedOut),
            checked(HarnessStatus::SignedOut),
        ]),
    );
    click(&mut rt, "settings/account/claude/host-sign-in");
    assert_eq!(
        rt.state.accounts.flow,
        Flow::HostTerminal {
            host,
            harness: Harness::Claude,
            reason: None
        }
    );
    assert!(rt.state.accounts.jobs.is_empty());
    assert!(shows(
        &rt,
        "Run `claude auth login` on devbox in a terminal, then refresh."
    ));
    click(&mut rt, "welcome/cancel");
    assert_eq!(rt.state.accounts.flow, Flow::Idle);
    assert!(rt.find("settings/account/claude/host-sign-in").is_some());
}

#[test]
fn a_host_sign_in_shows_its_link_and_code_and_opens_the_link() {
    let dir = TempDir::new().unwrap();
    let (mut rt, host) = on_host(
        &dir,
        "devbox",
        Some([
            checked(HarnessStatus::SignedOut),
            checked(HarnessStatus::SignedOut),
        ]),
    );
    let url = "https://auth.openai.com/codex/device";
    rt.update(|s, _| {
        s.accounts.flow = Flow::HostSignIn {
            host: host.clone(),
            harness: Harness::Codex,
            url: None,
            code: None,
        }
    });
    settle(&mut rt);
    assert!(rt.find("welcome/host-sign-in").is_some());
    assert!(rt.find("welcome/host-open").is_none());
    assert!(rt.find("welcome/copy-code").is_none());
    rt.update(|s, _| {
        s.accounts.flow = Flow::HostSignIn {
            host: host.clone(),
            harness: Harness::Codex,
            url: Some(url.into()),
            code: Some("ABCD-12345".into()),
        }
    });
    settle(&mut rt);
    assert!(shows(&rt, url));
    assert!(shows(&rt, "ABCD-12345"));
    assert!(rt.find("welcome/copy-code").is_some());
    click(&mut rt, "welcome/host-open");
    // The transport's reply check refuses any link but https (src/remote/reply.rs).
    assert_eq!(rt.take_url_requests(), [url]);
    click(&mut rt, "welcome/cancel");
    assert_eq!(rt.state.accounts.flow, Flow::Idle);
}

#[test]
fn a_failed_host_sign_in_names_the_reason_and_the_terminal_command() {
    let dir = TempDir::new().unwrap();
    let (mut rt, host) = on_host(
        &dir,
        "h1-unreachable",
        Some([
            checked(HarnessStatus::SignedOut),
            checked(HarnessStatus::SignedOut),
        ]),
    );
    click(&mut rt, "settings/account/codex/host-sign-in");
    let Flow::HostTerminal {
        host: failed,
        harness: Harness::Codex,
        reason: Some(reason),
    } = &rt.state.accounts.flow
    else {
        panic!("{:?}", rt.state.accounts.flow);
    };
    assert_eq!(failed, &host);
    assert!(shows(&rt, reason), "{reason}");
    assert!(shows(
        &rt,
        "Run `codex login --device-auth` on h1-unreachable in a terminal, then refresh."
    ));
    click(&mut rt, "welcome/host-recheck");
    assert_eq!(rt.state.accounts.flow, Flow::Idle);
    assert!(matches!(
        rt.state.accounts.host_status(&host, Harness::Codex),
        HostStatus::Checked(Err(_))
    ));
}

#[test]
fn a_host_sign_in_that_finishes_as_it_is_cancelled_checks_the_host_again() {
    let dir = TempDir::new().unwrap();
    let (mut rt, host) = on_host(
        &dir,
        "h1-unreachable",
        Some([
            checked(HarnessStatus::SignedOut),
            checked(HarnessStatus::SignedOut),
        ]),
    );
    rt.update(|s, tx| {
        s.accounts
            .start(Task::HostSignIn(host.clone(), Harness::Codex), |_, _, _| {
                Ok(Reply::HostSignedIn)
            });
        s.accounts.end_attempt();
        tx.wake_at(tx.clock() + 0.03);
    });
    settle(&mut rt);
    assert_ne!(
        rt.state.accounts.host_status(&host, Harness::Codex),
        &checked(HarnessStatus::SignedOut)
    );
}

#[test]
fn an_open_host_is_checked_once_then_again_on_refresh() {
    let dir = TempDir::new().unwrap();
    let (mut rt, host) = on_host(&dir, "h1-unchecked", None);
    let HostStatus::Checked(Err(reason)) =
        rt.state.accounts.host_status(&host, Harness::Codex).clone()
    else {
        panic!("{:?}", rt.state.accounts.host_status(&host, Harness::Codex));
    };
    assert!(shows(&rt, &format!("On h1-unchecked · {reason}")));
    for _ in 0..10 {
        rt.frame(0.1);
    }
    assert!(
        rt.state.accounts.jobs.is_empty(),
        "checked once per session"
    );
    rt.update(recheck_host);
    assert_eq!(
        rt.state.accounts.host_status(&host, Harness::Claude),
        &HostStatus::Checking
    );
    settle(&mut rt);
    assert!(matches!(
        rt.state.accounts.host_status(&host, Harness::Claude),
        HostStatus::Checked(Err(_))
    ));
    // A local repository has no host to check.
    rt.update(|s, tx| {
        s.local
            .set_location(Some(crate::local::Location::Local("/srv/app".into())));
        recheck_host(s, tx);
    });
    assert!(rt.state.accounts.jobs.is_empty());
    settle(&mut rt);
    assert!(rt.find("settings/account/codex/connect").is_some());
}

fn sign_in_from_review(harness: Harness) -> Runtime<State> {
    let dir = TempDir::new().unwrap();
    let (mut rt, _) = on_host(
        &dir,
        "h1-unreachable",
        Some([
            checked(HarnessStatus::SignedOut),
            checked(HarnessStatus::SignedOut),
        ]),
    );
    rt.update(|s, _| {
        s.accounts.preferred = [Provider::Codex, Provider::Claude]
            .into_iter()
            .find(|p| p.harness() == Some(harness));
        crate::views::review::job::scene_host_signin(s);
        let runner = crate::views::review::job::runner(s);
        s.review_ui.real.as_mut().unwrap().runner = runner;
    });
    settle(&mut rt);
    assert_eq!(rt.state.route, Route::Review);
    assert!(rt.find("review/guide/host-signed-out").is_some());
    rt.click("review/guide/host-sign-in");
    settle(&mut rt);
    assert_eq!(rt.state.route, Route::Review);
    rt
}

#[test]
fn a_host_sign_in_from_the_review_page_keeps_its_panel_claude() {
    let rt = sign_in_from_review(Harness::Claude);
    assert!(
        matches!(
            rt.state.accounts.flow,
            Flow::HostTerminal {
                harness: Harness::Claude,
                ..
            }
        ),
        "after a poll: {:?}",
        rt.state.accounts.flow
    );
    assert!(rt.find("welcome/host-recheck").is_some());
}

#[test]
fn a_host_sign_in_from_the_review_page_keeps_its_panel_codex() {
    let rt = sign_in_from_review(Harness::Codex);
    assert!(
        matches!(
            rt.state.accounts.flow,
            Flow::HostTerminal {
                harness: Harness::Codex,
                reason: Some(_),
                ..
            }
        ),
        "after a poll: {:?}",
        rt.state.accounts.flow
    );
}

/// Frames until `done` holds, failing after 20 seconds.
pub(crate) fn until(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let start = Instant::now();
    while !done(&rt.state) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{what}: {:?}",
            rt.state.accounts.flow
        );
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    rt.frame(0.05);
}

/// Over FakeSsh and the real Slice server with fixture CLIs (`SLICE_HARNESS_FIXTURE`).
#[cfg(unix)]
mod host_server {
    use super::*;
    use crate::remote::test_sshd::{FakeSsh, server_binary, servers};
    use crate::tests::guide_engine::alive;

    struct Rig {
        rt: Runtime<State>,
        host: Host,
        fixture: TempDir,
        _accounts: TempDir,
        _ssh: FakeSsh,
    }

    /// Opens Settings → Account with a remote repository on `name`, whose Slice server finds
    /// the CLIs `tools` writes into the fixture folder.
    fn rig(name: &str, tools: impl FnOnce(&TempDir)) -> Rig {
        let fixture = TempDir::new().unwrap();
        tools(&fixture);
        let ssh = FakeSsh::login(&format!(
            "export SLICE_HARNESS_FIXTURE='{}'; ",
            fixture.path().display()
        ));
        let host = Host::parse(name).unwrap();
        Client::register(&host, ssh.transport(servers(server_binary())));
        let accounts = TempDir::new().unwrap();
        let (mut rt, host) = on_host(&accounts, name, None);
        until(&mut rt, "the host's status", |s| {
            s.accounts.host_status(&host, Harness::Codex) != &HostStatus::Checking
        });
        Rig {
            rt,
            host,
            fixture,
            _accounts: accounts,
            _ssh: ssh,
        }
    }

    /// Codex signed out until its device sign-in, which prints `url` and a code, records its
    /// pid, then waits for the test to approve.
    fn codex(dir: &TempDir, url: &str) {
        let at = dir.path().display();
        tool(
            dir,
            "codex",
            &format!(
                r#"
case "$1 ${{2:-}}" in
"login status")
    if [ -f {at}/signed-in ]; then echo 'Logged in using ChatGPT' >&2; exit 0; fi
    echo 'Not logged in' >&2; exit 1;;
"login --device-auth")
    echo $$ > {at}/pid
    echo 'Open {url}'
    echo ' Enter code: ABCD-12345'
    while ! [ -f {at}/approve ]; do sleep 0.05; done
    touch {at}/signed-in;;
*) exit 2;;
esac
"#
            ),
        );
    }

    /// Claude Code signed out; records it if a sign-in ever runs.
    fn claude(dir: &TempDir) {
        let at = dir.path().display();
        tool(
            dir,
            "claude",
            &format!(
                r#"
if [ "$2" = login ]; then touch {at}/claude-ran; fi
echo '{{"loggedIn":false}}'
exit 1
"#
            ),
        );
    }

    #[test]
    fn host_server_status_shows_the_hosts_sign_in() {
        let mut r = rig("h1-status", |dir| {
            tool(dir, "codex", "echo 'Logged in using ChatGPT' >&2");
            claude(dir);
        });
        assert_eq!(
            r.rt.state.accounts.host_status(&r.host, Harness::Codex),
            &checked(HarnessStatus::SignedIn("ChatGPT".into()))
        );
        r.rt.frame(0.05);
        assert!(shows(&r.rt, "On h1-status · ChatGPT"));
        assert!(shows(&r.rt, "On h1-status · Signed out"));
    }

    #[test]
    fn host_server_sign_in_relays_link_and_code_then_rechecks() {
        let url = "https://auth.openai.com/codex/device";
        let mut r = rig("h1-signin", |dir| {
            codex(dir, url);
            claude(dir);
        });
        // A running sign-in keeps its job, so don't wait for the jobs to finish.
        r.rt.click("settings/account/codex/host-sign-in");
        until(&mut r.rt, "the link and code", |s| {
            matches!(
                &s.accounts.flow,
                Flow::HostSignIn {
                    url: Some(_),
                    code: Some(_),
                    ..
                }
            )
        });
        assert!(shows(&r.rt, url));
        assert!(shows(&r.rt, "ABCD-12345"));
        r.rt.click("welcome/host-open");
        r.rt.frame(0.05);
        assert_eq!(r.rt.take_url_requests(), [url]);
        std::fs::write(r.fixture.path().join("approve"), "").unwrap();
        let host = r.host.clone();
        until(&mut r.rt, "the re-check after signing in", |s| {
            s.accounts.flow == Flow::Idle
                && s.accounts.host_status(&host, Harness::Codex)
                    == &checked(HarnessStatus::SignedIn("ChatGPT".into()))
        });
        assert!(shows(&r.rt, "On h1-signin · ChatGPT"));
    }

    #[test]
    fn host_server_non_https_link_is_never_offered() {
        let mut r = rig("h1-http", |dir| {
            codex(dir, "http://auth.example/device");
            claude(dir);
        });
        // A running sign-in keeps its job, so don't wait for the jobs to finish.
        r.rt.click("settings/account/codex/host-sign-in");
        until(&mut r.rt, "the code", |s| {
            matches!(&s.accounts.flow, Flow::HostSignIn { code: Some(_), .. })
        });
        assert!(matches!(
            &r.rt.state.accounts.flow,
            Flow::HostSignIn { url: None, .. }
        ));
        assert!(r.rt.find("welcome/host-open").is_none());
        assert!(r.rt.take_url_requests().is_empty());
        r.rt.click("welcome/cancel");
    }

    #[test]
    fn host_server_claude_code_shows_the_terminal_command() {
        let mut r = rig("h1-claude", |dir| {
            codex(dir, "https://auth.openai.com/codex/device");
            claude(dir);
        });
        click(&mut r.rt, "settings/account/claude/host-sign-in");
        assert!(shows(
            &r.rt,
            "Run `claude auth login` on h1-claude in a terminal, then refresh."
        ));
        assert!(!r.fixture.path().join("claude-ran").exists());
    }

    #[test]
    fn host_server_cancel_stops_the_sign_in() {
        let mut r = rig("h1-cancel", |dir| {
            codex(dir, "https://auth.openai.com/codex/device");
            claude(dir);
        });
        // A running sign-in keeps its job, so don't wait for the jobs to finish.
        r.rt.click("settings/account/codex/host-sign-in");
        until(&mut r.rt, "the code", |s| {
            matches!(&s.accounts.flow, Flow::HostSignIn { code: Some(_), .. })
        });
        let pid = std::fs::read_to_string(r.fixture.path().join("pid")).unwrap();
        assert!(alive(&pid));
        r.rt.click("welcome/cancel");
        r.rt.frame(0.05);
        assert_eq!(r.rt.state.accounts.flow, Flow::Idle);
        let start = Instant::now();
        while alive(&pid) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the sign-in still runs"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!r.fixture.path().join("signed-in").exists());
    }
}

#[cfg(unix)]
#[test]
fn open_remote_clone_loads_the_github_list() {
    let dir = TempDir::new().unwrap();
    tool(&dir, "gh", LOGGED_IN);
    let mut rt = isolated(&dir);
    click(&mut rt, "welcome/local-only");
    click(&mut rt, "welcome/continue");
    click(&mut rt, "welcome/demo");
    click(&mut rt, "sidebar/settings");
    click(&mut rt, "settings/account/github/connect");
    click(&mut rt, "welcome/confirm");
    click(&mut rt, "settings/account/add-repo");
    // Control: the Clone tab loads the list by itself.
    assert_eq!(rt.state.accounts.repos, Repositories::Ready(vec!["octo/repo".into()]));
    click(&mut rt, "segments/#0/segment2");
    rt.update(|s, _| s.add_repo_ui.host = crate::remote::Host::parse("devbox").ok());
    settle(&mut rt);
    click(&mut rt, "add-repo/remote-modes/segment1");
    assert_eq!(rt.state.add_repo_ui.tab, AddTab::Remote);
    assert_eq!(rt.state.accounts.repos, Repositories::Ready(vec!["octo/repo".into()]));
    assert!(rt.find("welcome/github/0").is_some());
}
