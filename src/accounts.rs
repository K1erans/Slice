//! Connections belong to the app, independent of the current Git author and PR inbox.
//! Each attempt has its own receiver. Cancelled attempts can never complete a retry.

mod cli;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use crate::local::Backend;
use crate::remote::{Client, Host};
use crate::state::{Route, SettingsTab, State};
use crate::views::add_repo::{self, AddTab, remote::RemoteMode};
use rune::Tx;
use rune_kit::{CopyButtonState, SelectState};
use serde::{Deserialize, Serialize};
use slice_core::harness::{Harness, HarnessStatus, Prompt};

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

    /// The harness this provider signs in to; GitHub is none.
    pub fn harness(self) -> Option<Harness> {
        match self {
            Self::GitHub => None,
            Self::Codex => Some(Harness::Codex),
            Self::Claude => Some(Harness::Claude),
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
    /// A harness sign-in running on a repository host, with the latest link and code it printed.
    HostSignIn {
        host: Host,
        harness: Harness,
        url: Option<String>,
        code: Option<String>,
    },
    /// A host sign-in Slice can't run, or one that failed with `reason`: the person runs the
    /// harness's own command on the host.
    HostTerminal {
        host: Host,
        harness: Harness,
        reason: Option<String>,
    },
}

/// A harness on a repository host, as last checked this session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostStatus {
    Checking,
    Checked(Result<HarnessStatus, String>),
}

impl HostStatus {
    /// What a host row says: "On devbox · ChatGPT", "On devbox · Signed out", the reason a
    /// check failed.
    pub fn label(&self, host: &Host) -> String {
        let status = match self {
            Self::Checking => "Checking…",
            Self::Checked(Ok(HarnessStatus::NotInstalled)) => "Not installed",
            Self::Checked(Ok(HarnessStatus::SignedOut)) => "Signed out",
            Self::Checked(Ok(HarnessStatus::SignedIn(label))) | Self::Checked(Err(label)) => label,
        };
        format!("On {} · {status}", host.as_str())
    }
}

const HARNESSES: [Harness; 2] = [Harness::Codex, Harness::Claude];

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
    /// Harnesses on repository hosts, checked once per host per session and on Refresh.
    hosts: HashMap<Host, HashMap<Harness, HostStatus>>,
    path: Option<PathBuf>,
    tools: cli::Tools,
    jobs: Vec<Job>,
}

#[derive(Clone, PartialEq, Eq)]
enum Task {
    Verify(Provider),
    Connect(Provider),
    Repos,
    Browser,
    HostCheck(Host),
    HostSignIn(Host, Harness),
}

enum Reply {
    Verified(Status),
    Existing(String),
    SignedIn(String),
    Repos(cli::Listing),
    Opened,
    Host(Vec<(Harness, Result<HarnessStatus, String>)>),
    HostSignedIn,
}

struct Job {
    task: Task,
    cancel: Arc<AtomicBool>,
    /// Links and codes a sign-in printed: GitHub's device code, a host harness's prompts.
    prompts: mpsc::Receiver<Prompt>,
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

    /// `harness` on `host`; Checking until its first check answers.
    pub fn host_status(&self, host: &Host, harness: Harness) -> &HostStatus {
        self.hosts
            .get(host)
            .and_then(|statuses| statuses.get(&harness))
            .unwrap_or(&HostStatus::Checking)
    }

    /// This computer's harness tools, with the rules the sign-in checks ran them under: AI jobs
    /// here use the same executables the reviewer connected.
    pub(crate) fn harness_tools(&self) -> &slice_core::harness::Tools {
        self.tools.harness()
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
        run: impl FnOnce(&cli::Tools, &AtomicBool, mpsc::Sender<Prompt>) -> Result<Reply, String>
        + Send
        + 'static,
    ) {
        let tools = self.tools.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (send, prompts) = mpsc::channel();
        let worker = thread::spawn(move || run(&tools, &flag, send));
        self.jobs.push(Job {
            task,
            cancel,
            prompts,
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
            if matches!(
                job.task,
                Task::Connect(_) | Task::Browser | Task::HostSignIn(..)
            ) {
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

    /// Asks `host`'s Slice server for each harness's status, replacing any check in flight.
    fn check_host(&mut self, host: Host) {
        self.stop(Task::HostCheck(host.clone()));
        self.hosts.insert(
            host.clone(),
            HARNESSES.map(|h| (h, HostStatus::Checking)).into(),
        );
        let backend = Backend::Remote(Client::get(&host));
        self.start(Task::HostCheck(host), move |_, _, _| {
            backend.connect()?;
            Ok(Reply::Host(
                HARNESSES.map(|h| (h, backend.harness(h))).into(),
            ))
        });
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
    a.start(Task::Connect(p), move |tools, cancel, prompts| {
        if let Some(id) = tools.status(p, cancel)? {
            return Ok(Reply::Existing(id));
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Sign-in cancelled.".into());
        }
        tools.login(p, cancel, |code| {
            let _ = prompts.send(Prompt::Code(code));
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

/// Checks the open repository's host again. Refresh calls it.
pub fn recheck_host(s: &mut State, tx: &mut Tx) {
    if let Some(host) = s.local.remote().map(|(host, _)| host.clone()) {
        s.accounts.check_host(host);
        tx.wake_at(tx.clock() + 0.03);
    }
}

/// Signs in to `harness` on the open repository's host. A harness with no sign-in that
/// works without the host's browser gets its terminal command instead.
pub fn sign_in_host(s: &mut State, harness: Harness, tx: &mut Tx) {
    let Some(host) = s.local.remote().map(|(host, _)| host.clone()) else {
        return;
    };
    let a = &mut s.accounts;
    a.end_attempt();
    if harness.device_sign_in().is_none() {
        a.flow = Flow::HostTerminal {
            host,
            harness,
            reason: None,
        };
        return;
    }
    a.flow = Flow::HostSignIn {
        host: host.clone(),
        harness,
        url: None,
        code: None,
    };
    let backend = Backend::Remote(Client::get(&host));
    a.start(
        Task::HostSignIn(host, harness),
        move |_, cancel, prompts| {
            backend.connect()?;
            backend.sign_in(harness, cancel, |prompt| {
                let _ = prompts.send(prompt);
            })?;
            Ok(Reply::HostSignedIn)
        },
    );
    tx.wake_at(tx.clock() + 0.03);
}

/// Opens a host sign-in's link in this computer's browser. The transport's reply check let
/// through only an https link.
pub fn open_host_link(s: &mut State, tx: &mut Tx) {
    if let Flow::HostSignIn { url: Some(url), .. } = &s.accounts.flow
        && tx.open_url(url).is_err()
    {
        s.toast(
            "Slice couldn’t open the link. Copy it into your browser.",
            true,
            tx,
        );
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
    a.hosts.clear();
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
    let unchecked = s
        .local
        .remote()
        .filter(|(host, _)| !s.accounts.hosts.contains_key(*host))
        .map(|(host, _)| host.clone());
    let a = &mut s.accounts;
    if let Some(host) = unchecked {
        a.check_host(host);
    }
    let welcome = s.route == Route::Welcome;
    let host_flow = matches!(a.flow, Flow::HostSignIn { .. } | Flow::HostTerminal { .. });
    let shows_host_signin = s.route == Route::Review
        || (matches!(s.route, Route::PullRequests(_))
            && s.prs_ui.tab == crate::views::pull_requests::PrTab::Tools);
    let keep_flow = welcome
        || s.route == Route::Settings(SettingsTab::Account)
        || (host_flow && shows_host_signin);
    let mut changed = a.copy.poll(now);
    let mut browser_error = None;
    if !keep_flow && a.flow != Flow::Idle {
        a.end_attempt();
        changed = true;
    }

    for i in (0..a.jobs.len()).rev() {
        let job = &a.jobs[i];
        while !job.cancelled()
            && let Ok(prompt) = job.prompts.try_recv()
        {
            changed = true;
            match (&job.task, prompt, &mut a.flow) {
                (Task::Connect(_), Prompt::Code(code), flow) => *flow = Flow::Device(code),
                (Task::HostSignIn(..), Prompt::Url(new), Flow::HostSignIn { url, .. }) => {
                    *url = Some(new)
                }
                (Task::HostSignIn(..), Prompt::Code(new), Flow::HostSignIn { code, .. }) => {
                    *code = Some(new)
                }
                _ => {}
            }
        }
        if !job.worker.as_ref().unwrap().is_finished() {
            continue;
        }
        let mut job = a.jobs.swap_remove(i);
        if job.cancelled() {
            // A host sign-in can finish just as it is cancelled: show the account it signed
            // in, unless Sign out has since forgotten every host.
            if let Task::HostSignIn(host, _) = &job.task
                && a.hosts.contains_key(host)
                && matches!(
                    job.worker.take().unwrap().join(),
                    Ok(Ok(Reply::HostSignedIn))
                )
            {
                a.check_host(host.clone());
                changed = true;
            }
            continue;
        }
        let reply = job
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Err("The sign-in tool stopped unexpectedly.".into()));
        changed = true;
        match (job.task.clone(), reply) {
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
            (Task::HostCheck(host), Ok(Reply::Host(statuses))) => {
                a.hosts.insert(
                    host,
                    statuses
                        .into_iter()
                        .map(|(h, status)| (h, HostStatus::Checked(status)))
                        .collect(),
                );
            }
            (Task::HostCheck(host), Err(e)) => {
                a.hosts.insert(
                    host,
                    HARNESSES
                        .map(|h| (h, HostStatus::Checked(Err(e.clone()))))
                        .into(),
                );
            }
            (Task::HostSignIn(host, _), Ok(Reply::HostSignedIn)) => {
                a.end_attempt();
                a.check_host(host);
            }
            (Task::HostSignIn(host, harness), Err(e)) => {
                a.flow = Flow::HostTerminal {
                    host,
                    harness,
                    reason: Some(e),
                };
            }
            _ => unreachable!("job response must match its task"),
        }
    }
    let listing = (welcome && a.step == Step::Repository)
        || (s.add_repo_ui.open
            && match s.add_repo_ui.tab {
                AddTab::Clone => true,
                AddTab::Remote => s.add_repo_ui.remote == RemoteMode::Clone,
                _ => false,
            });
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
