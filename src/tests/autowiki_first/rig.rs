//! A repository with an origin, and a stand-in coding tool that writes its wiki: all of it real but the tool.

use crate::autowiki::first::{First, Proposed};
use crate::autowiki::Store;
use crate::autowiki::record::Record;
use crate::local::tests::settle;
use crate::local::{self, Location, Open};
use crate::remote::test_sshd::{FakeSsh, server_binary, servers};
use crate::remote::{Client, Host, Transport};
use crate::state::State;
use crate::tests::guide_engine::alive;
use crate::views::review::job::Engine;
use rune::{App, Env, Runtime};
use serde::Deserialize;
use serde_json::{Value, json};
use slice_core::fixture::{Repo, isolate_git};
use slice_core::harness::{Harness, Tools};
use slice_core::wiki::{Page, PageId, copy};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const WITHIN: Duration = Duration::from_secs(30);

/// In everything the checkout has that its origin doesn't.
pub const UNPUBLISHED: &str = "unpublished";

/// `src/retry.rs` on the default branch. The checkout has an older one.
pub const RETRY: &str = "\
//! Tries failed payments again.

pub const TRIES: u32 = 3;

// The provider counts a request against the limit even when it times out, so a failed payment
// waits before the next try.
pub const WAIT_SECS: u64 = 30;

pub fn retry(pay: impl Fn() -> bool) -> bool {
    (0..TRIES).any(|_| pay())
}
";

/// The pages the outline proposes, in its order.
pub const PROPOSED: [&str; 4] = ["Overview", "Testing", "Contributing", "Retries"];

/// One run of the stand-in, as it noted it down.
#[derive(Deserialize)]
pub struct Call {
    /// "outline", "page <title>", "check <title>", "again <title>", "judge" or "edit <title>".
    pub ask: String,
    pub pid: u32,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub prompt: String,
    /// Every file in its folder, with its text.
    pub files: BTreeMap<String, String>,
    pub head: String,
}

impl Call {
    /// What follows `option` on the command line.
    pub fn option(&self, option: &str) -> &str {
        let at = self.argv.iter().position(|a| a == option);
        &self.argv[at.unwrap_or_else(|| panic!("no {option}")) + 1]
    }
}

/// The checkout, its origin, the tool and Slice's folders, all in one temporary folder.
pub struct Rig {
    pub dir: TempDir,
    pub at: Location,
    /// The default branch's newest commit when the rig was made. The checkout has never seen it.
    pub commit: String,
    /// Every file of the checkout before Slice saw it, but Git's objects.
    before: BTreeMap<PathBuf, Vec<u8>>,
    pub ssh: Option<FakeSsh>,
    _cache: ProcessCache,
}

impl Rig {
    /// The repository is on this computer.
    pub fn here() -> Rig {
        Rig::new(Location::Local)
    }

    /// The repository is on `host`, whose Slice server runs over a fake `ssh`.
    pub fn on_host(host: &str) -> Rig {
        let mut rig = Rig::reached_as(host);
        let ssh = FakeSsh::detached(&format!("export {}; ", rig.host_env()));
        rig.register(ssh.transport(servers(server_binary())));
        rig.ssh = Some(ssh);
        rig
    }

    /// The repository is on `host`, which the test makes reachable with [`Rig::register`].
    pub fn reached_as(host: &str) -> Rig {
        let host = Host::parse(host).unwrap();
        Rig::new(|path| Location::Remote { host, path })
    }

    fn new(at: impl FnOnce(PathBuf) -> Location) -> Rig {
        isolate_git();
        let dir = tempfile::Builder::new()
            .prefix("slice-whole-wiki")
            .tempdir()
            .unwrap();
        for folder in ["app", "config", "cache", "tmp", "claude/answers"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        for folder in ["claude/hold", "claude/limit"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        // Copied by another process: a file this one wrote can't be run while a fork still has it open.
        let script = dir.path().join("claude/script");
        fs::write(&script, include_str!("claude.py")).unwrap();
        let copied = Command::new("install")
            .args(["-m", "700"])
            .args([&script, &dir.path().join("claude/claude")])
            .status();
        assert!(copied.unwrap().success());

        let root = dir.path().join("app").canonicalize().unwrap();
        let mut rig = Rig {
            dir,
            at: at(root),
            commit: String::new(),
            before: BTreeMap::new(),
            ssh: None,
            _cache: ProcessCache::enter(),
        };
        rig.answers();
        rig.checkout();
        rig.commit = rig.push(&[
            ("src/retry.rs", RETRY),
            (
                "CONTRIBUTING.md",
                "# Contributing\n\nEvery change comes with a test, so that a bug can't come back.\n",
            ),
        ]);
        rig.before = files(rig.root());
        rig
    }

    pub fn root(&self) -> &Path {
        self.at.path()
    }

    /// Git in the checkout.
    pub fn git(&self, args: &[&str]) -> String {
        git(self.root(), args)
    }

    /// A clone behind its origin, with every kind of work that isn't published.
    fn checkout(&self) {
        let root = self.root();
        let write = |name: &str, text: &str| {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        self.git(&["init", "--quiet", "-b", "main"]);
        self.git(&["config", "user.name", "Slice Test"]);
        self.git(&["config", "user.email", "slice@example.test"]);
        self.git(&["config", "commit.gpgsign", "false"]);
        write(
            "README.md",
            "# Payments\n\nTakes card payments for shops.\n",
        );
        write("src/retry.rs", "pub const TRIES: u32 = 2;\n");
        self.git(&["add", "."]);
        self.git(&["commit", "--quiet", "-m", "Take payments"]);
        let origin = self.origin();
        self.git(&["clone", "--quiet", "--bare", ".", &origin]);
        self.git(&["remote", "add", "origin", &origin]);
        self.git(&["fetch", "--quiet"]);
        self.git(&["remote", "set-head", "origin", "main"]);
        self.git(&["branch", "--quiet", "-u", "origin/main"]);

        self.git(&["switch", "--quiet", "-c", "topic"]);
        write("topic.txt", UNPUBLISHED);
        self.git(&["add", "."]);
        self.git(&["commit", "--quiet", "-m", UNPUBLISHED]);
        write("README.md", &format!("{UNPUBLISHED}, stashed\n"));
        self.git(&["stash", "push", "--quiet"]);
        write("README.md", &format!("{UNPUBLISHED}, changed\n"));
        write("staged.txt", UNPUBLISHED);
        self.git(&["add", "staged.txt"]);
        write("untracked.txt", UNPUBLISHED);
    }

    fn origin(&self) -> String {
        let origin = self.dir.path().join("origin.git");
        origin.to_str().unwrap().to_owned()
    }

    /// Someone else pushes a commit with `files` to the default branch.
    pub fn push(&self, files: &[(&str, &str)]) -> String {
        let other = self.dir.path().join("other");
        git(
            self.dir.path(),
            &["clone", "--quiet", &self.origin(), "other"],
        );
        for (name, text) in files {
            let path = other.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        git(&other, &["add", "."]);
        let who = ["-c", "user.name=Else", "-c", "user.email=else@example.test"];
        let commit = ["commit", "--quiet", "-m", "Someone else's change"];
        git(&other, &[&who[..], &commit].concat());
        git(&other, &["push", "--quiet"]);
        let id = git(&other, &["rev-parse", "HEAD"]);
        fs::remove_dir_all(other).unwrap();
        id
    }

    // -----------------------------------------------------------------------
    // The tool

    fn tool(&self) -> PathBuf {
        self.dir.path().join("claude")
    }

    pub fn answer(&self, ask: &str, answer: &Value) {
        fs::write(self.tool().join("answers").join(ask), answer.to_string()).unwrap();
    }

    /// The tool doesn't answer `ask` until [`Rig::let_go`].
    pub fn hold(&self, ask: &str) {
        fs::write(self.tool().join("hold").join(ask), "").unwrap();
    }

    pub fn let_go(&self, ask: &str) {
        fs::remove_file(self.tool().join("hold").join(ask)).unwrap();
    }

    /// Whether the tool is over its usage limit when it is asked `ask`.
    pub fn limit(&self, ask: &str, on: bool) {
        let file = self.tool().join("limit").join(ask);
        match on {
            true => fs::write(file, "").unwrap(),
            false => fs::remove_file(file).unwrap(),
        }
    }

    /// Every run of the tool so far, oldest first.
    pub fn calls(&self) -> Vec<Call> {
        let calls = fs::read_to_string(self.tool().join("calls")).unwrap_or_default();
        // The last line may still be on its way.
        let whole = calls.rfind('\n').map_or("", |end| &calls[..end]);
        whole
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn asked(&self) -> Vec<String> {
        self.calls().into_iter().map(|call| call.ask).collect()
    }

    /// The process id of the tool's `nth` run (from 1) for `ask`, once there is one.
    pub fn running(&self, ask: &str, nth: usize) -> u32 {
        let found = || {
            let calls = self.calls().into_iter().filter(|call| call.ask == ask);
            calls.map(|call| call.pid).nth(nth - 1)
        };
        settled(&format!("{ask}, time {nth}"), || found().is_some());
        found().unwrap()
    }

    /// The outline, and a page for each title in it.
    fn answers(&self) {
        let page = |title: &str, start_from: &str| {
            json!({"id": title.to_lowercase(), "default": "", "title": title, "group": "",
                "questions": [format!("What about {title}?")], "start_from": [start_from]})
        };
        let mut retries = page("Retries", "src/retry.rs");
        retries["default"] = "features".into();
        self.answer(
            "outline",
            &json!({
                "project_kind": "Rust payment service",
                "pages": [page("Overview", "README.md"), page("Testing", "src"),
                    page("Contributing", "CONTRIBUTING.md"), retries],
                "left_out": [{"page": "release", "reason": "Nothing says how it ships."}],
            }),
        );
        self.answer(
            "page Overview",
            &json!({
                "reasons": [],
                "sources": [lines(1, "document", "README.md", 3, 3)],
                "body": "It takes card payments for shops.[^1] Failed ones are tried again: see [[Retries]].\n",
                "unsourced": [],
                "gaps": ["Which shops use it?"],
            }),
        );
        self.answer(
            "page Testing",
            &json!({
                "reasons": [],
                "sources": [lines(4, "code", "src/retry.rs", 9, 11)],
                "body": "`retry` takes the payment as a function.[^4]\n",
                "unsourced": [],
                "gaps": [],
            }),
        );
        self.answer(
            "page Retries",
            &json!({
                "reasons": [{"text": "It waits before the next try, because the provider counts a request even when it times out.",
                    "source": 2, "quote": "The provider counts a request against the limit even when it times out"}],
                // The second stops just short of the comment that states the reason.
                "sources": [lines(1, "code", "src/retry.rs", 9, 11), lines(2, "code", "src/retry.rs", 7, 7)],
                "body": "A failed payment is tried again, three times at most.[^1]\n\n\
                    It waits before the next try, because the provider counts a request even when it times out.[^2] \
                    The wait is 30 seconds so that customers stay calm.[^2]\n",
                "unsourced": [],
                "gaps": [],
            }),
        );
        self.answer(
            "check Retries",
            &json!({"checked": [
                entry(2, "stated", "The provider counts a request against the limit even when it times out", ""),
                entry(3, "not_stated", "", "The wait is 30 seconds."),
            ]}),
        );
        // Asked for under its new name, if a test gives it one.
        for title in ["Contributing", "How to contribute"] {
            let body = "Every change comes with a test, so that a bug can't come back.[^1]\n";
            self.answer(
                &format!("page {title}"),
                &json!({
                    "reasons": [],
                    "sources": [lines(1, "document", "CONTRIBUTING.md", 3, 3)],
                    "body": body,
                    "unsourced": [],
                    "gaps": [],
                }),
            );
            // Words that stand nowhere, then the right ones.
            let quote = "each change needs a test that keeps bugs away";
            self.answer(
                &format!("check {title}"),
                &json!({"checked": [entry(1, "stated", quote, "")]}),
            );
            let quote = "Every change comes with a test, so that a bug can't come back.";
            self.answer(
                &format!("again {title}"),
                &json!({"checked": [entry(1, "stated", quote, "")]}),
            );
        }
    }

    // -----------------------------------------------------------------------
    // The machine

    /// What a host's Slice server gets: this rig's tool, and its cache folder.
    pub fn host_env(&self) -> String {
        format!(
            "SLICE_HARNESS_FIXTURE={} SLICE_CACHE_DIR={}",
            self.tool().display(),
            self.host_cache().display()
        )
    }

    pub fn host_cache(&self) -> PathBuf {
        self.dir.path().join("cache")
    }

    pub fn register(&self, transport: Transport) {
        let Location::Remote { host, .. } = &self.at else {
            panic!("the repository is here");
        };
        Client::register(host, transport);
    }

    /// The clean copies the tool ran in that are still there.
    fn copies(&self) -> BTreeSet<PathBuf> {
        let calls = self.calls().into_iter();
        let folders = calls.map(|call| call.cwd.parent().unwrap().to_owned());
        folders.filter(|folder| folder.exists()).collect()
    }

    /// Waits for the copies and the tool to go, then checks that the checkout is as it was: HEAD, every ref, the
    /// index, the stash, the reflogs, the worktrees, the configuration, and the files, changed and untracked ones too.
    pub fn untouched(&self) {
        settled("the clean copies to go", || self.copies().is_empty());
        self.tools_gone();
        assert_eq!(changed(&self.before, &files(self.root())), [""; 0]);
        assert_eq!(self.private_refs(), "");
        assert_eq!(self.git(&["worktree", "list"]).lines().count(), 1);
        if matches!(self.at, Location::Remote { .. }) {
            let left = fs::read_dir(self.host_cache().join("wiki")).unwrap();
            let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
            assert_eq!(left, ["lock"], "only what makes copies wait for each other");
        }
    }

    pub fn private_refs(&self) -> String {
        self.git(&["for-each-ref", "refs/slice"])
    }

    pub fn tools_gone(&self) {
        let running = || self.calls().iter().any(|call| alive(&call.pid.to_string()));
        settled("the tool to end", || !running());
    }

    // -----------------------------------------------------------------------
    // Slice

    /// A window of Slice with the repository open on its AutoWiki.
    pub fn window(&self) -> Runtime<State> {
        window(self.dir.path(), &self.at)
    }

    /// The wiki's folder on this computer.
    fn wiki(&self) -> PathBuf {
        let mut dirs = fs::read_dir(self.dir.path().join("config/wiki")).unwrap();
        let dir = dirs.next().unwrap().unwrap().path();
        assert!(dirs.next().is_none(), "one repository, one wiki");
        dir
    }

    pub fn saved(&self, file: &str) -> Value {
        serde_json::from_slice(&fs::read(self.wiki().join(file)).unwrap()).unwrap()
    }

    /// The wiki on disk, as another window has it.
    pub fn store(&self) -> Store {
        Store::new(&self.dir.path().join("config"), &self.at)
    }

    /// The pages on disk, by title, each with its file.
    pub fn pages(&self) -> BTreeMap<String, (PathBuf, Page)> {
        let entries = fs::read_dir(self.wiki().join("pages")).unwrap();
        entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "json"))
            .map(|path| {
                let mut page: Page = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                // Only the file's name has it.
                let id = path.file_stem().unwrap().to_str().unwrap();
                page.id = PageId(u64::from_str_radix(id, 16).unwrap());
                (page.title().to_owned(), (path, page))
            })
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // One that hangs must not outlive the test.
        for call in self.calls() {
            kill(call.pid);
        }
    }
}

/// A window on the repository at `at`, with the tool and Slice's config folder in `dir`.
pub fn window(dir: &Path, at: &Location) -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    settle(&mut rt);
    let config = dir.join("config");
    rt.update(|s, tx| {
        s.local.config = Some(config);
        match at.clone() {
            Location::Local(path) => local::open(s, Open::Existing(path), tx),
            Location::Remote { host, path } => {
                local::open_remote(s, host, Open::Existing(path), tx)
            }
        }
    });
    settle(&mut rt);
    assert_eq!(rt.state.local.error, None);
    assert_eq!(rt.state.local.location(), Some(at));
    rt.state.review_ui.engine = Some(Engine {
        tools: Tools::fixture(&dir.join("claude")),
        harness: Harness::Claude,
        store: dir.join("config"),
    });
    click(&mut rt, "sidebar/more");
    click(&mut rt, "sidebar/autowiki");
    rt
}

pub fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    for _ in 0..4 {
        rt.frame(0.1);
    }
}

pub fn says(rt: &Runtime<State>, words: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
}

/// Fails with what is on screen unless some text holds each of `words`.
pub fn shows(rt: &Runtime<State>, words: &[&str]) {
    for words in words {
        let texts: Vec<_> = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.clone())
            .collect();
        assert!(says(rt, words), "no “{words}” in {texts:#?}");
    }
}

/// Frames until `done`.
pub fn wait(rt: &mut Runtime<State>, what: &str, done: impl Fn(&Runtime<State>) -> bool) {
    let until = Instant::now() + WITHIN;
    while !done(rt) {
        assert!(Instant::now() < until, "stuck waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.1);
    }
}

pub fn settled(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + WITHIN;
    while !done() {
        assert!(Instant::now() < until, "stuck waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn kill(pid: u32) {
    let _ = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status();
}

/// Presses **Generate wiki** and waits for the outline.
pub fn outline(rt: &mut Runtime<State>) {
    click(rt, "autowiki/generate");
    wait(rt, "the outline", |rt| {
        assert!(!says(rt, "The outline couldn't be made"));
        matches!(rt.state.autowiki.first, First::Planned(_))
    });
    rt.frame(0.1);
}

pub fn proposed(rt: &Runtime<State>) -> &Proposed {
    match &rt.state.autowiki.first {
        First::Planned(p) => p,
        _ => panic!("no outline"),
    }
}

/// The outline's row for `title`.
pub fn row(rt: &Runtime<State>, title: &str) -> String {
    let mut rows = proposed(rt).rows.iter();
    let i = rows.position(|r| r.plan.title == title).unwrap();
    format!("autowiki/setup/row/{i}")
}

/// Confirms the outline.
pub fn generate(rt: &mut Runtime<State>) {
    click(rt, "autowiki/setup/generate");
    assert!(!matches!(rt.state.autowiki.first, First::Planned(_)));
}

/// Waits until every page is written and read back.
pub fn finish(rt: &mut Runtime<State>) {
    wait(rt, "the wiki", |rt| {
        if let First::Paused(record) = &rt.state.autowiki.first {
            panic!("it stopped: {record:?}");
        }
        matches!(rt.state.autowiki.first, First::None) && !rt.state.autowiki.busy()
    });
    let toasts = &rt.state.toasts;
    assert!(toasts.iter().any(|t| t.message == "Your wiki is ready"));
    rt.frame(0.1);
}

/// Waits until the run stands still with pages missing.
pub fn paused(rt: &mut Runtime<State>) -> Record {
    wait(rt, "the run to pause", |rt| {
        matches!(rt.state.autowiki.first, First::Paused(_)) && !rt.state.autowiki.busy()
    });
    rt.frame(0.1);
    match &rt.state.autowiki.first {
        First::Paused(record) => (**record).clone(),
        _ => unreachable!("waited for it"),
    }
}

pub fn lines(id: u32, kind: &str, path: &str, start: u32, end: u32) -> Value {
    json!({"id": id, "kind": kind, "path": path, "start": start, "end": end, "ref": ""})
}

pub fn entry(n: u32, verdict: &str, quote: &str, instead: &str) -> Value {
    json!({"n": n, "claim": "why", "quote": quote, "path": "", "verdict": verdict, "instead": instead})
}

fn git(dir: &Path, args: &[&str]) -> String {
    // It would remove the folder when dropped.
    let repo = std::mem::ManuallyDrop::new(Repo {
        root: dir.to_owned(),
    });
    // The inbox fixture's stand-in for Git only looks at the first word.
    repo.git(&[&["-C", "."], args].concat())
}

/// Every file under `root` but Git's objects, with its bytes.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_owned();
            if name == Path::new(".git/objects") {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(name, fs::read(path).unwrap());
            }
        }
    }
    found
}

/// The files that came, went or differ.
fn changed(before: &BTreeMap<PathBuf, Vec<u8>>, now: &BTreeMap<PathBuf, Vec<u8>>) -> Vec<String> {
    let names: BTreeSet<_> = before.keys().chain(now.keys()).collect();
    names
        .into_iter()
        .filter(|name| before.get(*name) != now.get(*name))
        .map(|name| name.display().to_string())
        .collect()
}

/// This test process's own cache folder, removed when its last rig is gone.
struct ProcessCache;

static RIGS: Mutex<usize> = Mutex::new(0);

impl ProcessCache {
    fn enter() -> ProcessCache {
        *RIGS.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        ProcessCache
    }
}

impl Drop for ProcessCache {
    fn drop(&mut self) {
        let mut rigs = RIGS.lock().unwrap_or_else(PoisonError::into_inner);
        *rigs -= 1;
        if *rigs == 0 {
            let _ = fs::remove_dir_all(copy::cache_dir().unwrap());
        }
    }
}
