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
            start.elapsed() < Duration::from_secs(8),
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
