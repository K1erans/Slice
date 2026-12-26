//! The API Bot Apps (`slice-api`) this Slice set up: creating one on GitHub with least-privilege permissions
//! (`contents: read`, `issues: write`, `metadata: read`), deploying it to a server over SSH, reading its status,
//! exported alerts/warnings/org-registry state, secrets list, and logs, pausing repos or individual APIs,
//! confirming >50% OpenAPI drops, piping `auth_env` secrets over SSH stdin, and upgrading/removing it.
//!
//! At `State.api_apps` (app-level, preserved across repository switches just like `State.merge_apps`).
//! Persisted in `<config dir>/api-apps.json`.

use crate::merge_app::{Reading, SetUp, Setup, Step, drain_readings, reading};
use crate::remote::Host;
use crate::remote::api_app::{self, ApiLogEntry, ExportedState};
use crate::state::State;
use serde_json::json;
use slice_core::merge_app::{
    AppName, Callback, Grant, Login, Owner, RepoName, Secret, Status, form_page_for_manifest,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// File in Slice's config folder listing the API Bot Apps this Slice set up.
pub const FILE: &str = "api-apps.json";

/// State of every API Bot App this Slice set up, at `State.api_apps`.
#[derive(Default)]
pub struct ApiApps {
    pub list: Vec<SetUp>,
    pub status: HashMap<AppName, Reading<Status>>,
    pub exports: HashMap<AppName, Reading<ExportedState>>,
    pub secrets: HashMap<AppName, Reading<Vec<String>>>,
    pub logs: HashMap<(AppName, String), Reading<Vec<ApiLogEntry>>>,
    /// Per-API paused set tracked locally after pause/resume calls.
    pub paused_apis: HashMap<AppName, HashSet<String>>,
    pub sending: bool,
    pub send_error: Option<String>,
    pub secret_notice: Option<String>,
    pub upgrading: Option<AppName>,
    upgraded_host: Option<Host>,
    pub upgrade_error: Option<(AppName, String)>,
    pub removing: Option<AppName>,
    pub remove_error: Option<(AppName, String)>,
    pub removed: Option<SetUp>,
    pub setup: Option<Setup>,
    pub store_error: Option<String>,
    work: Work,
}

type LogJobs = HashMap<(AppName, String), JoinHandle<Result<Vec<ApiLogEntry>, String>>>;
type SendJob = (AppName, JoinHandle<Result<Option<String>, String>>);

#[derive(Default)]
struct Work {
    status: HashMap<AppName, JoinHandle<Result<Status, String>>>,
    exports: HashMap<AppName, JoinHandle<Result<ExportedState, String>>>,
    secrets: HashMap<AppName, JoinHandle<Result<Vec<String>, String>>>,
    logs: LogJobs,
    send: Option<SendJob>,
    upgrade: Option<JoinHandle<Result<Status, String>>>,
    remove: Option<JoinHandle<Result<(), String>>>,
    setup: Option<(Receiver<SetupEvent>, Arc<AtomicBool>)>,
}

enum SetupEvent {
    Creating(String),
    Deploying,
    Done(SetUp, Box<Status>),
    Unfinished {
        app: SetUp,
        error: String,
        key_saved: bool,
    },
    Failed(String),
}

impl ApiApps {
    pub fn load() -> Self {
        let mut apps = Self::default();
        if cfg!(test) {
            return apps;
        }
        let Some(path) = store_path() else {
            return apps;
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Vec<SetUp>>(&text) {
                Ok(list) => apps.list = list,
                Err(_) => {
                    apps.store_error = Some(format!(
                        "Slice couldn't read {} (the file looks damaged).",
                        path.display()
                    ));
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                apps.store_error = Some(format!("Slice couldn't read {}: {e}", path.display()));
            }
        }
        apps
    }

    fn save(&mut self) -> Result<(), String> {
        if cfg!(test) {
            return Ok(());
        }
        let Some(path) = store_path() else {
            return Err("No config folder available to save API Bot Apps.".into());
        };
        let bytes = serde_json::to_vec_pretty(&self.list).map_err(|e| e.to_string())?;
        crate::private_file::write(&path, &bytes)
            .map_err(|e| format!("Couldn't save {}: {e}", path.display()))?;
        self.store_error = None;
        Ok(())
    }

    /// Active (non-replaced) API Bot App serving `owner` (case-insensitive).
    pub fn for_owner(&self, owner: &str) -> Option<&SetUp> {
        self.list
            .iter()
            .find(|a| a.replaced_by.is_none() && a.owner.eq_ignore_ascii_case(owner))
    }

    pub fn busy(&self) -> bool {
        self.upgrading.is_some()
            || self.removing.is_some()
            || matches!(
                self.setup,
                Some(Setup {
                    step: Step::Preparing | Step::Creating { .. } | Step::Deploying,
                    ..
                })
            )
    }

    fn host(&self, app: &AppName) -> Option<Host> {
        self.list
            .iter()
            .find(|a| &a.app == app)
            .map(|a| a.host.clone())
    }

    /// Refreshes status, exported alerts/org state, and server secret names for `app`.
    pub fn refresh(&mut self, app: &AppName) {
        if cfg!(test) {
            return;
        }
        let Some(host) = self.host(app) else { return };
        if !self.work.status.contains_key(app) {
            reading(&mut self.status, app.clone());
            let (h, a) = (host.clone(), app.clone());
            self.work
                .status
                .insert(app.clone(), std::thread::spawn(move || api_app::status(&h, &a)));
        }
        if !self.work.exports.contains_key(app) {
            reading(&mut self.exports, app.clone());
            let (h, a) = (host.clone(), app.clone());
            self.work
                .exports
                .insert(app.clone(), std::thread::spawn(move || api_app::export(&h, &a)));
        }
        if !self.work.secrets.contains_key(app) {
            reading(&mut self.secrets, app.clone());
            let (h, a) = (host, app.clone());
            self.work.secrets.insert(
                app.clone(),
                std::thread::spawn(move || api_app::secret_list(&h, &a)),
            );
        }
    }

    /// Refreshes every API Bot App installed on `host` (e.g. after a shared `slice-app` upgrade)
    /// and clears any stale upgrade error for an App on that host.
    pub fn refresh_host(&mut self, host: &Host) {
        if let Some((err_app, _)) = &self.upgrade_error
            && self.host(err_app).as_ref() == Some(host)
        {
            self.upgrade_error = None;
        }
        let apps: Vec<AppName> = self
            .list
            .iter()
            .filter(|a| &a.host == host)
            .map(|a| a.app.clone())
            .collect();
        for app in apps {
            self.refresh(&app);
        }
    }

    /// Runs `slice-api poll-once` on the server and updates the exported state immediately.
    pub fn poll_now(&mut self, app: &AppName) {
        if cfg!(test) || self.work.exports.contains_key(app) {
            return;
        }
        let Some(host) = self.host(app) else { return };
        reading(&mut self.exports, app.clone());
        let (h, a) = (host, app.clone());
        self.work.exports.insert(
            app.clone(),
            std::thread::spawn(move || api_app::poll_once(&h, &a)),
        );
    }

    pub fn read_log(&mut self, app: &AppName, repo: &str) {
        if cfg!(test) {
            return;
        }
        let Some(host) = self.host(app) else { return };
        let key = (app.clone(), repo.to_string());
        if self.work.logs.contains_key(&key) {
            return;
        }
        reading(&mut self.logs, key.clone());
        let parsed = RepoName::parse(repo).ok();
        let a = app.clone();
        self.work.logs.insert(
            key,
            std::thread::spawn(move || api_app::log(&host, &a, parsed.as_ref(), 200)),
        );
    }

    pub fn pause(&mut self, app: &AppName, repo: Option<&str>, by: &str) {
        let repo = repo.map(str::to_string);
        let by = by.to_string();
        self.send_action(app, move |host, a| {
            let login = Login::parse(&by)?;
            let r = repo.as_deref().map(RepoName::parse).transpose()?;
            api_app::pause(&host, &a, r.as_ref(), &login)?;
            Ok(None)
        });
    }

    pub fn resume(&mut self, app: &AppName, repo: Option<&str>, by: &str) {
        let repo = repo.map(str::to_string);
        let by = by.to_string();
        self.send_action(app, move |host, a| {
            let login = Login::parse(&by)?;
            let r = repo.as_deref().map(RepoName::parse).transpose()?;
            api_app::resume(&host, &a, r.as_ref(), &login)?;
            Ok(None)
        });
    }

    pub fn pause_api(&mut self, app: &AppName, api_id: &str, by: &str) {
        let id = api_id.to_ascii_lowercase();
        let by = by.to_string();
        self.paused_apis
            .entry(app.clone())
            .or_default()
            .insert(id.clone());
        self.send_action(app, move |host, a| {
            let login = Login::parse(&by)?;
            api_app::pause_api(&host, &a, &id, &login)?;
            Ok(None)
        });
    }

    pub fn resume_api(&mut self, app: &AppName, api_id: &str, by: &str) {
        let id = api_id.to_ascii_lowercase();
        let by = by.to_string();
        if let Some(set) = self.paused_apis.get_mut(app) {
            set.remove(&id);
        }
        self.send_action(app, move |host, a| {
            let login = Login::parse(&by)?;
            api_app::resume_api(&host, &a, &id, &login)?;
            Ok(None)
        });
    }

    pub fn confirm_drop(&mut self, app: &AppName, api_id: &str) {
        let id = api_id.to_ascii_lowercase();
        self.send_action(app, move |host, a| {
            api_app::confirm_drop(&host, &a, &id)?;
            Ok(Some(format!("Confirmed spec drop for {id}; next poll will accept it.")))
        });
    }

    pub fn secret_set(
        &mut self,
        app: &AppName,
        name: &str,
        allowed_host: Option<String>,
        value: String,
    ) {
        let name = name.trim().to_string();
        let secret = Secret::new(value);
        self.secret_notice = None;
        self.send_action(app, move |host, a| {
            api_app::secret_set(&host, &a, &name, allowed_host.as_deref(), &secret)?;
            Ok(Some(format!("Saved secret {name} on {}.", host.as_str())))
        });
    }

    fn send_action(
        &mut self,
        app: &AppName,
        f: impl FnOnce(Host, AppName) -> Result<Option<String>, String> + Send + 'static,
    ) {
        if cfg!(test) || self.sending {
            return;
        }
        let Some(host) = self.host(app) else { return };
        self.sending = true;
        self.send_error = None;
        let a = app.clone();
        self.work.send = Some((app.clone(), std::thread::spawn(move || f(host, a))));
    }

    pub fn finish_install(&mut self, app: &AppName) {
        self.upgrade(app);
    }

    pub fn upgrade(&mut self, app: &AppName) {
        if cfg!(test) || self.busy() {
            return;
        }
        let Some(host) = self.host(app) else { return };
        self.upgrade_error = None;
        self.upgrading = Some(app.clone());
        let a = app.clone();
        let binaries = api_app::candidates();
        self.work.upgrade = Some(std::thread::spawn(move || {
            api_app::upgrade(&host, &a, &binaries)
        }));
    }

    pub fn remove(&mut self, app: &AppName, by: &Login) {
        if cfg!(test) || self.busy() {
            return;
        }
        let Some(host) = self.host(app) else { return };
        self.remove_error = None;
        self.removed = None;
        self.removing = Some(app.clone());
        let (a, by) = (app.clone(), by.clone());
        self.work.remove = Some(std::thread::spawn(move || {
            let _ = api_app::pause(&host, &a, None, &by);
            api_app::uninstall(&host, &a)
        }));
    }

    pub fn dismiss_removed(&mut self) {
        self.removed = None;
    }

    pub fn cancel_setup(&mut self) {
        if let Some((_, cancel)) = self.work.setup.take() {
            cancel.store(true, Ordering::Release);
        }
        self.setup = None;
    }

    /// Starts the browser-backed GitHub App Manifest setup flow for `slice-api` on `host`.
    pub fn start_setup(&mut self, owner: String, host: Host) {
        if cfg!(test) || self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = cancel.clone();
        self.setup = Some(Setup {
            owner: owner.clone(),
            host: host.clone(),
            step: Step::Preparing,
        });
        let binaries = api_app::candidates();
        std::thread::spawn(move || {
            run_setup(owner, host, binaries, cancel_bg, tx);
        });
        self.work.setup = Some((rx, cancel));
    }

    pub fn land(&mut self) -> bool {
        let mut changed = false;

        // Setup events
        let mut setup_events = Vec::new();
        let mut drop_rx = false;
        if let Some((rx, _)) = &self.work.setup {
            loop {
                match rx.try_recv() {
                    Ok(ev) => setup_events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        drop_rx = true;
                        break;
                    }
                }
            }
        }
        for ev in setup_events {
            match ev {
                SetupEvent::Creating(url) => {
                    if let Some(s) = &mut self.setup {
                        s.step = Step::Creating { url };
                    }
                    changed = true;
                }
                SetupEvent::Deploying => {
                    if let Some(s) = &mut self.setup {
                        s.step = Step::Deploying;
                    }
                    changed = true;
                }
                SetupEvent::Done(set_up, st) => {
                    for existing in &mut self.list {
                        if existing.owner.eq_ignore_ascii_case(&set_up.owner)
                            && existing.replaced_by.is_none()
                            && existing.app != set_up.app
                        {
                            existing.replaced_by = Some(set_up.app.clone());
                        }
                    }
                    self.list.retain(|a| a.app != set_up.app);
                    self.list.push(set_up.clone());
                    let _ = self.save();
                    self.status.insert(
                        set_up.app.clone(),
                        Reading::Read {
                            value: (*st).clone(),
                            at: Instant::now(),
                            again: false,
                        },
                    );
                    if let Some(s) = &mut self.setup {
                        s.step = Step::Done { set_up, status: st };
                    }
                    drop_rx = true;
                    changed = true;
                }
                SetupEvent::Unfinished {
                    app: set_up,
                    error,
                    key_saved,
                } => {
                    // Remember the GitHub App that was created so the user can finish installing or remove it.
                    self.list.retain(|a| a.app != set_up.app);
                    self.list.push(set_up.clone());
                    let _ = self.save();
                    self.refresh(&set_up.app);
                    if let Some(s) = &mut self.setup {
                        s.step = Step::Unfinished {
                            set_up,
                            error,
                            key_saved,
                        };
                    }
                    drop_rx = true;
                    changed = true;
                }
                SetupEvent::Failed(err) => {
                    if let Some(s) = &mut self.setup {
                        s.step = Step::Failed(err);
                    }
                    drop_rx = true;
                    changed = true;
                }
            }
        }
        if drop_rx {
            self.work.setup = None;
        }

        // Status / exports / secrets / logs
        changed |= !drain_readings(&mut self.work.status, &mut self.status).is_empty();
        for app in drain_readings(&mut self.work.exports, &mut self.exports) {
            if let Some(Reading::Read { value: exp, .. }) = self.exports.get(&app) {
                self.paused_apis.insert(
                    app,
                    exp.paused_apis
                        .iter()
                        .map(|id| id.to_ascii_lowercase())
                        .collect(),
                );
            }
            changed = true;
        }
        changed |= !drain_readings(&mut self.work.secrets, &mut self.secrets).is_empty();
        changed |= !drain_readings(&mut self.work.logs, &mut self.logs).is_empty();

        // Send action
        if self
            .work
            .send
            .as_ref()
            .is_some_and(|(_, h)| h.is_finished())
        {
            let (app, handle) = self.work.send.take().unwrap();
            self.sending = false;
            match handle.join() {
                Ok(Ok(notice)) => {
                    self.send_error = None;
                    if let Some(n) = notice {
                        self.secret_notice = Some(n);
                    }
                    self.refresh(&app);
                }
                Ok(Err(e)) => self.send_error = Some(e),
                Err(_) => self.send_error = Some("The server request stopped unexpectedly.".into()),
            }
            changed = true;
        }

        // Upgrade
        if self.work.upgrade.as_ref().is_some_and(JoinHandle::is_finished) {
            let handle = self.work.upgrade.take().unwrap();
            let app = self.upgrading.take().unwrap();
            match handle.join() {
                Ok(Ok(st)) => {
                    self.clear_unfinished(&app);
                    let host = self.host(&app);
                    self.status.insert(
                        app.clone(),
                        Reading::Read {
                            value: st,
                            at: Instant::now(),
                            again: false,
                        },
                    );
                    if let Some(host) = host {
                        let peers: Vec<AppName> = self
                            .list
                            .iter()
                            .filter(|a| a.host == host && a.app != app)
                            .map(|a| a.app.clone())
                            .collect();
                        for peer in peers {
                            self.refresh(&peer);
                        }
                        self.upgraded_host = Some(host);
                    }
                }
                Ok(Err(e)) => self.upgrade_error = Some((app, e)),
                Err(_) => {
                    self.upgrade_error =
                        Some((app, "The upgrade stopped unexpectedly.".into()));
                }
            }
            changed = true;
        }

        // Remove
        if self.work.remove.as_ref().is_some_and(JoinHandle::is_finished) {
            let handle = self.work.remove.take().unwrap();
            let app = self.removing.take().unwrap();
            match handle.join() {
                Ok(Ok(())) => {
                    self.clear_unfinished(&app);
                    if let Some(pos) = self.list.iter().position(|a| a.app == app) {
                        let gone = self.list.remove(pos);
                        let _ = self.save();
                        self.removed = Some(gone);
                    }
                    self.status.remove(&app);
                    self.exports.remove(&app);
                    self.secrets.remove(&app);
                    if self.upgrade_error.as_ref().is_some_and(|(a, _)| a == &app) {
                        self.upgrade_error = None;
                    }
                }
                Ok(Err(e)) => self.remove_error = Some((app, e)),
                Err(_) => {
                    self.remove_error = Some((app, "Removal stopped unexpectedly.".into()));
                }
            }
            changed = true;
        }

        changed
    }

    fn clear_unfinished(&mut self, app: &AppName) {
        if matches!(&self.setup, Some(Setup { step: Step::Unfinished { set_up, .. }, .. }) if &set_up.app == app)
        {
            self.setup = None;
        }
    }

    pub fn active_work(&self) -> bool {
        !self.work.status.is_empty()
            || !self.work.exports.is_empty()
            || !self.work.secrets.is_empty()
            || !self.work.logs.is_empty()
            || self.work.send.is_some()
            || self.work.upgrade.is_some()
            || self.work.remove.is_some()
            || self.work.setup.is_some()
    }
}

pub fn poll(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool {
    let changed = s.api_apps.land();
    if let Some(host) = s.api_apps.upgraded_host.take() {
        s.merge_apps.refresh_host(&host);
    }
    if changed
        && let Some(repo_slug) = crate::api_bot::github_repo(s)
        && let Some((owner, _)) = repo_slug.split_once('/')
        && let Some(app) = s.api_apps.for_owner(owner).map(|a| a.app.clone())
        && let Some(Reading::Read { value: exported, .. }) = s.api_apps.exports.get(&app)
    {
        s.api_bot.apply_server_export(&repo_slug, exported);
    }
    if s.api_apps.active_work() {
        tx.wake_at(now + 0.15);
    }
    changed
}

fn store_path() -> Option<PathBuf> {
    crate::theme::store::config_dir().map(|d| d.join(FILE))
}

fn run_setup(
    owner: String,
    host: Host,
    binaries: Vec<crate::remote::Candidate>,
    cancel: Arc<AtomicBool>,
    tx: Sender<SetupEvent>,
) {
    let org = match crate::github::merge_app::is_org(&owner) {
        Ok(org) => org,
        Err(e) => {
            let _ = tx.send(SetupEvent::Failed(e));
            return;
        }
    };
    let build_id = match api_app::stage(&host, &binaries) {
        Ok(id) => id,
        Err(e) => {
            let _ = tx.send(SetupEvent::Failed(e));
            return;
        }
    };
    if cancel.load(Ordering::Acquire) {
        return;
    }

    let callback = match Callback::bind(0) {
        Ok(cb) => cb,
        Err(e) => {
            let _ = tx.send(SetupEvent::Failed(e));
            return;
        }
    };

    let owner_spec = Owner {
        login: owner.clone(),
        org,
    };
    const PREFIX: &str = "Slice API Bot (";
    let room = 34 - PREFIX.len() - 1;
    let short_owner: String = owner.chars().take(room).collect();
    let homepage = format!("https://github.com/{owner}");
    let manifest = json!({
        "name": format!("{PREFIX}{short_owner})"),
        "url": homepage,
        "hook_attributes": {"url": homepage, "active": false},
        "redirect_url": callback.redirect_url(),
        "public": false,
        "default_permissions": {
            "contents": "read",
            "issues": "write",
            "metadata": "read",
        },
        "default_events": [],
    });
    let html = form_page_for_manifest(&owner_spec, &manifest.to_string(), callback.state());
    let url = callback.start_url();
    let _ = tx.send(SetupEvent::Creating(url.clone()));
    open_browser(&url);

    let deadline = Instant::now() + Duration::from_secs(10 * 60);
    let code = match callback.wait(&html, deadline, &cancel) {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(SetupEvent::Failed(e));
            return;
        }
    };

    let _ = tx.send(SetupEvent::Deploying);
    let grant = Grant {
        code: Secret::new(code),
        owner: owner.clone(),
    };
    match api_app::install(&host, &build_id, &grant) {
        Ok(status) => {
            let set_up = SetUp {
                owner,
                app: status.app.clone(),
                app_id: status.app_id,
                host,
                replaced_by: None,
            };
            let _ = tx.send(SetupEvent::Done(set_up, Box::new(status)));
        }
        Err(failed) => {
            if let Some((app, app_id)) = failed.app {
                let _ = tx.send(SetupEvent::Unfinished {
                    app: SetUp {
                        owner,
                        app,
                        app_id,
                        host,
                        replaced_by: None,
                    },
                    error: failed.error,
                    key_saved: failed.key_saved,
                });
            } else {
                let _ = tx.send(SetupEvent::Failed(failed.error));
            }
        }
    }
}

fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}
