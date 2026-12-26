//! The merge Apps' model against fake calls: no browser, `gh` or ssh is reached.

use super::calls::{self, Calls, Change};
use super::*;
use crate::local::Result;
use crate::remote::merge_app::{BuildId, InstallFailed, OnServer};
use slice_core::fingerprint::code_fingerprint;
use slice_core::merge_app::{Event, Grant, Login, Owner, Pause, Pauser, RepoName, Service};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What `apps` answers: the Apps on the server, their IDs and code fingerprints.
type Listed = Vec<OnServer>;

/// An App `apps` lists, with the fingerprint of the code it was installed with (`None`: the server has none).
fn on(app: &str, app_id: u64, code_fingerprint: Option<String>) -> OnServer {
    OnServer {
        app: AppName::parse(app).unwrap(),
        app_id,
        code_fingerprint,
    }
}

/// An App the setup's code ([`CODE`]) made.
fn made_by_the_code(app: &str, app_id: u64) -> OnServer {
    on(app, app_id, Some(code_fingerprint(CODE)))
}

/// An App another code made: a teammate's, or one an earlier setup made.
fn made_by_another_code(app: &str, app_id: u64) -> OnServer {
    on(app, app_id, Some(code_fingerprint("a-teammates-code")))
}

/// GitHub's one-time code, as the fake browser step hands it back.
const CODE: &str = "c0de-one-time";

/// Fake calls. Each call is recorded in `log`; while `hold` is set, every call waits (create waits for cancel too
/// while `wait_for_cancel` is set).
#[derive(Default)]
struct Fake {
    dir: PathBuf,
    hold: AtomicBool,
    /// While set, deploy waits.
    hold_deploy: AtomicBool,
    wait_for_cancel: bool,
    org: bool,
    stage_error: Option<String>,
    deploy_error: Option<InstallFailed>,
    /// The Apps installs name, in order; the last one repeats. Empty: `slice-merge-acme`.
    installs: Mutex<Vec<&'static str>>,
    /// Answers to `apps`, in order; the last one repeats. Empty: no Apps.
    apps: Mutex<Vec<Result<Listed>>>,
    uninstall_error: Option<String>,
    upgrade_error: Option<String>,
    /// Answers to `status`, in order; the last one repeats.
    statuses: Mutex<Vec<Result<Status>>>,
    log_answer: Option<Result<Vec<Entry>>>,
    pause_error: Option<String>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new(dir: &tempfile::TempDir) -> Fake {
        Fake {
            dir: dir.path().to_path_buf(),
            statuses: Mutex::new(vec![Ok(status("slice-merge-acme"))]),
            ..Fake::default()
        }
    }

    fn record(&self, call: String) {
        while self.hold.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Calls for Fake {
    fn org(&self, login: &str) -> Result<bool> {
        self.record(format!("org {login}"));
        Ok(self.org)
    }

    fn create(&self, owner: &Owner, url: &dyn Fn(String), cancel: &AtomicBool) -> Result<String> {
        url("http://127.0.0.1:1234/".into());
        while self.wait_for_cancel && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.record(format!("create {} org={}", owner.login, owner.org));
        if cancel.load(Ordering::SeqCst) {
            return Err("Cancelled.".into());
        }
        Ok(CODE.into())
    }

    fn stage(&self, host: &Host) -> Result<BuildId> {
        self.record(format!("stage {}", host.as_str()));
        match &self.stage_error {
            Some(e) => Err(e.clone()),
            None => Ok(BuildId::of(b"staged")),
        }
    }

    fn install(
        &self,
        host: &Host,
        id: &BuildId,
        grant: &Grant,
    ) -> std::result::Result<Status, InstallFailed> {
        while self.hold_deploy.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(id, &BuildId::of(b"staged"), "installs the staged build");
        self.record(format!(
            "deploy {} {} {}",
            host.as_str(),
            grant.owner,
            grant.code.expose()
        ));
        match &self.deploy_error {
            Some(e) => Err(e.clone()),
            // The server names the App GitHub made.
            None => {
                let mut apps = self.installs.lock().unwrap();
                let app = match apps.len() {
                    0 => "slice-merge-acme",
                    1 => apps[0],
                    _ => apps.remove(0),
                };
                Ok(status(app))
            }
        }
    }

    fn apps(&self, host: &Host, id: &BuildId) -> Result<Listed> {
        assert_eq!(id, &BuildId::of(b"staged"), "lists with the staged build");
        self.record(format!("apps {}", host.as_str()));
        let mut answers = self.apps.lock().unwrap();
        match answers.len() {
            0 => Ok(Vec::new()),
            1 => answers[0].clone(),
            _ => answers.remove(0),
        }
    }

    fn uninstall(&self, host: &Host, app: &AppName) -> Result<()> {
        self.record(format!("uninstall {} {app}", host.as_str()));
        self.uninstall_error.clone().map_or(Ok(()), Err)
    }

    fn upgrade(&self, host: &Host, app: &AppName) -> Result<()> {
        self.record(format!("upgrade {} {app}", host.as_str()));
        self.upgrade_error.clone().map_or(Ok(()), Err)
    }

    fn status(&self, host: &Host, app: &AppName) -> Result<Status> {
        self.record(format!("status {} {app}", host.as_str()));
        let mut answers = self.statuses.lock().unwrap();
        if answers.len() > 1 {
            answers.remove(0)
        } else {
            answers[0].clone()
        }
    }

    fn pause(
        &self,
        host: &Host,
        app: &AppName,
        repo: Option<&RepoName>,
        by: &Login,
        change: Change,
    ) -> Result<()> {
        let verb = match change {
            Change::Pause {
                keep_updating_branches: false,
            } => "pause",
            Change::Pause {
                keep_updating_branches: true,
            } => "pause --keep-updating-branches",
            Change::Resume => "resume",
        };
        let repo = repo.map_or("--all", |r| r.as_str());
        self.record(format!(
            "{verb} {} {app} {repo} {}",
            host.as_str(),
            by.as_str()
        ));
        self.pause_error.clone().map_or(Ok(()), Err)
    }

    fn log(&self, host: &Host, app: &AppName, repo: &RepoName, limit: usize) -> Result<Vec<Entry>> {
        self.record(format!(
            "log {} {app} {} {limit}",
            host.as_str(),
            repo.as_str()
        ));
        self.log_answer.clone().unwrap_or(Ok(Vec::new()))
    }

    fn dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}

fn status(app: &str) -> Status {
    Status {
        app: AppName::parse(app).unwrap(),
        app_id: 77,
        version: "0.1.0".into(),
        build: None,
        service: Service::Running,
        interval_secs: 60,
        last_poll: Some(100),
        last_error: None,
        pause: Pause::default(),
        linger: Some(true),
        now: 112,
    }
}

fn host(s: &str) -> Host {
    Host::parse(s).unwrap()
}

fn app() -> AppName {
    AppName::parse("slice-merge-acme").unwrap()
}

fn set_up(owner: &str, app: &str, host_name: &str) -> SetUp {
    SetUp {
        owner: owner.into(),
        app: AppName::parse(app).unwrap(),
        app_id: 1,
        host: host(host_name),
        replaced_by: None,
    }
}

/// Installs `fake` as this thread's calls.
fn install(fake: Fake) -> Arc<Fake> {
    let fake = Arc::new(fake);
    calls::install(fake.clone());
    fake
}

/// Lands work until `done` holds (at most 60 s).
fn settle(apps: &mut MergeApps, done: impl Fn(&MergeApps) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(apps) {
        assert!(Instant::now() < until, "timed out");
        apps.land();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn step(apps: &MergeApps) -> Option<&Step> {
    apps.setup.as_ref().map(|s| &s.step)
}

fn finished(apps: &MergeApps) -> bool {
    matches!(
        step(apps),
        Some(Step::Done { .. } | Step::Failed(_) | Step::Unchecked { .. })
    )
}

fn stored(dir: &tempfile::TempDir) -> Vec<SetUp> {
    let bytes = std::fs::read(dir.path().join(FILE)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn setup_creates_deploys_and_remembers_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        org: true,
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup(" acme \n".into(), host("devbox"));
    assert_eq!(apps.setup.as_ref().unwrap().owner, "acme");
    settle(&mut apps, finished);
    let Some(Step::Done { set_up, status: st }) = step(&apps) else {
        panic!("{:?}", apps.setup)
    };
    let expected = SetUp {
        owner: "acme".into(),
        app: app(),
        app_id: 77,
        host: host("devbox"),
        replaced_by: None,
    };
    assert_eq!(set_up, &expected);
    assert_eq!(**st, status("slice-merge-acme"));
    assert_eq!(apps.list, vec![expected.clone()]);
    assert_eq!(stored(&dir), vec![expected]);
    assert!(
        matches!(&apps.status[&app()], Reading::Read { value, again: false, .. } if value == &**st)
    );
    assert_eq!(
        fake.calls(),
        [
            "stage devbox",
            "org acme",
            "create acme org=true",
            "deploy devbox acme c0de-one-time"
        ]
    );
    let file = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    assert!(!file.contains(CODE));
    assert!(!format!("{:?}", apps.setup).contains(CODE));
    // Only the list and the other file's lock are left in the folder: the temp files were renamed over theirs.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn setup_shows_the_create_page_then_deploying() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    fake.hold.store(true, Ordering::SeqCst);
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    // The fake holds the upload, so GitHub's page isn't open yet.
    assert_eq!(step(&apps), Some(&Step::Preparing));
    assert!(apps.busy());
    fake.hold.store(false, Ordering::SeqCst);
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })));
}

#[test]
fn deploy_failure_fails_and_remembers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        deploy_error: Some(InstallFailed {
            error:
                "No slice-merge for Linux arm64: put one in ~/.config/slice/merge-app/linux-arm64."
                    .into(),
            code_spent: true,
            app: None,
            key_saved: false,
            unsure: false,
        }),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("other", "slice-merge-other", "box2")],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(
        step(&apps),
        Some(&Step::Failed(
            "No slice-merge for Linux arm64: put one in ~/.config/slice/merge-app/linux-arm64."
                .into()
        ))
    );
    assert_eq!(
        apps.list,
        vec![set_up("other", "slice-merge-other", "box2")]
    );
    assert!(!dir.path().join(FILE).exists());
    assert!(apps.status.is_empty());
    // The background work is over: its grant, and the code in it, went with it.
    assert!(apps.work.setup.is_none());
    assert!(!format!("{:?}", apps.setup).contains(CODE));
    assert!(fake.calls().last().unwrap().ends_with(CODE));
}

#[test]
fn cancel_while_creating_stops_before_github_makes_anything() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        wait_for_cancel: true,
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, |a| {
        step(a)
            == Some(&Step::Creating {
                url: "http://127.0.0.1:1234/".into(),
            })
    });
    apps.cancel_setup();
    assert!(apps.setup.is_none());
    let until = Instant::now() + Duration::from_secs(5);
    while !fake.calls().iter().any(|c| c.starts_with("create")) {
        assert!(Instant::now() < until, "create never saw the cancel");
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(20));
    apps.land();
    assert!(apps.setup.is_none());
    assert_eq!(
        fake.calls(),
        ["stage devbox", "org acme", "create acme org=false"]
    );
    assert!(apps.list.is_empty());
    // A new setup starts after a cancel.
    apps.start_setup("acme".into(), host("devbox"));
    assert!(apps.setup.is_some());
}

#[test]
fn cancel_while_deploying_lets_the_deploy_finish() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps::default();
    fake.hold_deploy.store(true, Ordering::SeqCst);
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, |a| step(a) == Some(&Step::Deploying));
    apps.cancel_setup();
    assert_eq!(step(&apps), Some(&Step::Deploying));
    fake.hold_deploy.store(false, Ordering::SeqCst);
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })));
    // A finished setup is dismissed.
    apps.cancel_setup();
    assert!(apps.setup.is_none());
    assert_eq!(apps.list.len(), 1);
}

#[test]
fn a_second_setup_while_one_runs_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        wait_for_cancel: true,
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    apps.start_setup("other".into(), host("box2"));
    let setup = apps.setup.as_ref().unwrap();
    assert_eq!(
        (setup.owner.as_str(), setup.host.as_str()),
        ("acme", "devbox")
    );
    apps.cancel_setup();
    settle(&mut apps, |a| a.work.setup.is_none());
    let calls = fake.calls();
    assert!(calls.starts_with(&["stage devbox".into()]), "{calls:?}");
    assert!(
        calls
            .iter()
            .all(|c| c.ends_with("acme") || c.ends_with("devbox") || c.contains("acme org")),
        "only the first setup ran: {calls:?}"
    );
    assert!(!calls.iter().any(|c| c.starts_with("deploy")));
}

#[test]
fn setup_again_for_the_same_owner_keeps_the_old_app_listed_as_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps {
        list: vec![
            set_up("ACME", "slice-merge-old", "oldbox"),
            set_up("sam", "slice-merge-sam", "devbox"),
        ],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("newbox"));
    settle(&mut apps, finished);
    let new = SetUp {
        owner: "acme".into(),
        app: app(),
        app_id: 77,
        host: host("newbox"),
        replaced_by: None,
    };
    let old = SetUp {
        replaced_by: Some(app()),
        ..set_up("ACME", "slice-merge-old", "oldbox")
    };
    let expected = vec![old, set_up("sam", "slice-merge-sam", "devbox"), new];
    assert_eq!(apps.list, expected);
    assert_eq!(stored(&dir), expected, "the old App is remembered too");
    assert_eq!(apps.for_owner("Acme").unwrap().host, host("newbox"));
    // Nothing was stopped or forgotten: the old App runs until Stop and remove.
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| c.starts_with("uninstall") || c.starts_with("pause"))
    );
    // A finished setup is replaced by the next one.
    apps.start_setup("sam".into(), host("devbox"));
    assert!(matches!(step(&apps), Some(Step::Preparing)));
    settle(&mut apps, finished);
    assert_eq!(
        fake.calls()
            .iter()
            .filter(|c| c.starts_with("deploy"))
            .count(),
        2
    );
}

#[test]
fn setting_up_the_same_app_again_replaces_its_entry_in_place() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake::new(&dir));
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "oldbox")],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("newbox"));
    settle(&mut apps, finished);
    assert_eq!(apps.list.len(), 1);
    assert_eq!(apps.list[0].host, host("newbox"));
    assert_eq!(apps.list[0].replaced_by, None);
}

#[test]
fn a_list_from_before_replaced_apps_reads_and_unreplaced_entries_stay_as_they_were() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(FILE),
        r#"[{"owner":"acme","app":"slice-merge-acme","app_id":1,"host":"devbox"}]"#,
    )
    .unwrap();
    let apps = MergeApps::load_from(dir.path());
    assert_eq!(
        apps.list,
        vec![set_up("acme", "slice-merge-acme", "devbox")]
    );
    let json = serde_json::to_string(&apps.list).unwrap();
    assert!(!json.contains("replaced_by"), "{json}");
}

#[test]
fn stop_and_remove_pauses_then_uninstalls_then_forgets_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let old = SetUp {
        replaced_by: Some(app()),
        ..set_up("acme", "slice-merge-old", "oldbox")
    };
    let new = set_up("acme", "slice-merge-acme", "newbox");
    let mut apps = MergeApps {
        list: vec![old.clone(), new.clone()],
        ..MergeApps::default()
    };
    let gone = AppName::parse("slice-merge-old").unwrap();
    apps.status.insert(gone.clone(), Reading::Loading);
    apps.remove(&gone, &Login::parse("kk").unwrap());
    assert_eq!(apps.removing, Some(gone.clone()));
    assert!(apps.busy(), "no setup or upgrade while it runs");
    settle(&mut apps, |a| a.removing.is_none());
    assert_eq!(
        fake.calls(),
        [
            "pause oldbox slice-merge-old --all kk",
            "uninstall oldbox slice-merge-old"
        ]
    );
    assert_eq!(apps.list, vec![new.clone()]);
    assert_eq!(stored(&dir), vec![new]);
    assert!(!apps.status.contains_key(&gone));
    assert_eq!(apps.removed, Some(old));
    assert_eq!(apps.remove_error, None);
    apps.dismiss_removed();
    assert_eq!(apps.removed, None);
}

#[test]
fn a_removal_the_server_refuses_keeps_the_app_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        pause_error: Some("The merge App isn't installed on oldbox.".into()),
        uninstall_error: Some("ssh: connect to host oldbox port 22: Connection refused".into()),
        ..Fake::new(&dir)
    });
    let old = set_up("acme", "slice-merge-old", "oldbox");
    let mut apps = MergeApps {
        list: vec![old.clone()],
        ..MergeApps::default()
    };
    apps.remove(&old.app, &Login::parse("kk").unwrap());
    settle(&mut apps, |a| a.removing.is_none());
    // A pause that fails doesn't stop the removal from being tried.
    assert_eq!(fake.calls().len(), 2);
    assert_eq!(apps.list, vec![old.clone()]);
    assert_eq!(
        apps.remove_error,
        Some((
            old.app.clone(),
            "ssh: connect to host oldbox port 22: Connection refused".into()
        ))
    );
    assert_eq!(apps.removed, None);
    assert!(!dir.path().join(FILE).exists(), "nothing saved");
}

#[test]
fn a_server_that_cant_take_the_app_stops_setup_before_github() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        stage_error: Some("This build of Slice has no merge App for Linux on riscv64.".into()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(
        step(&apps),
        Some(&Step::Failed(
            "This build of Slice has no merge App for Linux on riscv64.".into()
        ))
    );
    assert_eq!(fake.calls(), ["stage devbox"], "GitHub's page never opened");
    assert!(!apps.keeps_code("acme"));
}

#[test]
fn an_unspent_code_is_kept_so_try_again_installs_the_same_app() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(&dir);
    fake.deploy_error = Some(InstallFailed {
        error: "This server's service manager doesn't answer.".into(),
        code_spent: false,
        app: None,
        key_saved: false,
        unsure: false,
    });
    let fake = install(fake);
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Failed(_))));
    assert!(apps.keeps_code("ACME"), "owners ignore case");
    assert!(!apps.keeps_code("other"));
    assert!(apps.list.is_empty());
    assert!(!format!("{:?}", apps.setup).contains(CODE));

    // Try again: staged again, no second App on GitHub, the same code.
    let again = install(Fake::new(&dir));
    apps.start_setup("acme".into(), host("devbox2"));
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })));
    assert_eq!(
        again.calls(),
        ["stage devbox2", &format!("deploy devbox2 acme {CODE}")],
        "no browser step, and no check: the server said the code is unspent"
    );
    assert!(!apps.keeps_code("acme"), "used up");
    assert_eq!(fake.calls().len(), 4);
}

#[test]
fn a_spent_code_is_dropped_and_a_failed_upload_keeps_an_unspent_one() {
    let dir = tempfile::tempdir().unwrap();
    install(unspent_again(&dir));
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    // The upload fails on Try again: the code is still kept.
    let staging_fails = install(Fake {
        stage_error: Some("Slice couldn't reach devbox.".into()),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(staging_fails.calls(), ["stage devbox"]);
    assert!(apps.keeps_code("acme"));
    // GitHub refuses it: gone, and the next Try again creates an App.
    let refused = install(Fake {
        deploy_error: Some(InstallFailed {
            error: "GitHub didn't accept the setup code.".into(),
            code_spent: true,
            app: None,
            key_saved: false,
            unsure: false,
        }),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(
        refused.calls(),
        ["stage devbox", &format!("deploy devbox acme {CODE}")]
    );
    assert!(!apps.keeps_code("acme"));
    let fresh = install(Fake::new(&dir));
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(fresh.calls().contains(&"create acme org=false".to_string()));
    // A code kept for one owner isn't used for another.
    install(unspent_again(&dir));
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let other = install(Fake::new(&dir));
    apps.start_setup("other".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        other
            .calls()
            .contains(&"create other org=false".to_string())
    );
    assert!(
        !apps.keeps_code("acme"),
        "dropped when another setup starts"
    );
}

fn unspent_again(dir: &tempfile::TempDir) -> Fake {
    Fake {
        deploy_error: Some(InstallFailed {
            error: "Slice couldn't reach devbox.".into(),
            code_spent: false,
            app: None,
            key_saved: false,
            unsure: false,
        }),
        ..Fake::new(dir)
    }
}

#[test]
fn an_install_that_fails_after_the_exchange_is_remembered_and_finish_install_upgrades_it() {
    let dir = tempfile::tempdir().unwrap();
    let error =
        "The merge App on devbox said: systemctl --user restart failed: Failed to connect to bus";
    let fake = install(Fake {
        deploy_error: Some(InstallFailed {
            error: error.into(),
            code_spent: true,
            app: Some((app(), 77)),
            key_saved: true,
            unsure: false,
        }),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished_or_unfinished);
    let expected = SetUp {
        owner: "acme".into(),
        app: app(),
        app_id: 77,
        host: host("devbox"),
        replaced_by: None,
    };
    assert_eq!(
        step(&apps),
        Some(&Step::Unfinished {
            set_up: expected.clone(),
            error: error.into(),
            key_saved: true,
        })
    );
    assert_eq!(apps.list, vec![expected.clone()]);
    assert_eq!(stored(&dir), vec![expected]);
    assert!(!apps.keeps_code("acme"));
    assert!(!apps.busy());

    apps.finish_install(&app());
    assert_eq!(apps.upgrading, Some(app()));
    settle(&mut apps, |a| a.upgrading.is_none());
    assert!(
        fake.calls()
            .contains(&"upgrade devbox slice-merge-acme".to_string())
    );
    assert!(apps.setup.is_none(), "finished: the setup is over");
}

fn finished_or_unfinished(apps: &MergeApps) -> bool {
    finished(apps) || matches!(step(apps), Some(Step::Unfinished { .. }))
}

#[test]
fn setup_refuses_an_owner_that_isnt_a_login() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps::default();
    for owner in ["", "   ", "a b", "-x", &"a".repeat(40)] {
        apps.start_setup(owner.into(), host("devbox"));
        assert!(matches!(step(&apps), Some(Step::Failed(_))), "{owner:?}");
    }
    assert!(fake.calls().is_empty());
}

#[test]
fn refresh_reads_status_again_and_keeps_the_last_answer_while_reading() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    *fake.statuses.lock().unwrap() = vec![
        Ok(status("slice-merge-acme")),
        Err("The merge App isn't installed on devbox.".into()),
    ];
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    fake.hold.store(true, Ordering::SeqCst);
    apps.refresh(&app());
    assert_eq!(apps.status[&app()], Reading::Loading);
    // A refresh while one runs doesn't start another.
    apps.refresh(&app());
    fake.hold.store(false, Ordering::SeqCst);
    settle(&mut apps, |a| {
        matches!(a.status[&app()], Reading::Read { .. })
    });
    assert!(
        matches!(&apps.status[&app()], Reading::Read { value, again: false, .. } if *value == status("slice-merge-acme"))
    );
    fake.hold.store(true, Ordering::SeqCst);
    apps.refresh(&app());
    assert!(matches!(
        &apps.status[&app()],
        Reading::Read { again: true, .. }
    ));
    fake.hold.store(false, Ordering::SeqCst);
    settle(&mut apps, |a| {
        matches!(a.status[&app()], Reading::Failed(_))
    });
    assert_eq!(
        apps.status[&app()],
        Reading::Failed("The merge App isn't installed on devbox.".into())
    );
    apps.refresh(&app());
    assert_eq!(apps.status[&app()], Reading::Loading);
    settle(&mut apps, |a| a.status[&app()] != Reading::Loading);
    assert_eq!(fake.calls(), ["status devbox slice-merge-acme"; 3]);
    // An App this Slice didn't set up isn't read.
    apps.refresh(&AppName::parse("unknown").unwrap());
    assert!(
        !apps
            .status
            .contains_key(&AppName::parse("unknown").unwrap())
    );
}

#[test]
fn log_reads_the_newest_entries_for_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let entry = Entry {
        at: 5,
        repo: "acme/web".into(),
        pr: Some(3),
        head: None,
        event: Event::Pause { by: "sam".into() },
    };
    let fake = install(Fake {
        log_answer: Some(Ok(vec![entry.clone()])),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    let key = (app(), "acme/web".to_string());
    apps.read_log(&app(), "acme/web");
    assert_eq!(apps.logs[&key], Reading::Loading);
    settle(&mut apps, |a| a.logs[&key] != Reading::Loading);
    assert!(
        matches!(&apps.logs[&key], Reading::Read { value, again: false, .. } if *value == vec![entry.clone()])
    );
    assert_eq!(
        fake.calls(),
        [format!("log devbox slice-merge-acme acme/web {LOG_LIMIT}")]
    );
    // Not a repository: fails without asking the server.
    for repo in ["", "acme", "acme/web; rm -rf ~", "../x"] {
        apps.read_log(&app(), repo);
        assert!(
            matches!(apps.logs[&(app(), repo.to_string())], Reading::Failed(_)),
            "{repo:?}"
        );
    }
    assert_eq!(fake.calls().len(), 1);
}

#[test]
fn log_failure_is_shown() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        log_answer: Some(Err("ssh: Could not resolve hostname devbox.".into())),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    let key = (app(), "acme/web".to_string());
    apps.read_log(&app(), "acme/web");
    settle(&mut apps, |a| a.logs[&key] != Reading::Loading);
    assert_eq!(
        apps.logs[&key],
        Reading::Failed("ssh: Could not resolve hostname devbox.".into())
    );
}

#[test]
fn pause_sends_then_reads_status_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    apps.send_error = Some("old".into());
    apps.pause(&app(), Some("acme/web"), "sam", false);
    assert_eq!(apps.send_error, None);
    assert_eq!(
        apps.sending,
        Some(Sending {
            app: app(),
            repo: Some("acme/web".into()),
            pause: true
        })
    );
    settle(&mut apps, |a| {
        a.sending.is_none() && matches!(a.status.get(&app()), Some(Reading::Read { .. }))
    });
    apps.resume(&app(), None, "sam");
    settle(&mut apps, |a| {
        a.sending.is_none() && fake.calls().len() == 4 && a.work.status.is_empty()
    });
    assert_eq!(
        fake.calls(),
        [
            "pause devbox slice-merge-acme acme/web sam",
            "status devbox slice-merge-acme",
            "resume devbox slice-merge-acme --all sam",
            "status devbox slice-merge-acme",
        ]
    );
}

#[test]
fn pause_while_sending_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    fake.hold.store(true, Ordering::SeqCst);
    apps.pause(&app(), None, "sam", false);
    apps.resume(&app(), None, "sam");
    apps.pause(&app(), Some("acme/web"), "sam", false);
    assert!(
        apps.sending
            .as_ref()
            .is_some_and(|s| s.pause && s.repo.is_none())
    );
    fake.hold.store(false, Ordering::SeqCst);
    settle(&mut apps, |a| {
        a.sending.is_none() && a.work.status.is_empty() && a.status.contains_key(&app())
    });
    assert_eq!(
        fake.calls(),
        [
            "pause devbox slice-merge-acme --all sam",
            "status devbox slice-merge-acme"
        ]
    );
}

#[test]
fn pause_errors_are_kept_until_the_next_send() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        pause_error: Some("The merge App isn't installed on devbox.".into()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    apps.pause(&app(), Some("acme/web"), "sam", false);
    settle(&mut apps, |a| a.sending.is_none());
    assert_eq!(
        apps.send_error.as_deref(),
        Some("The merge App isn't installed on devbox.")
    );
    assert!(apps.status.is_empty(), "a failed pause doesn't read status");
    // Bad words never reach the server.
    for (repo, by) in [
        (Some("acme"), "sam"),
        (Some("a/b c"), "sam"),
        (None, ""),
        (None, "sam; reboot"),
    ] {
        apps.pause(&app(), repo, by, false);
        assert!(apps.sending.is_none());
        assert!(apps.send_error.is_some(), "{repo:?} {by:?}");
    }
    assert_eq!(fake.calls().len(), 1);
}

#[test]
fn nothing_starts_without_fakes() {
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("devbox"));
    apps.refresh(&app());
    apps.read_log(&app(), "acme/web");
    apps.pause(&app(), None, "sam", false);
    assert!(apps.setup.is_none());
    assert!(apps.status.is_empty());
    assert!(apps.logs.is_empty());
    assert!(apps.sending.is_none());
    assert!(!apps.land());
}

#[test]
fn a_cancel_before_deploying_shows_still_remembers_a_deploy_that_started() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    fake.hold_deploy.store(true, Ordering::SeqCst);
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    // The deploy has started, but no frame has landed Deploying yet.
    let until = Instant::now() + Duration::from_secs(5);
    while !fake.calls().iter().any(|c| c.starts_with("create")) {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(50));
    // No frame has landed GitHub's page either.
    assert!(matches!(step(&apps), Some(Step::Preparing)));
    apps.cancel_setup();
    assert!(apps.setup.is_none());
    // A new setup can't start while the old one's deploy still runs: it would lose track of that App.
    apps.start_setup("other".into(), host("devbox"));
    assert!(apps.setup.is_none());
    fake.hold_deploy.store(false, Ordering::SeqCst);
    settle(&mut apps, |a| a.work.setup.is_none());
    assert!(fake.calls().iter().any(|c| c.starts_with("deploy")));
    // The App runs on devbox, so Slice lists it, though the setup was dismissed.
    assert_eq!(apps.list.len(), 1);
    assert_eq!(stored(&dir).len(), 1);
    assert!(apps.setup.is_none());
}

/// A server whose status read looks at once, but answers only when `gate` opens.
struct Server {
    dir: PathBuf,
    paused: AtomicBool,
    gate: AtomicBool,
    reads: Mutex<usize>,
}

impl Calls for Server {
    fn org(&self, _: &str) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _: &Owner, _: &dyn Fn(String), _: &AtomicBool) -> Result<String> {
        Err("no".into())
    }
    fn stage(&self, _: &Host) -> Result<BuildId> {
        Err("no".into())
    }
    fn install(
        &self,
        _: &Host,
        _: &BuildId,
        _: &Grant,
    ) -> std::result::Result<Status, InstallFailed> {
        Err(InstallFailed {
            error: "no".into(),
            code_spent: true,
            app: None,
            key_saved: false,
            unsure: false,
        })
    }
    fn apps(&self, _: &Host, _: &BuildId) -> Result<Listed> {
        Ok(vec![])
    }
    fn uninstall(&self, _: &Host, _: &AppName) -> Result<()> {
        Err("no".into())
    }
    fn upgrade(&self, _: &Host, _: &AppName) -> Result<()> {
        Err("no".into())
    }
    fn status(&self, _: &Host, app: &AppName) -> Result<Status> {
        let mut st = status(app.as_str());
        if self.paused.load(Ordering::SeqCst) {
            st.pause.all = Some(Pauser {
                by: "kk".into(),
                at: 1,
                keep_updating_branches: false,
            });
        }
        *self.reads.lock().unwrap() += 1;
        while !self.gate.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(st)
    }
    fn pause(
        &self,
        _: &Host,
        _: &AppName,
        _: Option<&RepoName>,
        _: &Login,
        change: Change,
    ) -> Result<()> {
        self.paused
            .store(change != Change::Resume, Ordering::SeqCst);
        Ok(())
    }
    fn log(&self, _: &Host, _: &AppName, _: &RepoName, _: usize) -> Result<Vec<Entry>> {
        Ok(vec![])
    }
    fn dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}

#[test]
fn a_pause_sent_during_a_status_read_shows_once_it_lands() {
    let dir = tempfile::tempdir().unwrap();
    let server = Arc::new(Server {
        dir: dir.path().into(),
        paused: AtomicBool::new(false),
        gate: AtomicBool::new(false),
        reads: Mutex::new(0),
    });
    calls::install(server.clone());
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    // The inbox refresh reads the status; the read has looked before the pause.
    apps.refresh(&app());
    let until = Instant::now() + Duration::from_secs(5);
    while *server.reads.lock().unwrap() == 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
    apps.pause(&app(), None, "kk", false);
    settle(&mut apps, |a| a.sending.is_none());
    server.gate.store(true, Ordering::SeqCst);
    settle(
        &mut apps,
        |a| matches!(&a.status[&app()], Reading::Read { value, .. } if value.pause.all.is_some()),
    );
    settle(&mut apps, |a| a.work.status.is_empty());
    assert_eq!(*server.reads.lock().unwrap(), 2);
}

#[test]
fn an_unreadable_list_is_kept_aside_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let broken = r#"[{"owner":"other","app":"slice-merge-other","app_id":3,"host":"box"},]"#;
    std::fs::write(dir.path().join(BROKEN), "an older broken list").unwrap();
    std::fs::write(dir.path().join(FILE), broken).unwrap();
    install(Fake::new(&dir));
    let mut apps = MergeApps::load_from(dir.path());
    assert!(apps.list.is_empty());
    let error = apps.store_error.clone().unwrap();
    assert!(error.contains(FILE) && error.contains(BROKEN), "{error}");
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })));
    // The unreadable file was moved aside whole, over the older one, before the new list was written.
    assert_eq!(
        std::fs::read_to_string(dir.path().join(BROKEN)).unwrap(),
        broken
    );
    assert_eq!(stored(&dir).len(), 1);
    assert!(apps.store_error.as_deref().unwrap().contains(BROKEN));
    // A list that reads has no error; a missing one is just empty.
    assert_eq!(MergeApps::load_from(dir.path()).store_error, None);
    assert_eq!(MergeApps::load_from(dir.path()).list.len(), 1);
    let empty = tempfile::tempdir().unwrap();
    let apps = MergeApps::load_from(empty.path());
    assert!(apps.list.is_empty() && apps.store_error.is_none());
}

#[test]
fn a_log_is_keyed_by_the_trimmed_repository() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    apps.read_log(&app(), " acme/web\n");
    let key = (app(), "acme/web".to_string());
    settle(&mut apps, |a| {
        matches!(a.logs.get(&key), Some(Reading::Read { .. }))
    });
    assert_eq!(apps.logs.len(), 1);
    assert_eq!(fake.calls().len(), 1);
}

#[test]
fn a_pause_that_keeps_updating_branches_says_so_to_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    assert!(!apps.keeps_updating_branches(&app()), "off at start");
    apps.pause(&app(), None, "sam", true);
    assert_eq!(apps.sending.as_ref().map(|s| s.pause), Some(true));
    settle(&mut apps, |a| {
        a.sending.is_none() && fake.calls().len() == 2 && a.work.status.is_empty()
    });
    assert_eq!(
        fake.calls()[0],
        "pause --keep-updating-branches devbox slice-merge-acme --all sam"
    );
}

fn on_version(version: &str) -> Status {
    Status {
        version: version.into(),
        ..status("slice-merge-acme")
    }
}

#[test]
fn an_app_on_another_version_offers_upgrade_and_one_on_slice_s_does_not() {
    assert!(!outdated(&on_version(VERSION)));
    assert!(outdated(&on_version("0.0.9")));
    // Different words differ: no version arithmetic.
    assert!(outdated(&on_version(&format!("{VERSION}-dev"))));
    assert_eq!(
        version_line(&on_version(VERSION)),
        format!("App {VERSION}, same as Slice")
    );
    assert_eq!(
        version_line(&on_version("0.0.9")),
        format!("App 0.0.9 · Slice {VERSION}")
    );
}

fn built(number: u64, sha: char) -> Build {
    Build {
        number,
        sha: sha.to_string().repeat(40),
    }
}

fn on_build(version: &str, build: Build) -> Status {
    Status {
        build: Some(build),
        ..on_version(version)
    }
}

#[test]
fn builds_are_compared_by_commit_when_both_sides_have_one() {
    let slice = built(413, 'b');
    // Same version string, another commit: Upgrade.
    let older = on_build(VERSION, built(412, 'a'));
    assert!(differs(&older, Some(&slice)));
    assert_eq!(
        line(&older, Some(&slice)),
        "App build 412 · Slice build 413"
    );
    // Another version string, same commit: no Upgrade.
    let same = on_build("0.0.9", built(413, 'b'));
    assert!(!differs(&same, Some(&slice)));
    assert_eq!(line(&same, Some(&slice)), "App build 413, same as Slice");
    // One number, two commits (a rerun): the commits tell them apart.
    let rerun = on_build(VERSION, built(413, 'c'));
    assert!(differs(&rerun, Some(&slice)));
    assert_eq!(
        line(&rerun, Some(&slice)),
        "App build 413 (ccccccc) · Slice build 413 (bbbbbbb)"
    );
}

#[test]
fn upgrade_deploys_then_reads_the_status_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    *fake.statuses.lock().unwrap() = vec![Ok(on_version(VERSION))];
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    apps.status.insert(
        app(),
        Reading::Read {
            value: on_version("0.0.9"),
            at: Instant::now(),
            again: false,
        },
    );
    apps.upgrade(&app());
    assert_eq!(apps.upgrading, Some(app()));
    // A second press while it runs does nothing.
    apps.upgrade(&app());
    settle(&mut apps, |a| {
        a.upgrading.is_none()
            && matches!(a.status.get(&app()), Some(Reading::Read { again: false, value, .. }) if !outdated(value))
    });
    assert_eq!(
        fake.calls(),
        [
            "upgrade devbox slice-merge-acme",
            "status devbox slice-merge-acme"
        ]
    );
    assert_eq!(apps.upgrade_error, None);
}

#[test]
fn a_failed_upgrade_says_why_and_keeps_the_last_status() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        upgrade_error: Some("ssh: Could not resolve hostname devbox.".into()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    apps.upgrade(&app());
    settle(&mut apps, |a| a.upgrading.is_none());
    assert_eq!(
        apps.upgrade_error,
        Some((app(), "ssh: Could not resolve hostname devbox.".into()))
    );
    assert_eq!(fake.calls(), ["upgrade devbox slice-merge-acme"]);
    // The next upgrade clears the error.
    apps.upgrade(&app());
    assert_eq!(apps.upgrade_error, None);
    settle(&mut apps, |a| a.upgrading.is_none());
}

#[test]
fn setup_while_an_upgrade_runs_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    fake.hold.store(true, Ordering::SeqCst);
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme", "devbox")],
        ..MergeApps::default()
    };
    apps.upgrade(&app());
    assert_eq!(apps.upgrading, Some(app()));
    apps.start_setup("acme".into(), host("devbox"));
    let started = apps.setup.is_some();
    fake.hold.store(false, Ordering::SeqCst);
    settle(&mut apps, |a| a.upgrading.is_none() && fake.calls().len() > 1);
    assert!(
        !started,
        "Set up again started a second install on devbox while the upgrade runs"
    );
    assert_eq!(
        fake.calls(),
        [
            "upgrade devbox slice-merge-acme",
            "status devbox slice-merge-acme"
        ]
    );
}

#[test]
fn keep_updating_branches_is_kept_per_app() {
    let acme = app();
    let kk = AppName::parse("slice-merge-kk").unwrap();
    let mut apps = MergeApps::default();
    assert!(!apps.keeps_updating_branches(&acme));
    apps.flip_keep_updating_branches(&acme);
    assert!(apps.keeps_updating_branches(&acme));
    assert!(
        !apps.keeps_updating_branches(&kk),
        "another App's switch stays off"
    );
    apps.flip_keep_updating_branches(&acme);
    assert!(!apps.keeps_updating_branches(&acme));
}

#[test]
fn a_build_on_only_one_side_offers_upgrade_and_says_which() {
    let slice = built(413, 'b');
    // A release Slice against an App from a development build or an older server, same version string.
    assert!(differs(&on_version(VERSION), Some(&slice)));
    assert_eq!(
        line(&on_version(VERSION), Some(&slice)),
        format!("App {VERSION} · Slice build 413")
    );
    // A development Slice against a release App.
    let released = on_build(VERSION, built(412, 'a'));
    assert!(differs(&released, None));
    assert_eq!(
        line(&released, None),
        format!("App build 412 · Slice {VERSION}")
    );
}

#[test]
fn a_short_or_multi_byte_sha_from_the_server_never_panics() {
    let slice = built(413, 'b');
    for sha in ["abc", "ééééééééé", ""] {
        let odd = on_build(
            VERSION,
            Build {
                number: 413,
                sha: sha.into(),
            },
        );
        assert!(differs(&odd, Some(&slice)));
        assert_eq!(
            line(&odd, Some(&slice)),
            format!("App build 413 ({sha}) · Slice build 413 (bbbbbbb)")
        );
    }
}

/// An install whose outcome Slice can't tell: ssh dropped after it started.
fn lost() -> InstallFailed {
    InstallFailed {
        error: "Slice lost the connection to devbox.".into(),
        code_spent: false,
        app: None,
        key_saved: false,
        unsure: true,
    }
}

#[test]
fn an_install_whose_answer_is_lost_remembers_the_app_the_server_has() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        deploy_error: Some(lost()),
        // An App Slice lists already, the setup's, and one another code made that Slice doesn't know.
        apps: Mutex::new(vec![Ok(vec![
            made_by_another_code("slice-merge-old", 5),
            made_by_the_code("slice-merge-acme", 77),
            made_by_another_code("slice-merge-acme-0", 3),
        ])]),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("other", "slice-merge-old", "devbox")],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let Some(Step::Done { set_up: done, .. }) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!((done.app.clone(), done.app_id), (app(), 77));
    assert!(fake.calls().contains(&"apps devbox".to_string()));
    assert!(
        fake.calls()
            .contains(&"status devbox slice-merge-acme".to_string())
    );
    assert!(!apps.keeps_code("acme"), "the code is spent");
    let names: Vec<(&str, Option<&AppName>)> = apps
        .list
        .iter()
        .map(|a| (a.app.as_str(), a.replaced_by.as_ref()))
        .collect();
    assert_eq!(
        names,
        [("slice-merge-old", None), ("slice-merge-acme", None)],
        "an App another code made isn't this setup's, and stays unknown to it"
    );
    assert_eq!(stored(&dir), apps.list);
}

#[test]
fn a_lost_answer_with_no_new_app_on_the_server_keeps_the_code_and_try_again_checks_first() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(
        step(&apps),
        Some(&Step::Failed("Slice lost the connection to devbox.".into()))
    );
    assert!(apps.keeps_code("acme"));
    assert!(apps.list.is_empty());

    // Meanwhile the server finished that install: Try again finds it and spends nothing.
    let again = install(Fake {
        apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 77)])]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Done { .. })),
        "{:?}",
        apps.setup
    );
    assert_eq!(
        again.calls(),
        [
            "stage devbox",
            "apps devbox",
            "status devbox slice-merge-acme"
        ],
        "no install with the kept code"
    );
    assert!(!apps.keeps_code("acme"));
    assert_eq!(apps.list.len(), 1);
}

/// Past [`KEEP_CODE`] the code can't install, but the server may still run the App it made: Try again asks the
/// server first and adopts that App rather than creating a second one on GitHub.
#[test]
fn a_lost_answer_is_checked_on_the_server_even_after_the_code_expires() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    apps.work.kept.get_mut("acme").unwrap().code.as_mut().unwrap().1 = Instant::now();
    assert!(!apps.keeps_code("acme"), "an expired code can't install");

    let found = install(Fake {
        apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 77)])]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Done { .. })),
        "{:?}",
        apps.setup
    );
    assert_eq!(
        found.calls(),
        [
            "stage devbox",
            "apps devbox",
            "status devbox slice-merge-acme"
        ],
        "nothing created on GitHub"
    );
    assert_eq!(apps.list.len(), 1);

    // With no such App there, the expired code is dropped and GitHub creates a new App.
    let mut apps = MergeApps::default();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    apps.work.kept.get_mut("acme").unwrap().code.as_mut().unwrap().1 = Instant::now();
    let none = install(Fake::new(&dir));
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(
        none.calls(),
        [
            "stage devbox",
            "apps devbox",
            "org acme",
            "create acme org=false",
            &format!("deploy devbox acme {CODE}"),
        ]
    );
}

#[test]
fn a_lost_answer_the_server_cant_be_asked_about_keeps_the_code_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        apps: Mutex::new(vec![Err("Slice couldn't reach devbox.".into())]),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let Some(Step::Failed(e)) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert!(
        e.starts_with("Slice lost the connection to devbox. Slice couldn't check which merge Apps devbox has: Slice couldn't reach devbox."),
        "{e}"
    );
    assert!(apps.keeps_code("acme"));
    // Try again can't ask either: it keeps the code and installs nothing.
    let again = install(Fake {
        apps: Mutex::new(vec![Err("Slice couldn't reach devbox.".into())]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(again.calls(), ["stage devbox", "apps devbox"]);
    assert!(apps.keeps_code("acme"));
}

#[test]
fn try_again_on_another_server_checks_the_lost_answers_server_with_a_build_staged_there() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        apps: Mutex::new(vec![Err("Slice couldn't reach devbox.".into())]),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let again = install(Fake {
        apps: Mutex::new(vec![Err("Slice couldn't reach devbox.".into())]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("otherbox"));
    settle(&mut apps, finished);
    assert_eq!(
        again.calls(),
        ["stage otherbox", "stage devbox", "apps devbox"]
    );
    let Some(Step::Unchecked { on, error }) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!(on, &host("devbox"));
    assert_eq!(
        error,
        "Slice has to check devbox first, where the last install's answer was lost: Slice couldn't reach devbox."
    );
    assert!(apps.keeps_code("acme"));
    // Once devbox answers with no App this code made, otherbox gets the install.
    let found = install(Fake::new(&dir));
    apps.start_setup("acme".into(), host("otherbox"));
    settle(&mut apps, finished);
    assert_eq!(
        found.calls()[..3],
        ["stage otherbox", "stage devbox", "apps devbox"]
    );
    assert!(
        found
            .calls()
            .iter()
            .any(|c| c.starts_with("deploy otherbox")),
        "{:?}",
        found.calls()
    );
}

#[test]
fn an_install_that_lost_the_key_offers_forget_and_leaves_the_live_app_serving() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        deploy_error: Some(InstallFailed {
            error: "The merge App on devbox said: Can't create the App folder.".into(),
            code_spent: true,
            app: Some((app(), 77)),
            key_saved: false,
            unsure: false,
        }),
        ..Fake::new(&dir)
    });
    let live = set_up("acme", "slice-merge-acme-live", "devbox");
    let mut apps = MergeApps {
        list: vec![live.clone()],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished_or_unfinished);
    let Some(Step::Unfinished {
        set_up: unfinished,
        key_saved: false,
        ..
    }) = step(&apps)
    else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!(unfinished.app, app());
    assert_eq!(apps.list.len(), 2);
    assert_eq!(
        apps.for_owner("acme"),
        Some(&live),
        "an App without its key doesn't replace the one that runs"
    );

    // Forget it: paused and taken off the server (nothing there), then off the list, with the GitHub hint.
    apps.remove(&app(), &Login::parse("kk").unwrap());
    settle(&mut apps, |a| a.removing.is_none());
    let calls = fake.calls();
    assert!(
        calls.contains(&"pause devbox slice-merge-acme --all kk".to_string()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"uninstall devbox slice-merge-acme".to_string()),
        "{calls:?}"
    );
    assert_eq!(apps.list, vec![live]);
    assert_eq!(apps.removed.as_ref().map(|r| &r.app), Some(&app()));
    assert!(apps.setup.is_none(), "the setup is over");
}

fn names(apps: &MergeApps) -> Vec<(&str, &str, Option<&str>)> {
    (apps.list.iter())
        .map(|a| {
            (
                a.owner.as_str(),
                a.app.as_str(),
                a.replaced_by.as_ref().map(AppName::as_str),
            )
        })
        .collect()
}

/// A host that also runs a teammate's App, made by another code and never listed by this Slice, and one an older
/// build installed.
fn teammates_host() -> Mutex<Vec<Result<Listed>>> {
    Mutex::new(vec![Ok(vec![
        made_by_another_code("slice-merge-acme-live", 50),
        made_by_another_code("slice-merge-teammate", 60),
        on("slice-merge-older-build", 70, None),
    ])])
}

#[test]
fn a_lost_answer_leaves_another_owners_app_on_the_host_alone_and_keeps_the_code() {
    let dir = tempfile::tempdir().unwrap();
    // The new App died before its config was written, so only the live App and the teammate's are there.
    let fake = install(Fake {
        deploy_error: Some(lost()),
        apps: teammates_host(),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme-live", "devbox")],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert_eq!(
        step(&apps),
        Some(&Step::Failed("Slice lost the connection to devbox.".into()))
    );
    assert!(apps.keeps_code("acme"), "nothing used the code");
    assert_eq!(
        names(&apps),
        [("acme", "slice-merge-acme-live", None)],
        "the live App isn't replaced"
    );
    assert!(
        !fake.calls().iter().any(|c| c.starts_with("status")),
        "{:?}",
        fake.calls()
    );
}

#[test]
fn try_again_with_a_kept_code_installs_its_own_app_beside_another_owners() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(InstallFailed {
            error: "GitHub answered HTTP 502.".into(),
            code_spent: false,
            app: None,
            key_saved: false,
            unsure: false,
        }),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme-live", "devbox")],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(apps.keeps_code("acme"));

    let again = install(Fake {
        apps: teammates_host(),
        installs: Mutex::new(vec!["slice-merge-acme-2"]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let Some(Step::Done { set_up: done, .. }) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!(done.app.as_str(), "slice-merge-acme-2");
    assert_eq!(
        again.calls(),
        ["stage devbox", &format!("deploy devbox acme {CODE}")],
        "the server said the code is unspent: no check, the kept code is installed"
    );
    assert!(!apps.keeps_code("acme"));
    assert_eq!(
        names(&apps),
        [
            ("acme", "slice-merge-acme-live", Some("slice-merge-acme-2")),
            ("acme", "slice-merge-acme-2", None)
        ]
    );
}

#[test]
fn only_the_app_whose_fingerprint_is_the_kept_code_s_is_taken_as_the_setups() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(apps.keeps_code("acme"));

    // Another code's, none, empty, the code itself, a near miss in case or padding: none is this code's but one.
    let fingerprint = code_fingerprint(CODE);
    let again = install(Fake {
        apps: Mutex::new(vec![Ok(vec![
            made_by_another_code("slice-merge-teammate", 90),
            on("slice-merge-no-fingerprint", 91, None),
            on("slice-merge-empty", 92, Some(String::new())),
            on("slice-merge-raw-code", 93, Some(CODE.into())),
            on("slice-merge-upper", 94, Some(fingerprint.to_uppercase())),
            on("slice-merge-padded", 95, Some(format!(" {fingerprint}"))),
            on(
                "slice-merge-padded-code",
                96,
                Some(code_fingerprint(&format!("{CODE} "))),
            ),
            made_by_the_code("slice-merge-acme", 40),
        ])]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let Some(Step::Done { set_up: done, .. }) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!((done.app.as_str(), done.app_id), ("slice-merge-acme", 40));
    assert_eq!(names(&apps), [("acme", "slice-merge-acme", None)]);
    assert!(!again.calls().iter().any(|c| c.starts_with("deploy")));
}

#[test]
fn a_sleep_between_the_lost_answer_and_try_again_still_finds_the_app_the_code_made() {
    let dir = tempfile::tempdir().unwrap();
    // The install's answer is lost and the check fails too: the network is gone.
    install(Fake {
        deploy_error: Some(lost()),
        apps: Mutex::new(vec![Err(
            "ssh: connect to host devbox: Network is unreachable".into(),
        )]),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(apps.keeps_code("acme"));
    // The laptop slept (its clock didn't move), then Try again. The server installed this code's App long ago by
    // its own clock, and the code is spent.
    let again = install(Fake {
        apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 40)])]),
        deploy_error: Some(InstallFailed {
            error: "GitHub says the code was already used.".into(),
            code_spent: true,
            app: None,
            key_saved: false,
            unsure: false,
        }),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let Some(Step::Done { set_up: done, .. }) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!((done.app.as_str(), done.app_id), ("slice-merge-acme", 40));
    assert_eq!(names(&apps), [("acme", "slice-merge-acme", None)]);
    assert_eq!(
        again.calls(),
        [
            "stage devbox",
            "apps devbox",
            "status devbox slice-merge-acme"
        ],
        "the spent code isn't installed again"
    );
    assert!(!apps.keeps_code("acme"));
}

#[test]
fn a_teammates_app_installed_after_a_clean_failure_is_left_alone_on_try_again() {
    let dir = tempfile::tempdir().unwrap();
    // The server said the code wasn't spent.
    install(Fake {
        deploy_error: Some(InstallFailed {
            error: "GitHub answered HTTP 502.".into(),
            code_spent: false,
            app: None,
            key_saved: false,
            unsure: false,
        }),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps {
        list: vec![set_up("acme", "slice-merge-acme-live", "devbox")],
        ..MergeApps::default()
    };
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(apps.keeps_code("acme"));
    // A teammate installs their own App on devbox, then Try again.
    let again = install(Fake {
        apps: Mutex::new(vec![Ok(vec![
            made_by_another_code("slice-merge-acme-live", 50),
            on("slice-merge-teammate", 99, None),
            made_by_another_code("slice-merge-teammate-2", 100),
        ])]),
        installs: Mutex::new(vec!["slice-merge-acme-2"]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let Some(Step::Done { set_up: done, .. }) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!(done.app.as_str(), "slice-merge-acme-2");
    assert_eq!(
        again.calls(),
        ["stage devbox", &format!("deploy devbox acme {CODE}")],
        "no check: the kept code is installed"
    );
    assert_eq!(
        names(&apps),
        [
            ("acme", "slice-merge-acme-live", Some("slice-merge-acme-2")),
            ("acme", "slice-merge-acme-2", None)
        ]
    );
    assert!(!apps.keeps_code("acme"));
}

#[test]
fn try_again_after_a_lost_answer_checks_the_server_that_install_ran_on() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(apps.keeps_code("acme"));
    // Try again names another server: devbox, where the code may have been spent, is asked.
    let again = install(Fake {
        apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 40)])]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("buildbox"));
    settle(&mut apps, finished);
    let Some(Step::Done { set_up: done, .. }) = step(&apps) else {
        panic!("{:?}", apps.setup);
    };
    assert_eq!(done.host, host("devbox"));
    assert_eq!(
        again.calls(),
        [
            "stage buildbox",
            "stage devbox",
            "apps devbox",
            "status devbox slice-merge-acme"
        ]
    );
}

#[test]
fn a_check_that_finds_no_apps_lets_try_again_install_with_the_kept_code() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    // The server has slice-merge but no App, or no slice-merge at all: both list nothing.
    let again = install(Fake {
        apps: Mutex::new(vec![Ok(Vec::new())]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Done { .. })),
        "{:?}",
        apps.setup
    );
    assert_eq!(
        again.calls(),
        [
            "stage devbox",
            "apps devbox",
            &format!("deploy devbox acme {CODE}")
        ]
    );
}

#[test]
fn an_unsure_setup_code_survives_setting_up_another_owner() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(apps.keeps_code("acme"));

    // Setting up another owner (successfully, or failing) leaves acme's unsure check and code intact.
    let other = install(Fake::new(&dir));
    apps.start_setup("beta".into(), host("otherbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Done { .. })),
        "{:?}",
        apps.setup
    );
    assert!(other.calls().contains(&"create beta org=false".to_string()));
    assert!(
        apps.keeps_code("acme"),
        "acme's unsure code survived beta's setup"
    );

    // Retrying acme still checks devbox first and adopts the App if devbox installed it.
    let again = install(Fake {
        apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 77)])]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Done { set_up, .. }) if set_up.app_id == 77),
        "{:?}",
        apps.setup
    );
    assert_eq!(
        again.calls(),
        [
            "stage devbox",
            "apps devbox",
            "status devbox slice-merge-acme"
        ]
    );
    assert!(!apps.keeps_code("acme"));
    assert!(!dir.path().join(UNSURE_FILE).exists());
}

#[test]
fn an_unsure_setup_survives_a_restart_without_writing_the_raw_code_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);

    let persisted = std::fs::read_to_string(dir.path().join(UNSURE_FILE)).expect("unsure saved");
    assert!(
        !persisted.contains(CODE),
        "raw setup code must never be written to disk: {persisted}"
    );
    assert!(
        persisted.contains(&slice_core::fingerprint::code_fingerprint(CODE)),
        "{persisted}"
    );

    // After a restart, Slice loads the pending unsure check (never the raw code) and checks devbox first.
    let mut restarted = MergeApps::load_from(dir.path());
    assert!(!restarted.keeps_code("acme"), "raw code stays memory-only");
    let found = install(Fake {
        apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 77)])]),
        ..Fake::new(&dir)
    });
    restarted.start_setup("acme".into(), host("devbox"));
    settle(&mut restarted, finished);
    assert!(
        matches!(step(&restarted), Some(Step::Done { set_up, .. }) if set_up.app_id == 77),
        "{:?}",
        restarted.setup
    );
    assert_eq!(
        found.calls(),
        [
            "stage devbox",
            "apps devbox",
            "status devbox slice-merge-acme"
        ],
        "adopted the App without creating a second one on GitHub"
    );
    assert!(!dir.path().join(UNSURE_FILE).exists(), "cleaned up");

    // If devbox has no such App after a restart, Slice clears the unsure check and creates a new App on GitHub.
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    let mut restarted = MergeApps::load_from(dir.path());
    let none = install(Fake::new(&dir));
    restarted.start_setup("acme".into(), host("devbox"));
    settle(&mut restarted, finished);
    assert_eq!(
        none.calls(),
        [
            "stage devbox",
            "apps devbox",
            "org acme",
            "create acme org=false",
            &format!("deploy devbox acme {CODE}"),
        ]
    );
    assert!(!dir.path().join(UNSURE_FILE).exists());
}

#[test]
fn set_up_anyway_gets_past_a_server_that_never_answers_again() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("deadbox"));
    settle(&mut apps, finished);

    // deadbox is gone. A restart keeps the check, so setting up on another server stops there.
    let mut apps = MergeApps::load_from(dir.path());
    install(Fake {
        apps: Mutex::new(vec![Err("Slice couldn't reach deadbox.".into())]),
        ..Fake::new(&dir)
    });
    apps.set_up_anyway();
    assert!(apps.setup.is_none(), "nothing stopped yet: nothing to get past");
    apps.start_setup("acme".into(), host("newbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Unchecked { on, .. }) if on == &host("deadbox")),
        "{:?}",
        apps.setup
    );
    assert!(dir.path().join(UNSURE_FILE).exists(), "still to be checked");

    // Set up anyway never asks deadbox, and the check is gone for good.
    let anyway = install(Fake::new(&dir));
    apps.set_up_anyway();
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })), "{:?}", apps.setup);
    assert_eq!(
        anyway.calls(),
        [
            "stage newbox",
            "org acme",
            "create acme org=false",
            &format!("deploy newbox acme {CODE}"),
        ]
    );
    assert!(!dir.path().join(UNSURE_FILE).exists());
}

#[test]
fn set_up_anyway_leaves_another_owners_check_alone() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake {
        deploy_error: Some(lost()),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    for owner in ["acme", "beta"] {
        apps.start_setup(owner.into(), host("deadbox"));
        settle(&mut apps, finished);
    }
    install(Fake {
        apps: Mutex::new(vec![Err("Slice couldn't reach deadbox.".into())]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("newbox"));
    settle(&mut apps, finished);
    apps.set_up_anyway();
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })), "{:?}", apps.setup);
    let left: Vec<String> = read_unsure(dir.path()).unwrap().into_iter().map(|u| u.owner).collect();
    assert_eq!(left, ["beta"]);
}

#[test]
fn slice_closing_during_an_install_still_finds_the_app_it_made() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    fake.hold_deploy.store(true, Ordering::SeqCst);
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    let record = dir.path().join(UNSURE_FILE);
    settle(&mut apps, |_| record.exists());
    assert!(!std::fs::read_to_string(&record).unwrap().contains(CODE));

    // Slice closes; the server finishes the install.
    let mut apps = MergeApps::load_from(dir.path());
    let found = install(Fake {
        apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 77)])]),
        ..Fake::new(&dir)
    });
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Done { set_up, .. }) if set_up.app_id == 77),
        "{:?}",
        apps.setup
    );
    assert!(
        !found.calls().iter().any(|c| c.starts_with("create")),
        "no second App: {:?}",
        found.calls()
    );
    assert!(!record.exists());
    fake.hold_deploy.store(false, Ordering::SeqCst);
}

#[test]
fn an_install_that_answers_leaves_no_record() {
    for error in [
        None,
        Some(InstallFailed {
            unsure: false,
            ..lost()
        }),
        Some(InstallFailed {
            unsure: false,
            code_spent: true,
            ..lost()
        }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        install(Fake {
            deploy_error: error,
            ..Fake::new(&dir)
        });
        let mut apps = MergeApps::default();
        apps.start_setup("acme".into(), host("devbox"));
        settle(&mut apps, finished);
        assert!(!dir.path().join(UNSURE_FILE).exists(), "{:?}", apps.setup);
    }
}

#[test]
fn an_install_slice_cant_record_doesnt_start_and_keeps_the_code() {
    let dir = tempfile::tempdir().unwrap();
    // A file where the config folder should be: nothing can be written in it.
    let blocked = dir.path().join("file");
    std::fs::write(&blocked, "").unwrap();
    let fake = install(Fake {
        dir: blocked,
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Failed(e)) if e.starts_with("Slice couldn't save its record")),
        "{:?}",
        apps.setup
    );
    assert!(!fake.calls().iter().any(|c| c.starts_with("deploy")), "{:?}", fake.calls());
    assert!(apps.keeps_code("acme"));

    // Once the folder can be written, Try again installs the App GitHub already made.
    let again = install(Fake::new(&dir));
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })), "{:?}", apps.setup);
    assert_eq!(
        again.calls(),
        ["stage devbox", &format!("deploy devbox acme {CODE}")]
    );
}

#[test]
fn an_app_slice_couldnt_list_is_found_again_after_a_restart() {
    for unfinished in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        // The list can't be replaced: a folder stands in its place.
        std::fs::create_dir(dir.path().join(FILE)).unwrap();
        install(Fake {
            deploy_error: unfinished.then(|| InstallFailed {
                unsure: false,
                code_spent: true,
                app: Some((app(), 77)),
                key_saved: true,
                ..lost()
            }),
            ..Fake::new(&dir)
        });
        let mut apps = MergeApps::default();
        apps.start_setup("acme".into(), host("devbox"));
        settle(&mut apps, finished);
        assert!(
            matches!(step(&apps), Some(Step::Failed(e)) if e.contains("couldn't remember it")),
            "{:?}",
            apps.setup
        );
        // Another owner's failed setup rewrites the records, and keeps acme's.
        install(Fake {
            stage_error: Some("Slice lost the connection to devbox.".into()),
            ..Fake::new(&dir)
        });
        apps.start_setup("beta".into(), host("devbox"));
        settle(&mut apps, finished);

        std::fs::remove_dir(dir.path().join(FILE)).unwrap();
        let mut apps = MergeApps::load_from(dir.path());
        let found = install(Fake {
            apps: Mutex::new(vec![Ok(vec![made_by_the_code("slice-merge-acme", 77)])]),
            ..Fake::new(&dir)
        });
        apps.start_setup("acme".into(), host("devbox"));
        settle(&mut apps, finished);
        assert!(matches!(step(&apps), Some(Step::Done { .. })), "{:?}", apps.setup);
        assert!(!found.calls().iter().any(|c| c.starts_with("create")), "{:?}", found.calls());
        assert_eq!(stored(&dir).len(), 1);
    }
}

#[test]
fn another_windows_unfinished_install_survives_this_ones_saves() {
    let dir = tempfile::tempdir().unwrap();
    install(Fake::new(&dir));
    let mut here = MergeApps::load_from(dir.path());
    // Another window starts an install after this one opened.
    let theirs = Unsure {
        owner: "beta".into(),
        host: host("devbox"),
        fingerprint: "f".repeat(64),
    };
    record_install(Some(dir.path()), &theirs).unwrap();
    let left = || -> Vec<String> {
        (read_unsure(dir.path()).unwrap().into_iter()).map(|u| u.owner).collect()
    };

    here.start_setup("acme".into(), host("devbox"));
    settle(&mut here, finished);
    assert!(matches!(step(&here), Some(Step::Done { .. })), "{:?}", here.setup);
    assert_eq!(left(), ["beta"]);

    install(Fake {
        stage_error: Some("Slice lost the connection to devbox.".into()),
        ..Fake::new(&dir)
    });
    here.start_setup("gamma".into(), host("devbox"));
    settle(&mut here, finished);
    assert_eq!(left(), ["beta"]);
}

#[test]
fn windows_recording_installs_at_once_all_keep_theirs() {
    let dir = tempfile::tempdir().unwrap();
    std::thread::scope(|scope| {
        for n in 0..8 {
            let dir = dir.path();
            scope.spawn(move || {
                let install = Unsure {
                    owner: format!("owner-{n}"),
                    host: host("devbox"),
                    fingerprint: "f".repeat(64),
                };
                record_install(Some(dir), &install).unwrap();
            });
        }
    });
    assert_eq!(read_unsure(dir.path()).unwrap().len(), 8);
}

#[test]
fn an_unreadable_record_stops_a_setup_and_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join(UNSURE_FILE);
    std::fs::write(&record, "[{").unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps::load_from(dir.path());
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Failed(e)) if e.contains(UNSURE_FILE)),
        "{:?}",
        apps.setup
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    let install = Unsure {
        owner: "acme".into(),
        host: host("devbox"),
        fingerprint: "f".repeat(64),
    };
    assert!(record_install(Some(dir.path()), &install).is_err());
    assert_eq!(std::fs::read_to_string(&record).unwrap(), "[{");

    // Deleted, as the error says: setup goes on.
    std::fs::remove_file(&record).unwrap();
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })), "{:?}", apps.setup);
}

#[test]
fn a_record_that_cant_be_opened_stops_a_setup_too() {
    let dir = tempfile::tempdir().unwrap();
    // A folder stands in its place: reading it fails, but not because it's missing.
    std::fs::create_dir(dir.path().join(UNSURE_FILE)).unwrap();
    let fake = install(Fake::new(&dir));
    let mut apps = MergeApps::load_from(dir.path());
    apps.start_setup("acme".into(), host("devbox"));
    settle(&mut apps, finished);
    assert!(
        matches!(step(&apps), Some(Step::Failed(e)) if e.contains(UNSURE_FILE)),
        "{:?}",
        apps.setup
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[test]
fn set_up_anyway_says_when_the_earlier_record_cant_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let earlier = Unsure {
        owner: "acme".into(),
        host: host("deadbox"),
        fingerprint: "f".repeat(64),
    };
    record_install(Some(dir.path()), &earlier).unwrap();
    install(Fake {
        apps: Mutex::new(vec![Err("Slice couldn't reach deadbox.".into())]),
        ..Fake::new(&dir)
    });
    let mut apps = MergeApps::load_from(dir.path());
    apps.start_setup("acme".into(), host("newbox"));
    settle(&mut apps, finished);

    // Another window holds the file for too long.
    let anyway = install(Fake::new(&dir));
    let held = lock_unsure(dir.path()).unwrap();
    apps.set_up_anyway();
    assert!(
        matches!(step(&apps), Some(Step::Unchecked { on, error })
            if on == &host("deadbox") && error.contains("another Slice window is saving")),
        "{:?}",
        apps.setup
    );
    assert!(anyway.calls().is_empty(), "{:?}", anyway.calls());
    assert_eq!(read_unsure(dir.path()).unwrap().len(), 1);

    drop(held);
    apps.set_up_anyway();
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })), "{:?}", apps.setup);
    assert!(!anyway.calls().iter().any(|c| c.contains("deadbox")), "{:?}", anyway.calls());
}
