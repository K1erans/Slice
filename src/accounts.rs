//! Connections belong to the app, independent of the current Git author and PR inbox.
//! Each attempt has its own receiver. Cancelled attempts can never complete a retry.

mod cli;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use crate::state::{Route, SettingsTab, State};
use crate::views::add_repo::{self, AddTab};
use rune::Tx;
use rune_kit::{CopyButtonState, SelectState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    GitHub,
    Codex,
    Claude,
}

impl Provider {
    pub const ALL: [Self; 3] = [Self::GitHub, Self::Codex, Self::Claude];

    pub fn name(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::Codex => "ChatGPT",
            Self::Claude => "Claude Code",
        }
    }

    pub fn tool_name(self) -> &'static str {
        if self == Self::Codex {
            "Codex"
        } else {
            self.name()
        }
    }

    pub fn button(self) -> &'static str {
        match self {
            Self::GitHub => "Sign in with GitHub",
            Self::Codex => "Sign in with ChatGPT",
            Self::Claude => "Sign in with Claude Code",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Disconnected,
    Checking,
    Connected(String),
    Unavailable(String),
}

#[derive(Default, Debug, PartialEq, Eq)]
pub enum Flow {
    #[default]
    Idle,
    Waiting(Provider),
    Device(String),
    Confirm(Provider, String),
    Failed(Provider, String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum Repositories {
    #[default]
    Idle,
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    #[default]
    GitHub,
    Providers,
    Repository,
}

#[derive(Serialize, Deserialize, Default)]
struct Preferences {
    onboarded: bool,
    // Older versions went straight to the repository picker.
    #[serde(default)]
    providers_pending: bool,
    identities: BTreeMap<Provider, String>,
    preferred: Option<Provider>,
}

#[derive(Default)]
pub struct Accounts {
    pub step: Step,
    pub provider_picker: SelectState,
    installed: Vec<Provider>,
    pub flow: Flow,
    pub repos: Repositories,
    pub preferred: Option<Provider>,
    pub copy: CopyButtonState,
    pub warning: Option<String>,
    // Remember an identity even when its CLI is temporarily unavailable.
    remembered: BTreeMap<Provider, String>,
    statuses: BTreeMap<Provider, Status>,
    path: Option<PathBuf>,
    tools: cli::Tools,
    jobs: Vec<Job>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Task {
    Verify(Provider),
    Connect(Provider),
    Repos,
    Browser,
}

enum Reply {
    Verified(Status),
    Existing(String),
    SignedIn(String),
    Repos(cli::Listing),
    Opened,
}

struct Job {
    task: Task,
    cancel: Arc<AtomicBool>,
    codes: mpsc::Receiver<String>,
    worker: Option<thread::JoinHandle<Result<Reply, String>>>,
}

impl Job {
    fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // Normal cancellation retires in poll. At shutdown wait for the CLI to be reaped.
        if let Some(worker) = self.worker.take() {
            self.cancel();
            let _ = worker.join();
        }
    }
}

impl Accounts {
    pub fn restore() -> Self {
        Self::load(crate::theme::store::config_dir(), cli::Tools::default())
    }

    fn load(dir: Option<PathBuf>, tools: cli::Tools) -> Self {
        let mut accounts = Self {
            path: dir.map(|dir| dir.join("connections.json")),
            tools,
            ..Self::default()
        };
        let Some(path) = &accounts.path else {
            return accounts;
        };
        let prefs = std::fs::read(path).and_then(|bytes| {
            serde_json::from_slice::<Preferences>(&bytes).map_err(std::io::Error::other)
        });
        match prefs {
            Ok(prefs) if prefs.onboarded => {
                accounts.show(if prefs.providers_pending {
                    Step::Providers
                } else {
                    Step::Repository
                });
                accounts.remembered = prefs.identities;
                accounts.preferred = prefs.preferred;
                accounts.normalize_preference();
                for p in Provider::ALL {
                    if let Some(expected) = accounts.remembered.get(&p).cloned() {
                        accounts.statuses.insert(p, Status::Checking);
                        accounts.start(Task::Verify(p), move |tools, cancel, _| {
                            let status = match tools.status(p, cancel)? {
                                Some(id) if id == expected => Status::Connected(id),
                                Some(_) => Status::Unavailable(
                                    "The active account changed. Reconnect to confirm it.".into(),
                                ),
                                None => Status::Unavailable(
                                    "Signed out. Reconnect to use this account.".into(),
                                ),
                            };
                            Ok(Reply::Verified(status))
                        });
                    }
                }
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                accounts.warning = Some(
                    "Slice couldn’t read your saved connections. Choose how to continue.".into(),
                );
            }
            _ => {}
        }
        accounts
    }

    pub fn show(&mut self, step: Step) {
        self.step = step;
        self.provider_picker = SelectState::default();
        if step == Step::Providers {
            // Only look up executable paths. Contact a tool on explicit sign-in.
            self.installed = [Provider::Codex, Provider::Claude]
                .into_iter()
                .filter(|&p| self.tools.installed(p))
                .collect();
        }
    }

    pub fn installed(&self, p: Provider) -> bool {
        self.installed.contains(&p)
    }

    pub fn status(&self, p: Provider) -> &Status {
        self.statuses.get(&p).unwrap_or(&Status::Disconnected)
    }

    pub fn connected(&self, p: Provider) -> Option<&str> {
        match self.status(p) {
            Status::Connected(label) => Some(label),
            _ => None,
        }
    }

    fn normalize_preference(&mut self) {
        let harness = |p: &Provider| *p != Provider::GitHub && self.remembered.contains_key(p);
        self.preferred = self
            .preferred
            .filter(harness)
            .or_else(|| Provider::ALL.into_iter().find(harness));
    }

    fn save(&mut self, onboarded: bool) {
        let prefs = Preferences {
            onboarded,
            providers_pending: self.step == Step::Providers,
            identities: self.remembered.clone(),
            preferred: self.preferred,
        };
        let result = self.path.as_ref().and_then(|path| {
            use std::io::Write;
            std::fs::create_dir_all(path.parent()?).ok()?;
            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
            let mut file = std::fs::File::create_new(&temp).ok()?;
            let write = (|| {
                file.write_all(&serde_json::to_vec(&prefs)?)?;
                file.sync_all()?;
                std::fs::rename(&temp, path)
            })();
            if write.is_err() {
                let _ = std::fs::remove_file(temp);
            }
            write.ok()
        });
        self.warning = result
            .is_none()
            .then(|| "Slice couldn’t save these changes. They apply only until you quit.".into());
    }

    fn start(
        &mut self,
        task: Task,
        run: impl FnOnce(&cli::Tools, &AtomicBool, mpsc::Sender<String>) -> Result<Reply, String>
        + Send
        + 'static,
    ) {
        let tools = self.tools.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (send, codes) = mpsc::channel();
        let worker = thread::spawn(move || run(&tools, &flag, send));
        self.jobs.push(Job {
            task,
            cancel,
            codes,
            worker: Some(worker),
        });
    }

    fn stop(&mut self, task: Task) {
        for job in &self.jobs {
            if job.task == task {
                job.cancel();
            }
        }
    }

    fn end_attempt(&mut self) {
        for job in &self.jobs {
            if matches!(job.task, Task::Connect(_) | Task::Browser) {
                job.cancel();
            }
        }
        self.flow = Flow::Idle;
        self.copy = CopyButtonState::default();
    }

    fn begin_recheck(&mut self, p: Provider) {
        self.stop(Task::Verify(p));
        // The CLI may start a new login before the worker returns. Never keep
        // using the old session through a cancelled or failed check.
        if matches!(self.status(p), Status::Checking | Status::Connected(_)) {
            self.statuses.insert(
                p,
                Status::Unavailable("Reconnect to verify this account.".into()),
            );
        }
        if p == Provider::GitHub {
            self.stop(Task::Repos);
            self.repos = Repositories::Idle;
        }
        self.flow = Flow::Waiting(p);
    }

    fn complete(&mut self, p: Provider, label: String, welcome: bool) {
        self.end_attempt();
        self.statuses.insert(p, Status::Connected(label.clone()));
        self.remembered.insert(p, label);
        self.normalize_preference();
        if welcome {
            self.show(Step::Providers);
        }
        self.save(true);
    }

    fn list_repos(&mut self) {
        let Some(login) = self.connected(Provider::GitHub).map(str::to_owned) else {
            return;
        };
        self.stop(Task::Repos);
        self.repos = Repositories::Loading;
        self.start(Task::Repos, move |tools, cancel, _| {
            tools.repos(&login, cancel).map(Reply::Repos)
        });
    }
}

pub fn connect(s: &mut State, p: Provider, tx: &mut Tx) {
    let a = &mut s.accounts;
    a.end_attempt();
    a.begin_recheck(p);
    a.start(Task::Connect(p), move |tools, cancel, codes| {
        if let Some(id) = tools.status(p, cancel)? {
            return Ok(Reply::Existing(id));
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Sign-in cancelled.".into());
        }
        tools.login(p, cancel, |code| {
            let _ = codes.send(code);
        })?;
        let id = tools
            .status(p, cancel)?
            .ok_or("Sign-in didn’t finish. Try again.")?;
        Ok(Reply::SignedIn(id))
    });
    tx.wake_at(tx.clock() + 0.03);
}

pub fn confirm(s: &mut State, tx: &mut Tx) {
    let a = &mut s.accounts;
    let Flow::Confirm(p, expected) = &a.flow else {
        return;
    };
    let (p, expected) = (*p, expected.clone());
    a.begin_recheck(p);
    a.start(Task::Connect(p), move |tools, cancel, _| {
        match tools.status(p, cancel)? {
            Some(id) if id == expected => Ok(Reply::SignedIn(id)),
            Some(other) => Ok(Reply::Existing(other)),
            None => Err("You’re signed out. Try again.".into()),
        }
    });
    tx.wake_at(tx.clock() + 0.03);
}

pub fn cancel(s: &mut State, _: &mut Tx) {
    s.accounts.end_attempt();
}

pub fn open_device(s: &mut State, tx: &mut Tx) {
    let a = &mut s.accounts;
    if matches!(a.flow, Flow::Device(_))
        && !a
            .jobs
            .iter()
            .any(|j| j.task == Task::Browser && !j.cancelled())
    {
        a.start(Task::Browser, |tools, _, _| {
            tools.open_device().map(|()| Reply::Opened)
        });
        tx.wake_at(tx.clock() + 0.03);
    }
}

pub fn navigate(s: &mut State, step: Step) {
    let a = &mut s.accounts;
    if s.local.opening || s.add_repo_ui.open || a.flow != Flow::Idle || a.step == step {
        return;
    }
    if a.step == Step::Repository {
        a.stop(Task::Repos);
        a.repos = Repositories::Idle;
        s.local.error = None;
    }
    a.show(step);
    if step != Step::GitHub {
        a.save(true);
    }
}

pub fn back(s: &mut State) {
    navigate(
        s,
        match s.accounts.step {
            Step::Repository => Step::Providers,
            Step::Providers | Step::GitHub => Step::GitHub,
        },
    );
}

pub fn sign_out(s: &mut State, tx: &mut Tx) {
    if s.local.busy() || s.github.busy() || s.op.is_some() {
        s.toast("Finish the current operation first", true, tx);
        return;
    }
    let a = &mut s.accounts;
    a.end_attempt();
    for job in &a.jobs {
        job.cancel();
    }
    a.remembered.clear();
    a.statuses.clear();
    a.preferred = None;
    a.show(Step::GitHub);
    a.repos = Repositories::Idle;
    a.save(false);
    s.settings_ui = Default::default();
    s.local.error = None;
    s.route = Route::Welcome;
}

pub fn disconnect(s: &mut State, p: Provider, _: &mut Tx) {
    let a = &mut s.accounts;
    a.stop(Task::Verify(p));
    a.stop(Task::Connect(p));
    if p == Provider::GitHub {
        a.stop(Task::Repos);
        a.repos = Repositories::Idle;
    }
    a.remembered.remove(&p);
    a.statuses.remove(&p);
    a.normalize_preference();
    a.save(true);
}

pub fn prefer(s: &mut State, p: Provider, _: &mut Tx) {
    let a = &mut s.accounts;
    if p != Provider::GitHub && a.connected(p).is_some() {
        a.preferred = Some(p);
        a.save(true);
    }
}

pub fn load_repos(s: &mut State, tx: &mut Tx) {
    s.accounts.list_repos();
    tx.wake_at(tx.clock() + 0.03);
}

pub fn clone_repo(s: &mut State, full: &str, tx: &mut Tx) {
    if matches!(&s.accounts.repos, Repositories::Ready(names) if names.iter().any(|name|name == full))
    {
        if !s.add_repo_ui.open {
            add_repo::open_tab(s, AddTab::Clone, true, tx);
        }
        s.add_repo_ui.select_github_repo(full);
    }
}

pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let a = &mut s.accounts;
    let welcome = s.route == Route::Welcome;
    let mut changed = a.copy.poll(now);
    let mut browser_error = None;
    if !welcome && s.route != Route::Settings(SettingsTab::Account) && a.flow != Flow::Idle {
        a.end_attempt();
        changed = true;
    }

    for i in (0..a.jobs.len()).rev() {
        let job = &a.jobs[i];
        if !job.cancelled()
            && let Ok(code) = job.codes.try_recv()
        {
            a.flow = Flow::Device(code);
            changed = true;
        }
        if !job.worker.as_ref().unwrap().is_finished() {
            continue;
        }
        let mut job = a.jobs.swap_remove(i);
        if job.cancelled() {
            continue;
        }
        let reply = job
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Err("The sign-in tool stopped unexpectedly.".into()));
        changed = true;
        match (job.task, reply) {
            (Task::Verify(p), Ok(Reply::Verified(status))) => {
                a.statuses.insert(p, status);
            }
            (Task::Verify(p), Err(e)) => {
                a.statuses.insert(p, Status::Unavailable(e));
            }
            (Task::Connect(p), Ok(Reply::Existing(id))) => {
                // As on startup, only a previously confirmed match can stay
                // connected if the user dismisses the confirmation.
                if a.remembered.get(&p) == Some(&id) {
                    a.statuses.insert(p, Status::Connected(id.clone()));
                }
                a.flow = Flow::Confirm(p, id);
            }
            (Task::Connect(p), Ok(Reply::SignedIn(id))) => a.complete(p, id, welcome),
            (Task::Connect(p), Err(e)) => a.flow = Flow::Failed(p, e),
            (Task::Repos, Ok(Reply::Repos(cli::Listing::Names(names)))) => {
                a.repos = Repositories::Ready(names)
            }
            (Task::Repos, Ok(Reply::Repos(cli::Listing::AccountChanged))) => {
                a.repos = Repositories::Idle;
                a.statuses.insert(
                    Provider::GitHub,
                    Status::Unavailable(
                        "The active GitHub account changed. Reconnect to confirm it.".into(),
                    ),
                );
            }
            (Task::Repos, Err(e)) => a.repos = Repositories::Failed(e),
            (Task::Browser, Err(e)) => browser_error = Some(e),
            (Task::Browser, Ok(Reply::Opened)) => {}
            _ => unreachable!("job response must match its task"),
        }
    }
    let listing = (welcome && a.step == Step::Repository)
        || (s.add_repo_ui.open && s.add_repo_ui.tab == AddTab::Clone);
    if !listing && a.repos != Repositories::Idle {
        a.stop(Task::Repos);
        a.repos = Repositories::Idle;
    }
    if listing && a.connected(Provider::GitHub).is_some() && a.repos == Repositories::Idle {
        a.list_repos();
        changed = true;
    }
    if !a.jobs.is_empty() {
        tx.wake_at(now + 0.03);
    }
    if let Some(err) = browser_error {
        s.toast(err, true, tx);
    }
    changed
}
