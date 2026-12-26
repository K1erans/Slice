//! The merge Apps this Slice set up (AM-31 to AM-35): creating one on GitHub, deploying it to a server over SSH,
//! and reading its status and log, pausing it, or upgrading it to the `slice-merge` this Slice carries there. At
//! `State.merge_apps`.
//!
//! Slice remembers each App it set up in `<config dir>/merge-apps.json` (owner, App name, ID and server; never a
//! key). The App's private key never reaches this computer: Slice hands GitHub's one-time code to the server (a
//! [`Grant`] on `slice-merge install`'s stdin), and the server exchanges it for the key itself.
//!
//! Setup checks the server and uploads `slice-merge` before GitHub's page opens. A code the server didn't spend is
//! kept (in memory, for [`KEEP_CODE`]) so Try again installs the same App instead of creating another. An install
//! that failed after the exchange still names its App: Slice remembers it, and Finish install upgrades it in place
//! when the server kept its key (else Forget it takes it off the list). When Slice can't tell what the install did
//! (ssh failed or its answer didn't arrive whole), and before Try again uses a code kept from such an install, it asks
//! the server which Apps it has and takes the one that code made, if any: the App whose code fingerprint
//! ([`slice_core::fingerprint::code_fingerprint`]) is the code's. Any other App there (a teammate's) stays unknown to
//! it, so an App that runs for this setup is never left unseen and no one else's is taken over.
//! Setting up again for an owner keeps the old App listed as replaced ([`SetUp::replaced_by`]) until Stop and
//! remove ([`MergeApps::remove`]) pauses it, stops it on its server and forgets it.
//!
//! Every SSH or GitHub call runs on a background thread; [`poll`] lands finished work each frame. Views read the
//! public fields and call the methods; they never block. Tests never reach GitHub or a real server: under
//! `cfg(test)` nothing starts unless a test installed its own seams.

use crate::remote::Host;
use crate::remote::merge_app::BuildId;
use crate::state::State;
use calls::Change;
use serde::{Deserialize, Serialize};
use slice_core::merge_app::{AppName, Build, Entry, Grant, Login, Owner, RepoName, Secret, Status};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
    /// The App a later setup for the same owner made: this one still runs on its server until it is removed there,
    /// and it no longer serves the owner in Slice ([`MergeApps::for_owner`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<AppName>,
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
    /// The Apps whose Keep updating branches switch is on: whether the next pause of that App still lets it bring
    /// branches up to date. Off for every App at start; the queue and that App's row in Settings share its switch.
    pub keep_updating_branches: HashSet<AppName>,
    /// The App an upgrade is on its way to ([`MergeApps::upgrade`]); one at a time.
    pub upgrading: Option<AppName>,
    /// The host whose last upgrade just succeeded (drained by [`poll`] to refresh peer Apps on the same host).
    upgraded_host: Option<Host>,
    /// The last upgrade's App and error, shown until the next upgrade starts.
    pub upgrade_error: Option<(AppName, String)>,
    /// Set up merge App, while it runs and after it finishes, until dismissed.
    pub setup: Option<Setup>,
    /// The App a Stop and remove is on its way to; one at a time.
    pub removing: Option<AppName>,
    /// The last Stop and remove's App and error, shown until the next one starts.
    pub remove_error: Option<(AppName, String)>,
    /// The App the last Stop and remove took off its server and out of the list: Slice says to delete it on GitHub
    /// until dismissed.
    pub removed: Option<SetUp>,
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
    /// Checking the server and uploading `slice-merge` there, before GitHub's page opens.
    Preparing,
    /// The browser is on GitHub's Create page; waiting for it to come back. `url` is the page to open again.
    Creating { url: String },
    /// GitHub made the App; the server exchanges GitHub's code for the App's key and starts the service. The App's
    /// name is known once the server answers.
    Deploying,
    /// Running on the server. Next: install it on repositories ([`slice_core::merge_app::install_url`]).
    Done { set_up: SetUp, status: Box<Status> },
    /// GitHub made the App, but the install stopped with `error`. Slice remembers the App. With `key_saved` (the
    /// server has its key and config) Finish install upgrades it in place ([`MergeApps::finish_install`]); without,
    /// it can never run, and Forget it takes it off the list ([`MergeApps::remove`]).
    Unfinished {
        set_up: SetUp,
        error: String,
        key_saved: bool,
    },
    /// Stopped with this sentence: before or during the deploy (the App on GitHub stays), or after it, when the App
    /// runs on the server but Slice couldn't save `merge-apps.json`. A code the server didn't spend is kept for Try
    /// again ([`MergeApps::keeps_code`]).
    Failed(String),
    /// Stopped with `error` before GitHub: Slice couldn't ask `on` whether an earlier install there, whose answer was
    /// lost, made an App. Try again asks again; Set up anyway doesn't ([`MergeApps::set_up_anyway`]).
    Unchecked { on: Host, error: String },
}

/// The file in Slice's config folder that lists the Apps this Slice set up.
pub const FILE: &str = "merge-apps.json";

/// Pending unsure install checks persisted across restarts: only each code's fingerprint, never the code itself.
pub const UNSURE_FILE: &str = "merge-app-unsure.json";

/// This Slice's version. The `slice-merge` it carries is the same build, so an App reporting another
/// [`Status::version`] is offered an upgrade ([`outdated`]) when builds can't be compared.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// This Slice's release build, as the release workflow sets it at compile time (the `slice-merge` it carries has the
/// same); `None` for a development build.
pub fn build() -> Option<Build> {
    Build::from_env(
        option_env!("SLICE_BUILD_NUMBER"),
        option_env!("SLICE_BUILD_SHA"),
    )
}

/// Whether the App runs another build than this Slice's: different commits when both have a release build; a release
/// build on one side only; else different version strings (no version arithmetic, so a downgrade is offered too).
pub fn outdated(status: &Status) -> bool {
    differs(status, build().as_ref())
}

/// [`outdated`] against `slice`'s build.
pub(crate) fn differs(status: &Status, slice: Option<&Build>) -> bool {
    match (&status.build, slice) {
        (Some(app), Some(slice)) => app.sha != slice.sha,
        (Some(_), None) | (None, Some(_)) => true,
        (None, None) => status.version.trim() != VERSION,
    }
}

/// The App's build or version next to Slice's: "App build 413, same as Slice", "App build 412 · Slice build 413", with
/// versions where a side has no build: "App 0.1.0, same as Slice", "App 0.0.9 · Slice 0.1.0", "App 0.1.0 · Slice
/// build 413".
pub fn version_line(status: &Status) -> String {
    line(status, build().as_ref())
}

/// [`version_line`] against `slice`'s build.
pub(crate) fn line(status: &Status, slice: Option<&Build>) -> String {
    // The server sends the App's sha: it may be short or not hex at all.
    let short = |b: &Build| b.sha.get(..7).unwrap_or(&b.sha).to_owned();
    let (app, ours) = match (&status.build, slice) {
        // Two builds of one number (a rerun) are told apart by their commits.
        (Some(a), Some(b)) if a.number == b.number && a.sha != b.sha => (
            format!("build {} ({})", a.number, short(a)),
            format!("build {} ({})", b.number, short(b)),
        ),
        (a, b) => (
            a.as_ref().map_or_else(
                || status.version.trim().to_owned(),
                |a| format!("build {}", a.number),
            ),
            b.map_or_else(|| VERSION.to_owned(), |b| format!("build {}", b.number)),
        ),
    };
    if differs(status, slice) {
        format!("App {app} · Slice {ours}")
    } else {
        format!("App {app}, same as Slice")
    }
}

/// What Upgrade installs: "build 413" for a release, else this Slice's version.
pub fn carried() -> String {
    match build() {
        Some(b) => format!("build {}", b.number),
        None => VERSION.to_owned(),
    }
}

/// How many log entries Slice asks the server for.
pub const LOG_LIMIT: usize = 200;

/// How long Slice keeps a setup code the server didn't spend: GitHub's codes last an hour.
pub const KEEP_CODE: Duration = Duration::from_secs(55 * 60);

/// Background work in flight.
#[derive(Default)]
pub(crate) struct Work {
    setup: Option<SetupWork>,
    status: HashMap<AppName, Job<Status>>,
    logs: HashMap<(AppName, String), Job<Vec<Entry>>>,
    send: Option<Job<()>>,
    upgrade: Option<Job<()>>,
    remove: Option<Job<()>>,
    /// Per-owner (lowercase login) codes and unsure install checks from failed setups.
    kept: HashMap<String, Kept>,
    /// Apps whose running status read started before a pause or resume landed: read again when it lands.
    stale: HashSet<AppName>,
    /// `merge-apps.json` didn't parse and is still in place: moved aside before the next write.
    broken: bool,
}

/// A background call over SSH.
type Job<T> = JoinHandle<Result<T, String>>;

/// The running setup's progress, its owner, and its cancel flag.
struct SetupWork {
    owner: String,
    progress: Receiver<Progress>,
    cancel: Arc<AtomicBool>,
}

/// What a setup's background thread reports, in order.
enum Progress {
    /// GitHub's Create page is at this address.
    Url(String),
    /// GitHub made the App; deploying it.
    Deploying,
    /// How it ended.
    Done(Outcome),
}

/// How a setup's background work ended.
enum Outcome {
    /// Installed (GitHub's code is already dropped).
    Installed(Box<(SetUp, Status)>),
    /// The install failed after the exchange: the App exists; the flag says whether its key is on the server.
    Unfinished(SetUp, String, bool),
    /// Stopped with this sentence; `unspent` is GitHub's code and/or unsure check when the server didn't spend it,
    /// or may not have.
    Failed(String, Option<Kept>),
    /// The server an earlier install may have reached couldn't be asked, for this reason; what was kept goes back.
    Unchecked(Host, String, Kept),
}

/// An install that started and whose answer hasn't arrived whole, persisted on disk (only the code's fingerprint, never the code
/// itself) so another owner's setup or a restart can't lose it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Unsure {
    pub owner: String,
    pub host: Host,
    pub fingerprint: String,
}

/// GitHub's code (in memory only) and/or unsure check from a setup whose install failed, kept for Try again.
struct Kept {
    /// The one-time code and when it expires ([`KEEP_CODE`] after GitHub gave it). `None` after a restart: the raw
    /// code is held only in memory and never written to disk.
    code: Option<(Grant, Instant)>,
    /// The server and fingerprint Slice still has to check before creating a new App for this owner. `None` when
    /// the server said the code is unspent, so no App can have it.
    unsure: Option<Unsure>,
}

impl Kept {
    /// Whether this holds a code that hasn't expired yet.
    fn fresh_code(&self) -> bool {
        self.code
            .as_ref()
            .is_some_and(|(_, expires)| Instant::now() < *expires)
    }

    fn is_unsure(&self) -> bool {
        self.unsure.is_some()
    }
}

fn owner_key(owner: &str) -> String {
    owner.trim().to_ascii_lowercase()
}

impl MergeApps {
    /// Reads `merge-apps.json` (empty when missing; empty with [`MergeApps::store_error`] when unreadable).
    pub fn load() -> MergeApps {
        match crate::theme::store::config_dir() {
            Some(dir) => MergeApps::load_from(&dir),
            None => MergeApps::default(),
        }
    }

    /// Reads `dir`'s `merge-apps.json`. A setup reads `merge-app-unsure.json` itself, as another window may change it.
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

    /// The App that serves repositories of `owner` (GitHub logins ignore case), if this Slice set one up: never one
    /// a later setup replaced.
    pub fn for_owner(&self, owner: &str) -> Option<&SetUp> {
        self.list
            .iter()
            .find(|a| a.replaced_by.is_none() && a.owner.eq_ignore_ascii_case(owner))
    }

    /// Whether Slice keeps GitHub's code from a failed setup for `owner`, so Try again installs that App instead of
    /// creating another.
    pub fn keeps_code(&self, owner: &str) -> bool {
        self.work
            .kept
            .get(&owner_key(owner))
            .is_some_and(Kept::fresh_code)
    }

    /// Starts Set up merge App for `owner` on `host`: checks the server and uploads `slice-merge` there, opens
    /// GitHub's Create page in the browser, then installs. With a code kept from a failed setup for `owner`
    /// ([`MergeApps::keeps_code`]) it installs that App instead of opening GitHub; when the server's answer to that
    /// install was lost, it first asks the server for the App the code made, even once the code has expired, after
    /// another owner's setup, or after a restart. Replaces a finished or failed setup; ignored while one runs,
    /// including a cancelled one whose deploy hasn't returned yet (its App must still be remembered), and while an
    /// upgrade or a removal runs (two installs would race on one server).
    pub fn start_setup(&mut self, owner: String, host: Host) {
        if self.busy() {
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
        let recorded = match calls.dir().map(|dir| (recorded(&dir, &owner), dir)) {
            Some((Ok(recorded), _)) => recorded,
            None => None,
            Some((Err(why), dir)) => {
                self.setup = Some(Setup {
                    owner,
                    host,
                    step: Step::Failed(format!(
                        "Slice couldn't read its record of unfinished installs, so it didn't start another: {why}. To set up without it, delete {UNSURE_FILE} in {}.",
                        dir.display()
                    )),
                });
                return;
            }
        };
        // Drop any non-unsure code held for another owner when a new setup starts, but keep every other owner's
        // unsure check (and its code, if still fresh) intact.
        let key = owner_key(&owner);
        self.work.kept.retain(|k, v| k == &key || v.is_unsure());
        // An expired code can't install, but while Slice couldn't tell whether the server used it, the server may run
        // the App it made: `set_up` asks before it creates another.
        let mut kept = self.work.kept.remove(&key).unwrap_or(Kept {
            code: None,
            unsure: None,
        });
        kept.unsure = kept.unsure.or(recorded);
        let kept = Some(kept).filter(|kept| kept.fresh_code() || kept.is_unsure());
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        self.work.setup = Some(SetupWork {
            owner: owner.clone(),
            progress: rx,
            cancel: cancel.clone(),
        });
        self.setup = Some(Setup {
            owner: owner.clone(),
            host: host.clone(),
            step: Step::Preparing,
        });
        std::thread::spawn(move || {
            let done = set_up(&*calls, &owner, &host, kept, &cancel, &tx);
            let _ = tx.send(Progress::Done(done));
        });
    }

    /// Set up anyway, for a setup that stopped at [`Step::Unchecked`]: forgets the earlier install Slice couldn't ask
    /// about, and its code, and starts over, so GitHub creates a new App. One the earlier install made stays on its
    /// server, unknown to Slice.
    pub fn set_up_anyway(&mut self) {
        if self.busy() {
            return;
        }
        let Some(Setup {
            owner,
            host,
            step: Step::Unchecked { error, .. },
        }) = &mut self.setup
        else {
            return;
        };
        let (owner, host) = (owner.clone(), host.clone());
        // Left in the file, the record would only stop the new setup at the same check.
        if let Some(Err(why)) = (calls::get().and_then(|c| c.dir())).map(|dir| change_unsure(&dir, &owner, None)) {
            *error = format!("Slice couldn't remove its record of the earlier install: {why}. Try Set up anyway again.");
            return;
        }
        self.work.kept.remove(&owner_key(&owner));
        self.start_setup(owner, host);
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

    /// Reads `app`'s status again (Auto-merge calls this when it opens and on each inbox refresh; Settings
    /// when it opens).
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
    /// status again; with `keep_updating_branches` the App still brings branches up to date. Ignored while another
    /// pause or resume is on its way.
    pub fn pause(
        &mut self,
        app: &AppName,
        repo: Option<&str>,
        by: &str,
        keep_updating_branches: bool,
    ) {
        self.send(
            app,
            repo,
            by,
            Change::Pause {
                keep_updating_branches,
            },
        );
    }

    /// Resumes `repo` (`None`: everything and every repository), as [`MergeApps::pause`].
    pub fn resume(&mut self, app: &AppName, repo: Option<&str>, by: &str) {
        self.send(app, repo, by, Change::Resume);
    }

    fn send(&mut self, app: &AppName, repo: Option<&str>, by: &str, change: Change) {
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
            pause: change != Change::Resume,
        });
        let app = app.clone();
        self.work.send = Some(std::thread::spawn(move || {
            calls.pause(&host, &app, name.as_ref(), &login, change)
        }));
    }

    /// Finish install for an App whose install stopped after GitHub made it ([`Step::Unfinished`]): upgrades it in
    /// place, which writes and starts its service. The step closes once that lands without an error.
    pub fn finish_install(&mut self, app: &AppName) {
        self.upgrade(app);
    }

    /// Stop and remove for an App a later setup replaced, or any App this Slice set up: pauses everything on it as
    /// `by`, stops its service on its server and moves its folder aside there (`slice-merge uninstall`, which keeps
    /// the key), then forgets it and says to delete it on GitHub ([`MergeApps::removed`]). An App its server no
    /// longer has is forgotten too. Ignored while a setup, upgrade or another removal runs.
    pub fn remove(&mut self, app: &AppName, by: &Login) {
        if self.busy() {
            return;
        }
        let Some(host) = self.host(app) else { return };
        let Some(calls) = calls::get() else { return };
        self.remove_error = None;
        self.removed = None;
        self.removing = Some(app.clone());
        let (app, by) = (app.clone(), by.clone());
        self.work.remove = Some(std::thread::spawn(move || {
            // Paused first, so an App whose service won't stop merges nothing more; a pause that fails (an App
            // already gone) doesn't stop the removal.
            let pause = Change::Pause {
                keep_updating_branches: false,
            };
            let _ = calls.pause(&host, &app, None, &by, pause);
            calls.uninstall(&host, &app)
        }));
    }

    /// For the `settings-merge-app-failed-kept` scene: a code kept for `owner`, as a failed install leaves it
    /// (`unsure`: one whose outcome on that server Slice couldn't tell).
    pub fn keep_code_for_scene(&mut self, owner: &str, unsure: Option<Host>) {
        let grant = Grant {
            code: Secret::new("scene".into()),
            owner: owner.into(),
        };
        let unsure = unsure.map(|host| Unsure {
            owner: owner.into(),
            host,
            fingerprint: slice_core::fingerprint::code_fingerprint("scene"),
        });
        self.work.kept.insert(
            owner_key(owner),
            Kept {
                code: Some((grant, Instant::now() + KEEP_CODE)),
                unsure,
            },
        );
    }

    /// Dismisses the note about the App the last Stop and remove took off its server.
    pub fn dismiss_removed(&mut self) {
        self.removed = None;
    }

    /// Upgrades `app` in place on its server to the `slice-merge` this Slice carries, then reads its status again.
    /// Ignored while another upgrade, a setup or a removal runs.
    pub fn upgrade(&mut self, app: &AppName) {
        if self.busy() {
            return;
        }
        let Some(host) = self.host(app) else { return };
        let Some(calls) = calls::get() else { return };
        self.upgrade_error = None;
        self.upgrading = Some(app.clone());
        let app = app.clone();
        self.work.upgrade = Some(std::thread::spawn(move || calls.upgrade(&host, &app)));
    }

    fn host(&self, app: &AppName) -> Option<Host> {
        self.list
            .iter()
            .find(|a| &a.app == app)
            .map(|a| a.host.clone())
    }

    /// Whether a setup, an upgrade or a removal is on its way, so none other may start: each changes `slice-merge`
    /// on a server.
    pub fn busy(&self) -> bool {
        self.upgrading.is_some()
            || self.removing.is_some()
            || self.setup_running()
            || self.work.setup.is_some()
    }

    /// Whether `app`'s Keep updating branches switch is on.
    pub fn keeps_updating_branches(&self, app: &AppName) -> bool {
        self.keep_updating_branches.contains(app)
    }

    /// Flips `app`'s Keep updating branches switch.
    pub fn flip_keep_updating_branches(&mut self, app: &AppName) {
        if !self.keep_updating_branches.remove(app) {
            self.keep_updating_branches.insert(app.clone());
        }
    }

    fn setup_running(&self) -> bool {
        matches!(
            self.setup,
            Some(Setup {
                step: Step::Preparing | Step::Creating { .. } | Step::Deploying,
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
        if let Some(result) = take_finished(&mut self.work.send) {
            let sending = self.sending.take();
            match result {
                Ok(()) => {
                    if let Some(sending) = sending {
                        self.read_again(sending.app);
                    }
                }
                Err(e) => self.send_error = Some(e),
            }
            changed = true;
        }
        if let Some(result) = take_finished(&mut self.work.upgrade) {
            if let Some(app) = self.upgrading.take() {
                match result {
                    Ok(()) => {
                        self.clear_unfinished(&app);
                        if let Some(host) = self.host(&app) {
                            self.refresh_host(&host);
                            self.upgraded_host = Some(host);
                        } else {
                            self.read_again(app);
                        }
                    }
                    Err(e) => self.upgrade_error = Some((app, e)),
                }
            }
            changed = true;
        }
        if let Some(result) = take_finished(&mut self.work.remove) {
            if let Some(app) = self.removing.take() {
                match result {
                    Ok(()) => {
                        self.clear_unfinished(&app);
                        self.forget(&app);
                    }
                    Err(e) => self.remove_error = Some((app, e)),
                }
            }
            changed = true;
        }
        changed
    }

    /// Dismisses an active `Step::Unfinished` for `app` once Finish install or Forget it succeeded.
    fn clear_unfinished(&mut self, app: &AppName) {
        if matches!(&self.setup, Some(Setup { step: Step::Unfinished { set_up, .. }, .. }) if &set_up.app == app)
        {
            self.setup = None;
        }
    }

    /// Takes `app`, which no longer runs on its server, out of the list and saves it.
    fn forget(&mut self, app: &AppName) {
        let Some(at) = self.list.iter().position(|a| &a.app == app) else {
            return;
        };
        let gone = self.list.remove(at);
        self.status.remove(app);
        self.logs.retain(|(a, _), _| a != app);
        self.keep_updating_branches.remove(app);
        if self.upgrade_error.as_ref().is_some_and(|(a, _)| a == app) {
            self.upgrade_error = None;
        }
        if let Err(e) = self.save() {
            self.remove_error = Some((
                app.clone(),
                format!(
                    "{app} is stopped on {}, but Slice couldn't update its list: {e}.",
                    gone.host.as_str()
                ),
            ));
        }
        self.removed = Some(gone);
    }

    /// Refreshes status for every Merge App installed on `host` (e.g. after a shared `slice-app` upgrade)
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
            self.read_again(app);
        }
    }

    /// Reads `app`'s status after a change on its server; a read already running may have looked before the change,
    /// so it reads again after that one.
    fn read_again(&mut self, app: AppName) {
        if self.work.status.contains_key(&app) {
            self.work.stale.insert(app);
        } else {
            self.refresh(&app);
        }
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
                Err(TryRecvError::Disconnected) => {
                    let unsure = (calls::get().and_then(|c| c.dir()))
                        .and_then(|dir| recorded(&dir, &work.owner).ok().flatten());
                    let kept = unsure.map(|unsure| Kept {
                        code: None,
                        unsure: Some(unsure),
                    });
                    Progress::Done(Outcome::Failed(STOPPED.into(), kept))
                }
            };
            changed = true;
            match progress {
                Progress::Url(url) => {
                    if let Some(
                        setup @ Setup {
                            step: Step::Preparing | Step::Creating { .. },
                            ..
                        },
                    ) = &mut self.setup
                    {
                        setup.step = Step::Creating { url };
                    }
                }
                Progress::Deploying => {
                    if let Some(setup) = &mut self.setup {
                        setup.step = Step::Deploying;
                    }
                }
                Progress::Done(Outcome::Failed(e, unspent)) => {
                    let owner = self
                        .work
                        .setup
                        .take()
                        .map(|w| w.owner)
                        .unwrap_or_default();
                    if let Some(kept) = unspent {
                        self.work.kept.insert(owner_key(&owner), kept);
                    }
                    self.save_unsure(&owner);
                    if let Some(setup) = &mut self.setup {
                        setup.step = Step::Failed(e);
                    }
                }
                Progress::Done(Outcome::Unchecked(on, error, kept)) => {
                    // `merge-app-unsure.json` still holds the check: nothing to save.
                    if let Some(work) = self.work.setup.take() {
                        self.work.kept.insert(owner_key(&work.owner), kept);
                    }
                    if let Some(setup) = &mut self.setup {
                        setup.step = Step::Unchecked { on, error };
                    }
                }
                Progress::Done(Outcome::Unfinished(set_up, error, key_saved)) => {
                    // Remembered even when the setup was dismissed meanwhile: the App exists. Without its key it can
                    // never run, so it doesn't replace the App that serves the owner now.
                    self.work.setup = None;
                    let step = match self.remember(set_up.clone(), key_saved) {
                        Ok(()) => {
                            // Its row needs a status for Finish install (or Remove) once the step closes.
                            self.refresh(&set_up.app);
                            Step::Unfinished {
                                set_up,
                                error,
                                key_saved,
                            }
                        }
                        Err(e) => Step::Failed(format!("{error} {e}")),
                    };
                    if let Some(setup) = &mut self.setup {
                        setup.step = step;
                    }
                }
                Progress::Done(Outcome::Installed(done)) => {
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
                    let step = match self.remember(set_up.clone(), true) {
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

    /// Adds `set_up` to the list and saves it. The same App set up again takes its old entry's place. With
    /// `replaces`, another App still serving the same owner stays listed as replaced by it ([`SetUp::replaced_by`]):
    /// it keeps running on its server until it is removed there. The install's record goes only once the list is
    /// saved: until then it's all a restarted Slice has to find the App by.
    fn remember(&mut self, set_up: SetUp, replaces: bool) -> Result<(), String> {
        let host = set_up.host.as_str().to_string();
        let owner = set_up.owner.clone();
        self.list.retain(|a| a.app != set_up.app);
        for old in &mut self.list {
            if replaces
                && old.replaced_by.is_none()
                && old.owner.eq_ignore_ascii_case(&set_up.owner)
            {
                old.replaced_by = Some(set_up.app.clone());
            }
        }
        self.list.push(set_up);
        if let Err(why) = self.save() {
            return Err(format!(
                "The merge App runs on {host}, but Slice couldn't remember it: {why}."
            ));
        }
        self.save_unsure(&owner);
        Ok(())
    }

    /// Writes the list to `merge-apps.json`, first moving an unreadable one aside. The error is a clause.
    fn save(&mut self) -> Result<(), String> {
        let dir = calls::get()
            .and_then(|c| c.dir())
            .ok_or("there's no config folder")?;
        if self.work.broken {
            set_aside(&dir).map_err(|e| e.to_string())?;
            self.work.broken = false;
            self.store_error = Some(format!(
                "Slice couldn't read {FILE}, so it moved it to {BROKEN} in {}.",
                dir.display()
            ));
        }
        let json = serde_json::to_vec_pretty(&self.list).map_err(|e| e.to_string())?;
        crate::private_file::write(&dir.join(FILE), &json).map_err(|e| e.to_string())
    }

    /// Makes `owner`'s entry in `merge-app-unsure.json` the check still pending for them, or removes it when there's
    /// none. Best effort: an entry left behind only makes their next setup check first.
    fn save_unsure(&self, owner: &str) {
        let Some(dir) = calls::get().and_then(|c| c.dir()) else {
            return;
        };
        let kept = self.work.kept.get(&owner_key(owner));
        let _ = change_unsure(&dir, owner, kept.and_then(|k| k.unsure.clone()));
    }
}

/// `owner`'s install in `dir`'s `merge-app-unsure.json`, to check before their next setup.
fn recorded(dir: &Path, owner: &str) -> std::io::Result<Option<Unsure>> {
    let unsure = read_unsure(dir)?;
    Ok((unsure.into_iter()).find(|u| owner_key(&u.owner) == owner_key(owner)))
}

/// The unsure checks in `dir`'s `merge-app-unsure.json`; none when it's missing. One that can't be read is an error,
/// never empty: it may hold the only trace of an App.
fn read_unsure(dir: &Path) -> std::io::Result<Vec<Unsure>> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    match std::fs::read(dir.join(UNSURE_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Puts `entry` in place of `owner`'s in `dir`'s `merge-app-unsure.json` (fingerprints only, never raw codes), and
/// removes the file when none are left. Every other owner's entry stays, also one another Slice window just wrote:
/// the file is read again under a lock.
fn change_unsure(dir: &Path, owner: &str, entry: Option<Unsure>) -> std::io::Result<()> {
    let _lock = lock_unsure(dir)?;
    let path = dir.join(UNSURE_FILE);
    let mut unsure = read_unsure(dir)?;
    unsure.retain(|u| owner_key(&u.owner) != owner_key(owner));
    unsure.extend(entry);
    if unsure.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    }
    unsure.sort_by(|a, b| a.owner.cmp(&b.owner));
    crate::private_file::write(&path, &serde_json::to_vec_pretty(&unsure)?)
}

/// Keeps other Slice windows from changing `dir`'s `merge-app-unsure.json` until it is dropped. They hold it for one
/// small write, so waiting longer than 2 seconds is an error.
fn lock_unsure(dir: &Path) -> std::io::Result<crate::private_file::Lock> {
    use std::fs::TryLockError;
    std::fs::create_dir_all(dir)?;
    let lock = crate::private_file::Lock::open(&dir.join("merge-app-unsure.lock"))?;
    let start = Instant::now();
    loop {
        match lock.0.try_lock() {
            // A file system without locks: the read right before each write still catches all but a tie.
            Ok(()) | Err(TryLockError::Error(_)) => return Ok(lock),
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(std::io::Error::other("another Slice window is saving"));
            }
        }
    }
}

/// Adds the install about to start to `dir`'s `merge-app-unsure.json`, in place of its owner's earlier one, so Slice
/// closing before the answer doesn't lose the App it makes. The setup's own thread writes it, before the server gets
/// the code.
fn record_install(dir: Option<&Path>, install: &Unsure) -> Result<(), String> {
    let dir = dir.ok_or("there's no config folder")?;
    change_unsure(dir, &install.owner, Some(install.clone())).map_err(|e| e.to_string())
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

/// The setup's background steps: check the server and upload `slice-merge` there, ask GitHub what kind of account
/// `owner` is, create the App in the browser, then hand GitHub's code to the server, which exchanges it for the
/// App's key and starts the service. With `kept` (a code from a failed setup the server didn't spend), the browser
/// step is skipped; when Slice couldn't tell whether that install spent it, Slice first asks that server whether the
/// code made an App ([`made`]): then that App is the setup's, and the code is dropped. The code is dropped (and
/// zeroed) as soon as the install returns, unless the server didn't spend it, or Slice can't tell and the server has
/// no App it made: then it goes back for Try again.
fn set_up(
    calls: &dyn Calls,
    owner: &str,
    host: &Host,
    kept: Option<Kept>,
    cancel: &AtomicBool,
    tx: &Sender<Progress>,
) -> Outcome {
    let failed = |e: String| Outcome::Failed(e, None);
    let staged = match calls.stage(host) {
        Ok(id) => id,
        // A code kept from before is still good for Try again.
        Err(e) => return Outcome::Failed(e, kept),
    };
    if let Some(unsure) = kept.as_ref().and_then(|k| k.unsure.clone()) {
        // The check lists with a build staged on that server, which may not be the one typed now.
        let build = if &unsure.host == host {
            Ok(staged.clone())
        } else {
            calls.stage(&unsure.host)
        };
        match build.and_then(|build| {
            made(
                calls,
                &unsure.owner,
                &unsure.fingerprint,
                &unsure.host,
                &build,
            )
        }) {
            Ok(Some(app)) => return adopt(calls, app),
            Ok(None) => {}
            Err(e) => {
                let e = if &unsure.host == host {
                    e
                } else {
                    format!(
                        "Slice has to check {} first, where the last install's answer was lost: {e}",
                        unsure.host.as_str()
                    )
                };
                let kept = kept.expect("the check came from it");
                return Outcome::Unchecked(unsure.host, e, kept);
            }
        }
    }
    // An expired code (or a restart, which keeps only the fingerprint) that made no App there is dropped: GitHub
    // creates a new one.
    let (grant, expires) = match kept
        .and_then(|k| k.code)
        .filter(|(_, expires)| Instant::now() < *expires)
    {
        Some(kept) => kept,
        None => {
            let org = match calls.org(owner) {
                Ok(org) => org,
                Err(e) => return failed(e),
            };
            let owner = Owner {
                login: owner.to_string(),
                org,
            };
            if cancel.load(Ordering::SeqCst) {
                return failed(CANCELLED.into());
            }
            match calls.create(&owner, &|url| drop(tx.send(Progress::Url(url))), cancel) {
                Ok(code) => (
                    Grant {
                        code: Secret::new(code),
                        owner: owner.login,
                    },
                    Instant::now() + KEEP_CODE,
                ),
                Err(e) => return failed(e),
            }
        }
    };
    // Cancel pressed until now stops here; once the deploy starts it finishes, and its App is remembered.
    if cancel.load(Ordering::SeqCst) {
        return failed(CANCELLED.into());
    }
    let unsure = Unsure {
        owner: grant.owner.clone(),
        host: host.clone(),
        fingerprint: slice_core::fingerprint::code_fingerprint(grant.code.expose()),
    };
    if let Err(why) = record_install(calls.dir().as_deref(), &unsure) {
        // Without the record, or the list it stands in for, Slice could lose the App: GitHub's code isn't used yet.
        return Outcome::Failed(
            format!("Slice couldn't save its record of this install in its config folder, so it didn't start it: {why}."),
            Some(Kept {
                code: Some((grant, expires)),
                unsure: None,
            }),
        );
    }
    let _ = tx.send(Progress::Deploying);
    match calls.install(host, &staged, &grant) {
        Ok(status) => Outcome::Installed(Box::new((
            SetUp {
                owner: grant.owner.clone(),
                app: status.app.clone(),
                app_id: status.app_id,
                host: host.clone(),
                replaced_by: None,
            },
            status,
        ))),
        // Slice can't tell what the server did: what it has says.
        Err(f) if f.unsure => {
            let error = match made(calls, &grant.owner, &unsure.fingerprint, host, &staged) {
                Ok(Some(app)) => return adopt(calls, app),
                Ok(None) => f.error,
                Err(e) => format!(
                    "{} Slice couldn't check which merge Apps {} has: {e} Try again checks first.",
                    f.error,
                    host.as_str()
                ),
            };
            Outcome::Failed(
                error,
                Some(Kept {
                    code: Some((grant, expires)),
                    unsure: Some(unsure),
                }),
            )
        }
        Err(f) => match f.app {
            Some((app, app_id)) => Outcome::Unfinished(
                SetUp {
                    owner: grant.owner.clone(),
                    app,
                    app_id,
                    host: host.clone(),
                    replaced_by: None,
                },
                f.error,
                f.key_saved,
            ),
            None if f.code_spent => failed(f.error),
            None => Outcome::Failed(
                f.error,
                Some(Kept {
                    code: Some((grant, expires)),
                    unsure: None,
                }),
            ),
        },
    }
}

/// The App whose code fingerprint on `host` is `fingerprint`, if the server has one (`slice-merge install` keeps it
/// beside the App's config). Every other App there (a teammate's, one `slice-merge setup` or an older build
/// installed) stays unknown to this setup.
fn made(
    calls: &dyn Calls,
    owner: &str,
    fingerprint: &str,
    host: &Host,
    staged: &BuildId,
) -> Result<Option<SetUp>, String> {
    Ok(calls
        .apps(host, staged)?
        .into_iter()
        .find(|a| a.code_fingerprint.as_deref() == Some(fingerprint))
        .map(|a| SetUp {
            owner: owner.to_string(),
            app: a.app,
            app_id: a.app_id,
            host: host.clone(),
            replaced_by: None,
        }))
}

/// Ends a setup with the App [`made`] found: installed when its status reads, else unfinished with its key there.
fn adopt(calls: &dyn Calls, app: SetUp) -> Outcome {
    match calls.status(&app.host, &app.app) {
        Ok(status) => Outcome::Installed(Box::new((app, status))),
        Err(e) => Outcome::Unfinished(app, e, true),
    }
}

const CANCELLED: &str = "Set up merge App was cancelled.";

/// Marks a read of `key` as running: `Loading`, or the last answer with `again`.
pub(crate) fn reading<K: std::hash::Hash + Eq, T>(map: &mut HashMap<K, Reading<T>>, key: K) {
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
pub(crate) fn landed<K: std::hash::Hash + Eq, T>(
    map: &mut HashMap<K, Reading<T>>,
    key: K,
    job: Job<T>,
) {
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

/// Joins a finished single-job slot, mapping a panicked thread to [`STOPPED`].
fn take_finished<T>(slot: &mut Option<Job<T>>) -> Option<Result<T, String>> {
    slot.as_ref().is_some_and(JoinHandle::is_finished).then(|| {
        slot.take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Err(STOPPED.into()))
    })
}

/// The keys of the jobs that finished.
pub(crate) fn finished<K: Clone, T>(jobs: &HashMap<K, JoinHandle<T>>) -> Vec<K> {
    jobs.iter()
        .filter(|(_, job)| job.is_finished())
        .map(|(key, _)| key.clone())
        .collect()
}

/// Drains finished background reading jobs into `readings`, returning the keys that landed.
pub(crate) fn drain_readings<K: std::hash::Hash + Eq + Clone, T>(
    jobs: &mut HashMap<K, Job<T>>,
    readings: &mut HashMap<K, Reading<T>>,
) -> Vec<K> {
    let done = finished(jobs);
    for key in &done {
        let job = jobs.remove(key).unwrap();
        landed(readings, key.clone(), job);
    }
    done
}

/// Lands finished background work. Called from `state::poll` every frame; true when something changed.
/// Keeps the window polling while a read, pause or resume runs, so its answer shows when it arrives.
pub fn poll(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool {
    let changed = s.merge_apps.land();
    if let Some(host) = s.merge_apps.upgraded_host.take() {
        s.api_apps.refresh_host(&host);
    }
    let work = &s.merge_apps.work;
    if !work.status.is_empty() || !work.logs.is_empty() || work.send.is_some() {
        tx.wake_at(now + 0.05);
    }
    changed
}
