//! The merge Apps' model against fake calls: no browser, `gh` or ssh is reached.

use super::calls::{self, Calls};
use super::*;
use crate::local::Result;
use slice_core::merge_app::{Event, Grant, Login, Owner, Pause, Pauser, RepoName, Service};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    deploy_error: Option<String>,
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

    fn deploy(&self, host: &Host, grant: &Grant) -> Result<Status> {
        while self.hold_deploy.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.record(format!(
            "deploy {} {} {}",
            host.as_str(),
            grant.owner,
            grant.code.expose()
        ));
        match &self.deploy_error {
            Some(e) => Err(e.clone()),
            // The server names the App GitHub made.
            None => Ok(status("slice-merge-acme")),
        }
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
        pause: bool,
    ) -> Result<()> {
        let verb = if pause { "pause" } else { "resume" };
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
    }
}

/// Installs `fake` as this thread's calls.
fn install(fake: Fake) -> Arc<Fake> {
    let fake = Arc::new(fake);
    calls::install(fake.clone());
    fake
}

/// Lands work until `done` holds (at most 5 s).
fn settle(apps: &mut MergeApps, done: impl Fn(&MergeApps) -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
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
    matches!(step(apps), Some(Step::Done { .. } | Step::Failed(_)))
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
            "org acme",
            "create acme org=true",
            "deploy devbox acme c0de-one-time"
        ]
    );
    let file = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    assert!(!file.contains(CODE));
    assert!(!format!("{:?}", apps.setup).contains(CODE));
    // Only the file is left in the folder: the temp file was renamed over it.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn setup_shows_the_create_page_then_deploying() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake::new(&dir));
    fake.hold.store(true, Ordering::SeqCst);
    let mut apps = MergeApps::default();
    apps.start_setup("acme".into(), host("devbox"));
    // The fake holds `org`, so the page address isn't known yet.
    assert_eq!(step(&apps), Some(&Step::Creating { url: String::new() }));
    fake.hold.store(false, Ordering::SeqCst);
    settle(&mut apps, finished);
    assert!(matches!(step(&apps), Some(Step::Done { .. })));
}

#[test]
fn deploy_failure_fails_and_remembers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let fake = install(Fake {
        deploy_error: Some(
            "No slice-merge for Linux arm64: put one in ~/.config/slice/merge-app/linux-arm64."
                .into(),
        ),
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
    assert_eq!(fake.calls(), ["org acme", "create acme org=false"]);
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
    let until = Instant::now() + Duration::from_secs(5);
    while fake.calls().len() < 2 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(fake.calls(), ["org acme", "create acme org=false"]);
}

#[test]
fn setup_again_for_the_same_owner_replaces_its_entry() {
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
    };
    let expected = vec![set_up("sam", "slice-merge-sam", "devbox"), new];
    assert_eq!(apps.list, expected);
    assert_eq!(stored(&dir), expected);
    assert_eq!(apps.for_owner("Acme").unwrap().host, host("newbox"));
    // A finished setup is replaced by the next one.
    apps.start_setup("sam".into(), host("devbox"));
    assert!(matches!(step(&apps), Some(Step::Creating { .. })));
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
    apps.pause(&app(), Some("acme/web"), "sam");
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
    apps.pause(&app(), None, "sam");
    apps.resume(&app(), None, "sam");
    apps.pause(&app(), Some("acme/web"), "sam");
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
    apps.pause(&app(), Some("acme/web"), "sam");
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
        apps.pause(&app(), repo, by);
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
    apps.pause(&app(), None, "sam");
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
    assert!(matches!(step(&apps), Some(Step::Creating { .. })));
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
    fn deploy(&self, _: &Host, _: &Grant) -> Result<Status> {
        Err("no".into())
    }
    fn status(&self, _: &Host, app: &AppName) -> Result<Status> {
        let mut st = status(app.as_str());
        if self.paused.load(Ordering::SeqCst) {
            st.pause.all = Some(Pauser {
                by: "kk".into(),
                at: 1,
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
        pause: bool,
    ) -> Result<()> {
        self.paused.store(pause, Ordering::SeqCst);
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
    apps.pause(&app(), None, "kk");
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
