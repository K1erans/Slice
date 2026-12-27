//! A remote repository opened through the real Add repository dialog, over a fake `ssh` that
//! runs the real `slice-server` under a temporary home, and opt-in over a real sshd.
use super::tests::{click, settle};
use super::*;
use crate::accounts::tests::until;
use crate::remote::test_sshd::{
    BRANCH, FakeSsh, HOSTILE, Sshd, kill_servers, no_pwned, repo, server_binary, servers,
};
use crate::remote::{Client, Transport};
use fixture::Repo;
use rune::{App, Env, Key, KeyEvent, Mods, Runtime};
use std::fs;
use std::time::{Duration, Instant, SystemTime};

const FRESHNESS: &str =
    "The repository changed outside Slice. Review the refreshed changes and try again.";

fn shows(rt: &Runtime<State>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some(text))
}

/// Frames until some text on screen passes `matches`.
fn shows_within(rt: &mut Runtime<State>, matches: impl Fn(&str) -> bool, what: &str) {
    let start = Instant::now();
    while !rt
        .elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(&matches))
    {
        assert!(start.elapsed() < Duration::from_secs(15), "{what}");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.05);
    }
}

/// Types the host and the path into the Open remote tab and submits, as a user would.
fn open_through_dialog(host: &str, transport: Transport, repo: &Repo) -> Runtime<State> {
    Client::register(&Host::parse(host).unwrap(), transport);
    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    settle(&mut rt);
    click(&mut rt, "sidebar/repo");
    click(&mut rt, "add-repo/from-picker");
    click(&mut rt, "segments/#0/segment2");
    assert!(shows(&rt, "Host"), "segment2 is Open remote, with no remote yet");
    rt.state.add_repo_ui.host = Some(Host::parse(host).unwrap());
    rt.state.add_repo_ui.remote_path = rune::TextEdit::new(repo.root.to_str().unwrap());
    settle(&mut rt);
    click(&mut rt, "add-repo/submit");
    let location = Location::Remote {
        host: Host::parse(host).unwrap(),
        path: repo.root.clone(),
    };
    assert_eq!(rt.state.local.location(), Some(&location));
    assert!(rt.state.is_local() && !rt.state.add_repo_ui.open);
    let repo_entry = rt.state.repo();
    assert_eq!(
        (repo_entry.owner.as_str(), repo_entry.host.as_str()),
        ("Remote repository", host)
    );
    assert!(
        shows(&rt, &format!("Remote repository · {host}")),
        "the sidebar names the host"
    );
    rt
}

#[test]
fn a_host_lists_its_repositories_and_one_opens_from_the_list() {
    let ssh = FakeSsh::new();
    let host = "fake-find";
    Client::register(
        &Host::parse(host).unwrap(),
        ssh.transport(servers(server_binary())),
    );
    let folder = fs::canonicalize(ssh.home()).unwrap().join("code/app");
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    let source = repo();
    source.git(&["clone", "-q", ".", folder.to_str().unwrap()]);

    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    settle(&mut rt);
    click(&mut rt, "sidebar/repo");
    click(&mut rt, "add-repo/from-picker");
    click(&mut rt, "segments/#0/segment2");
    rt.update(|s, _| s.remotes.new = rune::TextEdit::new(host));
    rt.frame(0.05);
    rt.click("add-repo/submit");
    let path = folder.to_str().unwrap();
    shows_within(&mut rt, |t| t == path, "the host's repository is listed");
    rt.click("add-repo/remote-found/0");
    rt.frame(0.05);
    click(&mut rt, "add-repo/submit");
    let location = Location::Remote {
        host: Host::parse(host).unwrap(),
        path: folder,
    };
    assert_eq!(rt.state.local.location(), Some(&location));
    assert!(!rt.state.add_repo_ui.open);
    // What Slice knows of its remotes outlives the switch, back to the demo too.
    let known = |rt: &Runtime<State>| {
        let host = Host::parse(host).unwrap();
        let seen = crate::remotes::seen(&rt.state, &host).and_then(|l| l.answer.as_ref());
        rt.state.settings.remotes == [host] && matches!(seen, Some(Ok(l)) if l.repos.len() == 1)
    };
    assert!(known(&rt));
    rt.update(|s, tx| select(s, 0, tx));
    settle(&mut rt);
    assert!(!rt.state.is_local() && known(&rt));
}

fn dispatch_ok(rt: &mut Runtime<State>, action: Action) {
    rt.update(|s, tx| dispatch(s, action, tx));
    settle(rt);
    assert_eq!(rt.state.local.error, None);
}

/// Stages and commits a file whose name is a shell command on a branch whose name has `;`,
/// through the app, and checks History shows it.
fn hostile_commit(rt: &mut Runtime<State>, repo: &Repo) {
    dispatch_ok(rt, Action::Create(BRANCH.into()));
    assert_eq!(repo.git(&["branch", "--show-current"]), BRANCH);
    fs::write(repo.root.join(HOSTILE), "data\n").unwrap();
    click(rt, "toolbar/refresh");
    assert_eq!(rt.state.changes[0].path, HOSTILE);
    click(rt, "changes/file/0/include");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), HOSTILE);
    dispatch_ok(rt, Action::Commit(format!("add {HOSTILE}")));
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s"]),
        format!("add {HOSTILE}")
    );
    click(rt, "sidebar/history");
    assert!(
        shows(rt, &format!("add {HOSTILE}")),
        "History shows the commit"
    );
}

/// The next action after the server died says so and keeps the last snapshot on screen.
fn lost_connection(rt: &mut Runtime<State>, host: &str) {
    let commits = rt.state.commits.len();
    rt.update(|s, tx| dispatch(s, Action::Stage(vec!["README".into()]), tx));
    settle(rt);
    let error = rt.state.local.error.clone().unwrap_or_default();
    assert!(
        error.starts_with(&format!("Lost connection to {host}.")),
        "{error}"
    );
    assert!(rt.state.is_local() && rt.state.commits.len() == commits);
    assert!(shows(rt, &format!("add {HOSTILE}")), "the snapshot stays");
}

fn ctrl_r(rt: &mut Runtime<State>) {
    let mods = Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    };
    rt.key(KeyEvent {
        key: Key::Command('r'),
        mods,
    });
    settle(rt);
}

#[test]
fn a_remote_repository_opened_in_the_dialog_works_like_a_local_one() {
    let ssh = FakeSsh::new();
    let host = "fake-dialog";
    let repo = repo();
    let mut rt = open_through_dialog(host, ssh.transport(servers(server_binary())), &repo);
    let commands = ssh.commands().len();
    hostile_commit(&mut rt, &repo);

    // A write after the file changed behind Slice's back is refused, as it is locally.
    fs::write(repo.root.join("README"), "changed\n").unwrap();
    rt.update(|s, tx| dispatch(s, Action::Stage(vec!["README".into()]), tx));
    settle(&mut rt);
    assert_eq!(rt.state.local.error.as_deref(), Some(FRESHNESS));
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");

    // Refresh reconnects with one ssh and no upload, both from the function and from Ctrl+R.
    let rounds: [fn(&mut Runtime<State>); 2] = [
        |rt| {
            rt.update(super::refresh);
            settle(rt);
        },
        ctrl_r,
    ];
    for (round, refresh) in rounds.into_iter().enumerate() {
        kill_servers(&ssh.home());
        lost_connection(&mut rt, host);
        refresh(&mut rt);
        assert_eq!(rt.state.local.error, None, "round {round}");
        assert_eq!(
            ssh.commands().len(),
            commands + round + 1,
            "one ssh per reconnect"
        );
        assert!(ssh.commands().last().unwrap().contains("exec "));
    }
    dispatch_ok(&mut rt, Action::Stage(vec!["README".into()]));
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "README");

    // Review branch compares with main through the remote backend.
    click(&mut rt, "sidebar/branches");
    click(&mut rt, "branch/review");
    assert_eq!(rt.state.route, Route::Review);
    shows_within(
        &mut rt,
        |t| t.contains(HOSTILE),
        "Review shows the branch's file",
    );
    // With the server gone the same review fails, so the patch came from the server.
    kill_servers(&ssh.home());
    click(&mut rt, "prs/back");
    rt.update(|s, tx| views::review::start(s, crate::guide::ReviewTarget::Branch, tx));
    // Exactly the sentence: the toast from the earlier lost connection says more.
    let lost = format!("Lost connection to {host}.");
    shows_within(&mut rt, |t| t == lost, "Review asked the server");

    no_pwned(&[&repo.root, &ssh.home(), &std::env::temp_dir()]);
}

#[test]
fn history_reads_stats_from_the_server_while_a_commit_waits_in_a_hook() {
    let ssh = FakeSsh::new();
    let repo = repo();
    let mut rt = open_through_dialog(
        "fake-dialog-stats",
        ssh.transport(servers(server_binary())),
        &repo,
    );
    let flag = repo.root.join(".git/release-commit");
    let hook = repo.root.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nwhile [ ! -e '{}' ]; do sleep 0.02; done\n",
            flag.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(repo.root.join("next"), "next\n").unwrap();
    repo.git(&["add", "next"]);
    click(&mut rt, "toolbar/refresh");

    rt.update(|s, tx| dispatch(s, Action::Commit("waits in a hook".into()), tx));
    rt.update(|s, _| s.navigate(Route::History));
    until(&mut rt, "History fills the stats", |s| {
        s.commits.iter().all(|c| c.stats.is_some())
    });
    assert!(rt.state.local.busy(), "the commit is still waiting");
    let readme = &rt.state.commits[0].stats.as_ref().unwrap()[0];
    assert_eq!((readme.path.as_str(), readme.additions), ("README", 1));
    fs::write(&flag, "").unwrap();
    settle(&mut rt);
    assert_eq!(rt.state.local.error, None);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "waits in a hook");
}

/// A `gh` that knows one repository, `test/project`, with no open pull requests (GraphQL), and answers
/// a PR create. `$SLICE_GH_FIXTURE/head` holds the commit GitHub has for the branch.
const GH: &str = r#"#!/bin/sh
set -eu
test "$1 $2 $3 $4" = "api --hostname github.com --method"
case "$5 $6" in
  "GET user") echo '{"login":"tester"}' ;;
  "GET repos/test/project") echo '{"full_name":"test/project","default_branch":"main"}' ;;
  "POST graphql") cat > /dev/null; echo '{"data":{"repository":{"pullRequests":{"nodes":[]}}}}' ;;
  "GET repos/test/project/git/ref/heads/main") echo "{\"object\":{\"sha\":\"$(cat "$SLICE_GH_FIXTURE/head")\"}}" ;;
  "POST repos/test/project/pulls") cat > /dev/null; echo '{"number":43}' ;;
  *) echo "Unexpected request $5 $6" >&2; exit 1 ;;
esac
"#;

/// Connect on Pull requests, and a PR create's re-read of the checkout, reconnect a host
/// whose server died, with one ssh and no upload. Runs again in a child process whose PATH
/// starts with a fixture `gh`, so other tests keep theirs.
#[test]
fn the_pull_requests_inbox_reconnects_a_lost_host_connection() {
    let Some(fixture) = std::env::var_os("SLICE_GH_FIXTURE") else {
        let dir = tempfile::Builder::new()
            .prefix("slice-gh")
            .tempdir()
            .unwrap();
        let gh = dir.path().join("gh");
        fs::write(&gh, GH).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        server_binary();
        let path = std::env::var("PATH").unwrap_or_default();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local::remote_tests::the_pull_requests_inbox_reconnects_a_lost_host_connection",
                "--nocapture",
            ])
            .env("SLICE_GH_FIXTURE", dir.path())
            .env("PATH", format!("{}:{path}", dir.path().display()))
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };
    let ssh = FakeSsh::new();
    let host = "fake-inbox";
    let repo = repo();
    repo.git(&["branch", "-M", "main"]);
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/test/project.git",
    ]);
    fs::write(
        Path::new(&fixture).join("head"),
        repo.git(&["rev-parse", "HEAD"]),
    )
    .unwrap();
    let mut rt = open_through_dialog(host, ssh.transport(servers(server_binary())), &repo);
    let reconnected = |rt: &Runtime<State>, before: usize| {
        let commands = ssh.commands();
        assert_eq!(commands.len(), before + 1, "one ssh per reconnect");
        assert!(commands.last().unwrap().contains("exec "), "no upload");
        assert_eq!(rt.state.github.error, None);
    };

    let client = Client::get(&Host::parse(host).unwrap());
    let kill = || {
        kill_servers(&ssh.home());
        let start = Instant::now();
        while client.connected() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the client saw the server die"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    kill();
    let before = ssh.commands().len();
    click(&mut rt, "sidebar/prs");
    click(&mut rt, "prs/connect");
    rt.click("prs/confirm/confirm");
    until(&mut rt, "the inbox loads", |s| !s.github.busy());
    reconnected(&rt, before);
    let live = rt
        .state
        .github
        .live
        .as_ref()
        .expect("the inbox is connected");
    assert_eq!(
        (live.repo.name.as_str(), live.repo.login.as_str()),
        ("test/project", "tester")
    );

    kill();
    let before = ssh.commands().len();
    let create = crate::github::Action::Create {
        title: "t".into(),
        body: String::new(),
        base: "main".into(),
    };
    assert_eq!(live.repo.apply(create, 0, "", ""), Ok(Some(43)));
    reconnected(&rt, before);
}

/// The Add repository dialog's remote tab on `host`, with Clone (1) or Create (2) picked.
fn remote_choice(host: &str, transport: Transport, choice: usize) -> Runtime<State> {
    Client::register(&Host::parse(host).unwrap(), transport);
    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    settle(&mut rt);
    click(&mut rt, "sidebar/repo");
    click(&mut rt, "add-repo/from-picker");
    click(&mut rt, "segments/#0/segment2");
    rt.update(|s, _| s.add_repo_ui.host = Some(Host::parse(host).unwrap()));
    settle(&mut rt);
    click(&mut rt, &format!("add-repo/remote-modes/segment{choice}"));
    assert!(
        rt.find("add-repo/remote-dir").is_some(),
        "Clone or Create on the host"
    );
    rt
}

/// The dialog closed on a new remote repository at `path` on `host`.
fn opened(rt: &Runtime<State>, host: &str, path: &Path) {
    let location = Location::Remote {
        host: Host::parse(host).unwrap(),
        path: path.to_owned(),
    };
    assert_eq!(rt.state.local.error, None);
    assert_eq!(rt.state.local.location(), Some(&location));
    assert!(rt.state.is_local() && !rt.state.add_repo_ui.open);
    assert!(
        shows(rt, &format!("Remote repository · {host}")),
        "the sidebar names the host"
    );
}

#[test]
fn clone_on_a_host_opens_the_clone_and_refuses_an_existing_destination() {
    let ssh = FakeSsh::new();
    let host = "fake-clone";
    let source = repo();
    let dir = tempfile::Builder::new()
        .prefix("slice-host-clone")
        .tempdir()
        .unwrap();
    let bare = dir.path().join("app.git");
    source.git(&["clone", "--bare", "--quiet", ".", bare.to_str().unwrap()]);
    let folder = dir.path().join("work");
    let typed = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            s.add_repo_ui.url = rune::TextEdit::new(format!("  file://{}  ", bare.display()));
            s.add_repo_ui.remote_dir = rune::TextEdit::new(format!(" {}/ ", folder.display()));
        });
        settle(rt);
    };
    let mut rt = remote_choice(host, ssh.transport(servers(server_binary())), 1);
    typed(&mut rt);
    assert!(shows(&rt, &format!("{host}:{}/app", folder.display())));
    rt.click("add-repo/submit");
    settle(&mut rt);
    opened(&rt, host, &folder.join("app"));
    click(&mut rt, "sidebar/history");
    assert!(shows(&rt, "initial"), "History shows the cloned commit");

    // The same clone again: the host refuses and the dialog stays for another try.
    let repos = rt.state.repos.len();
    rt.update(|s, tx| {
        crate::views::add_repo::open_tab(s, crate::views::add_repo::AddTab::Remote, false, tx)
    });
    settle(&mut rt);
    click(&mut rt, "add-repo/remote-modes/segment1");
    rt.state.add_repo_ui.host = Some(Host::parse(host).unwrap());
    typed(&mut rt);
    rt.click("add-repo/submit");
    settle(&mut rt);
    let exists = "Destination already exists. Pick another name or open the existing folder.";
    assert_eq!(rt.state.local.error.as_deref(), Some(exists));
    assert!(shows(&rt, exists) && rt.state.add_repo_ui.open);
    assert_eq!(rt.state.repos.len(), repos);
    no_pwned(&[dir.path(), &ssh.home()]);
}

#[test]
fn create_on_a_host_makes_the_first_commit_on_the_default_branch_and_names_stay_data() {
    let ssh = FakeSsh::new();
    fs::write(
        ssh.home().join(".gitconfig"),
        "[user]\n\tname = Slice Test\n\temail = slice@example.test\n[commit]\n\tgpgsign = false\n",
    )
    .unwrap();
    let host = "fake-create";
    let dir = tempfile::Builder::new()
        .prefix("slice-host-create")
        .tempdir()
        .unwrap();
    let mut rt = remote_choice(host, ssh.transport(servers(server_binary())), 2);
    rt.state.settings.default_branch = "trunk".into();
    let ui = &mut rt.state.add_repo_ui;
    ui.name = rune::TextEdit::new(HOSTILE);
    ui.description = rune::TextEdit::new("$(touch PWNED)");
    ui.remote_dir = rune::TextEdit::new(dir.path().to_str().unwrap());
    ui.gitignore = "Rust".into();
    ui.license = "MIT".into();
    settle(&mut rt);
    rt.click("add-repo/submit");
    settle(&mut rt);
    let name: String = HOSTILE.split_whitespace().collect::<Vec<_>>().join("-");
    let made = Repo {
        root: dir.path().join(&name),
    };
    opened(&rt, host, &made.root);
    assert_eq!(made.git(&["branch", "--show-current"]), "trunk");
    assert_eq!(made.git(&["log", "--format=%s"]), "Initial commit");
    assert_eq!(made.git(&["ls-files"]), ".gitignore\nLICENSE\nREADME.md");
    assert_eq!(
        fs::read_to_string(made.root.join("README.md")).unwrap(),
        format!("# {name}\n\n$(touch PWNED)\n")
    );
    click(&mut rt, "sidebar/history");
    assert!(shows(&rt, "Initial commit"));
    no_pwned(&[dir.path(), &made.root, &ssh.home()]);
}

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked local::remote_tests::dialog_over_real_ssh`.
/// Installs the server in this user's real `~/.local/share/slice/server` and removes the
/// folders it created. Run it apart from `remote::tests::ssh_end_to_end`: both use the same
/// install folder and kill the servers in it.
#[test]
fn dialog_over_real_ssh() {
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let sshd = Sshd::start();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let build = blake3::hash(&fs::read(server_binary()).unwrap()).to_hex();
    let dir = home.join(".local/share/slice/server").join(build.as_str());
    let created: Vec<PathBuf> = dir
        .ancestors()
        .take(3)
        .filter(|d| !d.exists())
        .map(PathBuf::from)
        .collect();
    let repo = repo();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut rt =
            open_through_dialog(Sshd::HOST, sshd.transport(servers(server_binary())), &repo);
        let installed = fs::metadata(dir.join("slice-server")).unwrap();
        let stamp = |m: &fs::Metadata| {
            (
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                std::os::unix::fs::MetadataExt::ino(m),
            )
        };
        hostile_commit(&mut rt, &repo);
        kill_servers(&dir);
        lost_connection(&mut rt, Sshd::HOST);
        click(&mut rt, "toolbar/refresh");
        let again = fs::metadata(dir.join("slice-server")).unwrap();
        assert_eq!(
            stamp(&installed),
            stamp(&again),
            "the reconnect reused the install"
        );
        dispatch_ok(&mut rt, Action::Stage(vec!["README".into()]));
        no_pwned(&[&repo.root, &home, &std::env::temp_dir()]);
    }));
    kill_servers(&dir);
    if let Some(top) = created.last() {
        let _ = fs::remove_dir_all(top);
    }
    drop(sshd);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
