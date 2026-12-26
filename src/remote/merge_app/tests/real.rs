//! The merge App through the real pieces (AM-31 to AM-35): the real `slice-merge`, built once into
//! `target/remote-tests`, deployed over the fake `ssh` (or, opt-in, a user-mode sshd) under a temporary home, with fake
//! service tools and a loopback fake GitHub that answers the manifest code's conversion. The desktop side runs through
//! [`crate::merge_app::MergeApps`] with the real remote functions as its seams. No test reaches the real systemd,
//! `~/.config`, `~/.local` or GitHub.

use super::*;
use crate::merge_app::calls::{self as seams, Calls, Real};
use crate::merge_app::{MergeApps, Reading, SetUp, Step};
use crate::remote::merge_app::{BuildId, InstallFailed, OnServer};
use slice_core::merge_app::{Grant, Owner};
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The App's private key as the fake GitHub hands it to the server: it must end up in `app.pem` and nowhere else.
const PEM: &str = "-----BEGIN RSA PRIVATE KEY-----\nMIIEtestPEMkeymaterialThatOnlyAppPemHolds0123456789\n-----END RSA PRIVATE KEY-----\n";
const PEM_LINE: &str = "MIIEtestPEMkeymaterialThatOnlyAppPemHolds0123456789";
const WEBHOOK_SECRET: &str = "whsec-only-the-server-holds-this";

fn kk() -> AppName {
    AppName::parse("slice-merge-kk").unwrap()
}

/// The real `slice-merge`, built once per test run.
fn merge_binary() -> &'static Path {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/remote-tests");
        let status = Command::new(option_env!("CARGO").unwrap_or("cargo"))
            .args([
                "build",
                "--locked",
                "--quiet",
                "-p",
                "slice-merge",
                "--target-dir",
            ])
            .arg(&target)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .expect("cargo runs");
        assert!(status.success(), "building slice-merge failed");
        target.join("debug/slice-merge")
    })
}

fn real_binaries() -> Vec<Candidate> {
    vec![Candidate {
        platform: native(),
        source: Source::File(merge_binary().to_owned()),
    }]
}

/// A loopback stand-in for GitHub's `POST /app-manifests/<code>/conversions`: answers 201 with an App holding [`PEM`]
/// for any code, and records each request line. As on GitHub, each conversion is a new App: `slice-merge-kk` (ID
/// 4242) first, then `slice-merge-kk-2` (4243) and so on.
struct FakeGithub {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl FakeGithub {
    fn start() -> FakeGithub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, done) = (requests.clone(), stop.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => answer(stream, &seen),
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        FakeGithub {
            url,
            requests,
            stop,
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for FakeGithub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Reads one HTTP request from `stream` and answers it.
fn answer(stream: TcpStream, seen: &Mutex<Vec<String>>) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    let line = first.trim().to_owned();
    let made = {
        let mut seen = seen.lock().unwrap();
        let made = seen
            .iter()
            .filter(|l| l.starts_with("POST /app-manifests/"))
            .count();
        seen.push(line.clone());
        made
    };
    let path = line.split(' ').nth(1).unwrap_or("");
    let (status, json) =
        if line.starts_with("POST /app-manifests/") && path.ends_with("/conversions") {
            let slug = match made {
                0 => "slice-merge-kk".to_owned(),
                n => format!("slice-merge-kk-{}", n + 1),
            };
            let app = serde_json::json!({
                "id": 4242 + made, "slug": slug, "node_id": "A_1", "name": "Slice merge (kk)",
                "owner": {"login": "kk", "type": "User"},
                "html_url": "https://github.com/apps/slice-merge-kk",
                "client_id": "Iv1.test", "client_secret": "client-secret-test",
                "webhook_secret": WEBHOOK_SECRET, "pem": PEM,
            });
            ("201 Created", app.to_string())
        } else {
            ("404 Not Found", r#"{"message":"Not Found"}"#.to_owned())
        };
    let mut stream = reader.into_inner();
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
        json.len()
    );
}

/// Fake `systemctl`, `loginctl` and `launchctl` in a folder: each call is appended to `calls`; status reads
/// report the `active` file's word (`active` -> running, anything else -> stopped).
fn tools() -> TempDir {
    let tools = tempfile::Builder::new()
        .prefix("slice-merge-real-tools")
        .tempdir()
        .unwrap();
    let dir = tools.path().display().to_string();
    executable(
        &tools.path().join("systemctl"),
        &format!(
            "#!/bin/sh\necho \"systemctl $*\" >> '{dir}/calls'\ncase \"$*\" in\n*show*) echo \"ActiveState=$(cat '{dir}/active' 2>/dev/null || echo active)\"; echo Result=success;;\nesac\nexit 0\n"
        ),
    );
    executable(
        &tools.path().join("loginctl"),
        &format!("#!/bin/sh\necho \"loginctl $*\" >> '{dir}/calls'\necho Linger=yes\n"),
    );
    executable(
        &tools.path().join("launchctl"),
        &format!(
            "#!/bin/sh\necho \"launchctl $*\" >> '{dir}/calls'\ncase \"$1\" in\nprint) case \"$2\" in\n  gui/*/*) st=$(cat '{dir}/active' 2>/dev/null || echo active); if [ \"$st\" = active ]; then printf '\\tstate = running\\n'; else printf '\\tstate = not running\\n\\tlast exit code = 0\\n'; fi ;;\nesac ;;\nesac\nexit 0\n"
        ),
    );
    tools
}

/// One fake host running the real `slice-merge`.
struct Host2 {
    ssh: FakeSsh,
    tools: TempDir,
    github: FakeGithub,
    host: Host,
}

impl Host2 {
    fn new(name: &str) -> Host2 {
        let tools = tools();
        let github = FakeGithub::start();
        let ssh = FakeSsh::login(&format!(
            "unset XDG_STATE_HOME XDG_CONFIG_HOME XDG_DATA_HOME; SLICE_MERGE_TOOLS={}; SLICE_MERGE_API_URL={}; SLICE_MERGE_WATCH_SECS=0; export SLICE_MERGE_TOOLS SLICE_MERGE_API_URL SLICE_MERGE_WATCH_SECS; ",
            tools.path().display(),
            github.url
        ));
        let host = Host::parse(name).unwrap();
        Client::register(&host, ssh.transport(Vec::new()));
        Host2 {
            ssh,
            tools,
            github,
            host,
        }
    }

    fn home(&self) -> PathBuf {
        self.ssh.home()
    }

    fn app_dir(&self) -> PathBuf {
        self.home().join(".config/slice-merge/apps/slice-merge-kk")
    }

    fn state_dir(&self) -> PathBuf {
        self.home()
            .join(".local/state/slice-merge/apps/slice-merge-kk")
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.tools.path().join("calls")).unwrap_or_default()
    }
}

/// Arms the fake service tool run at the end of `slice-merge install` (`loginctl` on Linux, `launchctl print
/// gui/<uid>/<label>` on macOS) to kill `slice-merge` once, simulating a dropped SSH connection after install work
/// finishes.
fn install_kill_once(server: &Host2) {
    let dir = server.tools.path().display().to_string();
    if cfg!(target_os = "macos") {
        executable(
            &server.tools.path().join("launchctl"),
            &format!(
                "#!/bin/sh\necho \"launchctl $*\" >> '{dir}/calls'\ncase \"$1\" in\nprint) case \"$2\" in\n  gui/*/*) if [ -e '{dir}/kill-once' ]; then rm '{dir}/kill-once'; kill -9 $PPID; fi; printf '\\tstate = running\\n' ;;\nesac ;;\nesac\nexit 0\n"
            ),
        );
    } else {
        executable(
            &server.tools.path().join("loginctl"),
            &format!(
                "#!/bin/sh\nif [ -e '{dir}/kill-once' ]; then rm '{dir}/kill-once'; kill -9 $PPID; fi\necho \"loginctl $*\" >> '{dir}/calls'\necho Linger=yes\n"
            ),
        );
    }
    fs::write(server.tools.path().join("kill-once"), "").unwrap();
}

fn grant(code: &str) -> Grant {
    Grant {
        code: Secret::new(code.into()),
        owner: "kk".into(),
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Every file under `dir`, links included.
fn all_files(dir: &Path) -> Vec<PathBuf> {
    files(dir, Path::new(""))
}

/// The desktop's seams: the real remote functions, a browser step that hands back `code` at once, and `dir` as
/// Slice's config folder.
struct Through {
    code: String,
    dir: PathBuf,
}

impl Calls for Through {
    fn org(&self, _: &str) -> crate::local::Result<bool> {
        Ok(false)
    }
    fn create(
        &self,
        _: &Owner,
        url: &dyn Fn(String),
        _: &AtomicBool,
    ) -> crate::local::Result<String> {
        url("http://127.0.0.1:1/start".into());
        Ok(self.code.clone())
    }
    fn stage(&self, host: &Host) -> crate::local::Result<BuildId> {
        super::stage(host, &real_binaries())
    }
    fn install(
        &self,
        host: &Host,
        id: &BuildId,
        grant: &Grant,
    ) -> std::result::Result<Status, InstallFailed> {
        super::install(host, id, grant)
    }
    fn apps(&self, host: &Host, id: &BuildId) -> crate::local::Result<Vec<OnServer>> {
        Real.apps(host, id)
    }
    fn uninstall(&self, host: &Host, app: &AppName) -> crate::local::Result<()> {
        Real.uninstall(host, app)
    }
    fn upgrade(&self, host: &Host, app: &AppName) -> crate::local::Result<()> {
        super::upgrade(host, app, &real_binaries()).map(drop)
    }
    fn status(&self, host: &Host, app: &AppName) -> crate::local::Result<Status> {
        Real.status(host, app)
    }
    fn pause(
        &self,
        host: &Host,
        app: &AppName,
        repo: Option<&RepoName>,
        by: &Login,
        change: crate::merge_app::calls::Change,
    ) -> crate::local::Result<()> {
        Real.pause(host, app, repo, by, change)
    }
    fn log(
        &self,
        host: &Host,
        app: &AppName,
        repo: &RepoName,
        limit: usize,
    ) -> crate::local::Result<Vec<Entry>> {
        Real.log(host, app, repo, limit)
    }
    fn dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}

/// Lands `apps`' work until `done` holds (at most 240 s: the first deploy may wait for the build).
fn settle(apps: &mut MergeApps, done: impl Fn(&MergeApps) -> bool) {
    let until = Instant::now() + Duration::from_secs(240);
    while !done(apps) {
        assert!(Instant::now() < until, "timed out");
        apps.land();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn read_status(apps: &MergeApps) -> Option<&Status> {
    match apps.status.get(&kk()) {
        Some(Reading::Read {
            value,
            again: false,
            ..
        }) => Some(value),
        _ => None,
    }
}

/// Sets up the App on `server` through [`MergeApps`], as Settings does, with `config` as Slice's config folder.
fn set_up_through_slice(server: &Host2, config: &Path) -> MergeApps {
    set_up_through_slice_until(server, config, |step| {
        matches!(step, Step::Done { .. } | Step::Failed(_))
    })
}

/// [`set_up_through_slice`] until the setup's step is one `done` accepts.
fn set_up_through_slice_until(
    server: &Host2,
    config: &Path,
    done: impl Fn(&Step) -> bool,
) -> MergeApps {
    seams::install(Arc::new(Through {
        code: "code-one".into(),
        dir: config.to_owned(),
    }));
    let mut apps = MergeApps::default();
    apps.start_setup("kk".into(), server.host.clone());
    settle(&mut apps, |a| {
        a.setup.as_ref().is_some_and(|s| done(&s.step))
    });
    apps
}

#[test]
fn am32_a_fresh_deploy_starts_the_service_and_a_second_upgrades_in_place() {
    let server = Host2::new("merge-real-deploy");
    let status = deploy(&server.host, &grant("code-one"), &real_binaries()).unwrap();
    assert_eq!(status.app, kk());
    assert_eq!(status.app_id, 4242);
    assert_eq!(status.service, Service::Running);
    // The server exchanged the code itself.
    assert_eq!(
        server.github.requests(),
        ["POST /app-manifests/code-one/conversions HTTP/1.1"]
    );
    let calls = server.calls();
    if cfg!(target_os = "macos") {
        assert!(
            calls.contains("launchctl bootstrap ")
                && calls.contains("dev.slice.merge.slice-merge-kk.plist"),
            "{calls}"
        );
    } else {
        let unit = "slice-merge-slice-merge-kk.service";
        for call in [
            "systemctl --user daemon-reload".to_owned(),
            format!("systemctl --user enable {unit}"),
            format!("systemctl --user restart {unit}"),
        ] {
            assert!(calls.contains(&call), "{call} in {calls}");
        }
    }
    let dir = server.app_dir();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(fs::read_to_string(dir.join("app.pem")).unwrap(), PEM);
    assert_eq!(mode(&dir.join("app.pem")), 0o600);
    assert_eq!(mode(&dir.join("config.json")), 0o600);
    let config: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(config["app_id"], 4242);
    assert_eq!(mode(&server.home().join(slice_core::merge_app::BIN)), 0o700);

    // Again, as GitHub does it: a second setup is a new App, with its own folder and service, while the first keeps
    // its own until Slice stops it.
    let again = deploy(&server.host, &grant("code-two"), &real_binaries()).unwrap();
    let kk2 = AppName::parse("slice-merge-kk-2").unwrap();
    assert_eq!(again.app, kk2);
    assert_eq!(again.app_id, 4243);
    assert_eq!(fs::read_to_string(dir.join("app.pem")).unwrap(), PEM);
    let mut apps: Vec<_> = fs::read_dir(dir.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    apps.sort();
    assert_eq!(apps, ["slice-merge-kk", "slice-merge-kk-2"]);
    if cfg!(target_os = "macos") {
        assert!(
            server
                .calls()
                .contains("dev.slice.merge.slice-merge-kk-2.plist")
        );
    } else {
        let unit = "slice-merge-slice-merge-kk.service";
        let unit2 = "slice-merge-slice-merge-kk-2.service";
        assert!(
            server
                .calls()
                .contains(&format!("systemctl --user restart {unit2}"))
        );
        // The first App's service runs on: only tried, so a stopped one would stay stopped.
        assert_eq!(
            server
                .calls()
                .matches(&format!("systemctl --user restart {unit}"))
                .count(),
            1
        );
    }
    // The staging folders are gone: only the installed binary is left beside them.
    let staging = server.home().join(slice_core::merge_app::STAGING);
    let left = fs::read_dir(&staging)
        .map(|d| d.flatten().filter(|e| e.path().is_dir()).count())
        .unwrap_or(0);
    assert_eq!(left, 0);
}

#[test]
fn setting_up_again_keeps_the_old_app_listed_until_stop_and_remove_takes_it_off_the_server() {
    let server = Host2::new("merge-real-again");
    let config = tempfile::tempdir().unwrap();
    let mut apps = set_up_through_slice(&server, config.path());
    // Set up again, as Settings does: GitHub makes a new App.
    seams::install(Arc::new(Through {
        code: "code-two".into(),
        dir: config.path().to_owned(),
    }));
    apps.start_setup("kk".into(), server.host.clone());
    let kk2 = AppName::parse("slice-merge-kk-2").unwrap();
    settle(
        &mut apps,
        |a| matches!(a.setup.as_ref().map(|s| &s.step), Some(Step::Done { set_up, .. }) if set_up.app == kk2),
    );
    let listed: Vec<(AppName, Option<AppName>)> = apps
        .list
        .iter()
        .map(|a| (a.app.clone(), a.replaced_by.clone()))
        .collect();
    assert_eq!(listed, [(kk(), Some(kk2.clone())), (kk2.clone(), None)]);
    assert_eq!(apps.for_owner("kk").unwrap().app, kk2);
    assert!(
        server.app_dir().join("app.pem").exists(),
        "the old App still runs"
    );

    // Installing boots the old agent out too: only what removal calls counts.
    let before = server.calls().len();
    apps.remove(&kk(), &Login::parse("kk").unwrap());
    settle(&mut apps, |a| a.removing.is_none());
    assert_eq!(apps.remove_error, None);
    assert_eq!(
        apps.list.iter().map(|a| a.app.clone()).collect::<Vec<_>>(),
        std::slice::from_ref(&kk2)
    );
    assert_eq!(apps.removed.as_ref().map(|a| a.app.clone()), Some(kk()));
    let calls = server.calls()[before..].to_string();
    if cfg!(target_os = "macos") {
        assert!(
            calls.lines().any(|c| {
                c.starts_with("launchctl bootout gui/")
                    && c.ends_with("/dev.slice.merge.slice-merge-kk")
            }),
            "{calls}"
        );
    } else {
        assert!(
            calls.contains("systemctl --user disable --now slice-merge-slice-merge-kk.service"),
            "{calls}"
        );
    }
    assert!(!server.app_dir().exists(), "its folder is moved aside");
    let removed = server.home().join(".config/slice-merge/removed");
    let kept: Vec<_> = fs::read_dir(&removed).unwrap().flatten().collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        fs::read_to_string(kept[0].path().join("app.pem")).unwrap(),
        PEM,
        "the key is never deleted"
    );
    // It was paused before it stopped, and the new App is untouched.
    let pause: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(server.state_dir().join("pause.json")).unwrap())
            .unwrap();
    assert_eq!(pause["all"]["by"], "kk", "{pause}");
    assert!(
        server
            .home()
            .join(".config/slice-merge/apps/slice-merge-kk-2/app.pem")
            .exists()
    );
    let list = fs::read_to_string(config.path().join(crate::merge_app::FILE)).unwrap();
    assert!(!list.contains("\"slice-merge-kk\""), "{list}");
    // Removing it again: the server no longer has it, so nothing is left to do.
    assert_eq!(super::uninstall(&server.host, &kk()), Ok(()));
}

#[test]
fn a_setup_whose_service_manager_doesnt_answer_keeps_the_code_and_try_again_installs_the_same_app()
{
    let server = Host2::new("merge-real-no-bus");
    let config = tempfile::tempdir().unwrap();
    // A service manager that can't reach the user's manager, as on a server without a user bus/session.
    let manager = server.tools.path().join(if cfg!(target_os = "macos") {
        "launchctl"
    } else {
        "systemctl"
    });
    let working = fs::read_to_string(&manager).unwrap();
    executable(
        &manager,
        "#!/bin/sh\necho 'Failed to connect to bus: No medium found' >&2\nexit 1\n",
    );
    let mut apps = set_up_through_slice(&server, config.path());
    let Some(Step::Failed(e)) = apps.setup.as_ref().map(|s| &s.step) else {
        panic!("{:?}", apps.setup);
    };
    assert!(e.contains("service manager doesn't answer"), "{e}");
    assert!(server.github.requests().is_empty(), "the code is unspent");
    assert!(apps.keeps_code("kk"));
    assert!(apps.list.is_empty());

    executable(&manager, &working);
    seams::install(Arc::new(Through {
        code: "code-unused".into(),
        dir: config.path().to_owned(),
    }));
    apps.start_setup("kk".into(), server.host.clone());
    settle(&mut apps, |a| {
        matches!(
            a.setup.as_ref().map(|s| &s.step),
            Some(Step::Done { .. } | Step::Failed(_))
        )
    });
    assert!(
        matches!(
            apps.setup.as_ref().map(|s| &s.step),
            Some(Step::Done { .. })
        ),
        "{:?}",
        apps.setup
    );
    assert_eq!(
        server.github.requests(),
        ["POST /app-manifests/code-one/conversions HTTP/1.1"],
        "the kept code, not a new App"
    );
}

#[test]
fn an_install_that_fails_after_the_exchange_is_remembered_and_finished_by_an_upgrade() {
    let server = Host2::new("merge-real-unfinished");
    let config = tempfile::tempdir().unwrap();
    // The service manager answers, but can't start the service.
    let manager = server.tools.path().join(if cfg!(target_os = "macos") {
        "launchctl"
    } else {
        "systemctl"
    });
    let working = fs::read_to_string(&manager).unwrap();
    let dir = server.tools.path().display().to_string();
    executable(
        &manager,
        &format!(
            "#!/bin/sh\necho \"manager $*\" >> '{dir}/calls'\ncase \"$*\" in\n*\" restart \"*|bootstrap*|load*) echo 'Job failed.' >&2; exit 1;;\nesac\nexit 0\n"
        ),
    );
    let mut apps = set_up_through_slice_until(&server, config.path(), |step| {
        matches!(
            step,
            Step::Unfinished { .. } | Step::Done { .. } | Step::Failed(_)
        )
    });
    let Some(Step::Unfinished {
        set_up,
        error,
        key_saved: true,
    }) = apps.setup.as_ref().map(|s| &s.step)
    else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!((set_up.app.clone(), set_up.app_id), (kk(), 4242));
    assert!(error.contains("Job failed"), "{error}");
    assert_eq!(apps.list.len(), 1, "remembered");

    executable(&manager, &working);
    apps.finish_install(&kk());
    settle(&mut apps, |a| {
        a.upgrading.is_none() && read_status(a).is_some()
    });
    assert_eq!(apps.upgrade_error, None);
    assert!(apps.setup.is_none());
    assert_eq!(read_status(&apps).unwrap().service, Service::Running);
}

#[test]
fn an_install_whose_answer_never_arrives_is_found_on_the_server_and_remembered() {
    let server = Host2::new("merge-real-lost");
    let config = tempfile::tempdir().unwrap();
    // `slice-merge install` dies after its work, before it answers (as when ssh drops): the last tool it calls
    // (`loginctl` on Linux, `launchctl print` on macOS) kills it once.
    install_kill_once(&server);
    let apps = set_up_through_slice(&server, config.path());
    let Some(Step::Done { set_up, status }) = apps.setup.as_ref().map(|s| &s.step) else {
        panic!("{:?}", apps.setup);
    };
    assert!(
        !server.tools.path().join("kill-once").exists(),
        "it was killed"
    );
    assert_eq!((set_up.app.clone(), set_up.app_id), (kk(), 4242));
    assert_eq!(status.service, Service::Running);
    assert_eq!(
        apps.list.len(),
        1,
        "remembered, so Pause and Stop and remove reach it"
    );
    assert!(!apps.keeps_code("kk"), "the code is spent");
    assert_eq!(server.github.requests().len(), 1);
}

#[test]
fn try_again_with_a_kept_code_lists_with_the_staged_build_when_the_installed_one_predates_apps() {
    let server = Host2::new("merge-real-old-build");
    let config = tempfile::tempdir().unwrap();
    // The installed slice-merge is a build from before `apps`: it answers with its usage and exit 1.
    let old = server.home().join(slice_core::merge_app::BIN);
    executable(
        &old,
        "#!/bin/sh\necho \"slice-merge: usage: slice-merge [--config <path> | --app <name>] <run | status>\" >&2\nexit 1\n",
    );
    seams::install(Arc::new(Through {
        code: "unused".into(),
        dir: config.path().to_owned(),
    }));
    let mut apps = MergeApps::default();
    // A code an earlier setup kept, as an install whose answer was lost leaves one: Try again checks first.
    apps.keep_code_for_scene("kk", Some(server.host.clone()));
    apps.start_setup("kk".into(), server.host.clone());
    settle(&mut apps, |a| {
        matches!(
            a.setup.as_ref().map(|s| &s.step),
            Some(Step::Done { .. } | Step::Failed(_))
        )
    });
    let Some(Step::Done { set_up, status }) = apps.setup.as_ref().map(|s| &s.step) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!((set_up.app.clone(), set_up.app_id), (kk(), 4242));
    assert_eq!(status.service, Service::Running);
    assert_eq!(
        server.github.requests(),
        ["POST /app-manifests/scene/conversions HTTP/1.1"],
        "Try again installed with the kept code"
    );
    assert!(!apps.keeps_code("kk"));
}

#[test]
fn another_code_s_app_is_left_alone_after_a_lost_answer() {
    let server = Host2::new("merge-real-teammate");
    let config = tempfile::tempdir().unwrap();
    // A teammate's App on the same host, installed by their Slice with their own code, and one an older build
    // installed.
    for (app, id, fingerprint) in [
        (
            "slice-merge-teammate",
            9999,
            Some(slice_core::fingerprint::code_fingerprint(
                "a-teammates-code",
            )),
        ),
        ("slice-merge-older", 9998, None),
    ] {
        let dir = server.home().join(".config/slice-merge/apps").join(app);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.json"),
            serde_json::json!({"app_id": id, "key_path": dir.join("app.pem")}).to_string(),
        )
        .unwrap();
        if let Some(fingerprint) = fingerprint {
            fs::write(dir.join("installed"), fingerprint).unwrap();
        }
    }
    // The install dies after its work, before it answers.
    install_kill_once(&server);
    let apps = set_up_through_slice(&server, config.path());
    let Some(Step::Done { set_up, .. }) = apps.setup.as_ref().map(|s| &s.step) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!((set_up.app.clone(), set_up.app_id), (kk(), 4242));
    let listed: Vec<&str> = apps.list.iter().map(|a| a.app.as_str()).collect();
    assert_eq!(
        listed,
        ["slice-merge-kk"],
        "the teammate's App stays unknown"
    );
}

#[test]
fn am31_the_key_ends_up_in_app_pem_and_nowhere_else() {
    let server = Host2::new("merge-real-key");
    let config = tempfile::Builder::new()
        .prefix("slice-merge-real-config")
        .tempdir()
        .unwrap();
    let apps = set_up_through_slice(&server, config.path());
    let Some(Step::Done { set_up, status }) = apps.setup.as_ref().map(|s| &s.step) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!(
        set_up,
        &SetUp {
            owner: "kk".into(),
            app: kk(),
            app_id: 4242,
            host: server.host.clone(),
            replaced_by: None,
        }
    );
    assert_eq!(status.service, Service::Running);
    let pem = server.app_dir().join("app.pem");
    assert_eq!(fs::read_to_string(&pem).unwrap(), PEM);
    // Nowhere else: not Slice's config folder, not the server's other files, not the fake tools' log, not the
    // commands ssh ran.
    let everywhere = all_files(config.path())
        .into_iter()
        .chain(all_files(&server.home()))
        .chain(all_files(server.tools.path()))
        .filter(|f| *f != pem);
    for file in everywhere {
        let text = String::from_utf8_lossy(&fs::read(&file).unwrap()).into_owned();
        assert!(!text.contains(PEM_LINE), "{}", file.display());
    }
    assert!(
        !server
            .ssh
            .commands()
            .iter()
            .any(|c| c.contains(PEM_LINE) || c.contains("code-one"))
    );
    assert!(!format!("{:?}", apps.setup).contains(PEM_LINE));
    let list = fs::read_to_string(config.path().join(crate::merge_app::FILE)).unwrap();
    assert!(!list.contains(PEM_LINE) && !list.contains("code-one"));
}

#[test]
fn am33_a_stopped_service_reads_as_stopped_within_one_refresh() {
    let server = Host2::new("merge-real-stopped");
    let config = tempfile::tempdir().unwrap();
    let mut apps = set_up_through_slice(&server, config.path());
    assert_eq!(read_status(&apps).unwrap().service, Service::Running);
    fs::write(server.tools.path().join("active"), "inactive").unwrap();
    apps.refresh(&kk());
    settle(&mut apps, |a| read_status(a).is_some());
    let status = read_status(&apps).unwrap();
    assert_eq!(status.service, Service::Stopped);
    assert!(!status.healthy());
}

#[test]
fn am34_a_pause_from_slice_lands_in_the_app_s_state_and_its_log() {
    let server = Host2::new("merge-real-pause");
    let config = tempfile::tempdir().unwrap();
    let mut apps = set_up_through_slice(&server, config.path());
    apps.pause(&kk(), Some("kk/repo"), "kk", false);
    settle(&mut apps, |a| {
        a.sending.is_none() && read_status(a).is_some()
    });
    assert_eq!(apps.send_error, None);
    let pause: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(server.state_dir().join("pause.json")).unwrap())
            .unwrap();
    assert!(pause.to_string().contains("kk/repo"), "{pause}");
    let status = read_status(&apps).unwrap();
    assert_eq!(status.pause.repos["kk/repo"].by, "kk");

    apps.pause(&kk(), None, "kk", true);
    settle(&mut apps, |a| {
        a.sending.is_none() && read_status(a).is_some()
    });
    let all = read_status(&apps).unwrap().pause.all.clone().unwrap();
    assert!(all.keep_updating_branches, "the flag reaches the server");
    assert!(!read_status(&apps).unwrap().pause.repos["kk/repo"].keep_updating_branches);

    // The log round trip: both pauses, oldest first.
    apps.read_log(&kk(), "kk/repo");
    let key = (kk(), "kk/repo".to_owned());
    settle(&mut apps, |a| {
        matches!(a.logs.get(&key), Some(Reading::Read { .. }))
    });
    let Some(Reading::Read { value: log, .. }) = apps.logs.get(&key) else {
        unreachable!()
    };
    let pauses: Vec<&str> = log
        .iter()
        .filter(|e| matches!(e.event, Event::Pause { .. }))
        .map(|e| e.repo.as_str())
        .collect();
    assert_eq!(pauses, ["kk/repo", EVERY_REPO]);

    apps.resume(&kk(), None, "kk");
    settle(&mut apps, |a| {
        a.sending.is_none() && read_status(a).is_some()
    });
    apps.resume(&kk(), Some("kk/repo"), "kk");
    settle(&mut apps, |a| {
        a.sending.is_none() && read_status(a).is_some()
    });
    let status = read_status(&apps).unwrap();
    assert!(
        status.pause.all.is_none() && status.pause.repos.is_empty(),
        "{status:?}"
    );
}

/// Every file under `dir` with its bytes, sorted by path.
fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<_> = all_files(dir)
        .into_iter()
        .map(|f| {
            let bytes = fs::read(dir.join(&f)).unwrap_or_default();
            (f, bytes)
        })
        .collect();
    files.sort();
    files
}

#[test]
fn upgrade_installs_another_build_in_place_and_keeps_the_app_s_key_config_and_state() {
    let server = Host2::new("merge-real-upgrade");
    let config = tempfile::tempdir().unwrap();
    let mut apps = set_up_through_slice(&server, config.path());
    apps.pause(&kk(), None, "kk", false);
    settle(&mut apps, |a| {
        a.sending.is_none() && read_status(a).is_some()
    });
    let kept = (
        contents(&server.home().join(".config/slice-merge")),
        contents(&server.home().join(".local/state/slice-merge")),
    );
    let exchanged = server.github.requests().len();

    // Another build: the same program with bytes after its end, which still runs and hashes to another build id.
    let other = tempfile::tempdir().unwrap();
    let path = other.path().join("slice-merge");
    let mut bytes = fs::read(merge_binary()).unwrap();
    bytes.extend_from_slice(b"another build");
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let newer = [Candidate {
        platform: native(),
        source: Source::File(path),
    }];
    let service = if cfg!(target_os = "macos") {
        "dev.slice.merge.slice-merge-kk.plist"
    } else {
        "systemctl --user restart slice-merge-slice-merge-kk.service"
    };
    // Loading the agent again, not `unload`ing it, is a restart on macOS.
    let reloads = |server: &Host2| {
        let restart = |line: &&str| {
            line.contains(service)
                && (service.starts_with("systemctl")
                    || line.starts_with("launchctl bootstrap ")
                    || line.starts_with("launchctl load -w "))
        };
        server.calls().lines().filter(restart).count()
    };
    let restarts = reloads(&server);

    let status = upgrade(&server.host, &kk(), &newer).unwrap();
    assert_eq!(status.app, kk());
    assert_eq!(status.service, Service::Running);
    assert_eq!(
        status.pause.all.unwrap().by,
        "kk",
        "the state is the App's own"
    );
    let bin = server.home().join(slice_core::merge_app::BIN);
    assert_eq!(fs::read(&bin).unwrap(), bytes);
    assert_eq!(mode(&bin), 0o700);
    assert!(reloads(&server) > restarts);
    assert_eq!(
        server.github.requests().len(),
        exchanged,
        "no code is exchanged"
    );
    assert_eq!(
        (
            contents(&server.home().join(".config/slice-merge")),
            contents(&server.home().join(".local/state/slice-merge")),
        ),
        kept,
        "the key, config and state are untouched"
    );
    let staging = server.home().join(slice_core::merge_app::STAGING);
    assert_eq!(
        fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_dir())
            .count(),
        0,
        "the staging folder is gone"
    );

    // The same build again restarts only the App asked for; Slice's Upgrade lands and reads the status again.
    let before = reloads(&server);
    upgrade(&server.host, &kk(), &newer).unwrap();
    assert!(reloads(&server) > before);
    apps.upgrade(&kk());
    settle(&mut apps, |a| {
        a.upgrading.is_none() && read_status(a).is_some()
    });
    assert_eq!(apps.upgrade_error, None);
    assert_eq!(
        fs::read(&bin).unwrap(),
        fs::read(merge_binary()).unwrap(),
        "Slice's own build is back"
    );
}

#[test]
fn an_app_this_server_doesnt_have_is_slice_s_sentence() {
    let server = Host2::new("merge-real-other");
    deploy(&server.host, &grant("code-one"), &real_binaries()).unwrap();
    let other = AppName::parse("other-app").unwrap();
    assert_eq!(
        super::status(&server.host, &other).unwrap_err(),
        "The merge App isn't installed on merge-real-other."
    );
}

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked merge_app -- --test-threads=1`. Deploy, status, pause, resume and log
/// over a user-mode sshd whose `ForceCommand` runs each command under a temporary home, with the fake tools and fake
/// GitHub: never the real home or systemd.
#[test]
fn merge_app_over_real_ssh() {
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let home = tempfile::Builder::new()
        .prefix("slice-merge-e2e-home")
        .tempdir()
        .unwrap();
    let tools = tools();
    let github = FakeGithub::start();
    let sshd = crate::remote::test_sshd::Sshd::start_with(&format!(
        "ForceCommand env -u XDG_CONFIG_HOME -u XDG_STATE_HOME -u XDG_DATA_HOME HOME={} SLICE_MERGE_TOOLS={} SLICE_MERGE_API_URL={} SLICE_MERGE_WATCH_SECS=0 /bin/sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
        home.path().display(),
        tools.path().display(),
        github.url
    ));
    let host = Host::parse(crate::remote::test_sshd::Sshd::HOST).unwrap();
    Client::register(&host, sshd.transport(Vec::new()));

    let status = deploy(&host, &grant("code-e2e"), &real_binaries()).unwrap();
    assert_eq!(
        (status.app.clone(), status.service.clone()),
        (kk(), Service::Running)
    );
    let pem = home
        .path()
        .join(".config/slice-merge/apps/slice-merge-kk/app.pem");
    assert_eq!(fs::read_to_string(&pem).unwrap(), PEM);
    let repo = RepoName::parse("kk/repo").unwrap();
    let by = Login::parse("kk").unwrap();
    pause(&host, &kk(), Some(&repo), &by, false).unwrap();
    assert!(
        super::status(&host, &kk())
            .unwrap()
            .pause
            .repos
            .contains_key("kk/repo")
    );
    resume(&host, &kk(), Some(&repo), &by).unwrap();
    assert!(super::status(&host, &kk()).unwrap().pause.repos.is_empty());
    let upgraded = upgrade(&host, &kk(), &real_binaries()).unwrap();
    assert_eq!(upgraded.app, kk());
    assert_eq!(fs::read_to_string(&pem).unwrap(), PEM);
    let log = log(&host, &kk(), &repo, 10).unwrap();
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(matches!(log[0].event, Event::Pause { .. }));
    assert!(matches!(log[1].event, Event::Resume { .. }));
    for file in all_files(home.path()).into_iter().filter(|f| *f != pem) {
        let text = String::from_utf8_lossy(&fs::read(&file).unwrap()).into_owned();
        assert!(!text.contains(PEM_LINE), "{}", file.display());
    }
    drop(sshd);
}

/// The release build: setup uploads the `slice-merge` built into Slice (here the static musl build the workflow
/// makes for `linux-x86_64`), not one on disk, and it installs and runs.
#[cfg(feature = "embedded-merge-app")]
#[test]
fn setup_installs_the_built_in_merge_app() {
    let server = Host2::new("merge-real-embedded");
    let built = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/merge-app")
            .join(native().dir())
            .join("slice-merge"),
    )
    .unwrap();
    let mut binaries = candidates();
    // A different build on disk, where the dev fallback would find it: never used while one is built in.
    binaries.extend(real_binaries());
    let status = deploy(&server.host, &grant("code-one"), &binaries).unwrap();
    assert_eq!(status.app, kk());
    assert_eq!(status.service, Service::Running);
    assert_eq!(
        fs::read(server.home().join(slice_core::merge_app::BIN)).unwrap(),
        built
    );
}
