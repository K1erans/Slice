//! The real merge App setup (`src/merge_app.rs`, unchanged) against scripted servers and a scripted GitHub.
//!
//! Setups for two owners on two servers lose their answer before or after the server installed the App, or fail with
//! the code unspent, or Slice can't write its config folder, before or after the install. Slice restarts, or closes while the server installs. Servers go away and come back. After any of
//! that, setting up on a server that answers has to work, at worst through Set up anyway, and must leave no App of
//! this Slice on a server without listing it, except one Set up anyway was told about. GitHub's code never reaches
//! the disk.
//!
//! `--plant-bug` loses the record of unsure installs before each setup.
#![allow(dead_code, unused_imports)]

// `merge_app.rs` takes a `rune::Tx` in the one function that polls it from the window.
extern crate self as rune;
pub struct Tx;
impl Tx {
    pub fn wake_at(&mut self, _: f64) {}
}

mod local {
    pub type Result<T> = std::result::Result<T, String>;
    pub use slice_core::Snapshot;
}
mod state {
    pub use slice_core::{FileDiff, FileStat};

    pub struct Repo {
        pub login: String,
    }
    pub struct Live {
        pub repo: Repo,
    }
    #[derive(Default)]
    pub struct Github {
        pub live: Option<Live>,
    }
    #[derive(Default)]
    pub struct ApiApps;
    impl ApiApps {
        pub fn refresh_host(&mut self, _: &crate::remote::Host) {}
    }
    #[derive(Default)]
    pub struct State {
        pub github: Github,
        pub accounts: crate::accounts::Accounts,
        pub merge_apps: crate::merge_app::MergeApps,
        pub api_apps: ApiApps,
    }
}
mod accounts {
    pub enum Provider {
        GitHub,
    }
    #[derive(Default)]
    pub struct Accounts;
    impl Accounts {
        pub fn connected(&self, _: Provider) -> Option<&str> {
            None
        }
    }
}
mod github {
    pub mod merge_app {
        pub fn is_org(_: &str) -> crate::local::Result<bool> {
            unreachable!("the model answers for GitHub")
        }
    }
}
mod theme {
    pub mod store {
        pub fn config_dir() -> Option<std::path::PathBuf> {
            None
        }
    }
}
#[path = "rp-setup/merge_app/merge_app.rs"]
mod merge_app;
#[path = "rp-setup/private_file.rs"]
mod private_file;
#[path = "rp-reply/remote.rs"]
mod remote;

use merge_app::{
    MergeApps, Step as Setup,
    calls::{self, Calls, Change},
};
use remote::{
    Host as Server,
    merge_app::{BuildId, InstallFailed, OnServer},
};
use serde::{Deserialize, Serialize};
use slice_core::merge_app::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests,
};

const OWNERS: [&str; 2] = ["acme", "beta"];
const HOSTS: [&str; 2] = ["one", "two"];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum How {
    Fine,
    LostAfter,
    LostBefore,
    Unspent,
    /// Slice's config folder can't be written: all along, or from the moment the server installed.
    NoDisk,
    NoDiskAfter,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Act {
    SetUp { owner: usize, host: usize },
    Trouble { owner: usize, host: usize, how: How },
    Quit { owner: usize, host: usize },
    Restart {},
    Down { host: usize },
    Up { host: usize },
}
struct Rig {
    dir: PathBuf,
    how: Mutex<How>,
    hold: AtomicBool,
    in_install: AtomicBool,
    n: Mutex<u64>,
    servers: Mutex<HashMap<String, Vec<(String, OnServer)>>>,
    down: Mutex<Vec<String>>,
    /// GitHub Apps by code: (owner, id).
    codes: Mutex<HashMap<String, (String, u64)>>,
    /// Servers whose next `apps` drops the line.
    blips: Mutex<Vec<String>>,
}
impl Rig {
    fn up(&self, h: &Server) -> local::Result<()> {
        if self.down.lock().unwrap().iter().any(|d| d == h.as_str()) {
            Err(format!("Can't reach {}.", h.as_str()))
        } else {
            Ok(())
        }
    }
}
fn status(app: AppName, app_id: u64) -> Status {
    Status {
        app,
        app_id,
        version: "0".into(),
        build: None,
        service: Service::Running,
        interval_secs: 60,
        last_poll: None,
        last_error: None,
        pause: Default::default(),
        linger: None,
        now: 1,
    }
}
impl Calls for Rig {
    fn org(&self, _: &str) -> local::Result<bool> {
        Ok(false)
    }
    fn create(&self, o: &Owner, _: &dyn Fn(String), _: &AtomicBool) -> local::Result<String> {
        let mut n = self.n.lock().unwrap();
        *n += 1;
        let code = format!("raw-code-{n}");
        self.codes
            .lock()
            .unwrap()
            .insert(code.clone(), (o.login.clone(), *n));
        Ok(code)
    }
    fn stage(&self, h: &Server) -> local::Result<BuildId> {
        self.up(h)?;
        Ok(BuildId::of(b"x"))
    }
    fn install(&self, h: &Server, _: &BuildId, g: &Grant) -> Result<Status, InstallFailed> {
        let fail = |unsure| InstallFailed {
            error: "It failed.".into(),
            code_spent: false,
            app: None,
            key_saved: false,
            unsure,
        };
        self.in_install.store(true, Ordering::SeqCst);
        while self.hold.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let how = *self.how.lock().unwrap();
        if how == How::Unspent {
            return Err(fail(false));
        }
        if how == How::LostBefore {
            return Err(fail(true));
        }
        let code = g.code.expose().to_string();
        let (owner, id) = self
            .codes
            .lock()
            .unwrap()
            .remove(&code)
            .ok_or_else(|| fail(false))?;
        let app = AppName::parse(&format!("slice-merge-{owner}-{id}")).unwrap();
        self.servers
            .lock()
            .unwrap()
            .entry(h.as_str().into())
            .or_default()
            .push((
                owner,
                OnServer {
                    app: app.clone(),
                    app_id: id,
                    code_fingerprint: Some(slice_core::fingerprint::code_fingerprint(&code)),
                },
            ));
        if how == How::NoDiskAfter {
            writable(&self.dir, false);
        }
        if how == How::LostAfter {
            *self.how.lock().unwrap() = How::Fine;
            self.blips.lock().unwrap().push(h.as_str().into());
            return Err(fail(true));
        }
        Ok(status(app, id))
    }
    fn apps(&self, h: &Server, _: &BuildId) -> local::Result<Vec<OnServer>> {
        self.up(h)?;
        let mut blips = self.blips.lock().unwrap();
        if let Some(i) = blips.iter().position(|b| b == h.as_str()) {
            blips.remove(i);
            return Err("The line dropped.".into());
        }
        Ok(self
            .servers
            .lock()
            .unwrap()
            .get(h.as_str())
            .into_iter()
            .flatten()
            .map(|(_, a)| OnServer {
                app: a.app.clone(),
                app_id: a.app_id,
                code_fingerprint: a.code_fingerprint.clone(),
            })
            .collect())
    }
    fn uninstall(&self, _: &Server, _: &AppName) -> local::Result<()> {
        Ok(())
    }
    fn upgrade(&self, _: &Server, _: &AppName) -> local::Result<()> {
        Ok(())
    }
    fn status(&self, h: &Server, a: &AppName) -> local::Result<Status> {
        self.up(h)?;
        self.servers
            .lock()
            .unwrap()
            .get(h.as_str())
            .into_iter()
            .flatten()
            .find(|(_, x)| &x.app == a)
            .map(|(_, x)| status(x.app.clone(), x.app_id))
            .ok_or("gone".into())
    }
    fn pause(
        &self,
        _: &Server,
        _: &AppName,
        _: Option<&RepoName>,
        _: &Login,
        _: Change,
    ) -> local::Result<()> {
        Ok(())
    }
    fn log(&self, _: &Server, _: &AppName, _: &RepoName, _: usize) -> local::Result<Vec<Entry>> {
        Ok(vec![])
    }
    fn dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}
fn writable(dir: &std::path::Path, yes: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if yes { 0o700 } else { 0o500 };
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
}
struct App {
    rig: Arc<Rig>,
    apps: MergeApps,
    /// Apps left on a server that Set up anyway was told may be there.
    told: Vec<String>,
    _dir: tempfile::TempDir,
}
impl App {
    fn run(&mut self, owner: usize, host: usize, how: How) -> Result<Result<(), String>, Failure> {
        *self.rig.how.lock().unwrap() = how;
        self.apps
            .start_setup(OWNERS[owner].into(), Server::parse(HOSTS[host]).unwrap());
        self.ends()
    }
    fn unchecked(&self) -> Option<String> {
        match self.apps.setup.as_ref().map(|s| &s.step) {
            Some(Setup::Unchecked { on, .. }) => Some(on.as_str().into()),
            _ => None,
        }
    }
    fn ends(&mut self) -> Result<Result<(), String>, Failure> {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            self.apps.land();
            match self.apps.setup.as_ref().map(|s| &s.step) {
                Some(Setup::Done { .. }) => return Ok(Ok(())),
                Some(Setup::Failed(e) | Setup::Unchecked { error: e, .. }) => {
                    return Ok(Err(e.clone()));
                }
                _ if Instant::now() > end => return Err(Failure::assert("setup-ends", "stuck")),
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
    /// Apps this Slice put on a server for `owner` that it doesn't list.
    fn orphans(&self, owner: usize) -> Vec<String> {
        self.rig
            .servers
            .lock()
            .unwrap()
            .values()
            .flatten()
            .filter(|(o, _)| o == OWNERS[owner])
            .map(|(_, a)| a.app.to_string())
            .filter(|a| {
                !self.told.contains(a) && !self.apps.list.iter().any(|x| x.app.as_str() == a)
            })
            .collect()
    }
    fn quiet_disk(&self) -> bool {
        std::fs::read_dir(&self.rig.dir)
            .unwrap()
            .flatten()
            .all(|f| {
                !String::from_utf8_lossy(&std::fs::read(f.path()).unwrap()).contains("raw-code")
            })
    }
}
struct Slice;
impl Host for Slice {
    type App = App;
    type Action = Act;
    type Reply = ();
    type Snap = ();
    fn open(&self, _: &HostCtx) -> Result<App, Failure> {
        let dir = tempfile::tempdir().unwrap();
        Ok(App {
            rig: Arc::new(Rig {
                dir: dir.path().into(),
                how: Mutex::new(How::Fine),
                hold: false.into(),
                in_install: false.into(),
                n: Mutex::new(0),
                servers: Default::default(),
                down: Default::default(),
                codes: Default::default(),
                blips: Default::default(),
            }),
            apps: MergeApps::default(),
            told: vec![],
            _dir: dir,
        })
    }
    fn act(&self, a: &mut App, act: Act, ctx: &HostCtx) -> Result<(), Failure> {
        calls::install(a.rig.clone());
        match act {
            Act::Trouble { owner, host, how } => {
                writable(&a.rig.dir, how != How::NoDisk);
                let ran = a.run(owner, host, how);
                writable(&a.rig.dir, true);
                let _ = ran?;
            }
            Act::SetUp { owner, host } => {
                if ctx.bug.as_deref() == Some("forget-unsure") {
                    let _ = std::fs::remove_file(a.rig.dir.join(merge_app::UNSURE_FILE));
                    a.apps = MergeApps::load_from(&a.rig.dir);
                }
                let up = a.rig.up(&Server::parse(HOSTS[host]).unwrap()).is_ok();
                let mut got = a.run(owner, host, How::Fine)?;
                // Try again, as a person would: a dropped line or a used-up code clears on the next try.
                for _ in 0..2 {
                    if got.is_err() {
                        got = a.run(owner, host, How::Fine)?;
                    }
                }
                // Still can't check the older install's server: it has to be down, and Set up anyway gets past it.
                if let Some(on) = a.unchecked() {
                    expect_eq!(
                        "unchecked-only-while-down",
                        a.rig.up(&Server::parse(&on).unwrap()).is_err(),
                        true
                    );
                    let left = a.orphans(owner);
                    a.told.extend(left);
                    a.apps.set_up_anyway();
                    got = a.ends()?;
                }
                if up {
                    expect_eq!(
                        "setup-on-a-reachable-server-works",
                        got.clone(),
                        Ok::<(), String>(())
                    );
                }
                if got.is_ok() {
                    expect_eq!(
                        "no-app-left-unlisted",
                        a.orphans(owner),
                        Vec::<String>::new()
                    );
                }
            }
            Act::Quit { owner, host } => {
                *a.rig.how.lock().unwrap() = How::Fine;
                a.rig.in_install.store(false, Ordering::SeqCst);
                a.rig.hold.store(true, Ordering::SeqCst);
                a.apps
                    .start_setup(OWNERS[owner].into(), Server::parse(HOSTS[host]).unwrap());
                let end = Instant::now() + Duration::from_secs(30);
                while !a.rig.in_install.load(Ordering::SeqCst)
                    && !matches!(
                        a.apps.setup.as_ref().map(|s| &s.step),
                        Some(Setup::Done { .. } | Setup::Failed(_) | Setup::Unchecked { .. })
                    )
                    && Instant::now() < end
                {
                    a.apps.land();
                    std::thread::sleep(Duration::from_millis(1));
                }
                let running = a.rig.in_install.load(Ordering::SeqCst);
                let before = a.rig.servers.lock().unwrap().values().flatten().count();
                a.apps = MergeApps::load_from(&a.rig.dir); // Slice closes; the server carries on.
                a.rig.hold.store(false, Ordering::SeqCst);
                while running
                    && a.rig.servers.lock().unwrap().values().flatten().count() == before
                    && Instant::now() < end
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            Act::Restart {} => a.apps = MergeApps::load_from(&a.rig.dir),
            Act::Down { host } => {
                let mut d = a.rig.down.lock().unwrap();
                if !d.iter().any(|x| x == HOSTS[host]) {
                    d.push(HOSTS[host].into());
                }
            }
            Act::Up { host } => a.rig.down.lock().unwrap().retain(|x| x != HOSTS[host]),
        }
        expect_eq!("no-raw-code-on-disk", a.quiet_disk(), true);
        Ok(())
    }
}
struct T;
impl Test for T {
    type State = ();
    type Action = Act;
    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-setup".into(),
            description: Some("A merge App setup never loses an App or gets stuck".into()),
            max_steps: Some(10),
            bug: Some("forget-unsure".into()),
            services: None,
            hosts: vec!["slice".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }
    fn hosts(&self) -> Hosts {
        Hosts::new().host("slice", Slice)
    }
    fn state(&self) {}
    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Act>> {
        let mut c = vec![Choice::exact(Act::Restart {})];
        for host in 0..2 {
            c.push(Choice::exact(Act::Down { host }));
            c.push(Choice::exact(Act::Up { host }));
            for owner in 0..2 {
                c.push(Choice::exact(Act::SetUp { owner, host }));
                c.push(Choice::exact(Act::Quit { owner, host }));
                for how in [
                    How::LostAfter,
                    How::LostBefore,
                    How::Unspent,
                    How::NoDisk,
                    How::NoDiskAfter,
                ] {
                    c.push(Choice::exact(Act::Trouble { owner, host, how }));
                }
            }
        }
        c
    }
    fn act(&self, w: &mut World<'_, ()>, a: Act) -> Result<(), Failure> {
        w.send("slice", a);
        Ok(())
    }
}
fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(T)])
}
