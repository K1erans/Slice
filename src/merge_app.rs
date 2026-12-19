//! The merge Apps this Slice set up (AM-31 to AM-35): creating one on GitHub, deploying it to a server over SSH,
//! and reading its status and log or pausing it there. At `State.merge_apps`.
//!
//! Slice remembers each App it set up in `<config dir>/merge-apps.json` (owner, App name, ID and server; never a
//! key). The App's private key never reaches this computer: Slice hands GitHub's one-time code to the server (a
//! [`Grant`] on `slice-merge install`'s stdin), and the server exchanges it for the key itself.
//!
//! Every SSH or GitHub call runs on a background thread; [`poll`] lands finished work each frame. Views read the
//! public fields and call the methods; they never block. Tests never reach GitHub or a real server: under
//! `cfg(test)` nothing starts unless a test installed its own seams.

use crate::remote::Host;
use crate::state::State;
use serde::{Deserialize, Serialize};
use slice_core::merge_app::{AppName, Entry, Grant, Login, Owner, RepoName, Secret, Status};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::Instant;

pub(crate) mod calls;
#[cfg(test)]
mod tests;

use calls::Calls;

/// A merge App this Slice set up, as `merge-apps.json` remembers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetUp {
    /// The GitHub account it belongs to and serves (a user or an organization).
    pub owner: String,
    pub app: AppName,
    pub app_id: u64,
    /// The server it runs on.
    pub host: Host,
}

/// The merge Apps' state, at `State.merge_apps`.
#[derive(Default)]
pub struct MergeApps {
    /// Every App this Slice set up, from `merge-apps.json`.
    pub list: Vec<SetUp>,
    /// Each App's status as last read over SSH.
    pub status: HashMap<AppName, Reading<Status>>,
    /// Each (App, `owner/name`)'s decision log as last read, oldest entry first.
    pub logs: HashMap<(AppName, String), Reading<Vec<Entry>>>,
    /// A pause or resume on its way: the App, the repository (`None`: everything) and whether it pauses.
    pub sending: Option<Sending>,
    /// The last pause or resume's error, shown until the next one starts.
    pub send_error: Option<String>,
    /// Set up merge App, while it runs and after it finishes, until dismissed.
    pub setup: Option<Setup>,
    /// Why `merge-apps.json` couldn't be read, while its Apps aren't listed: one sentence. The file is moved to
    /// `merge-apps.json.broken` before Slice next writes the list, so nothing in it is lost.
    pub store_error: Option<String>,
    pub(crate) work: Work,
}

/// A read over SSH.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading<T> {
    /// The first read is running.
    Loading,
    /// The last read's answer; `again` while a newer read runs.
    Read { value: T, at: Instant, again: bool },
    /// The last read failed: one sentence.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sending {
    pub app: AppName,
    pub repo: Option<String>,
    pub pause: bool,
}

/// Set up merge App in progress.
#[derive(Debug)]
pub struct Setup {
    /// The GitHub account's login; whether it's an organization is asked of GitHub when the setup starts.
    pub owner: String,
    pub host: Host,
    pub step: Step,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// The browser is on GitHub's Create page; waiting for it to come back. `url` is the page to open again.
    Creating { url: String },
    /// GitHub made the App; uploading `slice-merge` to the server, which exchanges GitHub's code for the App's key
    /// and starts the service. The App's name is known once the server answers.
    Deploying,
    /// Running on the server. Next: install it on repositories ([`slice_core::merge_app::install_url`]).
    Done { set_up: SetUp, status: Box<Status> },
    /// Stopped with this sentence: before or during the deploy (the App on GitHub stays), or after it, when the App
    /// runs on the server but Slice couldn't save `merge-apps.json`.
    Failed(String),
}

/// The file in Slice's config folder that lists the Apps this Slice set up.
pub const FILE: &str = "merge-apps.json";

/// How many log entries Slice asks the server for.
pub const LOG_LIMIT: usize = 200;

/// Background work in flight.
#[derive(Default)]
pub(crate) struct Work {
    setup: Option<SetupWork>,
    status: HashMap<AppName, Job<Status>>,
    logs: HashMap<(AppName, String), Job<Vec<Entry>>>,
    send: Option<Job<()>>,
    /// Apps whose running status read started before a pause or resume landed: read again when it lands.
    stale: HashSet<AppName>,
    /// `merge-apps.json` didn't parse and is still in place: moved aside before the next write.
    broken: bool,
}

/// A background call over SSH.
type Job<T> = JoinHandle<Result<T, String>>;

/// The running setup's progress, and its cancel flag.
struct SetupWork {
    progress: Receiver<Progress>,
    cancel: Arc<AtomicBool>,
}

/// What a setup's background thread reports, in order.
enum Progress {
    /// GitHub's Create page is at this address.
    Url(String),
    /// GitHub made the App; deploying it.
    Deploying,
    /// Deployed (GitHub's code is already dropped), or why not.
    Done(Result<Box<(SetUp, Status)>, String>),
}

impl MergeApps {
    /// Reads `merge-apps.json` (empty when missing; empty with [`MergeApps::store_error`] when unreadable).
    pub fn load() -> MergeApps {
        match crate::theme::store::config_dir() {
            Some(dir) => MergeApps::load_from(&dir),
            None => MergeApps::default(),
        }
    }

    /// Reads `dir`'s `merge-apps.json`.
    pub(crate) fn load_from(dir: &Path) -> MergeApps {
        let mut apps = MergeApps::default();
        let read = match std::fs::read(dir.join(FILE)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return apps,
            Err(e) => Err(e.to_string()),
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        };
        match read {
            Ok(list) => apps.list = list,
            Err(why) => {
                apps.store_error = Some(format!(
                    "Slice couldn't read {FILE} ({why}), so its Apps aren't listed. It's kept as {BROKEN} when Slice next saves the list."
                ));
                apps.work.broken = true;
            }
        }
        apps
    }

    /// The App that serves repositories of `owner` (GitHub logins ignore case), if this Slice set one up.
    pub fn for_owner(&self, owner: &str) -> Option<&SetUp> {
        self.list
            .iter()
            .find(|a| a.owner.eq_ignore_ascii_case(owner))
    }

    /// Starts Set up merge App for `owner` on `host`: opens GitHub's Create page in the browser, then deploys.
    /// Replaces a finished or failed setup; ignored while one runs, including a cancelled one whose deploy hasn't
    /// returned yet (its App must still be remembered).
    pub fn start_setup(&mut self, owner: String, host: Host) {
        if self.setup_running() || self.work.setup.is_some() {
            return;
        }
        let Some(calls) = calls::get() else { return };
        let owner = owner.trim().to_string();
        if let Err(e) = Login::parse(&owner) {
            self.setup = Some(Setup {
                owner,
                host,
                step: Step::Failed(format!("{e}.")),
            });
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        self.work.setup = Some(SetupWork {
            progress: rx,
            cancel: cancel.clone(),
        });
        self.setup = Some(Setup {
            owner: owner.clone(),
            host: host.clone(),
            step: Step::Creating { url: String::new() },
        });
        std::thread::spawn(move || {
            let done = set_up(&*calls, &owner, &host, &cancel, &tx);
            let _ = tx.send(Progress::Done(done));
        });
    }

    /// Stops a running setup (the browser step only; a deploy finishes) or dismisses a finished one. A deploy that
    /// had already started when Cancel was pressed still lands, and its App is remembered.
    pub fn cancel_setup(&mut self) {
        if matches!(
            self.setup,
            Some(Setup {
                step: Step::Deploying,
                ..
            })
        ) {
            return;
        }
        if let Some(work) = &self.work.setup {
            work.cancel.store(true, Ordering::SeqCst);
        }
        self.setup = None;
    }

    /// Reads `app`'s status again (the queue calls this on each inbox refresh; Settings when it opens).
    pub fn refresh(&mut self, app: &AppName) {
        let Some(host) = self.host(app) else { return };
        if self.work.status.contains_key(app) {
            return;
        }
        let Some(calls) = calls::get() else { return };
        reading(&mut self.status, app.clone());
        let app2 = app.clone();
        let job = std::thread::spawn(move || calls.status(&host, &app2));
        self.work.status.insert(app.clone(), job);
    }

    /// Reads `app`'s decision log for `repo` (`owner/name`).
    pub fn read_log(&mut self, app: &AppName, repo: &str) {
        let Some(host) = self.host(app) else { return };
        let repo = repo.trim();
        let key = (app.clone(), repo.to_string());
        if self.work.logs.contains_key(&key) {
            return;
        }
        let Some(calls) = calls::get() else { return };
        let name = match RepoName::parse(repo) {
            Ok(name) => name,
            Err(e) => {
                self.logs.insert(key, Reading::Failed(format!("{e}.")));
                return;
            }
        };
        reading(&mut self.logs, key.clone());
        let app = app.clone();
        let job = std::thread::spawn(move || calls.log(&host, &app, &name, LOG_LIMIT));
        self.work.logs.insert(key, job);
    }

    /// Pauses `repo` (`None`: everything) on `app`'s server as `by` (the viewer's GitHub login), then reads its
    /// status again. Ignored while another pause or resume is on its way.
    pub fn pause(&mut self, app: &AppName, repo: Option<&str>, by: &str) {
        self.send(app, repo, by, true);
    }

    /// Resumes `repo` (`None`: everything and every repository), as [`MergeApps::pause`].
    pub fn resume(&mut self, app: &AppName, repo: Option<&str>, by: &str) {
        self.send(app, repo, by, false);
    }

    fn send(&mut self, app: &AppName, repo: Option<&str>, by: &str, pause: bool) {
        if self.sending.is_some() {
            return;
        }
        let Some(host) = self.host(app) else { return };
        let Some(calls) = calls::get() else { return };
        let words = repo
            .map(|r| RepoName::parse(r.trim()))
            .transpose()
            .and_then(|r| Ok((r, Login::parse(by.trim())?)));
        let (name, login) = match words {
            Ok(words) => words,
            Err(e) => {
                self.send_error = Some(format!("{e}."));
                return;
            }
        };
        self.send_error = None;
        self.sending = Some(Sending {
            app: app.clone(),
            repo: repo.map(|r| r.trim().to_string()),
            pause,
        });
        let app = app.clone();
        self.work.send = Some(std::thread::spawn(move || {
            calls.pause(&host, &app, name.as_ref(), &login, pause)
        }));
    }

    fn host(&self, app: &AppName) -> Option<Host> {
        self.list
            .iter()
            .find(|a| &a.app == app)
            .map(|a| a.host.clone())
    }

    fn setup_running(&self) -> bool {
        matches!(
            self.setup,
            Some(Setup {
                step: Step::Creating { .. } | Step::Deploying,
                ..
            })
        )
    }

    /// Lands finished background work. True when something changed.
    pub(crate) fn land(&mut self) -> bool {
        let mut changed = self.land_setup();
        for app in finished(&self.work.status) {
            let job = self.work.status.remove(&app).unwrap();
            landed(&mut self.status, app.clone(), job);
            if self.work.stale.remove(&app) {
                self.refresh(&app);
            }
            changed = true;
        }
        for key in finished(&self.work.logs) {
            let job = self.work.logs.remove(&key).unwrap();
            landed(&mut self.logs, key, job);
            changed = true;
        }
        if self.work.send.as_ref().is_some_and(JoinHandle::is_finished) {
            let result = self.work.send.take().unwrap().join();
            let sending = self.sending.take();
            match result.unwrap_or_else(|_| Err(STOPPED.into())) {
                Ok(()) => {
                    if let Some(sending) = sending {
                        // A read already running may have looked before the change: read again after it.
                        if self.work.status.contains_key(&sending.app) {
                            self.work.stale.insert(sending.app);
                        } else {
                            self.refresh(&sending.app);
                        }
                    }
                }
                Err(e) => self.send_error = Some(e),
            }
            changed = true;
        }
        changed
    }

    fn land_setup(&mut self) -> bool {
        let mut changed = false;
        loop {
            let Some(work) = &self.work.setup else {
                return changed;
            };
            let progress = match work.progress.try_recv() {
                Ok(progress) => progress,
                Err(TryRecvError::Empty) => return changed,
                Err(TryRecvError::Disconnected) => Progress::Done(Err(STOPPED.into())),
            };
            changed = true;
            match progress {
                Progress::Url(url) => {
                    if let Some(Setup {
                        step: Step::Creating { url: shown },
                        ..
                    }) = &mut self.setup
                    {
                        *shown = url;
                    }
                }
                Progress::Deploying => {
                    if let Some(setup) = &mut self.setup {
                        setup.step = Step::Deploying;
                    }
                }
                Progress::Done(Err(e)) => {
                    self.work.setup = None;
                    if let Some(setup) = &mut self.setup {
                        setup.step = Step::Failed(e);
                    }
                }
                Progress::Done(Ok(done)) => {
                    // Remembered even when the setup was dismissed meanwhile: the App runs on the server.
                    let (set_up, status) = *done;
                    self.work.setup = None;
                    self.status.insert(
                        set_up.app.clone(),
                        Reading::Read {
                            value: status.clone(),
                            at: Instant::now(),
                            again: false,
                        },
                    );
                    let step = match self.remember(set_up.clone()) {
                        Ok(()) => Step::Done {
                            set_up,
                            status: Box::new(status),
                        },
                        Err(e) => Step::Failed(e),
                    };
                    if let Some(setup) = &mut self.setup {
                        setup.step = step;
                    }
                }
            }
        }
    }

    /// Adds `set_up` to the list in place of any App for the same owner, and saves the list.
    fn remember(&mut self, set_up: SetUp) -> Result<(), String> {
        let host = set_up.host.as_str().to_string();
        self.list
            .retain(|a| !a.owner.eq_ignore_ascii_case(&set_up.owner));
        self.list.push(set_up);
        let unsaved = |why: &str| {
            format!("The merge App runs on {host}, but Slice couldn't remember it: {why}.")
        };
        let dir = calls::get()
            .and_then(|c| c.dir())
            .ok_or_else(|| unsaved("there's no config folder"))?;
        if self.work.broken {
            set_aside(&dir).map_err(|e| unsaved(&e.to_string()))?;
            self.work.broken = false;
            self.store_error = Some(format!(
                "Slice couldn't read {FILE}, so it moved it to {BROKEN} in {}.",
                dir.display()
            ));
        }
        let json = serde_json::to_vec_pretty(&self.list).map_err(|e| unsaved(&e.to_string()))?;
        crate::private_file::write(&dir.join(FILE), &json).map_err(|e| unsaved(&e.to_string()))
    }
}

/// Where an unreadable `merge-apps.json` is kept, in the same folder.
pub const BROKEN: &str = "merge-apps.json.broken";

/// Moves `dir`'s unreadable `merge-apps.json` to [`BROKEN`], replacing an older one. Gone already: nothing to do.
fn set_aside(dir: &Path) -> std::io::Result<()> {
    match std::fs::rename(dir.join(FILE), dir.join(BROKEN)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The viewer's GitHub login, who a pause or resume is recorded as (A3): the connected repository's account, else
/// the GitHub account Slice signed in with. `None` (no login, or not a login) disables Pause and Resume.
pub fn viewer(s: &State) -> Option<Login> {
    let login = match &s.github.live {
        Some(live) => Some(live.repo.login.as_str()),
        None => s.accounts.connected(crate::accounts::Provider::GitHub),
    };
    login.and_then(|l| Login::parse(l.trim()).ok())
}

const STOPPED: &str = "It stopped unexpectedly. Try again.";

/// The setup's background steps: ask GitHub what kind of account `owner` is, create the App in the browser, then
/// hand GitHub's code to the server, which exchanges it for the App's key and starts the service. The code is
/// dropped (and zeroed) as soon as the deploy returns.
fn set_up(
    calls: &dyn Calls,
    owner: &str,
    host: &Host,
    cancel: &AtomicBool,
    tx: &Sender<Progress>,
) -> Result<Box<(SetUp, Status)>, String> {
    let org = calls.org(owner)?;
    let owner = Owner {
        login: owner.to_string(),
        org,
    };
    let code = calls.create(&owner, &|url| drop(tx.send(Progress::Url(url))), cancel)?;
    let grant = Grant {
        code: Secret::new(code),
        owner: owner.login,
    };
    // Cancel pressed until now stops here; once the deploy starts it finishes, and its App is remembered.
    if cancel.load(Ordering::SeqCst) {
        return Err("Set up merge App was cancelled.".into());
    }
    let _ = tx.send(Progress::Deploying);
    let status = calls.deploy(host, &grant)?;
    let set_up = SetUp {
        owner: grant.owner.clone(),
        app: status.app.clone(),
        app_id: status.app_id,
        host: host.clone(),
    };
    Ok(Box::new((set_up, status)))
}

/// Marks a read of `key` as running: `Loading`, or the last answer with `again`.
fn reading<K: std::hash::Hash + Eq, T>(map: &mut HashMap<K, Reading<T>>, key: K) {
    let next = match map.remove(&key) {
        Some(Reading::Read { value, at, .. }) => Reading::Read {
            value,
            at,
            again: true,
        },
        _ => Reading::Loading,
    };
    map.insert(key, next);
}

/// A read of `key` finished.
fn landed<K: std::hash::Hash + Eq, T>(map: &mut HashMap<K, Reading<T>>, key: K, job: Job<T>) {
    let next = match job.join().unwrap_or_else(|_| Err(STOPPED.into())) {
        Ok(value) => Reading::Read {
            value,
            at: Instant::now(),
            again: false,
        },
        Err(e) => Reading::Failed(e),
    };
    map.insert(key, next);
}

/// The keys of the jobs that finished.
fn finished<K: Clone, T>(jobs: &HashMap<K, JoinHandle<T>>) -> Vec<K> {
    jobs.iter()
        .filter(|(_, job)| job.is_finished())
        .map(|(key, _)| key.clone())
        .collect()
}

/// Lands finished background work. Called from `state::poll` every frame; true when something changed.
pub fn poll(s: &mut State) -> bool {
    s.merge_apps.land()
}
