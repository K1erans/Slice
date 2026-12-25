//! When the merge App's status is read over SSH: while Auto-merge shows (at once when it opens, then with every
//! inbox refresh), after a pause or resume, and not for the other pages.
use super::merge_queue::{fixture, open, tick, wait};
use super::*;
use crate::local::Result as LocalResult;
use crate::merge_app::{Reading, SetUp, calls, calls::Change};
use crate::remote::Host;
use crate::remote::merge_app::{BuildId, InstallFailed, OnServer};
use crate::state::{PrFilter, SettingsTab};
use slice_core::merge_app::{
    AppName, Entry, Grant, Login, Owner, Pause, RepoName, Service, Status,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A server whose App runs. Records each call; while `hold` is set, a status read waits.
#[derive(Default)]
struct Server {
    hold: AtomicBool,
    calls: Mutex<Vec<&'static str>>,
}

impl Server {
    /// The calls since the last time this was asked.
    fn take(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }

    fn record(&self, call: &'static str) {
        self.calls.lock().unwrap().push(call);
    }
}

impl calls::Calls for Server {
    fn org(&self, _: &str) -> LocalResult<bool> {
        Err("no".into())
    }
    fn create(&self, _: &Owner, _: &dyn Fn(String), _: &AtomicBool) -> LocalResult<String> {
        Err("no".into())
    }
    fn stage(&self, _: &Host) -> LocalResult<BuildId> {
        Err("no".into())
    }
    fn install(&self, _: &Host, _: &BuildId, _: &Grant) -> Result<Status, InstallFailed> {
        unreachable!("no test here sets up an App")
    }
    fn apps(&self, _: &Host, _: &BuildId) -> LocalResult<Vec<OnServer>> {
        Err("no".into())
    }
    fn uninstall(&self, _: &Host, _: &AppName) -> LocalResult<()> {
        Err("no".into())
    }
    fn upgrade(&self, _: &Host, _: &AppName) -> LocalResult<()> {
        Err("no".into())
    }
    fn status(&self, _: &Host, app: &AppName) -> LocalResult<Status> {
        self.record("status");
        while self.hold.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(Status {
            app: app.clone(),
            app_id: 1,
            version: crate::merge_app::VERSION.into(),
            build: None,
            service: Service::Running,
            interval_secs: 60,
            last_poll: Some(100),
            last_error: None,
            pause: Pause::default(),
            linger: Some(true),
            now: 112,
        })
    }
    fn pause(
        &self,
        _: &Host,
        _: &AppName,
        _: Option<&RepoName>,
        _: &Login,
        change: Change,
    ) -> LocalResult<()> {
        self.record(match change {
            Change::Pause { .. } => "pause",
            Change::Resume => "resume",
        });
        Ok(())
    }
    fn log(&self, _: &Host, _: &AppName, _: &RepoName, _: usize) -> LocalResult<Vec<Entry>> {
        self.record("log");
        Ok(Vec::new())
    }
    fn dir(&self) -> Option<std::path::PathBuf> {
        None
    }
}

fn name() -> AppName {
    AppName::parse("slice-merge-test").unwrap()
}

/// Pull requests of test/project, connected, with an App on `devbox` serving `test`.
fn connected(opened: Opened) -> (Runtime<State>, Arc<Server>) {
    fixture(None);
    let server = Arc::new(Server::default());
    calls::install(server.clone());
    let mut opened = opened;
    opened.rt.update(|s, _| {
        s.merge_apps.list = vec![SetUp {
            owner: "test".into(),
            app: name(),
            app_id: 1,
            host: Host::parse("devbox").unwrap(),
            replaced_by: None,
        }]
    });
    let mut rt = open(opened);
    landed(&mut rt);
    (rt, server)
}

/// Whether a History log read is running.
fn reading_log(rt: &Runtime<State>) -> bool {
    let mut logs = rt.state.merge_apps.logs.values();
    logs.any(|r| matches!(r, Reading::Loading | Reading::Read { again: true, .. }))
}

/// Whether a status read is running.
fn reading(rt: &Runtime<State>) -> bool {
    matches!(
        rt.state.merge_apps.status.get(&name()),
        Some(Reading::Loading | Reading::Read { again: true, .. })
    )
}

/// Waits until nothing is sent to or read from the server.
fn landed(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(10);
    run(rt, 0.1);
    while reading(rt) || reading_log(rt) || rt.state.merge_apps.sending.is_some() {
        assert!(Instant::now() < until, "stuck waiting for the merge App");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.05);
    }
    run(rt, 0.1);
}

fn shows(rt: &Runtime<State>, words: &str) -> bool {
    let mut texts = rt.elements().into_iter().filter(|e| !e.exiting);
    texts.any(|e| e.text.is_some_and(|t| t.contains(words)))
}

/// The status as read `secs` ago.
fn age(rt: &mut Runtime<State>, secs: u64) {
    rt.update(|s, _| match s.merge_apps.status.get_mut(&name()) {
        Some(Reading::Read { at, .. }) => *at = Instant::now() - Duration::from_secs(secs),
        other => panic!("no status to age: {other:?}"),
    });
}

macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

one!(
    the_app_is_read_with_each_inbox_refresh_only_while_auto_merge_shows,
    read_only_on_the_page
);

fn read_only_on_the_page(opened: Opened) {
    let (mut rt, server) = connected(opened);
    let on_connect = server.take();
    let ticks = |rt: &mut Runtime<State>| {
        for _ in 0..5 {
            tick(rt);
            landed(rt);
        }
        server.take()
    };
    let inbox = ticks(&mut rt);
    rt.click("sidebar/auto-merge");
    landed(&mut rt);
    let opening = server.take();
    let page = ticks(&mut rt);
    rt.click("queue/app/history");
    landed(&mut rt);
    let history = server.take();
    let with_history = ticks(&mut rt);
    rt.update(|s, _| s.navigate(Route::PullRequests(PrFilter::All)));
    let left = ticks(&mut rt);
    println!(
        "SSH calls: connect {}, 5 refreshes on Pull requests {}, opening Auto-merge {}, 5 refreshes there {}, \
         5 with History open {}, 5 back on Pull requests {}",
        on_connect.len(),
        inbox.len(),
        opening.len(),
        page.len(),
        with_history.len(),
        left.len()
    );
    assert_eq!(opening, ["status"], "opening reads at once");
    assert_eq!(page, ["status"; 5], "and with every refresh");
    assert_eq!(history, ["log"]);
    let count = |call| with_history.iter().filter(|c| **c == call).count();
    assert_eq!((count("status"), count("log")), (5, 5));
    assert!(on_connect.is_empty(), "{on_connect:?}");
    assert!(inbox.is_empty(), "{inbox:?}");
    assert!(left.is_empty(), "the panel left open too: {left:?}");
}

one!(
    opening_auto_merge_reads_the_app_at_once_from_every_way_in,
    every_way_in
);

fn every_way_in(opened: Opened) {
    let (mut rt, server) = connected(opened);
    server.take();
    // The sidebar's action while a queue read is still running.
    rt.update(|s, _| {
        crate::merge_queue::refreshed(s);
        assert!(crate::merge_queue::queue(s).unwrap().reading());
        crate::views::pull_requests::auto_merge::queue::show(s);
        assert!(crate::merge_queue::queue(s).unwrap().reading());
        assert!(
            matches!(s.merge_apps.status.get(&name()), Some(Reading::Loading)),
            "it doesn't wait for the queue"
        );
    });
    landed(&mut rt);
    wait(&mut rt);
    assert_eq!(server.take(), ["status"]);
    // Done in Settings comes back without opening the page afresh.
    rt.update(|s, _| crate::views::settings::open(s, SettingsTab::Account));
    run(&mut rt, 0.2);
    assert!(server.take().is_empty());
    server.hold.store(true, Ordering::SeqCst);
    rt.click("settings/done");
    run(&mut rt, 1.0);
    assert_eq!(rt.state.route, Route::AutoMerge);
    // No queue read runs here: the status read alone keeps the window polling, so its answer shows without input.
    let soon = |rt: &Runtime<State>| rt.next_wake().is_some_and(|d| d < Duration::from_secs(1));
    assert!(reading(&rt) && soon(&rt), "{:?}", rt.next_wake());
    server.hold.store(false, Ordering::SeqCst);
    landed(&mut rt);
    run(&mut rt, 1.0);
    assert!(
        !soon(&rt),
        "it rests once the read lands: {:?}",
        rt.next_wake()
    );
    assert_eq!(server.take(), ["status"]);
}

one!(
    an_old_status_isnt_shown_while_auto_merge_reads_it_again,
    old_status
);

fn old_status(opened: Opened) {
    let (mut rt, server) = connected(opened);
    rt.click("sidebar/auto-merge");
    landed(&mut rt);
    let polled = "last poll 12 s ago";
    assert!(shows(&rt, polled));
    // A refresh a minute later keeps the last answer on show meanwhile.
    server.hold.store(true, Ordering::SeqCst);
    age(&mut rt, 65);
    tick(&mut rt);
    assert!(reading(&rt) && shows(&rt, polled));
    server.hold.store(false, Ordering::SeqCst);
    landed(&mut rt);
    // Back after an hour on another page, or in Settings: the hour-old answer is gone until the new one lands.
    let away: [fn(&mut State); 2] = [
        |s| s.navigate(Route::PullRequests(PrFilter::All)),
        |s| crate::views::settings::open(s, SettingsTab::Account),
    ];
    for (leave, back) in away
        .into_iter()
        .zip(["sidebar/auto-merge", "settings/done"])
    {
        rt.update(|s, _| leave(s));
        run(&mut rt, 0.2);
        age(&mut rt, 3600);
        server.hold.store(true, Ordering::SeqCst);
        rt.click(back);
        run(&mut rt, 0.2);
        assert_eq!(rt.state.route, Route::AutoMerge);
        assert!(!shows(&rt, polled), "{back}");
        assert!(shows(&rt, "reading its status"), "{back}");
        server.hold.store(false, Ordering::SeqCst);
        landed(&mut rt);
        assert!(shows(&rt, polled), "{back}");
    }
}

one!(
    leaving_auto_merge_during_a_read_is_harmless_and_a_pause_still_reads_again,
    leaving
);

fn leaving(opened: Opened) {
    let (mut rt, server) = connected(opened);
    server.take();
    server.hold.store(true, Ordering::SeqCst);
    rt.click("sidebar/auto-merge");
    run(&mut rt, 0.2);
    rt.update(|s, _| s.navigate(Route::PullRequests(PrFilter::All)));
    run(&mut rt, 0.2);
    assert!(reading(&rt));
    server.hold.store(false, Ordering::SeqCst);
    landed(&mut rt);
    let status = &rt.state.merge_apps.status[&name()];
    assert!(matches!(status, Reading::Read { again: false, .. }));
    assert_eq!(server.take(), ["status"], "the read lands off the page");

    rt.click("sidebar/auto-merge");
    landed(&mut rt);
    server.take();
    rt.click("queue/app/pause");
    landed(&mut rt);
    assert_eq!(server.take(), ["pause", "status"]);
    // A resume sent just before leaving is read back too.
    rt.update(|s, _| {
        s.merge_apps.resume(&name(), None, "tester");
        s.navigate(Route::PullRequests(PrFilter::All));
    });
    landed(&mut rt);
    assert_eq!(server.take(), ["resume", "status"]);
}
