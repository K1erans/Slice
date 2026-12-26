//! The merge App over a fake `ssh`: the remote commands run under a temporary home, and the
//! `slice-merge` binary is a small shell script that records its arguments and stdin and
//! prints what each test asks for.
use super::*;
use crate::remote::script::{BuildId, Merge, Script, command};
use crate::remote::servers::{Arch, Os, Source};
use crate::remote::test_sshd::{FakeSsh, native};
use crate::remote::{Client, Platform};
use slice_core::merge_app::{EVERY_REPO, Event, Pause, Pauser, Secret, Service};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

#[cfg(unix)]
mod real;

/// GitHub's one-time code: a credential until the server has used it.
const CODE: &str = "c0de-one-time-0123456789abcdef";

fn app() -> AppName {
    AppName::parse("slice-merge-kk").unwrap()
}

fn grant() -> Grant {
    Grant {
        code: Secret::new(CODE.into()),
        owner: "kk".into(),
    }
}

fn status_of(app: &AppName) -> Status {
    let mut pause = Pause::default();
    pause.repos.insert(
        "kk/repo".into(),
        Pauser {
            by: "kk".into(),
            at: 5,
            keep_updating_branches: false,
        },
    );
    Status {
        app: app.clone(),
        app_id: 42,
        version: "0.1.0".into(),
        build: None,
        service: Service::Running,
        interval_secs: 60,
        last_poll: Some(100),
        last_error: None,
        pause,
        linger: Some(true),
        now: 112,
    }
}

fn status_line() -> String {
    serde_json::to_string(&status_of(&app())).unwrap()
}

/// A fake `slice-merge`: appends its arguments as one line to `$HOME/argv`, saves its stdin
/// in `$HOME/stdin`, then runs `body`.
fn fake(body: &str) -> String {
    format!("#!/bin/sh\necho \"$*\" >> \"$HOME/argv\"\ncat > \"$HOME/stdin\"\n{body}\n")
}

/// A fake that prints `out` on stdout and exits 0.
fn printing(out: &str) -> String {
    fake(&format!("cat <<'EOF'\n{out}\nEOF"))
}

/// Writes `text` to `path` as an executable through `sh`, so this process never holds the
/// file open for writing while another test thread forks (which would make it busy to run).
fn executable(path: &Path, text: &str) {
    use std::io::Write;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut sh = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

/// One fake host: a fake `ssh` whose remote shell has no XDG folders, fake service tools,
/// and `extra` shell code run before each command.
struct Rig {
    ssh: FakeSsh,
    /// Fake service tools, and anything else a test puts beside them.
    tools: TempDir,
    host: Host,
}

impl Rig {
    fn new(host: &str, extra: &str) -> Rig {
        let tools = tempfile::Builder::new()
            .prefix("slice-merge-tools")
            .tempdir()
            .unwrap();
        for tool in ["systemctl", "loginctl", "launchctl"] {
            executable(&tools.path().join(tool), "#!/bin/sh\nexit 0\n");
        }
        let ssh = FakeSsh::login(&format!(
            "unset XDG_STATE_HOME XDG_CONFIG_HOME; SLICE_MERGE_TOOLS={}; export SLICE_MERGE_TOOLS; {extra}",
            tools.path().display()
        ));
        let host = Host::parse(host).unwrap();
        Client::register(&host, ssh.transport(Vec::new()));
        Rig { ssh, tools, host }
    }

    fn home(&self) -> PathBuf {
        self.ssh.home()
    }

    /// Puts `text` where `slice-merge` is installed.
    fn installed(&self, text: &str) {
        executable(&self.home().join(slice_core::merge_app::BIN), text);
    }

    /// A candidate list with `text` as the binary for `platform`.
    fn binary(&self, platform: Platform, name: &str, text: &str) -> Candidate {
        let path = self.tools.path().join(name);
        fs::write(&path, text).unwrap();
        Candidate {
            platform,
            source: Source::File(path),
        }
    }

    /// Each run's arguments, one line each.
    fn argv(&self) -> Vec<String> {
        fs::read_to_string(self.home().join("argv"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn staged(&self, id: &BuildId) -> PathBuf {
        self.home()
            .join(slice_core::merge_app::STAGING)
            .join(id.as_str())
            .join("slice-app")
    }
}

/// Every file under `dir`, but `except`.
fn files(dir: &Path, except: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() && !path.is_symlink() {
            found.extend(files(&path, except));
        } else if path != except {
            found.push(path);
        }
    }
    found
}

fn holds_secret(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes).contains(CODE)
}

#[test]
fn deploy_uploads_the_binary_and_hands_the_code_only_to_install() {
    let rig = Rig::new("merge-deploy", "");
    let binary = printing(&status_line());
    let binaries = [rig.binary(native(), "slice-merge", &binary)];

    let id = stage(&rig.host, &binaries).unwrap();
    let status = install(&rig.host, &id, &grant()).unwrap();

    assert_eq!(status, status_of(&app()));
    assert_eq!(
        rig.ssh.commands(),
        [
            command(Script::Probe),
            command(Script::MergeUpload(&id)),
            command(Script::MergeInstall(&id)),
        ]
    );
    assert_eq!(fs::read_to_string(rig.staged(&id)).unwrap(), binary);
    assert_eq!(rig.argv(), ["merge install"]);
    // A second stage of the same binary gets a distinct staging folder, so concurrent clients never collide.
    let id2 = stage(&rig.host, &binaries).unwrap();
    assert_ne!(id, id2);
    assert_eq!(fs::read_to_string(rig.staged(&id2)).unwrap(), binary);
    // The code reached install's stdin whole, and nothing else: not ssh's arguments, not a
    // file the fake binary didn't write.
    let stdin = rig.home().join("stdin");
    let sent: Grant = serde_json::from_slice(&fs::read(&stdin).unwrap()).unwrap();
    assert_eq!(sent, grant());
    assert!(
        !rig.ssh
            .commands()
            .iter()
            .any(|c| holds_secret(c.as_bytes()))
    );
    for file in files(&rig.home(), &stdin)
        .into_iter()
        .chain(files(rig.tools.path(), &stdin))
    {
        assert!(
            !holds_secret(&fs::read(&file).unwrap()),
            "{}",
            file.display()
        );
    }
}

#[test]
fn deploy_again_uploads_and_installs_again() {
    let rig = Rig::new("merge-redeploy", "");
    let binaries = [rig.binary(native(), "slice-merge", &printing(&status_line()))];
    deploy(&rig.host, &grant(), &binaries).unwrap();
    deploy(&rig.host, &grant(), &binaries).unwrap();
    assert_eq!(rig.argv(), ["merge install", "merge install"]);
    assert_eq!(rig.ssh.commands().len(), 6);
}

#[test]
fn an_install_that_fails_says_its_last_line_and_never_the_code() {
    let rig = Rig::new("merge-install-fails", "");
    let binaries = [rig.binary(
        native(),
        "slice-merge",
        &fake("echo starting >&2\necho 'slice-merge: systemctl --user failed: no bus' >&2\n\necho >&2\nexit 1"),
    )];
    assert_eq!(
        deploy(&rig.host, &grant(), &binaries).unwrap_err(),
        "The merge App on merge-install-fails said: systemctl --user failed: no bus"
    );

    // A binary that echoes the code back in its error.
    let rig = Rig::new("merge-install-echoes", "");
    let echo = fake("grep -o 'c0de-[a-z0-9-]*' \"$HOME/stdin\" >&2\nexit 1");
    let binaries = [rig.binary(native(), "slice-merge", &echo)];
    let error = deploy(&rig.host, &grant(), &binaries).unwrap_err();
    assert!(!holds_secret(error.as_bytes()), "{error}");
    assert_eq!(
        error,
        "Slice couldn't install the merge App on merge-install-echoes."
    );
}

#[test]
fn an_install_whose_answer_isnt_a_status_fails() {
    for (host, out) in [
        ("merge-install-garbled", "installed!".to_owned()),
        ("merge-install-empty", String::new()),
    ] {
        let rig = Rig::new(host, "");
        let binaries = [rig.binary(native(), "slice-merge", &printing(&out))];
        assert_eq!(
            deploy(&rig.host, &grant(), &binaries).unwrap_err(),
            format!("The merge App on {host} answered with something Slice can't read."),
        );
    }
}

#[test]
fn a_cut_off_upload_is_never_installed() {
    // The host's stdin ends after 100 bytes: the upload arrives cut off.
    let rig = Rig::new("merge-cut-off", "head -c 100 | ");
    let binary = printing(&status_line()).repeat(20);
    let binaries = [rig.binary(native(), "slice-merge", &binary)];
    assert_eq!(
        deploy(&rig.host, &grant(), &binaries).unwrap_err(),
        "The upload of the merge App to merge-cut-off was cut off, so Slice didn't install it. Try again."
    );
    let staging = rig.home().join(slice_core::merge_app::STAGING);
    assert!(
        files(&staging, Path::new("")).is_empty(),
        "nothing staged"
    );
    assert!(rig.argv().is_empty(), "install ran");
    assert_eq!(rig.ssh.commands().len(), 2);
}

#[test]
fn a_host_without_a_binary_for_its_platform_names_the_folder() {
    let rig = Rig::new("merge-no-binary", "");
    let other = Platform::ALL.into_iter().find(|p| *p != native()).unwrap();
    for binaries in [
        Vec::new(),
        vec![rig.binary(other, "other", &printing(&status_line()))],
        // A file that isn't there yields no bytes.
        vec![Candidate {
            platform: native(),
            source: Source::File(rig.tools.path().join("missing")),
        }],
    ] {
        let error = deploy(&rig.host, &grant(), &binaries).unwrap_err();
        let folder = format!("server-apps/{}/slice-app", native().dir());
        assert!(error.contains(&folder), "{error}");
        assert!(
            error.starts_with(&format!(
                "This build of Slice has no merge App for {}",
                native().os.name()
            )),
            "{error}"
        );
        assert!(error.contains("merge-no-binary"), "{error}");
    }
    assert!(
        rig.ssh
            .commands()
            .iter()
            .all(|c| *c == command(Script::Probe))
    );
}

#[test]
fn deploy_picks_the_binary_for_the_probed_platform() {
    let mac = Platform {
        os: Os::MacOs,
        arch: Arch::Aarch64,
    };
    let arm = Platform {
        os: Os::Linux,
        arch: Arch::Aarch64,
    };
    let x86 = Platform {
        os: Os::Linux,
        arch: Arch::X86_64,
    };
    for (host, uname, wanted) in [
        ("merge-mac", "Darwin arm64", mac),
        ("merge-arm", "Linux aarch64", arm),
        ("merge-x86", "Linux x86_64", x86),
    ] {
        let bin = tempfile::tempdir().unwrap();
        executable(
            &bin.path().join("uname"),
            &format!("#!/bin/sh\necho {uname}\n"),
        );
        let rig = Rig::new(
            host,
            &format!("PATH={}:$PATH; export PATH; ", bin.path().display()),
        );
        let binaries: Vec<Candidate> = [mac, arm, x86]
            .into_iter()
            .map(|p| {
                let text = printing(&status_line()) + &format!("# {}\n", p.dir());
                rig.binary(p, &p.dir(), &text)
            })
            .collect();
        let id = stage(&rig.host, &binaries).unwrap();
        install(&rig.host, &id, &grant()).unwrap();
        let wanted = printing(&status_line()) + &format!("# {}\n", wanted.dir());
        assert_eq!(
            fs::read_to_string(rig.staged(&id)).unwrap(),
            wanted,
            "{host}"
        );
    }
}

#[test]
fn status_reads_the_last_line_past_a_login_banner() {
    let rig = Rig::new("merge-status", "echo Welcome to devbox; ");
    rig.installed(&printing(&format!("a warning first\n{}", status_line())));
    assert_eq!(status(&rig.host, &app()).unwrap(), status_of(&app()));
    assert_eq!(rig.argv(), ["merge --app slice-merge-kk status --json"]);
    assert_eq!(
        rig.ssh.commands(),
        [command(Script::Merge(&app(), Merge::Status))]
    );
}

#[test]
fn garbled_status_output_is_a_plain_sentence() {
    let other = serde_json::to_string(&status_of(&AppName::parse("other").unwrap())).unwrap();
    for out in ["", "not json", "{\"app\": 3}", &other] {
        let rig = Rig::new("merge-garbled", "");
        rig.installed(&printing(out));
        assert_eq!(
            status(&rig.host, &app()).unwrap_err(),
            "The merge App on merge-garbled answered with something Slice can't read.",
            "{out:?}"
        );
    }
}

#[test]
fn a_missing_binary_is_a_plain_sentence() {
    let rig = Rig::new("merge-missing", "");
    let repo = RepoName::parse("kk/repo").unwrap();
    let by = Login::parse("kk").unwrap();
    let missing = "The merge App isn't installed on merge-missing.";
    assert_eq!(status(&rig.host, &app()).unwrap_err(), missing);
    assert_eq!(
        pause(&rig.host, &app(), Some(&repo), &by, false).unwrap_err(),
        missing
    );
    assert_eq!(resume(&rig.host, &app(), None, &by).unwrap_err(), missing);
    assert_eq!(log(&rig.host, &app(), &repo, 10).unwrap_err(), missing);
}

#[test]
fn an_app_missing_from_the_server_is_slice_s_sentence() {
    // slice-merge exits 3 when no App of that name is installed there.
    let rig = Rig::new("merge-no-app", "");
    rig.installed(&fake(
        "echo \"slice-merge: The merge App slice-merge-kk isn't installed on this server.\" >&2\nexit 3",
    ));
    let repo = RepoName::parse("kk/repo").unwrap();
    let by = Login::parse("kk").unwrap();
    let missing = "The merge App isn't installed on merge-no-app.";
    assert_eq!(status(&rig.host, &app()).unwrap_err(), missing);
    assert_eq!(
        pause(&rig.host, &app(), None, &by, false).unwrap_err(),
        missing
    );
    assert_eq!(
        resume(&rig.host, &app(), Some(&repo), &by).unwrap_err(),
        missing
    );
    assert_eq!(log(&rig.host, &app(), &repo, 10).unwrap_err(), missing);
}

#[test]
fn a_failing_command_says_its_last_line() {
    let rig = Rig::new("merge-fails", "");
    rig.installed(&fake(
        "echo 'slice-merge: no App named slice-merge-kk here' >&2\nexit 1",
    ));
    let said = "The merge App on merge-fails said: no App named slice-merge-kk here";
    let by = Login::parse("kk").unwrap();
    let repo = RepoName::parse("kk/repo").unwrap();
    assert_eq!(status(&rig.host, &app()).unwrap_err(), said);
    assert_eq!(
        pause(&rig.host, &app(), None, &by, false).unwrap_err(),
        said
    );
    // A log's exit status is slice-merge's, not that of the tail after it.
    assert_eq!(log(&rig.host, &app(), &repo, 5).unwrap_err(), said);

    let rig = Rig::new("merge-fails-quietly", "");
    rig.installed(&fake("exit 2"));
    assert_eq!(
        status(&rig.host, &app()).unwrap_err(),
        "The merge App on merge-fails-quietly stopped with exit status 2."
    );
}

#[test]
fn ssh_failing_is_ssh_s_sentence() {
    let rig = Rig::new(
        "merge-unreachable",
        "echo 'ssh: Could not resolve hostname merge-unreachable: nodename nor servname provided' >&2; exit 255; ",
    );
    rig.installed(&printing(&status_line()));
    let binaries = [rig.binary(native(), "slice-merge", &printing(&status_line()))];
    let repo = RepoName::parse("kk/repo").unwrap();
    let by = Login::parse("kk").unwrap();
    let sentence =
        "Slice can't find the host merge-unreachable. Check the name or your SSH config.";
    assert_eq!(
        deploy(&rig.host, &grant(), &binaries).unwrap_err(),
        sentence
    );
    assert_eq!(status(&rig.host, &app()).unwrap_err(), sentence);
    assert_eq!(
        pause(&rig.host, &app(), Some(&repo), &by, false).unwrap_err(),
        sentence
    );
    assert_eq!(
        resume(&rig.host, &app(), Some(&repo), &by).unwrap_err(),
        sentence
    );
    assert_eq!(log(&rig.host, &app(), &repo, 3).unwrap_err(), sentence);
    assert!(rig.argv().is_empty());
}

#[test]
fn pause_and_resume_pass_checked_words() {
    let rig = Rig::new("merge-pause", "");
    rig.installed(&printing("Paused"));
    let repo = RepoName::parse("Kk-1/my.repo_x").unwrap();
    let by = Login::parse("k-k").unwrap();
    pause(&rig.host, &app(), Some(&repo), &by, false).unwrap();
    pause(&rig.host, &app(), None, &by, true).unwrap();
    resume(&rig.host, &app(), Some(&repo), &by).unwrap();
    resume(&rig.host, &app(), None, &by).unwrap();
    assert_eq!(
        rig.argv(),
        [
            "merge --app slice-merge-kk pause Kk-1/my.repo_x --by k-k",
            "merge --app slice-merge-kk pause --all --by k-k --keep-updating-branches",
            "merge --app slice-merge-kk resume Kk-1/my.repo_x --by k-k",
            "merge --app slice-merge-kk resume --all --by k-k",
        ]
    );
}

#[test]
fn hostile_names_are_refused_before_any_ssh() {
    assert!(AppName::parse("-x").is_err());
    assert!(Login::parse("-x").is_err());
    for s in [
        "a;touch PWNED",
        "$(touch PWNED)",
        "a b",
        " a",
        "a'b",
        "a\\b",
        "`x`",
        "",
    ] {
        assert!(AppName::parse(s).is_err(), "{s:?}");
        assert!(Login::parse(s).is_err(), "{s:?}");
        assert!(RepoName::parse(&format!("kk/{s}")).is_err(), "{s:?}");
        assert!(RepoName::parse(&format!("{s}/repo")).is_err(), "{s:?}");
    }
    assert!(RepoName::parse(" kk/repo ").is_err());
    assert!(RepoName::parse("kk/../x").is_err());
    // What does parse is only ever a word of the script.
    let repo = RepoName::parse("kk/repo").unwrap();
    let by = Login::parse("kk").unwrap();
    for merge in [
        Merge::Status,
        Merge::Pause(Some(&repo), &by, true),
        Merge::Resume(None, &by),
        Merge::Log(&repo, usize::MAX),
    ] {
        let text = command(Script::Merge(&app(), merge));
        assert!(text.contains(" --app slice-merge-kk "), "{text}");
    }
}

fn entry(at: i64, message: &str) -> Entry {
    Entry {
        at,
        repo: "kk/repo".into(),
        pr: Some(7),
        head: Some("abc".into()),
        event: Event::Error {
            message: message.into(),
        },
    }
}

fn lines(entries: &[Entry]) -> Vec<String> {
    entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect()
}

#[test]
fn log_keeps_the_last_entries_and_skips_bad_lines() {
    let rig = Rig::new("merge-log", "echo a login banner; ");
    // Backslashes and quotes in messages stay as they are.
    let entries: Vec<Entry> = (0..10)
        .map(|i| entry(i, &format!("try {i}: \"quoted\" back\\slash\nnewline")))
        .collect();
    let every = Entry {
        repo: EVERY_REPO.into(),
        pr: None,
        head: None,
        event: Event::Pause { by: "kk".into() },
        at: 10,
    };
    let mut out = lines(&entries);
    out.insert(3, "not json".into());
    out.insert(8, "{\"at\": 1".into());
    out.push(format!("  {}  ", lines(std::slice::from_ref(&every))[0]));
    out.push(lines(&entries[9..])[0].clone());
    rig.installed(&printing(&out.join("\n")));
    let repo = RepoName::parse("kk/repo").unwrap();

    assert_eq!(
        log(&rig.host, &app(), &repo, 3).unwrap(),
        [entries[9].clone(), every.clone(), entries[9].clone()]
    );
    // The last 6 lines hold one that isn't an entry.
    assert_eq!(log(&rig.host, &app(), &repo, 6).unwrap().len(), 5);
    let all = log(&rig.host, &app(), &repo, 1_000_000).unwrap();
    assert_eq!(all.len(), 12);
    assert_eq!(all[..10], entries[..]);
    assert_eq!(rig.argv()[0], "merge --app slice-merge-kk log kk/repo");
    // No entries asked for: no ssh.
    let runs = rig.ssh.commands().len();
    assert_eq!(log(&rig.host, &app(), &repo, 0).unwrap(), []);
    assert_eq!(rig.ssh.commands().len(), runs);
}

#[test]
fn an_empty_or_long_log_reads() {
    let rig = Rig::new("merge-log-empty", "");
    rig.installed(&fake(""));
    let repo = RepoName::parse("kk/repo").unwrap();
    assert_eq!(log(&rig.host, &app(), &repo, 50).unwrap(), []);

    // A long log: far more than ssh's usual few KiB of output.
    let rig = Rig::new("merge-log-long", "");
    let entries: Vec<Entry> = (0..2000).map(|i| entry(i, &"x".repeat(200))).collect();
    rig.installed(&printing(&lines(&entries).join("\n")));
    let got = log(&rig.host, &app(), &repo, 1500).unwrap();
    assert_eq!(got[..], entries[500..]);
}

#[test]
fn the_merge_app_is_looked_for_in_its_own_folders() {
    for candidate in candidates() {
        let Source::File(path) = candidate.source else {
            continue;
        };
        assert_eq!(
            path.file_name().unwrap(),
            "slice-app",
            "{}",
            path.display()
        );
        let parent = path.parent().unwrap();
        if parent.file_name().unwrap() == candidate.platform.dir().as_str() {
            assert_eq!(
                parent.parent().unwrap().file_name().unwrap(),
                "server-apps"
            );
        }
    }
    // The Slice server's own lookup is unchanged.
    for candidate in crate::remote::servers::candidates() {
        if let Source::File(path) = candidate.source {
            assert_eq!(path.file_name().unwrap(), "slice-server");
        }
    }
}

/// Every place this Slice looks for `slice-app`, then a file on disk for each platform: the dev fallback's place.
/// The folder holding the files is deleted when the returned [`TempDir`] drops.
fn with_one_on_disk() -> (TempDir, Vec<Candidate>) {
    let dir = tempfile::tempdir().unwrap();
    let mut list = candidates();
    for platform in Platform::ALL {
        let path = dir.path().join(platform.dir());
        fs::write(&path, b"slice-app on disk").unwrap();
        list.push(Candidate {
            platform,
            source: Source::File(path),
        });
    }
    (dir, list)
}

#[cfg(feature = "embedded-apps")]
#[test]
fn the_built_in_merge_app_wins_over_one_on_disk() {
    let (_dir, list) = with_one_on_disk();
    for platform in Platform::ALL {
        let built = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/server-apps")
            .join(platform.dir())
            .join("slice-app");
        let found = crate::remote::servers::find(platform, &list).unwrap();
        assert_eq!(*found, fs::read(&built).unwrap()[..], "{}", platform.dir());
    }
}

#[cfg(not(feature = "embedded-apps"))]
#[test]
fn without_a_built_in_merge_app_the_one_on_disk_is_used() {
    let (_dir, list) = with_one_on_disk();
    for platform in Platform::ALL {
        let found = crate::remote::servers::find(platform, &list).unwrap();
        assert_eq!(*found, b"slice-app on disk"[..], "{}", platform.dir());
    }
}

#[test]
fn a_legacy_standalone_slice_merge_binary_still_answers_before_upgrade() {
    let rig = Rig::new("merge-legacy", "");
    executable(
        &rig.home().join(slice_core::merge_app::LEGACY_MERGE_BIN),
        &printing(&status_line()),
    );
    assert_eq!(status(&rig.host, &app()).unwrap(), status_of(&app()));
    assert_eq!(rig.argv(), ["--app slice-merge-kk status --json"]);
}

#[test]
fn an_app_too_old_to_keep_updating_branches_says_to_upgrade_it_first() {
    let rig = Rig::new("merge-old", "");
    // What a slice-merge from before --keep-updating-branches prints for it.
    rig.installed(&fake(
        "echo 'slice-merge: usage: slice-merge [--config <path> | --app <name>] <run | check | status [--json] | pause [<owner/name> | --all] [--by <name>] | resume [<owner/name> | --all] [--by <name>] | log [<owner/name>]>' >&2\nexit 1",
    ));
    let by = Login::parse("kk").unwrap();
    assert_eq!(
        pause(&rig.host, &app(), None, &by, true).unwrap_err(),
        "The merge App on merge-old is too old to keep updating branches while paused. Upgrade it, then pause again."
    );
    // Without the switch the same answer is slice-merge's own line.
    assert!(
        pause(&rig.host, &app(), None, &by, false)
            .unwrap_err()
            .starts_with("The merge App on merge-old said: usage: slice-merge")
    );
}

#[test]
fn an_upload_deletes_uploads_idle_for_two_hours_and_nothing_else() {
    let rig = Rig::new("merge-sweep", "");
    let binaries = [rig.binary(native(), "slice-merge", "x")];
    let old = stage(&rig.host, &binaries).unwrap();
    let recent = stage(&rig.host, &binaries).unwrap();
    let busy = stage(&rig.host, &binaries).unwrap();
    let folder = |id: &BuildId| rig.staged(id).parent().unwrap().to_path_buf();
    let merge = folder(&old).parent().unwrap().to_path_buf();
    let other = merge.join("not-an-upload");
    let upper = merge.join("AB".repeat(32));
    for dir in [&other, &upper] {
        fs::create_dir(dir).unwrap();
    }
    fs::write(merge.join("slice-app"), "installed").unwrap();
    // The busy folder is old, but another upload is being written in it.
    fs::write(folder(&busy).join(".upload.1"), "half").unwrap();
    let ago = std::time::SystemTime::now() - Duration::from_secs(3 * 60 * 60);
    let age = |path: &Path| fs::File::open(path).unwrap().set_modified(ago).unwrap();
    for id in [&old, &busy] {
        age(&rig.staged(id));
        age(&folder(id));
    }
    for path in [&other, &upper, &merge.join("slice-app")] {
        age(path);
    }

    let new = stage(&rig.host, &binaries).unwrap();

    assert!(!folder(&old).exists());
    for kept in [&recent, &busy, &new] {
        assert!(rig.staged(kept).exists());
    }
    assert!(other.exists() && upper.exists() && merge.join("slice-app").exists());
}
