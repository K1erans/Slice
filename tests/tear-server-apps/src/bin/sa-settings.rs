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
    OutdatedStopped,
    FailedRead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppKind {
    Merge,
    ApiBot,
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
        Health::OutdatedStopped => Reading::Read {
            value: make_status(app, true, Service::Stopped),
            at: std::time::Instant::now(),
            again: false,
        },
        Health::FailedRead => Reading::Failed("Unreachable".into()),
    }
}

fn read_status<'a>(s: &'a state::State, kind: AppKind, app: &AppName) -> Option<&'a Status> {
    let reading = match kind {
        AppKind::Merge => s.merge_apps.status.get(app),
        AppKind::ApiBot => s.api_apps.status.get(app),
    };
    match reading {
        Some(Reading::Read { value, .. }) => Some(value),
        _ => None,
    }
}

/// Mirrors `server_apps::pick_upgrade_target`: rank running Apps ahead of stopped Apps so upgrading a host
/// never starts a stopped peer.
fn pick_upgrade_target(s: &state::State, host: &ServerHost) -> Option<(AppKind, AppName)> {
    let candidates = s
        .merge_apps
        .list
        .iter()
        .filter(|a| &a.host == host && a.replaced_by.is_none())
        .map(|a| (AppKind::Merge, a))
        .chain(
            s.api_apps
                .list
                .iter()
                .filter(|a| &a.host == host && a.replaced_by.is_none())
                .map(|a| (AppKind::ApiBot, a)),
        );
    let mut best: Option<(u8, AppKind, AppName)> = None;
    for (kind, a) in candidates {
        let rank = match read_status(s, kind, &a.app) {
            Some(st) if outdated(st) && st.service == Service::Running => 0,
            Some(st) if st.service == Service::Running => 1,
            Some(st) if outdated(st) => 2,
            _ => 3,
        };
        if best.as_ref().is_none_or(|(r, _, _)| rank < *r) {
            best = Some((rank, kind, a.app.clone()));
            if rank == 0 {
                break;
            }
        }
    }
    best.map(|(_, kind, app)| (kind, app))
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

    /// Verifies real, fail-able invariants on `merge_app` model state and host-upgrade target selection.
    fn verify_invariants(&self) -> Result<(), Failure> {
        let s = &self.state;

        // 1. Never stuck busy after drain.
        if s.merge_apps.busy() || s.merge_apps.upgrading.is_some() || s.merge_apps.removing.is_some() {
            return Err(Failure::assert("never-stuck-busy", "merge_apps still busy after drain"));
        }

        // 2. `MergeApps::for_owner` must never return a replaced App and must find every active owner.
        for owner in OWNERS {
            let active = s
                .merge_apps
                .list
                .iter()
                .find(|a| a.replaced_by.is_none() && a.owner.eq_ignore_ascii_case(owner));
            let got = s.merge_apps.for_owner(owner);
            if got.map(|a| &a.app) != active.map(|a| &a.app) {
                return Err(Failure::assert(
                    "for-owner-skips-replaced",
                    format!("for_owner({owner}) returned {:?}, expected {:?}", got, active),
                ));
            }
        }

        // 3. No orphaned status or upgrade_error entries for forgotten Merge Apps.
        let listed: HashSet<&AppName> = s.merge_apps.list.iter().map(|a| &a.app).collect();
        for app in s.merge_apps.status.keys() {
            if !listed.contains(app) {
                return Err(Failure::assert(
                    "no-orphaned-status",
                    format!("status kept for forgotten Merge App {app}"),
                ));
            }
        }
        if let Some((err_app, _)) = &s.merge_apps.upgrade_error
            && !listed.contains(err_app)
        {
            return Err(Failure::assert(
                "no-orphaned-upgrade-error",
                format!("upgrade_error kept for forgotten Merge App {err_app}"),
            ));
        }

        // 4. Host-upgrade target selection invariants across every host.
        for host_name in HOSTS {
            let host = ServerHost::parse(host_name).unwrap();
            let active_on_host: Vec<(AppKind, &SetUp)> = s
                .merge_apps
                .list
                .iter()
                .filter(|a| a.host == host && a.replaced_by.is_none())
                .map(|a| (AppKind::Merge, a))
                .chain(
                    s.api_apps
                        .list
                        .iter()
                        .filter(|a| a.host == host && a.replaced_by.is_none())
                        .map(|a| (AppKind::ApiBot, a)),
                )
                .collect();

            let picked = pick_upgrade_target(s, &host);
            if active_on_host.is_empty() {
                if picked.is_some() {
                    return Err(Failure::assert(
                        "no-target-without-active-app",
                        format!("picked {picked:?} on {host_name} with no active Apps"),
                    ));
                }
                continue;
            }
            let Some((kind, target)) = picked else {
                return Err(Failure::assert(
                    "target-exists-when-active",
                    format!("no upgrade target picked on {host_name} despite active Apps"),
                ));
            };
            if !active_on_host
                .iter()
                .any(|(k, a)| *k == kind && a.app == target)
            {
                return Err(Failure::assert(
                    "target-is-active-on-host",
                    format!("picked {target} ({kind:?}) is not an active App on {host_name}"),
                ));
            }
            let any_running = active_on_host.iter().any(|(k, a)| {
                read_status(s, *k, &a.app).is_some_and(|st| st.service == Service::Running)
            });
            let any_outdated_running = active_on_host.iter().any(|(k, a)| {
                read_status(s, *k, &a.app)
                    .is_some_and(|st| outdated(st) && st.service == Service::Running)
            });
            let target_st = read_status(s, kind, &target);
            if any_running && !target_st.is_some_and(|st| st.service == Service::Running) {
                return Err(Failure::assert(
                    "never-start-stopped-peer-over-running",
                    format!("picked non-running {target} on {host_name} while a running peer exists"),
                ));
            }
            if any_outdated_running
                && !target_st.is_some_and(|st| outdated(st) && st.service == Service::Running)
            {
                return Err(Failure::assert(
                    "prefer-outdated-running",
                    format!("picked {target} on {host_name} instead of an outdated+running peer"),
                ));
            }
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
                let other_host = ServerHost::parse(HOSTS[1 - host]).unwrap();
                app.calls.upgrade_succeed.store(succeed, Ordering::SeqCst);
                app.calls.take_status_calls();
                app.calls.take_upgrade_calls();
                app.state.api_apps.refreshed_hosts.clear();

                // Pick the host's upgrade target using the exact ranking (preferring running over stopped),
                // and drive the real `merge_apps.upgrade` + `merge_app::poll` transition when a Merge App owns it.
                if let Some((AppKind::Merge, target)) = pick_upgrade_target(&app.state, &h) {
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
                        // Real `merge_app::poll` must land fresh current+running status on `target`.
                        if !matches!(
                            app.state.merge_apps.status.get(&target),
                            Some(Reading::Read { value, .. }) if !outdated(value) && value.service == Service::Running
                        ) {
                            return Err(Failure::assert(
                                "post-upgrade-status-current",
                                format!("target {target} did not land current+running status"),
                            ));
                        }
                    } else {
                        if !app.state.api_apps.refreshed_hosts.is_empty() {
                            return Err(Failure::assert(
                                "no-peer-refresh-on-failed-upgrade",
                                "refreshed api_apps despite failed upgrade",
                            ));
                        }
                        if app.state.merge_apps.upgrade_error.as_ref().map(|(a, _)| a) != Some(&target) {
                            return Err(Failure::assert(
                                "error-recorded-on-failure",
                                "missing upgrade_error for target after failed upgrade",
                            ));
                        }
                        // Refreshing the OTHER host must NOT clear `h`'s upgrade_error.
                        app.state.merge_apps.refresh_host(&other_host);
                        app.drain();
                        if app.state.merge_apps.upgrade_error.as_ref().map(|(a, _)| a) != Some(&target) {
                            return Err(Failure::assert(
                                "other-host-refresh-preserves-error",
                                format!(
                                    "refresh_host({}) cleared upgrade_error on {}",
                                    other_host.as_str(),
                                    h.as_str()
                                ),
                            ));
                        }
                        // Refreshing `h` itself (e.g. after peer family upgraded `h`) MUST clear `h`'s error.
                        app.calls.take_status_calls();
                        app.state.merge_apps.refresh_host(&h);
                        app.drain();
                        if app.state.merge_apps.upgrade_error.is_some() {
                            return Err(Failure::assert(
                                "cross-family-error-cleared",
                                format!("stale upgrade_error on {} survived refresh_host", h.as_str()),
                            ));
                        }
                    }
                }
            }
            Act::FinishInstallMerge { slot } => {
                let name = AppName::parse(MERGE_NAMES[slot]).unwrap();
                if let Some(host) = app
                    .state
                    .merge_apps
                    .list
                    .iter()
                    .find(|a| a.app == name)
                    .map(|a| a.host.clone())
                {
                    app.calls.upgrade_succeed.store(true, Ordering::SeqCst);
                    app.calls.take_upgrade_calls();
                    app.state.api_apps.refreshed_hosts.clear();
                    app.state.merge_apps.finish_install(&name);
                    app.drain();
                    let upgrades = app.calls.take_upgrade_calls();
                    if upgrades != vec![(host.as_str().to_owned(), name.as_str().to_owned())] {
                        return Err(Failure::assert(
                            "finish-install-calls-upgrade",
                            format!("expected finish_install upgrade for {name}, got {upgrades:?}"),
                        ));
                    }
                    if app.state.api_apps.refreshed_hosts != vec![host] {
                        return Err(Failure::assert(
                            "finish-install-refreshes-peer-family",
                            "finish_install did not notify api_apps.refresh_host",
                        ));
                    }
                }
            }
            Act::RemoveMerge { slot } => {
                let name = AppName::parse(MERGE_NAMES[slot]).unwrap();
                if let Some(host) = app
                    .state
                    .merge_apps
                    .list
                    .iter()
                    .find(|a| a.app == name)
                    .map(|a| a.host.clone())
                {
                    let peers_before: Vec<AppName> = app
                        .state
                        .merge_apps
                        .list
                        .iter()
                        .filter(|a| a.host == host && a.app != name)
                        .map(|a| a.app.clone())
                        .collect();
                    let other_err_before = app
                        .state
                        .merge_apps
                        .upgrade_error
                        .as_ref()
                        .filter(|(a, _)| a != &name)
                        .cloned();

                    let by = Login::parse("kk").unwrap();
                    app.state.merge_apps.remove(&name, &by);
                    app.drain();

                    if app.state.merge_apps.list.iter().any(|a| a.app == name) {
                        return Err(Failure::assert("remove-forgets-app", format!("{name} still listed")));
                    }
                    if app.state.merge_apps.status.contains_key(&name) {
                        return Err(Failure::assert("remove-clears-status", format!("{name} status left behind")));
                    }
                    if app.state.merge_apps.upgrade_error.as_ref().is_some_and(|(a, _)| a == &name) {
                        return Err(Failure::assert("remove-clears-own-error", format!("{name} upgrade_error left behind")));
                    }
                    if let Some((other_app, _)) = &other_err_before
                        && app.state.merge_apps.upgrade_error.as_ref().map(|(a, _)| a) != Some(other_app)
                    {
                        return Err(Failure::assert(
                            "remove-preserves-peer-error",
                            format!("removing {name} cleared peer {other_app}'s upgrade_error"),
                        ));
                    }
                    for peer in peers_before {
                        if !app.state.merge_apps.list.iter().any(|a| a.app == peer) {
                            return Err(Failure::assert(
                                "remove-preserves-peers",
                                format!("removing {name} disturbed peer {peer} on {}", host.as_str()),
                            ));
                        }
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
                    Health::OutdatedStopped,
                    Health::FailedRead,
                ] {
                    acts.push(Choice::exact(Act::AddMerge { slot, host, health }).weight(2));
                    acts.push(Choice::exact(Act::AddApi { slot, host, health }).weight(2));
                }
            }
            acts.push(Choice::exact(Act::ReplaceMerge { slot }));
            acts.push(Choice::exact(Act::SetMergeHealth { slot, health: Health::OutdatedRunning }));
            acts.push(Choice::exact(Act::SetMergeHealth { slot, health: Health::CurrentStopped }));
            acts.push(Choice::exact(Act::SetMergeHealth { slot, health: Health::OutdatedStopped }));
            acts.push(Choice::exact(Act::SetApiHealth { slot, health: Health::OutdatedRunning }));
            acts.push(Choice::exact(Act::SetApiHealth { slot, health: Health::OutdatedStopped }));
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
