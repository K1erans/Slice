//! Tear model: what Slice shows from its first frame, across launches, sign-outs, repository
//! switches, and repositories that vanish or break while Slice is closed.
//!
//! 1. A launch that reopens a repository never draws onboarding, on any frame.
//! 2. It lands on the repository that was open last, or on Welcome when that one can't open.
//! 3. A quit at any moment of a launch or an opening loses neither.
//! 4. No page offers or shows the sample data that scenes and tests are built on.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rune::{Runtime, TextEdit};
use serde::{Deserialize, Serialize};
use slice_tear_perf::accounts::{self, Step as Onboarding};
use slice_tear_perf::state::{PrFilter, Route, SettingsTab, State};
use slice_tear_perf::views::add_repo::{self, AddTab};
use slice_tear_perf::{UiHandle, local};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const REPOS: usize = 3;
/// Names only the sample data has.
const SAMPLE: [&str; 5] = ["Demo", "acme", "payments-api", "web-dashboard", "ledger"];

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    /// Welcome's own buttons, as far as choosing a repository.
    Onboard,
    Open { repo: usize },
    /// The picker's choice, by index: also ones it must refuse.
    Switch { index: usize },
    /// Quit and start again.
    Relaunch,
    /// Start, quit after `frames`, then start again.
    QuitDuringLaunch { frames: usize },
    /// Open `repo`, quit after `frames`, then start again.
    QuitDuringOpen { repo: usize, frames: usize },
    /// Move the folder away, or back.
    ToggleFolder { repo: usize },
    /// Move `.git` away, or back: the folder exists and can't open.
    ToggleGit { repo: usize },
    CorruptLastRepo,
    SignOut,
    /// Every page and the repository picker.
    Tour,
}

struct Slice {
    ui: Option<UiHandle>,
    dir: PathBuf,
    onboarded: bool,
    last: Option<usize>,
}

/// The config folder is process-wide.
static ENV: Mutex<()> = Mutex::new(());

fn ensure(name: &str, ok: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if ok { Ok(()) } else { Err(Failure::assert(name, msg)) }
}

impl Slice {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("slice-tear-launch-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("config")).unwrap();
        let dir = dir.canonicalize().unwrap();
        for i in 0..REPOS {
            let root = dir.join(format!("repo-{i}"));
            fs::create_dir(&root).unwrap();
            for args in [
                &["init", "-q", "-b", "main"][..],
                &["-c", "user.name=T", "-c", "user.email=t@example.test", "commit", "-q", "--allow-empty", "-m", "Base"],
            ] {
                let ok = Command::new("git").arg("-C").arg(&root).args(args).status().unwrap().success();
                assert!(ok, "git {args:?}");
            }
            fs::write(root.join("notes.txt"), "Edited").unwrap();
        }
        Self { ui: None, dir, onboarded: false, last: None }
    }

    fn root(&self, repo: usize) -> PathBuf {
        self.dir.join(format!("repo-{repo}"))
    }

    fn opens(&self, repo: usize) -> bool {
        self.root(repo).join(".git").exists()
    }

    fn run<R: Send + 'static>(&self, f: impl FnOnce(&mut Runtime<State>) -> R + Send + 'static) -> R {
        self.ui.as_ref().unwrap().run(f)
    }

    fn start(&mut self) {
        self.ui = None;
        self.ui = Some(UiHandle::launch());
    }

    fn frames(&self, frames: usize) {
        self.run(move |rt| for _ in 0..frames { rt.frame(0.02); });
    }

    fn settle(&self) -> Result<(), Failure> {
        ensure("settles", self.run(settle), "still busy after 20 s")
    }

    fn open_repo(&self) -> Option<usize> {
        let root = self.run(|rt| match rt.state.local.location() {
            Some(local::Location::Local(root)) if rt.state.is_local() => Some(root.clone()),
            _ => None,
        })?;
        (0..REPOS).find(|&i| self.root(i) == root)
    }

    /// Whether a launch must open a repository, whichever of `may_be` was saved last.
    fn reopens(&self, may_be: &[Option<usize>]) -> bool {
        self.onboarded && may_be.iter().all(|r| r.is_some_and(|r| self.opens(r)))
    }

    /// Watches the first `frames` of a launch that is about to be quit.
    fn watch_frames(&self, frames: usize) -> Result<(), Failure> {
        let reopens = self.reopens(&[self.last]);
        self.run(move |rt| (0..frames).try_for_each(|frame| launch_frame(rt, frame, reopens)))
    }

    /// Watches every frame of a launch, then checks where it landed.
    fn watch(&mut self, may_be: &[Option<usize>]) -> Result<(), Failure> {
        let onboarded = self.onboarded;
        let reopens = self.reopens(may_be);
        self.run(move |rt| {
            let start = Instant::now();
            for frame in 0.. {
                launch_frame(rt, frame, reopens)?;
                if rt.state.local.launching().is_none() && !busy(rt) { break; }
                ensure("settles", start.elapsed() < Duration::from_secs(20), "the launch never ends")?;
                thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        })?;
        self.settle()?;
        let landed = self.open_repo();
        let expected: Vec<_> = may_be
            .iter()
            .map(|r| r.filter(|&r| onboarded && self.opens(r)))
            .collect();
        ensure("lands-on-the-last-repository", expected.contains(&landed), format!("landed on {landed:?}, expected one of {expected:?}"))?;
        if landed.is_some() { self.last = landed; }
        Ok(())
    }

    fn onboard(&mut self) -> Result<(), Failure> {
        self.run(|rt| {
            rt.click("welcome/local-only");
            rt.frame(0.05);
            rt.click("welcome/continue");
        });
        self.settle()?;
        ensure("onboards", self.run(|rt| rt.state.accounts.step == Onboarding::Repository), "Welcome's buttons lead to the repository step")?;
        self.onboarded = true;
        Ok(())
    }

    fn submit(&self, repo: usize) {
        let root = self.root(repo).to_string_lossy().into_owned();
        self.run(move |rt| {
            rt.update(|s, tx| add_repo::open_tab(s, AddTab::Local, s.route == Route::Welcome, tx));
            rt.update(move |s, _| s.add_repo_ui.local_path = TextEdit::new(&root));
            rt.frame(0.02);
            rt.click("add-repo/submit");
        });
    }

    /// What must hold whenever Slice is at rest.
    fn at_rest(&self) -> Result<(), Failure> {
        let onboarded = self.onboarded;
        self.run(move |rt| {
            let s = &rt.state;
            ensure("launch-ends", s.local.launching().is_none(), "still launching at rest")?;
            ensure("welcome-or-a-real-repository", (s.route == Route::Welcome) != s.is_local() || !onboarded, format!("{:?}, local: {}", s.route, s.is_local()))?;
            ensure("only-welcome-without-a-repository", s.is_local() || s.route == Route::Welcome, format!("{:?}", s.route))?;
            no_sample(rt, "at rest")
        })
    }
}

impl Drop for Slice {
    fn drop(&mut self) {
        self.ui = None;
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Draws one frame of a launch and checks what it shows.
fn launch_frame(rt: &mut Runtime<State>, frame: usize, reopens: bool) -> Result<(), Failure> {
    rt.frame(0.02);
    let (welcome, blank) = (rt.find("welcome").is_some(), rt.find("launch").is_some());
    let launching = rt.state.local.launching().is_some();
    ensure("no-onboarding-while-launching", !(launching && welcome), format!("frame {frame}"))?;
    ensure("reopening-never-shows-onboarding", !(reopens && welcome), format!("frame {frame}"))?;
    ensure("something-shows", welcome || blank || rt.state.is_local(), format!("frame {frame}"))
}

fn busy(rt: &Runtime<State>) -> bool {
    rt.state.local.busy() || rt.state.local.opening
}

fn settle(rt: &mut Runtime<State>) -> bool {
    let start = Instant::now();
    for _ in 0..4 { rt.frame(0.05); }
    while busy(rt) {
        if start.elapsed() > Duration::from_secs(20) { return false; }
        thread::sleep(Duration::from_millis(1));
        rt.frame(0.05);
    }
    for _ in 0..4 { rt.frame(0.05); }
    true
}

fn no_sample(rt: &Runtime<State>, place: &str) -> Result<(), Failure> {
    let elements = rt.elements();
    let found = elements
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text.as_deref())
        .find(|t| SAMPLE.iter().any(|name| t.contains(name)));
    ensure("no-sample-data", found.is_none(), format!("{place} shows {found:?}"))
}

struct Launch;

impl Host for Launch {
    type App = Slice;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Slice, Failure> {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = Slice::new();
        // SAFETY: only this lock's holder starts Slice, and its workers don't read the environment meanwhile.
        unsafe { std::env::set_var("SLICE_CONFIG_DIR", app.dir.join("config")) };
        app.start();
        app.watch(&[None])?;
        app.onboard()?;
        Ok(app)
    }

    fn act(&self, app: &mut Slice, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let last_repo = app.dir.join("config/last_repo.json");
        // SAFETY: as in `open`.
        unsafe { std::env::set_var("SLICE_CONFIG_DIR", app.dir.join("config")) };
        let forget = || if ctx.bug.as_deref() == Some("forget-last-repo") { let _ = fs::remove_file(&last_repo); };
        match step {
            Step::Onboard => {
                if !app.onboarded { app.onboard()?; }
            }
            Step::Open { repo } => {
                if !app.onboarded { return Ok(()); }
                let before = app.open_repo();
                app.submit(repo);
                app.settle()?;
                let now = app.open_repo();
                if app.opens(repo) {
                    ensure("opens", now == Some(repo), format!("{now:?} instead of {repo}"))?;
                    app.last = now;
                } else {
                    ensure("a-failed-open-changes-nothing", now == before, format!("{before:?} became {now:?}"))?;
                    ensure("a-failed-open-says-why", app.run(|rt| rt.state.local.error.is_some()), "no error")?;
                    app.run(|rt| rt.click("add-repo/cancel"));
                    app.settle()?;
                }
            }
            Step::Switch { index } => {
                if app.open_repo().is_none() { return Ok(()); }
                let before = app.open_repo();
                let to = app.run(move |rt| match rt.state.local.paths.get(&index) {
                    Some(local::Location::Local(root)) => Some(root.clone()),
                    _ => None,
                });
                app.run(move |rt| rt.update(|s, tx| local::select(s, index, tx)));
                app.settle()?;
                let target = to.and_then(|root| (0..REPOS).find(|&i| app.root(i) == root)).filter(|&r| app.opens(r));
                let now = app.open_repo();
                ensure("switches-only-to-real-repositories", now == target.or(before), format!("{before:?} to {index}: {now:?}"))?;
                // A refused switch saves nothing.
                if target.is_some() { app.last = now; }
            }
            Step::Relaunch => {
                forget();
                app.start();
                app.watch(&[app.last])?;
            }
            Step::QuitDuringLaunch { frames } => {
                app.start();
                app.watch_frames(frames)?;
                app.start();
                app.watch(&[app.last])?;
            }
            Step::QuitDuringOpen { repo, frames } => {
                if !app.onboarded { return Ok(()); }
                app.submit(repo);
                app.frames(frames);
                let before = app.last;
                app.start();
                let after = if app.opens(repo) { Some(repo) } else { before };
                app.watch(&[before, after])?;
            }
            Step::ToggleFolder { repo } => toggle(app.root(repo), app.dir.join(format!("away-{repo}"))),
            Step::ToggleGit { repo } => {
                if app.root(repo).exists() {
                    toggle(app.root(repo).join(".git"), app.root(repo).join("not-git"));
                }
            }
            Step::CorruptLastRepo => {
                if last_repo.exists() {
                    fs::write(&last_repo, "{broken").unwrap();
                    app.last = None;
                }
            }
            Step::SignOut => {
                app.run(|rt| rt.update(accounts::sign_out));
                app.settle()?;
                app.onboarded = false;
                app.last = None;
                // Signing out leaves the window on Welcome; what was open must not come back.
                app.start();
                app.watch(&[None])?;
            }
            Step::Tour => {
                if app.open_repo().is_none() { return Ok(()); }
                app.run(|rt| {
                    for route in [
                        Route::AutoMerge, Route::PullRequests(PrFilter::All), Route::PullRequests(PrFilter::Yours),
                        Route::History, Route::Branch(0), Route::Stashes, Route::Tags, Route::AutoWiki, Route::ApiBot,
                        Route::Settings(SettingsTab::Account), Route::Settings(SettingsTab::Git), Route::Changes,
                    ] {
                        let place = format!("{route:?}");
                        rt.update(|s, _| s.navigate(route));
                        settle(rt);
                        no_sample(rt, &place)?;
                    }
                    rt.click("sidebar/repo");
                    settle(rt);
                    no_sample(rt, "The repository picker")?;
                    rt.update(|s, _| s.sidebar_ui.repo_picker.close());
                    settle(rt);
                    Ok(())
                })?;
            }
        }
        app.at_rest()
    }
}

fn toggle(here: PathBuf, away: PathBuf) {
    if here.exists() { fs::rename(here, away).unwrap() } else if away.exists() { fs::rename(away, here).unwrap() }
}

impl Test for Launch {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "launch".into(),
            description: Some("Launching into the last repository without onboarding, and no sample data anywhere".into()),
            max_steps: Some(12),
            bug: Some("forget-last-repo".into()),
            hosts: vec!["slice".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn state(&self) {}

    fn hosts(&self) -> Hosts {
        Hosts::new().host("slice", Launch)
    }

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Step>> {
        let mut steps = vec![Step::Onboard, Step::Onboard, Step::Relaunch, Step::Relaunch, Step::CorruptLastRepo, Step::SignOut, Step::Tour];
        for repo in 0..REPOS {
            steps.extend([Step::Open { repo }, Step::Open { repo }, Step::ToggleFolder { repo }, Step::ToggleGit { repo }]);
            steps.extend([0, 1, 3, 8].map(|frames| Step::QuitDuringOpen { repo, frames }));
        }
        // The first four are the sample repositories.
        steps.extend([0, 3, 4, 5, 6].map(|index| Step::Switch { index }));
        steps.extend([0, 1, 2, 6].map(|frames| Step::QuitDuringLaunch { frames }));
        steps.into_iter().map(Choice::exact).collect()
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("slice", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Launch)])
}
