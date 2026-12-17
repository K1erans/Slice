use super::script::{BuildId, MISSING, NOT_WRITTEN, Script, UNSAFE, command};
use super::servers::{Arch, Choice, Source, Tried};
use super::test_sshd::{
    BRANCH, FakeSsh, HOSTILE, Sshd, kill_servers, native, no_pwned, repo, server_binary, servers,
};
use super::*;
use crate::local::{Action, Backend, Snapshot};
use crate::state::{FileDiff, FileStat};
use slice_core::fixture::Repo;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

const MAC: Platform = Platform {
    os: servers::Os::MacOs,
    arch: Arch::Aarch64,
};

fn host(name: &str) -> Host {
    Host::parse(name).unwrap()
}

fn installed(home: &Path, build: &BuildId) -> PathBuf {
    home.join(".local/share/slice/server").join(build.as_str())
}

fn build() -> BuildId {
    BuildId::of(&fs::read(server_binary()).unwrap())
}

/// The app's typed API over `client`.
fn api(client: &Arc<Client>) -> Backend {
    Backend::Remote(client.clone())
}

/// Stages and commits a file whose name is a shell command, then creates a branch whose
/// name has `;`, and checks nothing ran.
fn hostile_names_stay_data(client: &Arc<Client>, repo: &Repo, places: &[&Path]) {
    let client = api(client);
    fs::write(repo.root.join(HOSTILE), "data\n").unwrap();
    let snap = client.snapshot(&repo.root).unwrap();
    assert_eq!(snap.changes[0].path, HOSTILE);
    client
        .apply(&snap.target, &Action::Stage(vec![HOSTILE.into()]))
        .unwrap();
    let snap = client.snapshot(&repo.root).unwrap();
    client
        .apply(&snap.target, &Action::Commit(format!("add {HOSTILE}")))
        .unwrap();
    let snap = client.snapshot(&repo.root).unwrap();
    client
        .apply(&snap.target, &Action::Create(BRANCH.into()))
        .unwrap();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s"]),
        format!("add {HOSTILE}")
    );
    assert_eq!(repo.git(&["branch", "--show-current"]), BRANCH);
    let snap = client.snapshot(&repo.root).unwrap();
    assert_eq!(snap.commits[0].summary, format!("add {HOSTILE}"));
    let head = repo.git(&["rev-parse", "HEAD"]);
    assert_eq!(client.patch(&repo.root, &head).unwrap()[0].path, HOSTILE);
    assert_eq!(
        client
            .stats(&repo.root, std::slice::from_ref(&head))
            .unwrap()[&head][0]
            .path,
        HOSTILE
    );
    no_pwned(&[places, &[repo.root.as_path()]].concat());
}

#[test]
fn host_accepts_names_users_and_addresses() {
    for s in [
        "devbox",
        "user@host",
        "host.example.com",
        "100.64.0.1",
        "::1",
        "[::1]",
        "fe80::1%eth0",
        "deploy_bot@build-01.internal",
        "user@[2001:db8::1]",
        "Devbox2",
    ] {
        assert_eq!(Host::parse(s).unwrap().as_str(), s);
    }
}

#[test]
fn host_allows_only_letters_digits_and_a_few_marks() {
    // Older ssh puts the host into a user's `ProxyCommand %h` unchanged.
    for c in [
        ';', '$', '`', '|', '&', '(', ')', '<', '>', '*', '?', '!', '#', '"', '{', '}', '~', ',',
        '=', '+', '/', '^', 'é', 'ı', '\u{200b}',
    ] {
        let s = format!("devbox{c}x");
        assert_eq!(
            Host::parse(&s).unwrap_err(),
            "A host can only use letters, digits and . - _ @ : [ ] %",
            "{s:?}"
        );
    }
    assert_eq!(
        Host::parse("devbox;touch${IFS}PWNED").unwrap_err(),
        "A host can only use letters, digits and . - _ @ : [ ] %"
    );
    // The earlier, more specific sentences still win.
    assert_eq!(Host::parse("").unwrap_err(), "Enter a host.");
    assert_eq!(
        Host::parse("-x;y").unwrap_err(),
        "A host can't start with “-”."
    );
    assert_eq!(
        Host::parse("a b;").unwrap_err(),
        "A host can't contain spaces or control characters."
    );
    assert_eq!(
        Host::parse("a'b;").unwrap_err(),
        "A host can't contain quotes or backslashes."
    );
}

#[test]
fn host_rejects_what_ssh_could_misread() {
    for s in [
        "",
        "-oProxyCommand=x",
        "-oProxyCommand=touch X",
        "-",
        "dev box",
        "dev\tbox",
        "dev\nbox",
        "dev\rbox",
        "dev\0box",
        "dev\u{1b}box",
        "dev\u{7f}box",
        "dev'box",
        "dev\\box",
        "user@-x",
        "user@-oProxyCommand=x",
    ] {
        assert!(Host::parse(s).is_err(), "{s:?}");
    }
    // A host that never parses never reaches a Client, so ssh never sees it.
    assert!(!Path::new("X").exists());
}

#[test]
fn host_serde_goes_through_parse() {
    let host: Host = serde_json::from_str("\"user@devbox\"").unwrap();
    assert_eq!(serde_json::to_string(&host).unwrap(), "\"user@devbox\"");
    assert!(serde_json::from_str::<Host>("\"-oProxyCommand=x\"").is_err());
}

#[test]
fn one_client_per_host() {
    let a = host("devbox");
    let b = host("other");
    assert!(Arc::ptr_eq(&Client::get(&a), &Client::get(&a)));
    assert!(!Arc::ptr_eq(&Client::get(&a), &Client::get(&b)));
    // Unit tests never start a real ssh, and nothing works before a connection.
    assert_eq!(Client::get(&a).connect().unwrap_err(), ssh::NO_SSH);
    assert_eq!(
        api(&Client::get(&a))
            .snapshot(Path::new("/srv"))
            .unwrap_err(),
        "Lost connection to devbox."
    );
}

#[test]
fn ssh_gets_every_hardening_option_and_the_host_after_double_dash() {
    let leading = vec![OsString::from("-F"), OsString::from("/tmp/cfg")];
    let args = ssh::args(&leading, &host("user@devbox"), "sh -c 'uname -sm'");
    let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
    assert_eq!(
        args,
        [
            "-F",
            "/tmp/cfg",
            "-T",
            "-e",
            "none",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "ControlPersist=no",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "--",
            "user@devbox",
            "sh -c 'uname -sm'",
        ]
    );
}

#[test]
fn remote_scripts_hold_no_quotes_and_only_a_checked_build_id() {
    let id = BuildId::of(b"server");
    assert_eq!(id.as_str().len(), 64);
    for script in [
        Script::Probe,
        Script::Install(&id),
        Script::Run(&id),
        Script::RunApp,
    ] {
        let line = command(script);
        let inner = line
            .strip_prefix("sh -c '")
            .unwrap()
            .strip_suffix('\'')
            .unwrap();
        assert!(!inner.contains(['\'', '\\']), "{line}");
    }
    assert_eq!(
        command(Script::Probe),
        "sh -c 'echo; echo SLICE-PROBE-1; uname -sm'"
    );
    let run = command(Script::Run(&id));
    assert!(run.contains(id.as_str()), "{run}");
    assert!(
        id.as_str()
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    // Another account that can rename a folder above `slice` could swap the server between
    // the checks and running it. Both scripts go down from `~/.local/share` one folder at a
    // time, each checked by name before anything is made in it or it is entered, and checked
    // again inside, and then only use names relative to the folder they checked.
    let install = command(Script::Install(&id));
    let down = format!("for p in slice server {}; do ", id.as_str());
    for script in [&run, &install] {
        let entered = "cd \"$HOME/.local/share\" ||";
        let after = &script[script.find(entered).unwrap() + entered.len()..];
        assert!(!after.contains("$HOME"), "{script}");
        assert!(after.contains(&down), "{script}");
    }
    assert!(
        run.contains(&format!("{down}safe \"$p\"; cd \"$p\" || exit 7; safe .; done; safe ./slice-server;")),
        "{run}"
    );
    assert!(
        install.contains("then safe \"$p\"; [ -d \"$p\" ] || exit 8; else mkdir \"$p\" || exit 7; fi; cd \"$p\" || exit 7; safe .; done;"),
        "{install}"
    );
    // Nothing is created before the folders above it are checked.
    assert_eq!(install.matches("mkdir").count(), 2, "{install}");
    assert!(
        run.ends_with("(exec ./slice-server --stdio) || exit $?'"),
        "{run}"
    );
    // The Slice app: each folder checked by name, entered, checked again; then a relative exec.
    let app = command(Script::RunApp);
    assert!(app.contains("cd \"$HOME/Applications\""), "{app}");
    let entered = "cd \"$HOME/Applications\" ||";
    let after = &app[app.find(entered).unwrap() + entered.len()..];
    assert!(!after.contains("$HOME"), "{app}");
    assert!(
        after.contains("for p in Slice.app Contents MacOS; do safe \"$p\"; cd \"$p\" || exit 3; safe .; done; safe ./slice;"),
        "{app}"
    );
    assert!(
        app.contains("| ./slice --slice-server-stdio 3<&- & a=$!;"),
        "{app}"
    );
    // A symlink is refused on its own: macOS shows a link's mode as `lrwxr-xr-x`.
    for script in [&run, &install, &app] {
        assert!(script.contains("[ ! -L \"$1\" ]"), "{script}");
        assert!(
            script.starts_with("sh -c 'case \"$HOME\" in /*) ;; *) exit "),
            "{script}"
        );
    }
}

#[test]
fn the_probe_reads_only_what_follows_its_marker() {
    use super::script::probed;
    assert_eq!(
        probed("SLICE-PROBE-1\nLinux x86_64\n"),
        Some("Linux x86_64\n")
    );
    assert_eq!(
        probed("Darwin x86_64\r\nWelcome!\r\nSLICE-PROBE-1\r\nLinux aarch64\n"),
        Some("Linux aarch64\n")
    );
    for none in [
        "",
        "Linux x86_64\n",
        "SLICE-PROBE-1",
        "say SLICE-PROBE-1\nLinux x86_64\n",
        "  SLICE-PROBE-1 \nLinux x86_64\n",
    ] {
        assert_eq!(probed(none), None, "{none:?}");
    }
}

#[test]
fn ssh_failures_become_one_sentence() {
    let h = host("devbox");
    let failure = |code, stderr: &str| ssh::failure(&h, Some(code), stderr);
    assert_eq!(
        failure(255, "Host key verification failed.\r\n"),
        "Connect to devbox once in Terminal with `ssh devbox` to trust it, then try again."
    );
    assert!(failure(255, "me@devbox: Permission denied (publickey).").contains("ssh-agent"));
    assert!(
        failure(
            255,
            "ssh: Could not resolve hostname devbox: Name or service not known"
        )
        .contains("can't find the host devbox")
    );
    assert!(
        failure(
            255,
            "ssh: connect to host devbox port 22: Connection refused"
        )
        .contains("refused the connection")
    );
    assert!(
        failure(
            255,
            "ssh: connect to host devbox port 22: Connection timed out"
        )
        .contains("timed out")
    );
    assert!(failure(UNSAFE, "").contains("won't run the Slice server"));
    assert!(failure(NOT_WRITTEN, "").contains("couldn't install"));
    let odd = failure(
        1,
        &format!(
            "first\nkex_exchange_identification: {}\x1b[2J\n\n",
            "x".repeat(500)
        ),
    );
    assert!(odd.starts_with(
        "Slice couldn't connect to devbox. ssh said: kex_exchange_identification: xxx"
    ));
    assert!(odd.len() < 300 && !odd.contains('\x1b'));
    assert_eq!(failure(1, ""), "Slice couldn't connect to devbox.");
    // Only ssh itself (exit 255) gets ssh's sentences: a home folder mounted noexec makes
    // the shell fail to exec the server with 126 and "Permission denied".
    assert_eq!(
        failure(
            126,
            "sh: 1: /home/me/.local/share/slice/server/ab/slice-server: Permission denied\n"
        ),
        "Slice couldn't connect to devbox. ssh said: sh: 1: /home/me/.local/share/slice/server/ab/slice-server: Permission denied"
    );
    assert_eq!(
        failure(1, "Host key verification failed."),
        "Slice couldn't connect to devbox. ssh said: Host key verification failed."
    );
}

#[test]
fn uname_maps_to_a_supported_platform_or_a_plain_refusal() {
    let h = host("devbox");
    let linux = |arch| Platform {
        os: servers::Os::Linux,
        arch,
    };
    for (uname, arch) in [
        ("Linux x86_64\n", Arch::X86_64),
        ("Linux amd64", Arch::X86_64),
        ("Linux aarch64\n", Arch::Aarch64),
        ("Linux arm64", Arch::Aarch64),
    ] {
        assert_eq!(Platform::from_uname(&h, uname), Ok(linux(arch)), "{uname}");
    }
    assert_eq!(linux(Arch::X86_64).dir(), "linux-x86_64");
    assert_eq!(linux(Arch::Aarch64).dir(), "linux-aarch64");
    assert_eq!(Platform::from_uname(&h, "Darwin arm64\n"), Ok(MAC));
    assert_eq!(MAC.dir(), "macos-aarch64");
    assert_eq!(
        Platform::from_uname(&h, "Darwin x86_64\n").unwrap_err(),
        "devbox is an Intel Mac, and Intel Macs aren't supported as repository hosts. Repository hosts must run Linux on x86_64 or aarch64, or macOS on Apple silicon."
    );
    assert_eq!(
        Platform::from_uname(&h, "FreeBSD amd64\n").unwrap_err(),
        "Slice can't run the Slice server on devbox, which runs FreeBSD amd64. Repository hosts must run Linux on x86_64 or aarch64, or macOS on Apple silicon."
    );
    for odd in ["", "   \n", "Darwin", "Linux riscv64", "linux x86_64"] {
        assert!(Platform::from_uname(&h, odd).is_err(), "{odd:?}");
    }
    assert!(
        !Platform::from_uname(&h, "\x1b[2J Linux\x07 riscv64")
            .unwrap_err()
            .contains('\x1b')
    );
}

#[test]
fn the_first_candidate_with_bytes_wins() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("b"), "second").unwrap();
    let [x86, arm, _] = Platform::ALL;
    let file = |platform, name: &str| Candidate {
        platform,
        source: Source::File(dir.path().join(name)),
    };
    let list = [
        file(arm, "b"),
        file(x86, "missing"),
        Candidate {
            platform: x86,
            source: Source::Embedded(b"first"),
        },
        file(x86, "b"),
    ];
    assert_eq!(&*servers::find(x86, &list).unwrap(), b"first");
    assert_eq!(&*servers::find(arm, &list).unwrap(), b"second");
    assert!(servers::find(x86, &list[..2]).is_none());
}

#[test]
fn a_remote_repository_works_end_to_end_over_a_fake_ssh() {
    let ssh = FakeSsh::new();
    let h = host("fake-end-to-end");
    let client = Client::register(&h, ssh.transport(servers(server_binary())));
    assert!(Arc::ptr_eq(&client, &Client::get(&h)));
    let repo = repo();

    client.connect().unwrap();
    let first = ssh.commands();
    assert_eq!(
        first.len(),
        4,
        "probe, run (missing), install, run: {first:#?}"
    );
    assert_eq!(first[0], command(Script::Probe));
    assert_eq!(first[2], command(Script::Install(&build())));
    let dir = installed(&ssh.home(), &build());
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode(&dir), mode(&dir.join("slice-server"))),
        (0o700, 0o700)
    );
    assert_eq!(
        fs::read(dir.join("slice-server")).unwrap(),
        fs::read(server_binary()).unwrap()
    );
    client.connect().unwrap();
    assert_eq!(ssh.commands().len(), 4, "connect is a no-op while live");

    hostile_names_stay_data(&client, &repo, &[&ssh.home()]);

    // A write after the files changed behind Slice's back is refused, as it is locally.
    let snap = api(&client).snapshot(&repo.root).unwrap();
    fs::write(repo.root.join("README"), "changed\n").unwrap();
    assert_eq!(
        api(&client)
            .apply(&snap.target, &Action::Stage(vec!["README".into()]))
            .unwrap_err(),
        "The repository changed outside Slice. Review the refreshed changes and try again."
    );

    kill_servers(&ssh.home());
    assert_eq!(
        api(&client).snapshot(&repo.root).unwrap_err(),
        "Lost connection to fake-end-to-end."
    );
    assert_eq!(
        api(&client).stats(&repo.root, &[]).unwrap_err(),
        "Lost connection to fake-end-to-end."
    );
    client.connect().unwrap();
    assert_eq!(
        ssh.commands()[4..],
        [command(Script::Run(&build()))],
        "one ssh, no upload"
    );
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 1);
}

#[test]
fn a_server_folder_others_can_write_is_refused() {
    let ssh = FakeSsh::new();
    let client = Client::register(
        &host("fake-shared"),
        ssh.transport(servers(server_binary())),
    );
    client.connect().unwrap();
    kill_servers(&ssh.home());
    let dir = installed(&ssh.home(), &build());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).unwrap();
    let before = ssh.commands().len();
    let err = client.connect().unwrap_err();
    assert!(
        err.starts_with("Slice won't run the Slice server on fake-shared"),
        "{err}"
    );
    assert_eq!(ssh.commands().len(), before + 1, "refused, not reinstalled");
    assert_eq!(
        api(&client).snapshot(Path::new("/")).unwrap_err(),
        "Lost connection to fake-shared."
    );
}

/// Puts `text` with `mode` where `build` is installed, as an install that was later damaged.
fn damage(home: &Path, build: &BuildId, text: &str, mode: u32) {
    let file = installed(home, build).join("slice-server");
    place(&file, text);
    fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    for d in file.ancestors().skip(1).take(3) {
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn a_damaged_install_is_replaced_once() {
    // A server that is killed as it starts ends with its signal's status, one that quits
    // says nothing, and one the shell can't run ends with 126: each before its marker.
    for (name, damaged, mode) in [
        ("fake-damaged-killed", "#!/bin/sh\nkill -TERM $$\n", 0o700),
        ("fake-damaged-quits", "#!/bin/sh\nexit 0\n", 0o700),
        ("fake-damaged-noexec", "#!/bin/sh\nexit 0\n", 0o600),
    ] {
        let ssh = FakeSsh::new();
        let client = Client::register(&host(name), ssh.transport(servers(server_binary())));
        damage(&ssh.home(), &build(), damaged, mode);
        client.connect().unwrap();
        let commands = ssh.commands();
        assert_eq!(commands.len(), 4, "{name}: {commands:#?}");
        assert_eq!(commands[2], command(Script::Install(&build())), "{name}");
        let repo = repo();
        assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
    }
}

#[test]
fn a_server_that_crashes_as_it_starts_is_reinstalled_once_and_then_named() {
    let ssh = FakeSsh::new();
    let crashing = ssh.home().join("crashing");
    fs::write(&crashing, "#!/bin/sh\nkill -TERM $$\n").unwrap();
    let client = Client::register(&host("fake-crashing"), ssh.transport(servers(&crashing)));
    let err = client.connect().unwrap_err();
    assert!(
        err.starts_with(
            "The Slice server on fake-crashing stopped before it answered, even after reinstalling it."
        ),
        "{err}"
    );
    let installs = ssh
        .commands()
        .iter()
        .filter(|c| c.contains("umask 077"))
        .count();
    assert_eq!(installs, 1, "{:#?}", ssh.commands());
    // One that starts and then stops is never reinstalled: the same bytes would stop again.
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host("fake-stops"),
        ssh.transport(servers(server_binary())),
    ));
    damage(
        &ssh.home(),
        &build(),
        "#!/bin/sh\nprintf '\\000SLICE-SERVER-1\\000'\necho broken >&2\nexit 1\n",
        0o700,
    );
    assert_eq!(
        client.connect().unwrap_err(),
        "The Slice server on fake-stops stopped before it answered. It said: broken"
    );
    assert_eq!(
        ssh.commands(),
        [command(Script::Probe), command(Script::Run(&build()))]
    );
}

#[test]
fn a_server_that_never_matches_fails_after_one_reinstall() {
    let ssh = FakeSsh::new();
    // A wrapper's own hash never matches the build id the real server reports.
    let wrapper = ssh.home().join("wrapper");
    fs::write(
        &wrapper,
        format!("#!/bin/sh\nexec '{}' \"$@\"\n", server_binary().display()),
    )
    .unwrap();
    let client = Client::register(&host("fake-mismatch"), ssh.transport(servers(&wrapper)));
    let err = client.connect().unwrap_err();
    assert_eq!(
        err,
        "The Slice server on fake-mismatch doesn't match this version of Slice, even after reinstalling it."
    );
    let installs = ssh
        .commands()
        .iter()
        .filter(|c| c.contains("umask 077"))
        .count();
    assert_eq!(installs, 1);
}

#[test]
fn no_bundled_server_points_to_the_manual_install_folder() {
    let ssh = FakeSsh::new();
    let client = Client::register(&host("fake-unbundled"), ssh.transport(Vec::new()));
    let err = client.connect().unwrap_err();
    // Unit tests have no config dir, so the message names the default one.
    let dir = native().dir();
    assert_eq!(
        err,
        format!(
            "This build of Slice has no Slice server for Linux on {}, which fake-unbundled runs. Put a Linux build of the Slice server in ~/.config/slice/server/{dir}/slice-server, then try again.",
            native().arch.name()
        )
    );
    assert_eq!(ssh.commands(), [command(Script::Probe)]);
}

#[test]
fn a_missing_install_after_reinstall_is_reported() {
    // The run script's exit status for "not installed" is what `start` reads.
    let home = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", &command(Script::Run(&build()))])
        .env("HOME", home.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(MISSING));
}

/// Create PR's push, run on the host through `Backend::push`: a stale read is refused and
/// pushes nothing, a fresh one puts the branch at its head in a bare repository on the host.
/// Origin is that bare repository, so nothing leaves this machine.
fn push_runs_on_the_host(client: &Arc<Client>, repo: &Repo) {
    let client = api(client);
    let bare = tempfile::tempdir().unwrap();
    let bare_path = bare.path().to_str().unwrap();
    repo.git(&["init", "--bare", "-q", bare_path]);
    repo.git(&["remote", "add", "origin", bare_path]);
    repo.git(&["switch", "-q", "-c", "feature"]);
    fs::write(repo.root.join("pr.txt"), "one\n").unwrap();
    repo.git(&["add", "pr.txt"]);
    repo.git(&["commit", "-q", "-m", "first"]);
    let stale = client.checkout(&repo.root).unwrap();
    assert_eq!(stale.branch, "feature");
    assert_eq!(stale.push, bare_path);
    fs::write(repo.root.join("pr.txt"), "two\n").unwrap();
    repo.git(&["commit", "-q", "-am", "second"]);
    assert_eq!(
        client.push(&stale).unwrap_err(),
        "The checkout changed. Refresh before continuing."
    );
    let refs = |bare: &Path| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(bare)
            .args(["for-each-ref", "--format=%(refname) %(objectname)"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(refs(bare.path()), "");
    let fresh = client.checkout(&repo.root).unwrap();
    let head = repo.git(&["rev-parse", "HEAD"]);
    assert_eq!(fresh.head, head);
    client.push(&fresh).unwrap();
    assert_eq!(refs(bare.path()), format!("refs/heads/feature {head}\n"));
}

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked remote::tests::ssh_end_to_end`. Starts a
/// user-mode sshd and installs the server in this user's real `~/.local/share/slice/server`.
#[test]
fn ssh_end_to_end() {
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let sshd = Sshd::start();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let dir = installed(&home, &build());
    // This run deletes only the folders it creates.
    let created: Vec<PathBuf> = dir
        .ancestors()
        .take(3)
        .filter(|d| !d.exists())
        .map(PathBuf::from)
        .collect();
    let client = Client::register(&host(Sshd::HOST), sshd.transport(servers(server_binary())));
    let repo = repo();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.connect().unwrap();
        hostile_names_stay_data(&client, &repo, &[&home]);
        kill_servers(&dir);
        assert_eq!(
            api(&client).snapshot(&repo.root).unwrap_err(),
            "Lost connection to slice-e2e."
        );
        client.connect().unwrap();
        assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
        push_runs_on_the_host(&client, &repo);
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

/// A Python stand-in for the Slice server. It answers Hello with the build id of the folder
/// it was installed in, and passes every other request to `handle`, Python code that may
/// `send(id, body)` or never answer.
fn fake_server(dir: &Path, handle: &str) -> Vec<Candidate> {
    let path = dir.join("fake-server");
    fs::write(&path, fake_server_text(VERSION, handle)).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    servers(&path)
}

/// The stand-in's script, saying Hello with protocol `version`.
fn fake_server_text(version: u32, handle: &str) -> String {
    format!(
        r#"#!/usr/bin/env python3
import sys, os, struct, json, threading
build = os.path.basename(os.path.dirname(os.path.realpath(sys.argv[0])))
out, inp, lock = sys.stdout.buffer, sys.stdin.buffer, threading.Lock()
out.write(b"\x00SLICE-SERVER-1\x00")
def send(id, body):
    b = json.dumps({{"id": id, "body": body}}).encode()
    with lock:
        out.write(struct.pack(">I", len(b)) + b)
        out.flush()
def handle(id, body):
{handle}
while True:
    h = inp.read(4)
    if len(h) < 4:
        break
    m = json.loads(inp.read(struct.unpack(">I", h)[0]))
    if "Hello" in m["body"]:
        send(m["id"], {{"Hello": {{"version": {version}, "build": build, "os": "linux", "arch": "x86_64"}}}})
    else:
        threading.Thread(target=handle, args=(m["id"], m["body"]), daemon=True).start()
"#
    )
}

/// A fake server whose every non-Hello reply is `reply`.
fn replying(dir: &Path, reply: &Response) -> Vec<Candidate> {
    let file = dir.join("reply.json");
    fs::write(&file, serde_json::to_vec(reply).unwrap()).unwrap();
    fake_server(
        dir,
        &format!(
            "    send(id, json.load(open({:?})))",
            file.display().to_string()
        ),
    )
}

/// A real snapshot of a repository with one commit, one tag and a change with its head.
fn real_snapshot() -> (Repo, Snapshot) {
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host("fake-real"),
        ssh.transport(servers(server_binary())),
    ));
    let repo = repo();
    repo.git(&["tag", "-a", "v1", "-m", "one"]);
    fs::write(repo.root.join("README"), "changed\n").unwrap();
    client.connect().unwrap();
    let snap = api(&client).snapshot(&repo.root).unwrap();
    assert_eq!((snap.commits.len(), snap.tags.len()), (1, 1));
    (repo, snap)
}

#[test]
fn a_reply_with_a_sha_that_isnt_hex_ends_the_connection() {
    let (repo, good) = real_snapshot();
    let mut bad: Vec<(&str, Snapshot)> = Vec::new();
    for (name, sha) in [
        ("multibyte", "éééééééé"),
        ("short", "abc"),
        ("option", "--output=x"),
        ("long", &"a".repeat(41)),
    ] {
        let mut commit = good.clone();
        commit.commits[0].sha = sha.into();
        bad.push((name, commit));
        let mut tag = good.clone();
        tag.tags[0].sha = sha.into();
        bad.push((name, tag));
        let mut head = good.clone();
        head.target.head = sha.into();
        bad.push((name, head));
    }
    for (i, (name, snap)) in bad.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = FakeSsh::new();
        let h = host(&format!("fake-bad-sha-{i}"));
        let client = Arc::new(Client::new(
            h.clone(),
            ssh.transport(replying(dir.path(), &Response::Snapshot(Ok(snap)))),
        ));
        client.connect().unwrap();
        assert_eq!(
            api(&client).snapshot(&repo.root).map(|_| ()).unwrap_err(),
            format!("Lost connection to {}.", h.as_str()),
            "{name}"
        );
    }
    // A real reply passes, and an unborn branch has no head yet.
    let mut unborn = good.clone();
    unborn.target.head.clear();
    for snap in [good, unborn] {
        let dir = tempfile::tempdir().unwrap();
        let ssh = FakeSsh::new();
        let client = Arc::new(Client::new(
            host("fake-good-sha"),
            ssh.transport(replying(dir.path(), &Response::Snapshot(Ok(snap)))),
        ));
        client.connect().unwrap();
        api(&client).snapshot(&repo.root).unwrap();
    }
}

#[test]
fn a_reply_with_shas_that_arent_hex_in_stats_ends_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let stats = HashMap::from([("éééééééé".to_owned(), Vec::new())]);
    let client = Arc::new(Client::new(
        host("fake-bad-stats"),
        ssh.transport(replying(dir.path(), &Response::Stats(Ok(stats)))),
    ));
    client.connect().unwrap();
    assert_eq!(
        api(&client).stats(Path::new("/srv"), &[]).unwrap_err(),
        "Lost connection to fake-bad-stats."
    );
}

#[test]
fn a_reply_with_absurd_line_counts_or_a_relative_root_ends_the_connection() {
    // The app sums line counts for History cards and keys the open repository by the root.
    let sha = "a".repeat(40);
    let huge = FileStat {
        path: "x".into(),
        additions: usize::MAX,
        deletions: 1,
    };
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let stats = HashMap::from([(sha, vec![huge])]);
    let client = Arc::new(Client::new(
        host("fake-huge-stats"),
        ssh.transport(replying(dir.path(), &Response::Stats(Ok(stats)))),
    ));
    client.connect().unwrap();
    assert_eq!(
        api(&client).stats(Path::new("/srv"), &[]).unwrap_err(),
        "Lost connection to fake-huge-stats."
    );

    // History cards add up a commit's counts as well.
    let (repo, mut snap) = real_snapshot();
    snap.commits[0].stats = Some(vec![FileStat {
        path: "x".into(),
        additions: usize::MAX,
        deletions: 1,
    }]);
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host("fake-huge-commit-stats"),
        ssh.transport(replying(dir.path(), &Response::Snapshot(Ok(snap)))),
    ));
    client.connect().unwrap();
    assert_eq!(
        api(&client).snapshot(&repo.root).map(|_| ()).unwrap_err(),
        "Lost connection to fake-huge-commit-stats."
    );

    let (repo, mut snap) = real_snapshot();
    snap.target.root = "relative/root".into();
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host("fake-relative-root"),
        ssh.transport(replying(dir.path(), &Response::Snapshot(Ok(snap)))),
    ));
    client.connect().unwrap();
    assert_eq!(
        api(&client).snapshot(&repo.root).map(|_| ()).unwrap_err(),
        "Lost connection to fake-relative-root."
    );
}

#[test]
fn a_reply_with_hunks_past_the_file_ends_the_connection() {
    let diff = |unified: &str| FileDiff {
        head: Some("changed\n".into()),
        ..FileDiff::new("README", unified)
    };
    for (i, unified) in [
        "@@ -1,1 +4000000000,1 @@\n-hello\n+changed\n",
        "@@ -4000000000,1 +1,1 @@\n-hello\n+changed\n",
        "@@ -1,1 +3,1 @@\n-hello\n+changed\n",
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tempfile::tempdir().unwrap();
        let ssh = FakeSsh::new();
        let h = host(&format!("fake-huge-hunk-{i}"));
        let reply = Response::Patch(Ok(vec![diff(unified)]));
        let client = Arc::new(Client::new(
            h.clone(),
            ssh.transport(replying(dir.path(), &reply)),
        ));
        client.connect().unwrap();
        assert_eq!(
            api(&client)
                .patch(Path::new("/srv"), "a")
                .map(|_| ())
                .unwrap_err(),
            format!("Lost connection to {}.", h.as_str()),
            "{unified}"
        );
    }
    // A hunk that fits its file passes, and so does one with no head to fit.
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let fits = diff("@@ -1,1 +1,1 @@\n-hello\n+changed\n");
    let headless = FileDiff::new("big", "@@ -90000,1 +90000,1 @@\n-a\n+b\n");
    let reply = Response::Patch(Ok(vec![fits, headless]));
    let client = Arc::new(Client::new(
        host("fake-fitting-hunk"),
        ssh.transport(replying(dir.path(), &reply)),
    ));
    client.connect().unwrap();
    assert_eq!(api(&client).patch(Path::new("/srv"), "a").unwrap().len(), 2);
}

/// Connects to a fake server that answers every request with `handle`, sends one Stats
/// request, and checks the reply ended the connection.
fn ends_the_connection(name: &str, handle: &str) {
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let h = host(name);
    let client = Arc::new(Client::new(
        h.clone(),
        ssh.transport(fake_server(dir.path(), handle)),
    ));
    client.connect().unwrap();
    assert_eq!(
        api(&client).stats(Path::new("/srv"), &[]).unwrap_err(),
        format!("Lost connection to {name}.")
    );
    assert!(client.connection().is_none(), "{name}");
}

#[test]
fn a_garbled_reply_frame_ends_the_connection() {
    // Connection's reader gets InvalidData.
    ends_the_connection(
        "fake-garbled-frame",
        "    with lock:\n        out.write(struct.pack('>I', 5) + b'nope!'); out.flush()",
    );
}

#[test]
fn an_oversized_reply_length_ends_the_connection() {
    ends_the_connection(
        "fake-oversized-frame",
        &format!(
            "    with lock:\n        out.write(struct.pack('>I', {})); out.flush()",
            slice_core::protocol::MAX_FRAME + 1
        ),
    );
}

#[test]
fn a_reply_to_another_request_ends_the_connection() {
    // A well-formed reply of the wrong kind: `Client::request` finds no answer in it.
    ends_the_connection("fake-wrong-reply", "    send(id, {'Apply': {'Ok': None}})");
}

#[test]
fn a_request_that_times_out_ends_the_connection_so_refresh_reconnects() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let h = host("fake-silent");
    let client = Arc::new(Client::new(
        h.clone(),
        ssh.transport(fake_server(dir.path(), "    pass")),
    ));
    client.connect().unwrap();
    let connection = client.connection().unwrap();
    let stats = Request::Stats {
        root: "/srv".into(),
        shas: Vec::new(),
    };
    let pending = {
        let (connection, stats) = (connection.clone(), stats.clone());
        std::thread::spawn(move || connection.call(&stats, Duration::from_secs(30)))
    };
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        connection
            .call(&stats, Duration::from_millis(300))
            .map(|_| ())
            .unwrap_err(),
        "fake-silent didn't answer in time. Refresh to reconnect."
    );
    assert!(!connection.alive());
    assert_eq!(
        pending.join().unwrap().map(|_| ()).unwrap_err(),
        "Lost connection to fake-silent."
    );
    let before = ssh.commands().len();
    client.connect().unwrap();
    assert_eq!(ssh.commands().len(), before + 1, "a fresh ssh");
}

#[test]
fn a_server_that_stops_reading_cant_block_callers_past_their_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    // After Hello the stand-in never reads again, so a large request fills the pipe.
    let server = dir.path().join("deaf-server");
    fs::write(
        &server,
        format!(
            r#"#!/usr/bin/env python3
import sys, os, struct, json, time
build = os.path.basename(os.path.dirname(os.path.realpath(sys.argv[0])))
m = json.loads(sys.stdin.buffer.read(struct.unpack(">I", sys.stdin.buffer.read(4))[0]))
b = json.dumps({{"id": m["id"], "body": {{"Hello": {{"version": {VERSION}, "build": build, "os": "linux", "arch": "x86_64"}}}}}}).encode()
sys.stdout.buffer.write(b"\x00SLICE-SERVER-1\x00" + struct.pack(">I", len(b)) + b)
sys.stdout.buffer.flush()
# Never reads again, but ends once its ssh stand-in is gone, so the test leaves nothing behind.
parent = os.getppid()
while os.getppid() == parent:
    time.sleep(0.1)
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&server, fs::Permissions::from_mode(0o755)).unwrap();
    let client = Arc::new(Client::new(
        host("fake-deaf"),
        ssh.transport(servers(&server)),
    ));
    client.connect().unwrap();
    let connection = client.connection().unwrap();
    let call = |request: Request, timeout| {
        let connection = connection.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(connection.call(&request, timeout).map(|_| ()));
        });
        rx
    };
    let big = call(
        Request::Patch {
            root: "/srv".into(),
            sha: "a".repeat(5 * 1024 * 1024),
        },
        Duration::from_secs(1),
    );
    std::thread::sleep(Duration::from_millis(200));
    let small = call(
        Request::Stats {
            root: "/srv".into(),
            shas: Vec::new(),
        },
        Duration::from_secs(1),
    );
    let wait = Duration::from_secs(5);
    assert!(big.recv_timeout(wait).expect("big call returns").is_err());
    assert!(
        small
            .recv_timeout(wait)
            .expect("small call returns")
            .is_err()
    );
    assert!(!connection.alive());
}

#[test]
fn an_upload_the_host_never_reads_times_out() {
    let dir = tempfile::tempdir().unwrap();
    // `exec` makes the stand-in itself the process that never reads.
    let script = dir.path().join("ssh");
    fs::write(&script, "exec sleep 1000\n").unwrap();
    let transport = Transport {
        program: "/bin/sh".into(),
        leading: vec![script.into()],
        servers: Vec::new(),
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let upload = vec![0; 8 * 1024 * 1024];
        let done = ssh::once(
            &transport,
            &host("fake-stalled"),
            "x",
            &upload,
            Duration::from_secs(1),
        );
        let _ = tx.send(done.map(|_| ()));
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10))
            .expect("once returns")
            .unwrap_err(),
        "fake-stalled didn't answer in time. Try again."
    );
}

#[test]
fn a_parent_folder_others_can_write_is_refused() {
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host("fake-shared-parent"),
        ssh.transport(servers(server_binary())),
    ));
    client.connect().unwrap();
    kill_servers(&ssh.home());
    while client.connection().is_some() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let slice = ssh.home().join(".local/share/slice");
    fs::set_permissions(&slice, fs::Permissions::from_mode(0o777)).unwrap();
    let err = client.connect().unwrap_err();
    assert!(
        err.starts_with("Slice won't run the Slice server on fake-shared-parent"),
        "{err}"
    );
    // The install script refuses the same folder.
    fs::remove_dir_all(slice.join("server")).unwrap();
    let err = client.connect().unwrap_err();
    assert!(
        err.starts_with("Slice won't run the Slice server on fake-shared-parent"),
        "{err}"
    );
}

#[test]
fn a_hunk_past_the_end_of_its_file_never_grows_the_base() {
    // The client refuses such replies; the diff view bounds them anyway.
    let diff = FileDiff {
        head: Some("changed\n".into()),
        ..FileDiff::new("README", "@@ -1,1 +100000,1 @@\n-hello\n+changed\n")
    };
    let base = crate::views::diff::model::base_of(&diff).unwrap();
    assert_eq!(base, "changed\nhello\n");
}

#[test]
fn a_short_sha_never_splits_a_character() {
    let commit = |sha: &str| crate::state::Commit {
        sha: sha.into(),
        summary: String::new(),
        description: String::new(),
        author: String::new(),
        author_initials: String::new(),
        age: String::new(),
        unpushed: false,
        tags: Vec::new(),
        files: Vec::new(),
        stats: None,
    };
    assert_eq!(commit("éééééééé").short_sha(), "ééééééé");
    assert_eq!(commit("abc").short_sha(), "abc");
    assert_eq!(commit(&"0123456789".repeat(4)).short_sha(), "0123456");
}

#[test]
fn server_choice_prefers_the_installed_build_then_the_slice_app_then_an_upload() {
    let h = host("devbox");
    let linux = native();
    let tried = |installed, app, uploaded| Tried {
        installed,
        app,
        uploaded,
    };
    let choose = |platform, t, bundled| servers::choose(&h, platform, t, bundled);
    // Linux: installed, upload, then a plain mismatch.
    assert_eq!(choose(linux, Tried::default(), true), Ok(Choice::Installed));
    assert_eq!(
        choose(linux, tried(true, false, false), true),
        Ok(Choice::Upload)
    );
    assert_eq!(
        choose(linux, tried(false, false, true), true),
        Ok(Choice::Installed)
    );
    assert_eq!(
        choose(linux, tried(true, false, true), true).unwrap_err(),
        "The Slice server on devbox doesn't match this version of Slice, even after reinstalling it."
    );
    // Without a bundled server there is no build id to look for on Linux.
    assert!(
        choose(linux, Tried::default(), false)
            .unwrap_err()
            .starts_with("This build of Slice has no Slice server for Linux")
    );
    // macOS: a compatible Slice app is used before any upload.
    assert_eq!(choose(MAC, Tried::default(), true), Ok(Choice::Installed));
    assert_eq!(
        choose(MAC, tried(true, false, false), true),
        Ok(Choice::SliceApp)
    );
    // An incompatible (or missing, or refused) app falls to the upload...
    assert_eq!(
        choose(MAC, tried(true, true, false), true),
        Ok(Choice::Upload)
    );
    assert_eq!(
        choose(MAC, tried(false, true, true), true),
        Ok(Choice::Installed)
    );
    assert!(
        choose(MAC, tried(true, true, true), true)
            .unwrap_err()
            .contains("even after reinstalling")
    );
    // ...or, with nothing to upload, to one sentence.
    assert_eq!(choose(MAC, Tried::default(), false), Ok(Choice::SliceApp));
    assert_eq!(
        choose(MAC, tried(false, true, false), false).unwrap_err(),
        "devbox runs macOS. Install Slice there, or put a macOS Slice server in ~/.config/slice/server/macos-aarch64/slice-server."
    );
}

/// Writes an executable through `cp`, so no fork of this process holds it open for writing.
fn place(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), text).unwrap();
    let copied = std::process::Command::new("cp")
        .arg(source.path())
        .arg(path)
        .status()
        .unwrap();
    assert!(copied.success());
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fake ssh to a Mac: `uname` there says `Darwin arm64`.
fn mac() -> FakeSsh {
    let ssh = FakeSsh::login(r#"PATH=\"\$HOME/bin:\$PATH\"; "#);
    place(
        &ssh.home().join("bin/uname"),
        "#!/bin/sh\necho Darwin arm64\n",
    );
    ssh
}

/// Puts `text` at `~/Applications/Slice.app/Contents/MacOS/slice` with folders only the user
/// can write.
fn slice_app(home: &Path, text: &str) -> PathBuf {
    let dir = home.join("Applications/Slice.app/Contents/MacOS");
    place(&dir.join("slice"), text);
    for d in dir.ancestors().take(4) {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir.join("slice")
}

/// A Slice app that serves with the real Slice server, after noting it ran.
fn compatible_app(home: &Path) -> PathBuf {
    slice_app(
        home,
        &format!(
            "#!/bin/sh\ntouch \"$HOME/app-ran\"\n[ \"$*\" = --slice-server-stdio ] || exit 9\nexec '{}' --stdio\n",
            server_binary().display()
        ),
    )
}

fn bundled_for_mac() -> Vec<Candidate> {
    vec![Candidate {
        platform: MAC,
        source: Source::File(server_binary().to_owned()),
    }]
}

#[test]
fn a_mac_with_slice_serves_from_the_app_without_an_upload() {
    let repo = repo();
    // With a bundled macOS server: the installed build is looked for first.
    let ssh = mac();
    compatible_app(&ssh.home());
    let client = Arc::new(Client::new(
        host("fake-mac"),
        ssh.transport(bundled_for_mac()),
    ));
    client.connect().unwrap();
    let bundled = BuildId::of(&fs::read(server_binary()).unwrap());
    assert_eq!(
        ssh.commands(),
        [
            command(Script::Probe),
            command(Script::Run(&bundled)),
            command(Script::RunApp)
        ]
    );
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
    // Without one (Slice on Linux): the app alone.
    let ssh = mac();
    compatible_app(&ssh.home());
    let client = Arc::new(Client::new(
        host("fake-mac-only"),
        ssh.transport(Vec::new()),
    ));
    client.connect().unwrap();
    assert_eq!(
        ssh.commands(),
        [command(Script::Probe), command(Script::RunApp)]
    );
    assert!(ssh.home().join("app-ran").exists());
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
}

#[test]
fn a_mac_with_another_version_of_slice_gets_an_upload_or_one_sentence() {
    let repo = repo();
    let old = fake_server_text(VERSION + 1, "    pass");
    let ssh = mac();
    slice_app(&ssh.home(), &old);
    let client = Arc::new(Client::new(
        host("fake-mac-old"),
        ssh.transport(bundled_for_mac()),
    ));
    client.connect().unwrap();
    let bundled = BuildId::of(&fs::read(server_binary()).unwrap());
    let run = command(Script::Run(&bundled));
    assert_eq!(
        ssh.commands(),
        [
            command(Script::Probe),
            run.clone(),
            command(Script::RunApp),
            command(Script::Install(&bundled)),
            run,
        ]
    );
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);

    let ssh = mac();
    slice_app(&ssh.home(), &old);
    let client = Arc::new(Client::new(
        host("fake-mac-bare"),
        ssh.transport(Vec::new()),
    ));
    assert_eq!(
        client.connect().unwrap_err(),
        "The Slice app on fake-mac-bare is a different version of Slice. Install this version of Slice there, or put a macOS Slice server in ~/.config/slice/server/macos-aarch64/slice-server."
    );
    assert!(client.connection().is_none());
}

#[test]
fn a_slice_app_others_can_write_or_a_symlinked_one_never_runs() {
    let refused = |name: &str, spoil: &dyn Fn(&Path)| {
        let ssh = mac();
        let app = compatible_app(&ssh.home());
        spoil(&app);
        let client = Arc::new(Client::new(host(name), ssh.transport(Vec::new())));
        let err = client.connect().unwrap_err();
        let missing = name == "fake-mac-missing";
        let expected = if missing {
            format!("{name} runs macOS. Install Slice there")
        } else {
            format!("Slice won't run the Slice app on {name}: ~/Applications/Slice.app")
        };
        assert!(err.starts_with(&expected), "{name}: {err}");
        assert!(!ssh.home().join("app-ran").exists(), "{name}");
    };
    let group_writable = |d: &Path| fs::set_permissions(d, fs::Permissions::from_mode(0o775));
    refused("fake-mac-shared-contents", &|app| {
        group_writable(app.parent().unwrap().parent().unwrap()).unwrap()
    });
    refused("fake-mac-shared-app", &|app| group_writable(app).unwrap());
    refused("fake-mac-linked", &|app| {
        // Slice.app becomes a link to a real copy of itself.
        let bundle = app.ancestors().nth(3).unwrap();
        let real = bundle.with_file_name("Real.app");
        fs::rename(bundle, &real).unwrap();
        std::os::unix::fs::symlink(&real, bundle).unwrap();
    });
    refused("fake-mac-missing", &|app| fs::remove_file(app).unwrap());
}

#[test]
fn a_login_banner_neither_breaks_the_connection_nor_forces_a_reupload() {
    // The banner looks like an Intel Mac's `uname -sm`, which the probe would refuse.
    let ssh = FakeSsh::login(r"printf 'Darwin x86_64\nWelcome to the host\n'; ");
    let client = Arc::new(Client::new(
        host("fake-banner"),
        ssh.transport(servers(server_binary())),
    ));
    let repo = repo();
    client.connect().unwrap();
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
    kill_servers(&ssh.home());
    assert!(api(&client).snapshot(&repo.root).is_err());
    client.connect().unwrap();
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
    let installs = ssh
        .commands()
        .iter()
        .filter(|c| c.contains("umask 077"))
        .count();
    assert_eq!(installs, 1, "{:#?}", ssh.commands());
}

/// A connected client whose fake server answers every request with `handle`.
fn signing(dir: &Path, name: &str, handle: &str) -> (FakeSsh, Arc<Client>) {
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host(name),
        ssh.transport(fake_server(dir, handle)),
    ));
    client.connect().unwrap();
    (ssh, client)
}

fn sign_in() -> Request {
    Request::SignIn {
        harness: slice_core::harness::Harness::Codex,
    }
}

#[test]
fn a_stream_relays_interim_replies_and_returns_the_final_one() {
    use slice_core::harness::Prompt;
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(
        dir.path(),
        "fake-sign-in",
        "    if 'SignIn' in body:\n        send(id, {'Prompt': {'Url': 'https://example.com/device'}})\n        send(id, {'Prompt': {'Code': 'ABCD-1234'}})\n        send(id, {'SignIn': {'Ok': None}})\n    else:\n        send(id, {'Error': 'Codex is busy.'})",
    );
    let never = AtomicBool::new(false);
    let mut seen = Vec::new();
    let last = client
        .stream(sign_in(), &never, |r| seen.push(format!("{r:?}")))
        .unwrap();
    assert!(matches!(last, Response::SignIn(Ok(()))), "{last:?}");
    assert_eq!(
        seen,
        [
            format!(
                "{:?}",
                Response::Prompt(Prompt::Url("https://example.com/device".into()))
            ),
            format!("{:?}", Response::Prompt(Prompt::Code("ABCD-1234".into()))),
        ]
    );
    // The connection carries on, and an error reply is the error.
    assert_eq!(
        client
            .stream(
                Request::Harness {
                    harness: slice_core::harness::Harness::Claude
                },
                &never,
                |_| {}
            )
            .unwrap_err(),
        "Codex is busy."
    );
    assert!(client.connection().is_some());
}

#[test]
fn cancelling_a_stream_sends_cancel_and_returns_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("cancel.log");
    let (_ssh, client) = signing(
        dir.path(),
        "fake-cancel",
        &format!(
            "    if 'SignIn' in body:\n        open({log:?} + '.sign-in', 'w').write(str(id))\n        send(id, {{'Prompt': {{'Code': 'ABCD-1234'}}}})\n    elif 'Cancel' in body:\n        send(id, 'Cancelled')\n        send(body['Cancel']['id'], {{'SignIn': {{'Err': 'Sign-in cancelled.'}}}})\n        open({log:?}, 'w').write(str(body['Cancel']['id']))",
            log = log.display().to_string()
        ),
    );
    // Cancelled from the prompt itself.
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let err = client
        .stream(sign_in(), &cancel, |_| {
            cancel.store(true, Ordering::Relaxed)
        })
        .unwrap_err();
    assert_eq!(err, "Sign-in cancelled.");
    assert!(started.elapsed() < Duration::from_secs(2));
    let wait = std::time::Instant::now();
    while !log.exists() {
        assert!(
            wait.elapsed() < Duration::from_secs(5),
            "no Cancel reached the host"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(100));
    let signed = fs::read_to_string(dir.path().join("cancel.log.sign-in")).unwrap();
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        signed,
        "Cancel names the SignIn"
    );
    // The late replies to both ids were dropped, not read as garbled.
    assert!(client.connection().is_some());

    // Cancelled from another thread while nothing arrives: noticed within the poll.
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        flag.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let err = client
        .stream(
            Request::SignIn {
                harness: slice_core::harness::Harness::Claude,
            },
            &cancel,
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err, "Sign-in cancelled.");
    assert!(
        started.elapsed() < Duration::from_millis(200 + 300),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_bad_interim_reply_ends_the_connection() {
    let lost = |name: &str, handle: &str| {
        let dir = tempfile::tempdir().unwrap();
        let (_ssh, client) = signing(dir.path(), name, handle);
        let mut seen = 0;
        let err = client
            .stream(sign_in(), &AtomicBool::new(false), |_| seen += 1)
            .unwrap_err();
        assert_eq!(err, format!("Lost connection to {name}."));
        assert!(client.connection().is_none(), "{name}");
        seen
    };
    // A link Slice must never open.
    assert_eq!(
        lost(
            "fake-http-prompt",
            "    send(id, {'Prompt': {'Url': 'http://example.com/device'}})"
        ),
        0
    );
    // A good prompt, then a frame that isn't one.
    assert_eq!(
        lost(
            "fake-garbled-prompt",
            "    send(id, {'Prompt': {'Code': 'ABCD-1234'}})\n    import time; time.sleep(0.2)\n    with lock:\n        out.write(struct.pack('>I', 5) + b'nope!'); out.flush()"
        ),
        1
    );
    // A code that isn't a code.
    lost(
        "fake-odd-code",
        "    send(id, {'Prompt': {'Code': 'abc def\\u001b'}})",
    );
    // Links whose shown text could read differently from where they go.
    for (name, link) in [
        (
            "fake-bidi-prompt",
            "https://auth.openai.com/\\u202emoc.live.evil/device",
        ),
        (
            "fake-zero-width-prompt",
            "https://auth.openai\\u200b.com/device",
        ),
    ] {
        assert_eq!(
            lost(
                name,
                &format!("    send(id, {{'Prompt': {{'Url': '{link}'}}}})")
            ),
            0
        );
    }
}

#[test]
fn an_interim_reply_to_an_ordinary_request_ends_the_connection() {
    ends_the_connection(
        "fake-stray-prompt",
        "    send(id, {'Prompt': {'Code': 'ABCD-1234'}})",
    );
}

#[test]
fn a_final_reply_already_queued_wins_over_a_cancel_that_raced_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(
        dir.path(),
        "fake-signed-before-cancel",
        "    send(id, {'Prompt': {'Code': 'ABCD-1234'}})\n    send(id, {'SignIn': {'Ok': None}})",
    );
    let cancel = AtomicBool::new(false);
    let last = client
        .stream(sign_in(), &cancel, |_| {
            // The host signs in while the person presses Cancel.
            std::thread::sleep(Duration::from_millis(300));
            cancel.store(true, Ordering::Relaxed);
        })
        .unwrap();
    assert!(matches!(last, Response::SignIn(Ok(()))), "{last:?}");
}

#[test]
fn a_probe_after_a_banner_with_no_trailing_newline_still_finds_the_platform() {
    let ssh = FakeSsh::login(r"printf 'Welcome'; ");
    let client = Arc::new(Client::new(
        host("fake-banner-no-newline"),
        ssh.transport(servers(server_binary())),
    ));
    let repo = repo();
    client.connect().unwrap();
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
}

#[test]
fn a_slice_app_that_never_says_hello_falls_back_to_an_upload_within_seconds() {
    let ssh = mac();
    slice_app(&ssh.home(), "#!/bin/sh\nexec sleep 100\n");
    let client = Arc::new(Client::new(
        host("fake-mac-silent-app"),
        ssh.transport(bundled_for_mac()),
    ));
    let started = std::time::Instant::now();
    client.connect().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    let bundled = BuildId::of(&fs::read(server_binary()).unwrap());
    assert!(
        ssh.commands().contains(&command(Script::Install(&bundled))),
        "{:#?}",
        ssh.commands()
    );
}

/// Sends `request` to a fake server that answers it with `reply`, and checks the reply ended
/// the connection.
fn reply_ends_the_connection(name: &str, request: Request, reply: Response) {
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host(name),
        ssh.transport(replying(dir.path(), &reply)),
    ));
    client.connect().unwrap();
    assert_eq!(
        client.request(request).map(|_| ()).unwrap_err(),
        format!("Lost connection to {name}."),
    );
    assert!(client.connection().is_none(), "{name}");
}

#[test]
fn a_prepare_reply_with_a_relative_path_ends_the_connection() {
    reply_ends_the_connection(
        "fake-relative-prepare",
        Request::Prepare {
            open: slice_core::worktree::Open::Existing("/srv/repo".into()),
        },
        Response::Prepare(Ok("srv/repo".into())),
    );
}

#[test]
fn a_checkout_reply_with_a_head_that_isnt_hex_or_a_control_character_ends_the_connection() {
    let good = slice_core::inbox::Checkout {
        path: "/srv/repo".into(),
        origin: "https://github.com/o/r.git".into(),
        push: "https://github.com/o/r.git".into(),
        branch: "topic".into(),
        head: "a".repeat(40),
    };
    let request = || Request::Checkout {
        path: "/srv/repo".into(),
    };
    let mut bad_head = good.clone();
    bad_head.head = "g".repeat(40);
    let mut control = good.clone();
    control.branch = "topic\u{1b}[31m".into();
    let mut newline = good.clone();
    newline.origin = "https://github.com/o/r.git\nhttps://evil".into();
    let mut relative = good.clone();
    relative.path = "srv/repo".into();
    for (name, checkout) in [
        ("fake-checkout-bad-head", bad_head),
        ("fake-checkout-control", control),
        ("fake-checkout-newline", newline),
        ("fake-checkout-relative", relative),
    ] {
        reply_ends_the_connection(name, request(), Response::Checkout(Ok(checkout)));
    }
    // The good one passes.
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host("fake-checkout-good"),
        ssh.transport(replying(dir.path(), &Response::Checkout(Ok(good.clone())))),
    ));
    client.connect().unwrap();
    assert_eq!(
        format!("{:?}", client.request(request()).unwrap()),
        format!("{:?}", Response::Checkout(Ok(good)))
    );
}

#[test]
fn a_harness_reply_with_an_empty_or_300_character_label_ends_the_connection() {
    use slice_core::harness::{Harness, HarnessStatus};
    for (name, label) in [
        ("fake-harness-empty-label", String::new()),
        ("fake-harness-long-label", "a".repeat(300)),
    ] {
        reply_ends_the_connection(
            name,
            Request::Harness {
                harness: Harness::Codex,
            },
            Response::Harness(Ok(HarnessStatus::SignedIn(label))),
        );
    }
}

/// Runs a remote command the way the fake ssh does, in a scratch folder, with `home` as
/// HOME (or none) and `stdin` on its stdin, and returns its exit status.
fn run_script(command: &str, home: Option<&Path>, stdin: &[u8]) -> Option<i32> {
    use std::io::Write;
    let cwd = tempfile::tempdir().unwrap();
    let mut sh = std::process::Command::new("/bin/sh");
    sh.args(["-c", command])
        .current_dir(cwd.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match home {
        Some(home) => sh.env("HOME", home),
        None => sh.env_remove("HOME"),
    };
    let mut child = sh.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    let stdin = stdin.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = pipe.write_all(&stdin);
    });
    let status = child.wait().unwrap();
    let _ = writer.join();
    assert!(fs::read_dir(cwd.path()).unwrap().next().is_none(), "wrote in its folder");
    status.code()
}

/// The names in `dir` that start with `.upload.`.
fn uploads(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".upload."))
        .collect()
}

#[test]
fn the_upload_checksum_is_the_one_cksum_prints_on_the_host() {
    for len in [0, 1, 255, 256, 70_000] {
        let data: Vec<u8> = (0..len).map(|i| (i * 7 + i / 256) as u8).collect();
        let mut cksum = std::process::Command::new("cksum")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut cksum.stdin.take().unwrap(), &data).unwrap();
        let out = String::from_utf8(cksum.wait_with_output().unwrap().stdout).unwrap();
        let (crc, n) = super::script::cksum(&data);
        assert_eq!(out.split_whitespace().collect::<Vec<_>>(), [crc.to_string(), n.to_string()]);
    }
}

#[test]
fn an_upload_that_is_cut_off_or_altered_is_never_installed() {
    let server = b"#!/bin/sh\necho a whole server\n".repeat(100);
    let id = BuildId::of(&server);
    let full = super::script::upload(&server);
    let line = full.len() - server.len();
    let mut altered = full.clone();
    altered[line + 10] ^= 1;
    let home = tempfile::tempdir().unwrap();
    let dir = installed(home.path(), &id);
    let install = command(Script::Install(&id));
    for (what, stdin) in [
        ("nothing", Vec::new()),
        ("part of the line", full[..3].to_vec()),
        ("the line alone", full[..line].to_vec()),
        ("half", full[..line + server.len() / 2].to_vec()),
        ("all but a byte", full[..full.len() - 1].to_vec()),
        ("a byte more", [&full[..], b"x"].concat()),
        ("a changed byte", altered),
        ("no line", server.clone()),
    ] {
        assert_eq!(
            run_script(&install, Some(home.path()), &stdin),
            Some(super::script::CUT_OFF),
            "{what}"
        );
        assert!(!dir.join("slice-server").exists(), "{what}");
        assert_eq!(uploads(&dir), Vec::<String>::new(), "{what}");
    }
    assert_eq!(run_script(&install, Some(home.path()), &full), Some(0));
    assert_eq!(fs::read(dir.join("slice-server")).unwrap(), server);
    // A later upload that is cut off leaves the whole one in place.
    assert_eq!(
        run_script(&install, Some(home.path()), &full[..full.len() / 2]),
        Some(super::script::CUT_OFF)
    );
    assert_eq!(fs::read(dir.join("slice-server")).unwrap(), server);
}

#[test]
fn a_killed_upload_leaves_no_temporary_file() {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    let server = vec![b'x'; 1 << 20];
    let id = BuildId::of(&server);
    let full = super::script::upload(&server);
    let home = tempfile::tempdir().unwrap();
    let dir = installed(home.path(), &id);
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", &command(Script::Install(&id))])
        .env("HOME", home.path())
        .stdin(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&full[..full.len() / 2]).unwrap();
    let start = std::time::Instant::now();
    while uploads(&dir).is_empty() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(uploads(&dir).len(), 1);
    let group = format!("-{}", child.id());
    let killed = std::process::Command::new("kill")
        .args(["-TERM", "--", &group])
        .status()
        .unwrap();
    assert!(killed.success());
    child.wait().unwrap();
    drop(stdin);
    assert_eq!(uploads(&dir), Vec::<String>::new());
    assert!(!dir.join("slice-server").exists());
}

#[test]
fn a_symlinked_build_folder_or_an_unsafe_one_above_it_is_refused_before_anything_is_written() {
    let server = b"#!/bin/sh\ntouch \"$HOME/RAN\"\n".to_vec();
    let id = BuildId::of(&server);
    let home = tempfile::tempdir().unwrap();
    let parent = home.path().join(".local/share/slice/server");
    fs::create_dir_all(&parent).unwrap();
    for d in parent.ancestors().take(2) {
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // `server/<build id>` is a link to a folder of the user's own elsewhere.
    let elsewhere = tempfile::tempdir().unwrap();
    fs::set_permissions(elsewhere.path(), fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), parent.join(id.as_str())).unwrap();
    let upload = super::script::upload(&server);
    let install = command(Script::Install(&id));
    assert_eq!(run_script(&install, Some(home.path()), &upload), Some(UNSAFE));
    assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
    place(&elsewhere.path().join("slice-server"), &String::from_utf8(server).unwrap());
    let run = command(Script::Run(&id));
    assert_eq!(run_script(&run, Some(home.path()), b""), Some(UNSAFE));
    assert!(!home.path().join("RAN").exists());
    // A `server` folder others can write is refused before the build folder is made in it.
    fs::remove_file(parent.join(id.as_str())).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(run_script(&install, Some(home.path()), &upload), Some(UNSAFE));
    assert!(!parent.join(id.as_str()).exists());
    // A file where a folder belongs, and a folder that can't be written, have their own.
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(parent.join(id.as_str()), "a file").unwrap();
    assert_eq!(
        run_script(&install, Some(home.path()), &upload),
        Some(super::script::IN_THE_WAY)
    );
    fs::remove_file(parent.join(id.as_str())).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(
        run_script(&install, Some(home.path()), &upload),
        Some(super::script::READ_ONLY)
    );
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_home_that_isnt_a_full_path_is_refused_by_every_script() {
    use super::script::NO_HOME;
    let id = BuildId::of(b"server");
    let upload = super::script::upload(b"server");
    for home in [None, Some(Path::new("")), Some(Path::new("relative"))] {
        let install = command(Script::Install(&id));
        assert_eq!(run_script(&install, home, &upload), Some(NO_HOME), "{home:?}");
        assert_eq!(run_script(&command(Script::Run(&id)), home, b""), Some(NO_HOME));
        assert_eq!(run_script(&command(Script::RunApp), home, b""), Some(MISSING));
    }
    assert_eq!(
        ssh::failure(&host("devbox"), Some(NO_HOME), ""),
        "Slice can't find your home folder on devbox: HOME isn't set to a full path there."
    );
}

/// Whether process `pid` is running (not gone, and not a zombie).
fn running(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
    })
}

#[test]
fn a_slice_app_that_never_answers_is_stopped_once_the_client_gives_up() {
    // As under sshd, killing ssh leaves the remote command running.
    let ssh = FakeSsh::detached(r#"PATH=\"\$HOME/bin:\$PATH\"; "#);
    place(
        &ssh.home().join("bin/uname"),
        "#!/bin/sh\necho Darwin arm64\n",
    );
    slice_app(
        &ssh.home(),
        "#!/bin/sh\necho $$ > \"$HOME/app.pid\"\nexec sleep 100\n",
    );
    let client = Arc::new(Client::new(
        host("fake-mac-window"),
        ssh.transport(bundled_for_mac()),
    ));
    client.connect().unwrap();
    let pid: u32 = fs::read_to_string(ssh.home().join("app.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let start = std::time::Instant::now();
    while running(pid) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!running(pid), "the app the client gave up on still runs");
}

#[test]
fn a_mac_slice_app_that_isnt_a_server_says_so() {
    let ssh = mac();
    slice_app(&ssh.home(), "#!/bin/sh\necho usage: slice\nexit 0\n");
    let client = Arc::new(Client::new(
        host("fake-mac-ancient"),
        ssh.transport(Vec::new()),
    ));
    assert_eq!(
        client.connect().unwrap_err(),
        "The Slice app on fake-mac-ancient didn't start as a Slice server, so it may be too old. Update Slice there, or put a macOS Slice server in ~/.config/slice/server/macos-aarch64/slice-server."
    );
}

#[test]
fn a_mac_whose_login_output_floods_the_app_names_the_login_scripts() {
    let ssh = mac();
    slice_app(
        &ssh.home(),
        "#!/bin/sh\nhead -c 70000 /dev/zero | tr '\\0' x\nexec sleep 5\n",
    );
    let client = Arc::new(Client::new(host("fake-mac-noisy"), ssh.transport(Vec::new())));
    assert_eq!(
        client.connect().unwrap_err(),
        "fake-mac-noisy printed too much text before the Slice server could start. Make the login scripts there, such as ~/.bashrc, print nothing when there's no terminal."
    );
}

#[test]
fn a_helper_that_keeps_sshs_stderr_open_cant_stall_a_connect() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("ssh");
    fs::write(
        &script,
        format!(
            "case \"$*\" in *SLICE-PROBE-1*) printf '\\nSLICE-PROBE-1\\nLinux {}\\n'; sleep 8 >/dev/null </dev/null & exit 0;; esac\n\
             sleep 8 >/dev/null </dev/null &\n\
             echo 'ssh: connect to host fake-helper port 22: Connection refused' >&2\n\
             exit 255\n",
            native().arch.name()
        ),
    )
    .unwrap();
    let client = Arc::new(Client::new(
        host("fake-helper"),
        Transport {
            program: "/bin/sh".into(),
            leading: vec![script.into()],
            servers: servers(server_binary()),
        },
    ));
    let start = std::time::Instant::now();
    assert_eq!(
        client.connect().unwrap_err(),
        "fake-helper refused the connection. Check that its SSH server is running."
    );
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
}

#[test]
fn a_connection_whose_ssh_ended_or_whose_output_closed_is_over_and_ssh_stops() {
    use super::connection::Connection;
    let dir = tempfile::tempdir().unwrap();
    let start = |name: &str, text: &str| {
        let script = dir.path().join(name);
        fs::write(&script, text).unwrap();
        let transport = Transport {
            program: "/bin/sh".into(),
            leading: vec![script.into()],
            servers: Vec::new(),
        };
        Connection::start(&transport, &host(name), "x").unwrap()
    };
    let wait = |done: &dyn Fn() -> bool| {
        let start = std::time::Instant::now();
        while !done() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        done()
    };
    // ssh exits while something it started still holds its output open.
    let exited = start("exited", "sleep 30 &\nprintf '\\000SLICE-SERVER-1\\000'\nexit 0\n");
    assert!(wait(&|| !exited.alive()), "a connection whose ssh exited is alive");
    // The server closes its output and lives on: ssh is stopped.
    let pid = dir.path().join("pid");
    let closed = start(
        "closed",
        &format!(
            "echo $$ > '{}'\nprintf '\\000SLICE-SERVER-1\\000'\nexec >&-\nexec sleep 30\n",
            pid.display()
        ),
    );
    assert!(wait(&|| !closed.alive()));
    let pid: u32 = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    assert!(wait(&|| !running(pid)), "ssh still runs after its output closed");
}

#[test]
fn the_probe_reads_the_last_marker_however_much_comes_around_it() {
    use super::script::probed;
    assert_eq!(
        probed("SLICE-PROBE-1\nDarwin arm64\nSLICE-PROBE-1\nLinux x86_64\n"),
        Some("Linux x86_64\n")
    );
    // A banner holds a probe of its own; a logout script prints 9 KB after the real one.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("ssh");
    fs::write(
        &script,
        "head -c 200000 /dev/zero | tr '\\0' b\n\
         printf '\\nSLICE-PROBE-1\\nDarwin arm64\\n'\n\
         printf '\\nSLICE-PROBE-1\\nLinux aarch64\\n'\n\
         head -c 9000 /dev/zero | tr '\\0' x\n",
    )
    .unwrap();
    let client = Client::new(
        host("fake-chatty"),
        Transport {
            program: "/bin/sh".into(),
            leading: vec![script.into()],
            servers: Vec::new(),
        },
    );
    assert_eq!(
        client.probe().unwrap(),
        Platform {
            os: servers::Os::Linux,
            arch: Arch::Aarch64
        }
    );
}

#[test]
fn output_before_the_server_that_hides_its_marker_gets_its_own_sentence_and_no_upload() {
    let dir = tempfile::tempdir().unwrap();
    // More than the client looks through for the marker.
    let flood = dir.path().join("flood");
    fs::write(&flood, vec![b'x'; slice_core::protocol::MARKER_WITHIN + 100]).unwrap();
    // A marker of the host's own, followed by text that isn't a reply.
    let fake = dir.path().join("fake");
    fs::write(&fake, [slice_core::protocol::MARKER, b"zzzzzzzz"].concat()).unwrap();
    for (name, banner, said) in [
        ("fake-flood", &flood, "printed too much text before the Slice server could start."),
        ("fake-marker", &fake, "printed text before the Slice server started that Slice can't read past."),
    ] {
        let ssh = FakeSsh::login(&format!("cat '{}'; ", banner.display()));
        let client = Arc::new(Client::new(
            host(name),
            ssh.transport(servers(server_binary())),
        ));
        let err = client.connect().unwrap_err();
        assert_eq!(
            err,
            format!("{name} {said} Make the login scripts there, such as ~/.bashrc, print nothing when there's no terminal.")
        );
        assert_eq!(
            ssh.commands(),
            [command(Script::Probe), command(Script::Run(&build()))]
        );
    }
}

#[test]
fn ssh_sentences_come_from_its_own_last_line_and_say_what_happened() {
    let h = host("devbox");
    let failure = |code, stderr: &str| ssh::failure(&h, Some(code), stderr);
    // The host's banner comes before ssh's own line and can't pick the sentence.
    let banner = "Host key verification failed.\nPermission denied (publickey).\n";
    assert_eq!(
        failure(255, &format!("{banner}Connection closed by 10.0.0.1 port 22\n")),
        "Slice couldn't connect to devbox. ssh said: Connection closed by 10.0.0.1 port 22"
    );
    assert!(failure(255, &format!("{banner}me@devbox: Permission denied (publickey).\n")).contains("ssh-agent"));
    assert_eq!(
        failure(255, "Host key verification failed.\n"),
        "Connect to devbox once in Terminal with `ssh devbox` to trust it, then try again."
    );
    let changed = "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
         @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n\
         @@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
         IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\n\
         Offending ED25519 key in /home/me/.ssh/known_hosts:3\n\
         Host key for devbox has changed and you have requested strict checking.\n\
         Host key verification failed.\n";
    assert_eq!(
        failure(255, changed),
        "The host key of devbox has changed since you last connected, which can mean someone is intercepting the connection. Check with whoever runs devbox before you change ~/.ssh/known_hosts."
    );
    use super::script::{CUT_OFF, IN_THE_WAY, READ_ONLY};
    assert!(failure(NOT_WRITTEN, "").contains("free space"));
    assert!(failure(CUT_OFF, "").contains("was cut off"));
    assert!(failure(READ_ONLY, "").contains("can't write to ~/.local/share/slice"));
    assert!(failure(IN_THE_WAY, "").contains("in the way"));
    for code in [CUT_OFF, READ_ONLY, IN_THE_WAY] {
        assert!(!failure(code, "").contains("free space"), "{code}");
    }
}

#[test]
fn a_host_too_long_for_ssh_is_refused_as_it_is_typed() {
    assert_eq!(Host::parse(&"a".repeat(255)).unwrap().as_str().len(), 255);
    for n in [256, 140_000] {
        assert_eq!(
            Host::parse(&"a".repeat(n)).unwrap_err(),
            "A host can't be longer than 255 characters."
        );
    }
}

fn job_request(cwd: &Path) -> slice_core::job::JobRequest {
    slice_core::job::JobRequest {
        harness: slice_core::harness::Harness::Claude,
        model: None,
        effort: None,
        cwd: cwd.to_owned(),
        prompt: "Write the guide.".into(),
        schema: None,
        policy: slice_core::job::Policy::ReadOnly,
        limit_secs: 60,
    }
}

/// Runs a job on `client`'s host through the app's seam, collecting its progress lines.
fn run_job(
    client: &Arc<Client>,
    cwd: &Path,
    cancel: &AtomicBool,
) -> (
    Vec<String>,
    std::result::Result<slice_core::job::JobOutput, slice_core::job::JobError>,
) {
    let mut seen = Vec::new();
    let tools = slice_core::harness::Tools::fixture(Path::new("/nonexistent"));
    let result = api(client).job(&tools, job_request(cwd), cancel, |line| {
        seen.push(line.to_owned())
    });
    (seen, result)
}

#[test]
fn a_remote_job_relays_progress_then_its_answer() {
    use slice_core::job::JobErrorKind;
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(
        dir.path(),
        "fake-job",
        "    cwd = body['Job']['request']['cwd']\n    if cwd == '/srv/repo':\n        send(id, {'JobProgress': 'Read: src/auth.rs'})\n        send(id, {'JobProgress': 'Bash: git log --oneline'})\n        send(id, {'Job': {'Ok': {'structured': {'title': 'T'}, 'text': '{}'}}})\n    else:\n        send(id, {'Job': {'Err': {'kind': 'SignedOut', 'message': 'Claude Code is not signed in. ' + 'x' * 2000}}})",
    );
    let (seen, result) = run_job(&client, Path::new("/srv/repo"), &AtomicBool::new(false));
    assert_eq!(seen, ["Read: src/auth.rs", "Bash: git log --oneline"]);
    let output = result.unwrap();
    assert_eq!(output.structured, Some(serde_json::json!({"title": "T"})));
    assert_eq!(output.text, "{}");

    // The host's error is the job's error, its text bounded.
    let (seen, result) = run_job(&client, Path::new("/srv/other"), &AtomicBool::new(false));
    assert!(seen.is_empty());
    let e = result.unwrap_err();
    assert_eq!(e.kind, JobErrorKind::SignedOut);
    assert!(e.message.starts_with("Claude Code is not signed in. "));
    assert_eq!(e.message.chars().count(), 1001);
    assert!(client.connection().is_some());
}

#[test]
fn cancelling_a_remote_job_sends_cancel_and_says_cancelled() {
    use slice_core::job::JobErrorKind;
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("cancel.log");
    let (_ssh, client) = signing(
        dir.path(),
        "fake-job-cancel",
        &format!(
            "    if 'Job' in body:\n        open({log:?} + '.job', 'w').write(str(id))\n        send(id, {{'JobProgress': 'Read: a.rs'}})\n    elif 'Cancel' in body:\n        send(id, 'Cancelled')\n        send(body['Cancel']['id'], {{'Job': {{'Err': {{'kind': 'Cancelled', 'message': 'The job was cancelled.'}}}}}})\n        open({log:?}, 'w').write(str(body['Cancel']['id']))",
            log = log.display().to_string()
        ),
    );
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let mut seen = 0;
    let e = api(&client)
        .job(
            &slice_core::harness::Tools::fixture(Path::new("/nonexistent")),
            job_request(Path::new("/srv/repo")),
            &cancel,
            |_| {
                seen += 1;
                cancel.store(true, Ordering::Relaxed);
            },
        )
        .unwrap_err();
    assert_eq!(seen, 1);
    assert_eq!(e.kind, JobErrorKind::Cancelled);
    assert_eq!(e.message, "The job was cancelled.");
    assert!(started.elapsed() < Duration::from_secs(2));
    let wait = std::time::Instant::now();
    while !log.exists() {
        assert!(
            wait.elapsed() < Duration::from_secs(5),
            "no Cancel reached the host"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        fs::read_to_string(dir.path().join("cancel.log.job")).unwrap(),
        "Cancel names the Job"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(client.connection().is_some(), "late replies are dropped");
}

#[test]
fn a_bad_job_progress_line_ends_the_connection() {
    let long = "a".repeat(121);
    for (name, line) in [
        ("fake-progress-newline", "Read: a.rs\\nBash: rm -rf /"),
        ("fake-progress-escape", "Read: \\u001b[31ma.rs"),
        ("fake-progress-bidi", "Read: \\u202egnp.exe"),
        ("fake-progress-zero-width", "Read: a\\u200b.rs"),
        ("fake-progress-empty", ""),
        ("fake-progress-blank", "   "),
        ("fake-progress-long", long.as_str()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (_ssh, client) = signing(
            dir.path(),
            name,
            &format!(
                "    send(id, {{'JobProgress': '{line}'}})\n    send(id, {{'Job': {{'Ok': {{'structured': None, 'text': 'x'}}}}}})"
            ),
        );
        let (seen, result) = run_job(&client, Path::new("/srv/repo"), &AtomicBool::new(false));
        assert!(seen.is_empty(), "{name}: {seen:?}");
        let e = result.unwrap_err();
        assert_eq!(e.message, format!("Lost connection to {name}."), "{name}");
        assert!(client.connection().is_none(), "{name}");
    }
    // Exactly 120 characters is a line.
    let dir = tempfile::tempdir().unwrap();
    let full = "é".repeat(120);
    let (_ssh, client) = signing(
        dir.path(),
        "fake-progress-full",
        &format!(
            "    send(id, {{'JobProgress': '{full}'}})\n    send(id, {{'Job': {{'Ok': {{'structured': None, 'text': 'x'}}}}}})"
        ),
    );
    let (seen, result) = run_job(&client, Path::new("/srv/repo"), &AtomicBool::new(false));
    assert_eq!(seen, [full]);
    assert!(result.is_ok());
}

#[test]
fn job_progress_answers_only_a_job_and_a_prompt_never_a_job() {
    // Progress for a sign-in.
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(
        dir.path(),
        "fake-progress-for-sign-in",
        "    send(id, {'JobProgress': 'Read: a.rs'})",
    );
    let err = client
        .stream(sign_in(), &AtomicBool::new(false), |_| {})
        .unwrap_err();
    assert_eq!(err, "Lost connection to fake-progress-for-sign-in.");
    // Progress for an ordinary request.
    ends_the_connection(
        "fake-stray-progress",
        "    send(id, {'JobProgress': 'Read: a.rs'})",
    );
    // A sign-in prompt for a job.
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(
        dir.path(),
        "fake-prompt-for-job",
        "    send(id, {'Prompt': {'Code': 'ABCD-1234'}})",
    );
    let (_, result) = run_job(&client, Path::new("/srv/repo"), &AtomicBool::new(false));
    assert_eq!(
        result.unwrap_err().message,
        "Lost connection to fake-prompt-for-job."
    );
}

#[test]
fn a_context_reply_beyond_its_limits_ends_the_connection() {
    use slice_core::context::{Plan, RepoContext};
    let request = || Request::Context {
        path: "/srv/repo".into(),
        branch: "main".into(),
        paths: vec!["gen.rs".into()],
        plan: true,
    };
    let good = RepoContext {
        glossary: Some("g".repeat(4_000)),
        generated: vec!["gen.rs".into()],
        plan: Some(Plan {
            harness: slice_core::harness::Harness::Claude,
            modified: 1,
            messages: 2,
            text: "p".repeat(20_000),
        }),
    };
    let mut glossary = good.clone();
    glossary.glossary = Some("g".repeat(4_001));
    let mut unasked = good.clone();
    unasked.generated = vec!["/etc/passwd".into()];
    let mut plan = good.clone();
    plan.plan.as_mut().unwrap().text = "p".repeat(20_001);
    for (name, context) in [
        ("fake-context-glossary", glossary),
        ("fake-context-unasked", unasked),
        ("fake-context-plan", plan),
    ] {
        reply_ends_the_connection(name, request(), Response::Context(Ok(context)));
    }
    let dir = tempfile::tempdir().unwrap();
    let ssh = FakeSsh::new();
    let client = Arc::new(Client::new(
        host("fake-context-good"),
        ssh.transport(replying(dir.path(), &Response::Context(Ok(good.clone())))),
    ));
    client.connect().unwrap();
    let got = api(&client)
        .context(Path::new("/srv/repo"), "main", &["gen.rs".into()], true)
        .unwrap();
    assert_eq!(got, good);
}

#[test]
fn a_worktree_patch_reply_with_hunks_past_the_file_ends_the_connection() {
    let (_repo, snapshot) = real_snapshot();
    let mut file = snapshot.commits[0].files[0].clone();
    file.head = Some("one\n".into());
    file.unified = "@@ -1,1 +9,1 @@\n-one\n+two\n".into();
    reply_ends_the_connection(
        "fake-worktree-patch-past",
        Request::WorktreePatch {
            target: snapshot.target.clone(),
        },
        Response::WorktreePatch(Ok(vec![file])),
    );
}

/// The real `slice-server` on a fake host runs a fake `claude` from `$SLICE_HARNESS_FIXTURE`
/// in the checkout, and the app reads the guide's context and patch there too.
#[test]
fn a_job_runs_on_the_host_with_the_harness_there() {
    let fixture = tempfile::tempdir().unwrap();
    let claude = fixture.path().join("claude");
    fs::write(&claude, FAKE_CLAUDE).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let ssh = FakeSsh::login(&format!(
        "SLICE_HARNESS_FIXTURE='{}'; export SLICE_HARNESS_FIXTURE; ",
        fixture.path().display()
    ));
    let client = Arc::new(Client::new(
        host("fake-job-host"),
        ssh.transport(servers(server_binary())),
    ));
    let repo = repo();
    fs::write(repo.root.join("README"), "hello\nthere\n").unwrap();
    client.connect().unwrap();
    job_runs_on_the_host(&client, &repo, fixture.path());
}

/// A fake Claude Code: records where it ran, reports one read and answers.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
pwd > "$HOME/cwd"
echo '{"type":"system","subtype":"init"}'
while IFS= read -r line; do
  echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{\"file_path\":\"$PWD/README\"}}]}}"
  echo '{"type":"result","subtype":"success","is_error":false,"result":"{\"title\":\"T\"}","structured_output":{"title":"T"}}'
done
"#;

fn job_runs_on_the_host(client: &Arc<Client>, repo: &Repo, fixture: &Path) {
    let (seen, result) = run_job(client, &repo.root, &AtomicBool::new(false));
    assert_eq!(seen, ["Read: README"]);
    assert_eq!(
        result.unwrap().structured,
        Some(serde_json::json!({"title": "T"}))
    );
    assert_eq!(
        fs::read_to_string(fixture.join("cwd")).unwrap().trim(),
        repo.root.to_str().unwrap()
    );
    // A folder that isn't a checkout's root is refused there.
    let (_, result) = run_job(client, &repo.root.join(".git"), &AtomicBool::new(false));
    assert_eq!(
        result.unwrap_err().message,
        "The folder isn't the root of a Git checkout."
    );
    let backend = api(client);
    let snapshot = backend.snapshot(&repo.root).unwrap();
    let patch = backend.worktree_patch(&snapshot.target).unwrap();
    assert_eq!(patch.len(), 1);
    assert!(patch[0].unified.contains("+there"));
    let context = backend
        .context(&repo.root, "main", &["README".into()], false)
        .unwrap();
    assert_eq!(context.generated, Vec::<String>::new());
}

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked remote::tests::job_over_real_ssh -- --test-threads=1`.
/// The job runs on a user-mode sshd's host with `SLICE_HARNESS_FIXTURE` set there by sshd.
#[test]
fn job_over_real_ssh() {
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let claude = fixture.path().join("claude");
    fs::write(&claude, FAKE_CLAUDE).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let sshd = Sshd::start_with(&format!(
        "SetEnv SLICE_HARNESS_FIXTURE={}\n",
        fixture.path().display()
    ));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let dir = installed(&home, &build());
    let created: Vec<PathBuf> = dir
        .ancestors()
        .take(3)
        .filter(|d| !d.exists())
        .map(PathBuf::from)
        .collect();
    let client = Client::register(&host(Sshd::HOST), sshd.transport(servers(server_binary())));
    let repo = repo();
    fs::write(repo.root.join("README"), "hello\nthere\n").unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.connect().unwrap();
        job_runs_on_the_host(&client, &repo, fixture.path());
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

/// A fake Claude Code that talks: it records its pid, answers "answer <n>" to the n-th prompt
/// after one read, starts a sleeper and answers nothing for a prompt with "Hang" in it, and
/// acknowledges an interrupt.
const FAKE_TALKER: &str = r#"#!/bin/sh
echo $$ >> "$HOME/pids"
echo '{"type":"system","subtype":"init"}'
n=0
while IFS= read -r line; do
  case "$line" in
    *'"control_request"'*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"slice-interrupt"}}' ;;
    *Hang*) sleep 60 & ;;
    *)
      n=$((n+1))
      echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{\"file_path\":\"$PWD/README\"}}]}}"
      echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"answer $n\"}"
      ;;
  esac
done
"#;

/// The real `slice-server` on a fake host whose harness fixture holds [`FAKE_TALKER`].
struct Talker {
    fixture: tempfile::TempDir,
    ssh: FakeSsh,
    client: Arc<Client>,
    repo: Repo,
}

impl Talker {
    /// `detached`: as under sshd, the server outlives a killed ssh until its input closes.
    fn new(name: &str, detached: bool) -> Talker {
        let fixture = tempfile::tempdir().unwrap();
        let claude = fixture.path().join("claude");
        fs::write(&claude, FAKE_TALKER).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
        let login = format!(
            "SLICE_HARNESS_FIXTURE='{}'; export SLICE_HARNESS_FIXTURE; ",
            fixture.path().display()
        );
        let ssh = if detached {
            FakeSsh::detached(&login)
        } else {
            FakeSsh::login(&login)
        };
        let client = Arc::new(Client::new(
            host(name),
            ssh.transport(servers(server_binary())),
        ));
        client.connect().unwrap();
        Talker {
            fixture,
            ssh,
            client,
            repo: repo(),
        }
    }

    fn start(&self, cwd: &Path) -> crate::local::Conversation {
        let tools = slice_core::harness::Tools::fixture(Path::new("/nonexistent"));
        api(&self.client)
            .start_job(&tools, job_request(cwd))
            .unwrap()
    }

    /// The fake harness processes started so far, once there are `count`.
    fn pids(&self, count: usize) -> Vec<String> {
        let file = self.fixture.path().join("pids");
        let start = std::time::Instant::now();
        loop {
            let pids = fs::read_to_string(&file).unwrap_or_default();
            if pids.lines().count() >= count {
                return pids.lines().map(str::to_owned).collect();
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no harness started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Whether any process in group `pid` is still alive.
fn group_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", "--", &format!("-{pid}")])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn group_dies(pid: &str) {
    let start = std::time::Instant::now();
    while group_alive(pid) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the fake harness {pid} still runs"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One turn's progress lines and answer.
fn answer(c: &crate::local::Conversation) -> (Vec<String>, String) {
    use slice_core::job::JobEvent;
    let mut seen = Vec::new();
    let start = std::time::Instant::now();
    loop {
        match c.next(Duration::from_millis(100)) {
            Some(JobEvent::Progress(line)) => seen.push(line),
            Some(JobEvent::Result(output)) => return (seen, output.text),
            None if start.elapsed() < Duration::from_secs(20) => {}
            other => panic!("{other:?} after {seen:?}"),
        }
    }
}

/// The events up to and including `Finished`.
fn until_finished(c: &crate::local::Conversation) -> Vec<slice_core::job::JobEvent> {
    use slice_core::job::JobEvent;
    let mut events = Vec::new();
    let start = std::time::Instant::now();
    loop {
        match c.next(Duration::from_millis(100)) {
            Some(JobEvent::Finished) => return events,
            Some(event) => events.push(event),
            None => assert!(start.elapsed() < Duration::from_secs(20), "{events:?}"),
        }
    }
}

#[test]
fn a_conversation_on_the_host_takes_two_turns_in_one_session() {
    use slice_core::job::JobEvent;
    let t = Talker::new("fake-talk", false);
    let c = t.start(&t.repo.root);
    assert_eq!(
        answer(&c),
        (vec!["Read: README".to_owned()], "answer 1".to_owned())
    );
    c.send("And the tests?").unwrap();
    assert_eq!(answer(&c).1, "answer 2");
    // One harness process heard both turns.
    let pid = t.pids(1);
    assert_eq!(pid.len(), 1);
    c.close();
    assert_eq!(until_finished(&c), []);
    assert!(
        !group_alive(&pid[0]),
        "the host answers once the tool is gone"
    );
    assert_eq!(c.next(Duration::ZERO), Some(JobEvent::Finished));
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    assert_eq!(t.pids(1).len(), 1);

    // A folder that isn't a checkout's root is refused there, and nothing runs.
    let c = t.start(&t.repo.root.join(".git"));
    let events = until_finished(&c);
    assert!(
        matches!(&events[..], [JobEvent::Error(e)] if e.message == "The folder isn't the root of a Git checkout."),
        "{events:?}"
    );
    assert_eq!(t.pids(1).len(), 1);
    assert!(t.client.connection().is_some());
}

#[test]
fn cancel_or_drop_ends_a_conversation_on_the_host_and_its_harness() {
    use slice_core::job::JobEvent;
    let t = Talker::new("fake-talk-cancel", false);
    let c = t.start(&t.repo.root);
    answer(&c);
    c.send("Hang on this one").unwrap();
    // A turn while one runs is refused, as on this computer.
    assert_eq!(
        c.send("Too soon").unwrap_err(),
        "Wait for the answer before sending another message."
    );
    let pid = t.pids(1);
    c.cancel();
    // Only `Finished` after a cancel, at once.
    assert_eq!(c.next(Duration::ZERO), Some(JobEvent::Finished));
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    group_dies(&pid[0]);

    let c = t.start(&t.repo.root);
    answer(&c);
    let pid = t.pids(2);
    drop(c);
    group_dies(&pid[1]);
    assert!(t.client.connection().is_some());
}

#[test]
fn losing_the_connection_ends_a_conversation_and_its_harness_on_the_host() {
    use slice_core::job::JobEvent;
    let t = Talker::new("fake-talk-lost", true);
    let c = t.start(&t.repo.root);
    answer(&c);
    c.send("Hang on this one").unwrap();
    let pid = t.pids(1);
    // ssh dies and the client lets the connection go; the server sees its input end.
    let connection = t.client.connection().unwrap();
    connection.garbled();
    *lock(&t.client.live) = None;
    drop(connection);
    let events = until_finished(&c);
    assert!(
        matches!(&events[..], [JobEvent::Error(e)] if e.message == "Lost connection to fake-talk-lost."),
        "{events:?}"
    );
    group_dies(&pid[0]);
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    drop(c);
    let _ = &t.ssh;
}

#[test]
fn commands_sessions_and_commits_run_on_the_host() {
    use slice_core::exec::CommandRun;
    let t = Talker::new("fake-host-reads", false);
    let backend = api(&t.client);
    let root = &t.repo.root;

    // The user's own command, an argument list with its input, in the checkout.
    let run = |argv: &[&str], stdin: Option<&str>| CommandRun {
        cwd: root.clone(),
        argv: argv.iter().map(|s| s.to_string()).collect(),
        stdin: stdin.map(str::to_owned),
        limit_secs: 60,
    };
    let output = backend
        .run_command(
            &run(
                &[
                    "/bin/sh",
                    "-c",
                    "pwd -P; cat; printf '%s|' \"$@\" >&2",
                    "sh",
                    "a b",
                    HOSTILE,
                ],
                Some("the prompt"),
            ),
            &AtomicBool::new(false),
        )
        .unwrap();
    let real = fs::canonicalize(root).unwrap();
    assert_eq!(output.stdout, format!("{}\nthe prompt", real.display()));
    assert_eq!(output.stderr, format!("a b|{HOSTILE}|"));
    assert_eq!(output.code, Some(0));
    no_pwned(&[root]);
    let mut elsewhere = run(&["/bin/true"], None);
    elsewhere.cwd = root.join(".git");
    assert_eq!(
        backend
            .run_command(&elsewhere, &AtomicBool::new(false))
            .unwrap_err(),
        "The folder isn't the root of a Git checkout."
    );

    // Cancelling stops it and its group on the host.
    let pid = t.fixture.path().join("command.pid");
    let script = format!(
        "echo $$ > '{0}.tmp'; mv '{0}.tmp' '{0}'; sleep 60",
        pid.display()
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let (stop, waiting) = (cancel.clone(), pid.clone());
    let watcher = std::thread::spawn(move || {
        while !waiting.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let e = backend
        .run_command(&run(&["/bin/sh", "-c", &script], None), &cancel)
        .unwrap_err();
    watcher.join().unwrap();
    assert_eq!(e, "The connector was cancelled.");
    assert!(started.elapsed() < Duration::from_secs(10));
    group_dies(fs::read_to_string(&pid).unwrap().trim());

    // The newest Claude Code session in this checkout, from the host's own home.
    let slug: String = root
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let projects = t.ssh.home().join(".claude/projects").join(slug);
    fs::create_dir_all(&projects).unwrap();
    let record = serde_json::json!({"type": "system", "cwd": root, "gitBranch": "main"});
    fs::write(
        projects.join("0199aaaa-1111-2222-3333-444455556666.jsonl"),
        format!("{record}\n"),
    )
    .unwrap();
    let claude = slice_core::harness::Harness::Claude;
    assert_eq!(
        backend.session(root, "main", claude).unwrap().as_deref(),
        Some("0199aaaa-1111-2222-3333-444455556666")
    );
    assert_eq!(
        backend
            .session(root, "main", slice_core::harness::Harness::Codex)
            .unwrap(),
        None
    );
    assert!(backend.session(&root.join("gone"), "main", claude).is_err());

    // Commits since a base, newest first.
    for name in ["a", "b"] {
        fs::write(root.join(name), name).unwrap();
        t.repo.git(&["add", name]);
        t.repo.git(&["commit", "-m", &format!("add {name}")]);
    }
    let commits = backend.commits(root, "HEAD~2").unwrap();
    let summaries: Vec<_> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, ["add b", "add a"]);
    assert_eq!(
        backend.commits(root, "--output=PWNED").unwrap_err(),
        "The comparison base is not valid."
    );
    no_pwned(&[root]);
    assert!(t.client.connection().is_some());
}

#[test]
fn this_computer_answers_sessions_and_commits_in_process() {
    let repo = repo();
    let backend = Backend::Local;
    let commits = backend.commits(&repo.root, "HEAD").unwrap();
    assert!(commits.is_empty());
    assert_eq!(
        backend.commits(&repo.root, "-p").unwrap_err(),
        "The comparison base is not valid."
    );
    assert!(
        backend
            .session(
                &repo.root.join("gone"),
                "main",
                slice_core::harness::Harness::Claude
            )
            .is_err()
    );
}

#[test]
fn replies_to_the_new_requests_beyond_their_limits_end_the_connection() {
    use slice_core::exec::{CommandOutput, CommandRun, OUTPUT_CAP};
    let session = || Request::Session {
        root: "/srv/repo".into(),
        branch: "main".into(),
        harness: slice_core::harness::Harness::Claude,
    };
    for (name, id) in [
        ("fake-session-option", "-rf"),
        ("fake-session-space", "a b"),
        ("fake-session-empty", ""),
        ("fake-session-bidi", "a\u{202e}b"),
    ] {
        reply_ends_the_connection(name, session(), Response::Session(Ok(Some(id.into()))));
    }
    let (_repo, snapshot) = real_snapshot();
    // As `read::commits` gives one: without files or counts.
    let mut commit = snapshot.commits[0].clone();
    commit.files.clear();
    commit.stats = None;
    let commits = || Request::Commits {
        root: "/srv/repo".into(),
        base: "main".into(),
    };
    let mut short = commit.clone();
    short.sha = "abc".into();
    let mut with_files = commit.clone();
    with_files.files = snapshot.commits[0].files.clone();
    assert!(!with_files.files.is_empty());
    for (name, list) in [
        ("fake-commits-sha", vec![short]),
        ("fake-commits-files", vec![with_files]),
        ("fake-commits-many", vec![commit.clone(); 101]),
    ] {
        reply_ends_the_connection(name, commits(), Response::Commits(Ok(list)));
    }
    let output = |stdout: String| CommandOutput {
        code: Some(0),
        stdout,
        stderr: String::new(),
    };
    let command = || Request::RunCommand {
        run: CommandRun {
            cwd: "/srv/repo".into(),
            argv: vec!["true".into()],
            stdin: None,
            limit_secs: 5,
        },
    };
    reply_ends_the_connection(
        "fake-command-long",
        command(),
        Response::RunCommand(Ok(output("é".repeat(OUTPUT_CAP + 1)))),
    );
    // Answers to another request.
    reply_ends_the_connection(
        "fake-turn-closed",
        Request::Turn {
            id: 1,
            prompt: "Hi".into(),
        },
        Response::Closed,
    );
    reply_ends_the_connection(
        "fake-job-answer",
        Request::Job {
            request: job_request(Path::new("/srv/repo")),
        },
        Response::Answer(slice_core::job::JobOutput {
            structured: None,
            text: "x".into(),
        }),
    );

    // At the limits, they pass.
    let ok = |name: &str, request: Request, reply: Response| {
        let dir = tempfile::tempdir().unwrap();
        let ssh = FakeSsh::new();
        let client = Arc::new(Client::new(
            host(name),
            ssh.transport(replying(dir.path(), &reply)),
        ));
        client.connect().unwrap();
        client.request(request).unwrap()
    };
    let id = "0199aaaa-1111-2222-3333-444455556666";
    assert!(matches!(
        ok("fake-session-good", session(), Response::Session(Ok(Some(id.into())))),
        Response::Session(Ok(Some(got))) if got == id
    ));
    assert!(matches!(
        ok("fake-commits-full", commits(), Response::Commits(Ok(vec![commit; 100]))),
        Response::Commits(Ok(list)) if list.len() == 100
    ));
    assert!(matches!(
        ok(
            "fake-command-full",
            command(),
            Response::RunCommand(Ok(output("é".repeat(OUTPUT_CAP))))
        ),
        Response::RunCommand(Ok(_))
    ));
}

#[test]
fn a_conversation_reply_that_makes_no_sense_ends_the_connection() {
    use slice_core::job::{JobErrorKind, JobEvent};
    let start = |client: &Arc<Client>| {
        let tools = slice_core::harness::Tools::fixture(Path::new("/nonexistent"));
        api(client)
            .start_job(&tools, job_request(Path::new("/srv/repo")))
            .unwrap()
    };
    for (name, reply) in [
        ("fake-talk-bidi", "{'JobProgress': 'Read: \\u202egnp.exe'}"),
        ("fake-talk-prompt", "{'Prompt': {'Code': 'ABCD-1234'}}"),
        (
            "fake-talk-job",
            "{'Job': {'Ok': {'structured': None, 'text': 'x'}}}",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (_ssh, client) = signing(dir.path(), name, &format!("    send(id, {reply})"));
        let c = start(&client);
        let events = until_finished(&c);
        assert!(
            matches!(&events[..], [JobEvent::Error(e)] if e.message == format!("Lost connection to {name}.")),
            "{name}: {events:?}"
        );
        assert!(client.connection().is_none(), "{name}");
    }
    // The host's own error ends the session, bounded, and keeps the connection.
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(
        dir.path(),
        "fake-talk-error",
        "    send(id, {'Answer': {'structured': None, 'text': 'one'}})\n    send(id, {'Conversation': {'Err': {'kind': 'Limited', 'message': 'Busy. ' + 'x' * 2000}}})",
    );
    let c = start(&client);
    let events = until_finished(&c);
    let [JobEvent::Result(first), JobEvent::Error(e)] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(first.text, "one");
    assert_eq!(e.kind, JobErrorKind::Limited);
    assert_eq!(e.message.chars().count(), 1001);
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    assert!(client.connection().is_some());
}

#[test]
fn a_mac_with_the_previous_protocol_gets_this_version_uploaded() {
    let repo = repo();
    let ssh = mac();
    slice_app(&ssh.home(), &fake_server_text(VERSION - 1, "    pass"));
    let client = Arc::new(Client::new(
        host("fake-mac-v4"),
        ssh.transport(bundled_for_mac()),
    ));
    client.connect().unwrap();
    let bundled = BuildId::of(&fs::read(server_binary()).unwrap());
    assert!(ssh.commands().contains(&command(Script::Install(&bundled))));
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
}

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked remote::tests::conversation_over_real_ssh -- --test-threads=1`.
/// Two turns in one session on a user-mode sshd's host, then a close that leaves no harness.
#[test]
fn conversation_over_real_ssh() {
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let claude = fixture.path().join("claude");
    fs::write(&claude, FAKE_TALKER).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let sshd = Sshd::start_with(&format!(
        "SetEnv SLICE_HARNESS_FIXTURE={}\n",
        fixture.path().display()
    ));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let dir = installed(&home, &build());
    let created: Vec<PathBuf> = dir
        .ancestors()
        .take(3)
        .filter(|d| !d.exists())
        .map(PathBuf::from)
        .collect();
    let client = Client::register(&host(Sshd::HOST), sshd.transport(servers(server_binary())));
    let repo = repo();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.connect().unwrap();
        let tools = slice_core::harness::Tools::fixture(Path::new("/nonexistent"));
        let c = api(&client)
            .start_job(&tools, job_request(&repo.root))
            .unwrap();
        assert_eq!(answer(&c).1, "answer 1");
        c.send("And the tests?").unwrap();
        assert_eq!(answer(&c).1, "answer 2");
        let pids = fs::read_to_string(fixture.path().join("pids")).unwrap();
        assert_eq!(pids.lines().count(), 1);
        c.close();
        assert_eq!(until_finished(&c), []);
        group_dies(pids.trim());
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
