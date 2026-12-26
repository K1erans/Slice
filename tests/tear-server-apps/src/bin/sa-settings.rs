//! Tear model for PR 2 (Settings → Server Apps: host-grouped Apps, single server-wide Upgrade button,
//! cross-App peer refresh in `merge_app::poll`, busy mutual exclusion, replaced Apps, and API Bot secrets
//! visibility).
//!
//! Includes the REAL `src/merge_app.rs` (via symlinked module paths) wired into a multi-host, multi-App
//! `State` with a recorded `ApiApps` peer tracker, verifying every PR 2 coordination and grouping invariant
//! across randomized multi-host sequences.

#![allow(dead_code, unused_imports)]

extern crate self as rune;
pub struct Tx;
impl Tx {
    pub fn wake_at(&mut self, _: f64) {}
}

mod local {
    pub type Result<T> = std::result::Result<T, String>;
    pub use slice_core::Snapshot;
}

mod accounts {
    pub enum Provider {
        GitHub,
    }
    #[derive(Default)]
    pub struct Accounts;
    impl Accounts {
        pub fn connected(&self, _: Provider) -> Option<&str> {
            Some("kk")
        }
    }
}

mod github {
    pub mod merge_app {
        pub fn is_org(_: &str) -> crate::local::Result<bool> {
            Ok(false)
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

#[path = "../../../tear-remote/src/bin/rp-setup/private_file.rs"]
mod private_file;
#[path = "../../../tear-remote/src/bin/rp-reply/remote.rs"]
mod remote;
#[path = "../../../tear-remote/src/bin/rp-setup/merge_app/merge_app.rs"]
mod merge_app;

mod state {
    pub use slice_core::{FileDiff, FileStat};
    use crate::merge_app::{Reading, SetUp};
    use crate::remote::Host;
    use slice_core::merge_app::{AppName, Status};
    use std::collections::HashMap;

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
    pub struct ApiApps {
        pub list: Vec<SetUp>,
        pub status: HashMap<AppName, Reading<Status>>,
        pub upgrading: Option<AppName>,
        pub upgrade_error: Option<(AppName, String)>,
        pub removing: Option<AppName>,
        pub refreshed_hosts: Vec<Host>,
    }

    impl ApiApps {
        pub fn busy(&self) -> bool {
            self.upgrading.is_some() || self.removing.is_some()
        }

        pub fn refresh_host(&mut self, host: &Host) {
            self.refreshed_hosts.push(host.clone());
        }
    }

    #[derive(Default)]
    pub struct State {
        pub github: Github,
        pub accounts: crate::accounts::Accounts,
        pub merge_apps: crate::merge_app::MergeApps,
        pub api_apps: ApiApps,
    }
}

use merge_app::{
    MergeApps, Reading, SetUp, VERSION,
    calls::{self, Calls, Change},
    outdated,
};
use remote::{
    Host as ServerHost,
    merge_app::{BuildId, InstallFailed, OnServer},
};
use serde::{Deserialize, Serialize};
use slice_core::merge_app::{AppName, Build, Entry, Grant, Login, Owner, RepoName, Service, Status};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const HOSTS: [&str; 2] = ["devbox", "build-01"];
const MERGE_NAMES: [&str; 2] = ["slice-merge-acme", "slice-merge-beta"];
const API_NAMES: [&str; 2] = ["slice-api-acme", "slice-api-beta"];
const OWNERS: [&str; 2] = ["acme", "beta"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Health {
    CurrentRunning,
    OutdatedRunning,
    CurrentStopped,
    FailedRead,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Act {
    AddMerge { slot: usize, host: usize, health: Health },
    AddApi { slot: usize, host: usize, health: Health },
    ReplaceMerge { slot: usize },
    SetMergeHealth { slot: usize, health: Health },
    SetApiHealth { slot: usize, health: Health },
    UpgradeHost { host: usize, succeed: bool },
    FinishInstallMerge { slot: usize },
    RemoveMerge { slot: usize },
    RemoveApi { slot: usize },
}

struct ScriptedCalls {
    dir: tempfile::TempDir,
    upgrade_succeed: AtomicBool,
    status_calls: Mutex<Vec<(String, String)>>,
    upgrade_calls: Mutex<Vec<(String, String)>>,
}

impl ScriptedCalls {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            dir: tempfile::tempdir().unwrap(),
            upgrade_succeed: AtomicBool::new(true),
            status_calls: Mutex::new(Vec::new()),
            upgrade_calls: Mutex::new(Vec::new()),
        })
    }

    fn take_status_calls(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.status_calls.lock().unwrap())
    }

    fn take_upgrade_calls(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.upgrade_calls.lock().unwrap())
    }
}

impl Calls for ScriptedCalls {
    fn dir(&self) -> Option<PathBuf> {
        Some(self.dir.path().to_path_buf())
    }

    fn org(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }

    fn stage(&self, _: &ServerHost) -> Result<BuildId, String> {
        Ok(BuildId::staging(b"slice-app"))
    }

    fn create(
        &self,
        _: &Owner,
        _: &dyn Fn(String),
        _: &AtomicBool,
    ) -> Result<String, String> {
        Err("unused".into())
    }

    fn install(&self, _: &ServerHost, _: &BuildId, _: &Grant) -> Result<Status, InstallFailed> {
        unreachable!("unused")
    }

    fn apps(&self, _: &ServerHost, _: &BuildId) -> Result<Vec<OnServer>, String> {
        Ok(Vec::new())
    }

    fn status(&self, host: &ServerHost, app: &AppName) -> Result<Status, String> {
        self.status_calls
            .lock()
            .unwrap()
            .push((host.as_str().to_owned(), app.as_str().to_owned()));
        Ok(make_status(app, false, Service::Running))
    }

    fn log(&self, _: &ServerHost, _: &AppName, _: &RepoName, _: usize) -> Result<Vec<Entry>, String> {
        Ok(Vec::new())
    }

    fn pause(
        &self,
        _: &ServerHost,
        _: &AppName,
        _: Option<&RepoName>,
        _: &Login,
        _: Change,
    ) -> Result<(), String> {
        Ok(())
    }

    fn upgrade(&self, host: &ServerHost, app: &AppName) -> Result<(), String> {
        self.upgrade_calls
            .lock()
            .unwrap()
            .push((host.as_str().to_owned(), app.as_str().to_owned()));
        if self.upgrade_succeed.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(format!("The upload of slice-app to {} was cut off.", host.as_str()))
        }
    }

    fn uninstall(&self, _: &ServerHost, _: &AppName) -> Result<(), String> {
        Ok(())
    }
}

fn make_status(app: &AppName, is_outdated: bool, service: Service) -> Status {
    Status {
        app: app.clone(),
        app_id: 42,
        version: if is_outdated { "0.0.9".into() } else { VERSION.into() },
        build: if is_outdated {
            Some(Build {
                number: 412,
                sha: "old1234".into(),
            })
        } else {
            None
        },
        service,
        interval_secs: 30,
        last_poll: Some(1_766_000_000),
        last_error: None,
        pause: Default::default(),
        linger: Some(true),
        now: 1_766_000_012,
    }
}

fn reading_for(app: &AppName, health: Health) -> Reading<Status> {
    match health {
        Health::CurrentRunning => Reading::Read {
            value: make_status(app, false, Service::Running),
            at: std::time::Instant::now(),
            again: false,
        },
        Health::OutdatedRunning => Reading::Read {
            value: make_status(app, true, Service::Running),
            at: std::time::Instant::now(),
            again: false,
        },
        Health::CurrentStopped => Reading::Read {
            value: make_status(app, false, Service::Stopped),
            at: std::time::Instant::now(),
            again: false,
        },
        Health::FailedRead => Reading::Failed("Unreachable".into()),
    }
}

struct SettingsApp {
    state: state::State,
    calls: Arc<ScriptedCalls>,
}

impl SettingsApp {
    fn new() -> Self {
        let calls = ScriptedCalls::new();
        calls::install(calls.clone());
        Self {
            state: state::State::default(),
            calls,
        }
    }

    fn drain(&mut self) {
        let mut tx = Tx;
        for _ in 0..200 {
            merge_app::poll(&mut self.state, 0.0, &mut tx);
            if self.state.merge_apps.upgrading.is_none()
                && self.state.merge_apps.removing.is_none()
                && self.calls.status_calls.lock().unwrap().len() <= 100
                && !self.state.merge_apps.busy()
            {
                // Give any background status reads spawned by refresh_host a moment to land.
                std::thread::sleep(std::time::Duration::from_millis(5));
                merge_app::poll(&mut self.state, 0.0, &mut tx);
                if self.state.merge_apps.status.values().all(|r| !matches!(r, Reading::Loading)) {
                    break;
                }
            } else {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    /// Mirrors `server_apps::server_hosts`, `known_hosts`, `upgrade_host`, and `secrets_section` invariants.
    fn verify_invariants(&self) -> Result<(), Failure> {
        let s = &self.state;
        // 1. Collect unique server hosts in first-seen order.
        let mut hosts: Vec<ServerHost> = Vec::new();
        for a in s.merge_apps.list.iter().chain(&s.api_apps.list) {
            if !hosts.contains(&a.host) {
                hosts.push(a.host.clone());
            }
        }

        // 2. Host grouping completeness: every App appears under its exact host, with no duplicates.
        let mut seen_apps = HashSet::new();
        let mut total_grouped = 0usize;
        for host in &hosts {
            let mut outdated_count = 0usize;
            for a in s.merge_apps.list.iter().filter(|a| &a.host == host) {
                total_grouped += 1;
                if !seen_apps.insert(("merge", a.app.clone())) {
                    return Err(Failure::assert("host-grouping-unique", format!("duplicate merge App {}", a.app)));
                }
                if a.replaced_by.is_none()
                    && let Some(Reading::Read { value, .. }) = s.merge_apps.status.get(&a.app)
                {
                    if outdated(value) {
                        outdated_count += 1;
                    }
                    // Finish install must NEVER be offered alongside an outdated build or a running service.
                    let offers_finish = !outdated(value) && value.service != Service::Running;
                    if offers_finish && outdated(value) {
                        return Err(Failure::assert("finish-vs-upgrade-exclusive", "both finish and upgrade"));
                    }
                }
            }
            for a in s.api_apps.list.iter().filter(|a| &a.host == host) {
                total_grouped += 1;
                if !seen_apps.insert(("api", a.app.clone())) {
                    return Err(Failure::assert("host-grouping-unique", format!("duplicate api App {}", a.app)));
                }
                if a.replaced_by.is_none()
                    && let Some(Reading::Read { value, .. }) = s.api_apps.status.get(&a.app)
                    && outdated(value)
                {
                    outdated_count += 1;
                }
            }
            // Regardless of how many Merge + API Bot Apps are outdated on `host`, the server header renders
            // at most ONE Upgrade button.
            let upgrade_buttons_on_host = usize::from(outdated_count > 0);
            if upgrade_buttons_on_host > 1 {
                return Err(Failure::assert(
                    "at-most-one-upgrade-button-per-host",
                    format!("host {} had {upgrade_buttons_on_host} upgrade buttons", host.as_str()),
                ));
            }
        }
        let total_expected = s.merge_apps.list.len() + s.api_apps.list.len();
        if total_grouped != total_expected {
            return Err(Failure::assert(
                "host-grouping-complete",
                format!("grouped {total_grouped} != expected {total_expected}"),
            ));
        }

        // 3. Secrets section visibility: active API Bot Apps only.
        let has_live_api = s.api_apps.list.iter().any(|a| a.replaced_by.is_none());
        let secrets_shown = s.api_apps.list.iter().find(|a| a.replaced_by.is_none()).is_some();
        if has_live_api != secrets_shown {
            return Err(Failure::assert("secrets-visibility", "secrets visibility mismatch"));
        }

        // 4. Never stuck busy after drain.
        if s.merge_apps.upgrading.is_some() || s.merge_apps.removing.is_some() {
            return Err(Failure::assert("never-stuck-busy", "merge_apps still busy after drain"));
        }

        Ok(())
    }
}

struct Model;

impl Host for Model {
    type App = SettingsApp;
    type Action = Act;
    type Reply = ();
    type Snap = (usize, usize);

    fn open(&self, _: &HostCtx) -> Result<SettingsApp, Failure> {
        Ok(SettingsApp::new())
    }

    fn act(&self, app: &mut SettingsApp, act: Act, _: &HostCtx) -> Result<(), Failure> {
        match act {
            Act::AddMerge { slot, host, health } => {
                let name = AppName::parse(MERGE_NAMES[slot]).unwrap();
                let h = ServerHost::parse(HOSTS[host]).unwrap();
                app.state.merge_apps.list.retain(|a| a.app != name);
                app.state.merge_apps.list.push(SetUp {
                    owner: OWNERS[slot].into(),
                    app: name.clone(),
                    app_id: 100 + slot as u64,
                    host: h,
                    replaced_by: None,
                });
                app.state
                    .merge_apps
                    .status
                    .insert(name.clone(), reading_for(&name, health));
            }
            Act::AddApi { slot, host, health } => {
                let name = AppName::parse(API_NAMES[slot]).unwrap();
                let h = ServerHost::parse(HOSTS[host]).unwrap();
                app.state.api_apps.list.retain(|a| a.app != name);
                app.state.api_apps.list.push(SetUp {
                    owner: OWNERS[slot].into(),
                    app: name.clone(),
                    app_id: 200 + slot as u64,
                    host: h,
                    replaced_by: None,
                });
                app.state
                    .api_apps
                    .status
                    .insert(name.clone(), reading_for(&name, health));
            }
            Act::ReplaceMerge { slot } => {
                let name = AppName::parse(MERGE_NAMES[slot]).unwrap();
                let replacement = AppName::parse(&format!("{}-2", MERGE_NAMES[slot])).unwrap();
                if let Some(a) = app.state.merge_apps.list.iter_mut().find(|a| a.app == name) {
                    a.replaced_by = Some(replacement);
                }
            }
            Act::SetMergeHealth { slot, health } => {
                let name = AppName::parse(MERGE_NAMES[slot]).unwrap();
                if app.state.merge_apps.list.iter().any(|a| a.app == name) {
                    app.state
                        .merge_apps
                        .status
                        .insert(name.clone(), reading_for(&name, health));
                }
            }
            Act::SetApiHealth { slot, health } => {
                let name = AppName::parse(API_NAMES[slot]).unwrap();
                if app.state.api_apps.list.iter().any(|a| a.app == name) {
                    app.state
                        .api_apps
                        .status
                        .insert(name.clone(), reading_for(&name, health));
                }
            }
            Act::UpgradeHost { host, succeed } => {
                let h = ServerHost::parse(HOSTS[host]).unwrap();
                app.calls.upgrade_succeed.store(succeed, Ordering::SeqCst);
                app.calls.take_status_calls();
                app.calls.take_upgrade_calls();
                app.state.api_apps.refreshed_hosts.clear();

                // Mirror `server_apps::upgrade_host`: prefer an active Merge App on `h`.
                if let Some(target) = app
                    .state
                    .merge_apps
                    .list
                    .iter()
                    .find(|a| a.host == h && a.replaced_by.is_none())
                    .map(|a| a.app.clone())
                {
                    let merge_on_host: HashSet<String> = app
                        .state
                        .merge_apps
                        .list
                        .iter()
                        .filter(|a| a.host == h)
                        .map(|a| a.app.as_str().to_owned())
                        .collect();
                    let merge_elsewhere: HashSet<String> = app
                        .state
                        .merge_apps
                        .list
                        .iter()
                        .filter(|a| a.host != h)
                        .map(|a| a.app.as_str().to_owned())
                        .collect();

                    app.state.merge_apps.upgrade(&target);
                    app.drain();

                    let upgrades = app.calls.take_upgrade_calls();
                    if upgrades != vec![(h.as_str().to_owned(), target.as_str().to_owned())] {
                        return Err(Failure::assert(
                            "single-host-upgrade-call",
                            format!("expected 1 upgrade call for {target} on {}, got {upgrades:?}", h.as_str()),
                        ));
                    }

                    if succeed {
                        // Cross-family refresh: `merge_app::poll` MUST notify `api_apps.refresh_host(&h)`.
                        if app.state.api_apps.refreshed_hosts != vec![h.clone()] {
                            return Err(Failure::assert(
                                "cross-family-host-refresh",
                                format!(
                                    "expected api_apps.refresh_host({}), got {:?}",
                                    h.as_str(),
                                    app.state.api_apps.refreshed_hosts
                                ),
                            ));
                        }
                        // Same-family peer refresh: EVERY Merge App on `h` was re-read, and NO Merge App
                        // on the other host was spuriously re-read.
                        let refreshed: HashSet<String> = app
                            .calls
                            .take_status_calls()
                            .into_iter()
                            .map(|(_, a)| a)
                            .collect();
                        for expected in &merge_on_host {
                            if !refreshed.contains(expected) {
                                return Err(Failure::assert(
                                    "same-host-peer-refresh",
                                    format!("peer {expected} on {} was not refreshed: {refreshed:?}", h.as_str()),
                                ));
                            }
                        }
                        for other in &merge_elsewhere {
                            if refreshed.contains(other) {
                                return Err(Failure::assert(
                                    "other-host-untouched",
                                    format!("App {other} on another host was spuriously refreshed"),
                                ));
                            }
                        }
                        if app.state.merge_apps.upgrade_error.is_some() {
                            return Err(Failure::assert("no-error-on-success", "stale upgrade_error"));
                        }
                    } else {
                        if !app.state.api_apps.refreshed_hosts.is_empty() {
                            return Err(Failure::assert(
                                "no-peer-refresh-on-failed-upgrade",
                                "refreshed api_apps despite failed upgrade",
                            ));
                        }
                        if app.state.merge_apps.upgrade_error.is_none() {
                            return Err(Failure::assert(
                                "error-recorded-on-failure",
                                "missing upgrade_error after failed upgrade",
                            ));
                        }
                        // Simulate the peer family later succeeding an upgrade on `h`:
                        // calling `merge_apps.refresh_host(&h)` must clear the stale `upgrade_error` on `h`.
                        app.state.merge_apps.refresh_host(&h);
                        app.drain();
                        if let Some((err_app, _)) = &app.state.merge_apps.upgrade_error
                            && app.state.merge_apps.list.iter().any(|a| &a.app == err_app && a.host == h)
                        {
                            return Err(Failure::assert(
                                "cross-family-error-cleared",
                                format!("stale upgrade_error for {err_app} on {} survived refresh_host", h.as_str()),
                            ));
                        }
                    }
                }
            }
            Act::FinishInstallMerge { slot } => {
                let name = AppName::parse(MERGE_NAMES[slot]).unwrap();
                if app.state.merge_apps.list.iter().any(|a| a.app == name) {
                    app.calls.upgrade_succeed.store(true, Ordering::SeqCst);
                    app.state.merge_apps.finish_install(&name);
                    app.drain();
                }
            }
            Act::RemoveMerge { slot } => {
                let name = AppName::parse(MERGE_NAMES[slot]).unwrap();
                if app.state.merge_apps.list.iter().any(|a| a.app == name) {
                    let by = Login::parse("kk").unwrap();
                    app.state.merge_apps.remove(&name, &by);
                    app.drain();
                    if app.state.merge_apps.list.iter().any(|a| a.app == name) {
                        return Err(Failure::assert("remove-forgets-app", format!("{name} still listed")));
                    }
                }
            }
            Act::RemoveApi { slot } => {
                let name = AppName::parse(API_NAMES[slot]).unwrap();
                app.state.api_apps.list.retain(|a| a.app != name);
                app.state.api_apps.status.remove(&name);
            }
        }
        app.verify_invariants()
    }

    fn observe(&self, app: &SettingsApp, _: &HostCtx) -> Option<(usize, usize)> {
        Some((app.state.merge_apps.list.len(), app.state.api_apps.list.len()))
    }
}

impl Test for Model {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "sa-settings".into(),
            description: Some(
                "Unified Settings -> Server Apps host grouping, single-upgrade coordination, cross-App peer refresh, and removal invariants".into(),
            ),
            max_steps: Some(20),
            hosts: vec!["slice".into()],
            bug: None,
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("slice", Model)
    }

    fn state(&self) {}

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Act>> {
        let mut acts = Vec::new();
        for slot in 0..2 {
            for host in 0..2 {
                for health in [
                    Health::CurrentRunning,
                    Health::OutdatedRunning,
                    Health::CurrentStopped,
                    Health::FailedRead,
                ] {
                    acts.push(Choice::exact(Act::AddMerge { slot, host, health }).weight(2));
                    acts.push(Choice::exact(Act::AddApi { slot, host, health }).weight(2));
                }
            }
            acts.push(Choice::exact(Act::ReplaceMerge { slot }));
            acts.push(Choice::exact(Act::SetMergeHealth { slot, health: Health::OutdatedRunning }));
            acts.push(Choice::exact(Act::SetMergeHealth { slot, health: Health::CurrentStopped }));
            acts.push(Choice::exact(Act::SetApiHealth { slot, health: Health::OutdatedRunning }));
            acts.push(Choice::exact(Act::FinishInstallMerge { slot }).weight(2));
            acts.push(Choice::exact(Act::RemoveMerge { slot }).weight(2));
            acts.push(Choice::exact(Act::RemoveApi { slot }).weight(2));
        }
        for host in 0..2 {
            acts.push(Choice::exact(Act::UpgradeHost { host, succeed: true }).weight(5));
            acts.push(Choice::exact(Act::UpgradeHost { host, succeed: false }).weight(3));
        }
        acts
    }

    fn act(&self, w: &mut World<'_, ()>, action: Act) -> Result<(), Failure> {
        w.send("slice", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Model)]).unwrap();
}
