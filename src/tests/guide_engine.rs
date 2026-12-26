//! Real guides end to end, headless: a fixture repository, a fake `claude` that speaks the
//! stream-json protocol, and the review page from Generate guide to the guided frame.
use crate::guide::{CodeRef, ReviewStatus, ReviewTarget};
use crate::jobs::{JobKind, Revision};
use crate::local::fixture::Repo;
use crate::local::tests::{click, open_local, settle};
use crate::state::{Route, State};
use crate::views::review::frame::{self, Stop};
use crate::views::review::job::{self, Blocked, Engine, Phase};
use crate::views::review::whiteboard;
use rune::Runtime;
use serde_json::{Value, json};
use slice_core::harness::{self, Harness};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

static ID: AtomicUsize = AtomicUsize::new(0);

/// A fake Claude Code in its own folder, which is also its HOME. It records its argv, working
/// directory, pid and each run, then answers every turn with `guide.json`. A file `slow` makes
/// it hang mid-turn until it is stopped (well past any wall time a loaded test box takes);
/// `hold` makes it wait until the file is gone;
/// `overload` makes it fail the way an overloaded API does.
pub(crate) struct Fake {
    dir: PathBuf,
}

const CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$HOME/argv"
pwd > "$HOME/cwd"
echo $$ > "$HOME/pid"
echo run >> "$HOME/runs"
echo '{"type":"system","subtype":"init"}'
while IFS= read -r line; do
  case "$line" in
    *'"control_request"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"slice-interrupt"}}'
      echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":""}'
      ;;
    *)
      echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"git diff --stat"}}]}}'
      if test -f "$HOME/slow"; then sleep 600; fi
      while test -f "$HOME/hold"; do sleep 0.02; done
      if test -f "$HOME/overload"; then
        echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API Error: 529 Overloaded"}'
        exit 1
      fi
      printf '{"type":"result","subtype":"success","is_error":false,"result":"","structured_output":%s}\n' "$(cat "$HOME/guide.json")"
      ;;
  esac
done
"#;

impl Fake {
    pub(crate) fn new(guide: &Value) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slice-guide-engine-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let claude = dir.join("claude");
        fs::write(&claude, CLAUDE).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join("guide.json"), guide.to_string()).unwrap();
        Self { dir }
    }

    pub(crate) fn engine(&self) -> Engine {
        Engine {
            tools: harness::Tools::fixture(&self.dir),
            harness: Harness::Claude,
            store: self.dir.join("store"),
        }
    }

    pub(crate) fn touch(&self, name: &str) {
        fs::write(self.dir.join(name), "").unwrap();
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.dir.join(name)).unwrap();
    }

    pub(crate) fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    pub(crate) fn runs(&self) -> usize {
        self.read("runs").lines().count()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // A hung fake must not outlive the test.
        if let Ok(pid) = self.read("pid").trim().parse::<i32>() {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A guide that places `placed` in one one-way chapter and nothing else.
pub(crate) fn guide(placed: &[&str]) -> Value {
    let diffs: Vec<Value> = placed
        .iter()
        .map(|f| json!({"file": f, "summary": "What changed here."}))
        .collect();
    json!({
        "title": "Retry the ledger client",
        "intent": "Retries failed ledger calls once.",
        "unplacedFiles": [],
        "sections": [{
            "title": "The retry itself",
            "overview": "The client retries once on a timeout.",
            "diffs": diffs,
            "door": {"kind": "one-way", "reason": "Retries can double-charge.", "blastRadius": "Every refund.", "ramifications": "Needs idempotency."},
        }],
    })
}

fn wait(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let start = Instant::now();
    while !done(&rt.state) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    settle(rt);
}

pub(crate) fn phase_is(s: &State, f: fn(&Phase) -> bool) -> bool {
    s.review_ui.real.as_ref().is_some_and(|x| f(&x.phase))
}

pub(crate) fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(label)))
}

/// Whether process `pid` exists, through `kill -0`: macOS has no /proc. A zombie still counts, as it did there.
pub(crate) fn alive(pid: &str) -> bool {
    pid.trim().parse::<u32>().is_ok_and(|pid| pid > 0)
        && std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

#[test]
fn alive_sees_a_running_process_and_not_a_finished_one() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    assert!(alive(&pid), "a running process is alive");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!alive(&pid), "a reaped process is gone");
    assert!(
        !alive("") && !alive("0") && !alive("-1"),
        "no pid is no process"
    );
}

/// A repository with a.rs, b.rs and Cargo.lock committed, then all three edited and new.rs added.
fn changed_repo() -> Repo {
    let repo = Repo::new();
    for (file, body) in [
        ("a.rs", "fn a() {}\n"),
        ("b.rs", "fn b() {}\n"),
        ("Cargo.lock", "version = 3\n"),
    ] {
        fs::write(repo.root.join(file), body).unwrap();
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    for (file, body) in [
        ("a.rs", "fn a() { retry(); }\n"),
        ("b.rs", "fn b() { log(); }\n"),
        ("Cargo.lock", "version = 4\n"),
        ("new.rs", "fn new() {}\n"),
    ] {
        fs::write(repo.root.join(file), body).unwrap();
    }
    repo
}

fn open_with(repo: &Repo, fake: &Fake) -> Runtime<State> {
    let mut rt = open_local(repo);
    rt.state.review_ui.engine = Some(fake.engine());
    rt
}

#[test]
fn local_changes_get_a_real_guide_in_the_frame_and_reopen_from_the_cache() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    click(&mut rt, "changes/review");
    click(&mut rt, "review/generate-guide");
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });

    // The card shows what will be sent: the files with counts, the lock file left out.
    let Phase::Idle(g) = &rt.state.review_ui.real.as_ref().unwrap().phase else {
        unreachable!()
    };
    let sent: Vec<&str> = g.outgoing.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        sent,
        ["a.rs", "b.rs", "new.rs"],
        "tracked edits and the untracked file"
    );
    assert_eq!(g.outgoing.skipped, ["Cargo.lock"]);
    assert!(
        !g.outgoing.prompt.contains("version = 4"),
        "a skipped file's content is never sent"
    );
    assert!(rt.find("review/guide/skip/0").is_some() && shows(&rt, "Cargo.lock"));
    assert!(shows(&rt, "This computer"));
    assert_eq!(fake.runs(), 0, "nothing runs before Generate guide");

    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    let r = rt.state.review.as_ref().unwrap();
    assert_eq!(r.status, ReviewStatus::Ready);
    assert_eq!(r.engine, "Claude Code · sonnet");
    assert!(!r.cached);
    let g = r.guide.as_ref().unwrap();
    assert_eq!(g.sections[0].title, "The retry itself");
    assert_eq!(
        g.unplaced,
        ["b.rs"],
        "the file no chapter placed is missed, the lock file is not"
    );
    let real = r.real.as_ref().unwrap();
    assert_eq!(real.skipped, ["Cargo.lock"]);
    assert!(matches!(real.revision, Revision::LocalChanges { .. }));
    assert!(
        r.files
            .iter()
            .any(|f| f.path == "a.rs" && f.unified.contains("retry()")),
        "the frame reads the real patch"
    );
    // In Paired, a real guide opens on the full diff like the demo; its chapter steps are a
    // toggle away.
    assert!(rt.find("review/full-diff").is_some(), "the full diff first");
    click(&mut rt, "review/work-mode/segment1");
    assert!(rt.find("review/full-diff").is_none());
    assert!(
        shows(&rt, "The retry itself"),
        "the frame shows the real chapter"
    );
    assert_eq!(
        PathBuf::from(fake.read("cwd").trim()),
        repo.root.canonicalize().unwrap(),
        "the job runs in the checkout"
    );
    let argv = fake.read("argv");
    assert!(
        argv.contains("--json-schema") && !argv.contains("gh pr view"),
        "read-only, no PR tools: {argv}"
    );

    // A ref opens its file's chapter.
    rt.update(|s, tx| {
        whiteboard::reveal(
            s,
            &CodeRef {
                file: "a.rs".into(),
                start: 1,
                end: 1,
            },
            tx,
        )
    });
    settle(&mut rt);
    assert_eq!(frame::current(&rt.state).0, Stop::Card(0));

    // Back goes to the walkthrough; Open guide comes back to the same guide.
    click(&mut rt, "prs/back");
    assert!(
        rt.find("review/next").is_some() || rt.find("review/mark").is_some(),
        "the walkthrough"
    );
    assert!(shows(&rt, "Open guide"));
    click(&mut rt, "review/generate-guide");
    assert!(job::ready_shown(&rt.state));

    // A new session for the same revision reads the saved guide instead of running again.
    rt.update(|s, _| {
        s.review_ui.real = None;
        s.review = None;
    });
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the cached guide", job::ready_shown);
    let r = rt.state.review.as_ref().unwrap();
    assert!(r.cached);
    assert!(shows(&rt, "cached guide"));
    assert_eq!(fake.runs(), 1, "no second run");
}

#[test]
fn cancel_stops_the_harness_and_returns_to_the_card() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs"]));
    fake.touch("slow");
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "a progress line", |s| {
        s.review_ui
            .real
            .as_ref()
            .is_some_and(|x| matches!(&x.phase, Phase::Running(r) if !r.progress.is_empty()))
    });
    assert!(shows(&rt, "Bash: git diff --stat"), "live progress");
    let pid = fake.read("pid").trim().to_owned();
    assert!(alive(&pid));

    // Quiet for 30 s on the virtual clock: the heartbeat says so. The fake still hangs, however
    // slowly the box runs these frames.
    for _ in 0..40 {
        rt.frame(1.0);
    }
    assert!(
        phase_is(&rt.state, |p| matches!(p, Phase::Running(_))),
        "still running"
    );
    assert!(
        shows(&rt, "Still thinking…"),
        "the heartbeat after a quiet spell"
    );

    click(&mut rt, "review/guide/cancel");
    assert!(
        phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))),
        "back to the card"
    );
    let start = Instant::now();
    while alive(&pid) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the fake claude is still running"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Nothing late lands on the card.
    for _ in 0..20 {
        rt.frame(0.05);
    }
    assert!(phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))));
    assert!(rt.state.review.is_none());
}

#[test]
fn an_overloaded_harness_shows_why_and_try_again_works() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs"]));
    fake.touch("overload");
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the error", |s| {
        phase_is(s, |p| matches!(p, Phase::Failed(..)))
    });
    assert!(shows(&rt, "The guide could not be written"));
    assert!(
        shows(&rt, "busy or over its usage limit"),
        "the overload in plain words"
    );
    fake.remove("overload");
    click(&mut rt, "review/try-again");
    wait(&mut rt, "the guide", job::ready_shown);
    assert_eq!(fake.runs(), 2);
}

#[test]
fn output_that_is_not_a_guide_is_an_error_naming_the_tool() {
    let repo = changed_repo();
    let fake = Fake::new(&json!({"title": "No chapters", "sections": []}));
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the error", |s| {
        phase_is(s, |p| matches!(p, Phase::Failed(..)))
    });
    assert!(shows(&rt, "Claude Code did not return a usable guide"));
}

#[test]
fn a_branch_guide_reads_the_branch_against_main() {
    let repo = Repo::new();
    fs::write(repo.root.join("base.rs"), "fn base() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["switch", "-c", "topic"]);
    fs::write(repo.root.join("a.rs"), "fn a() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "a"]);
    let fake = Fake::new(&guide(&["a.rs"]));
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, tx| job::open(s, ReviewTarget::Branch, tx));
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    assert!(shows(&rt, "topic vs main"));
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    let r = rt.state.review.as_ref().unwrap();
    let head = repo.git(&["rev-parse", "HEAD"]);
    assert_eq!(
        r.real.as_ref().unwrap().revision,
        Revision::Branch {
            name: "topic".into(),
            head
        }
    );
    assert_eq!(r.files.len(), 1);
    assert!(r.guide.as_ref().unwrap().unplaced.is_empty());
    click(&mut rt, "prs/back");
    assert_eq!(rt.state.route, Route::Branch(rt.state.current_branch));
}

#[test]
fn a_clean_tree_has_nothing_to_send() {
    let repo = Repo::new();
    fs::write(repo.root.join("a.rs"), "fn a() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    let fake = Fake::new(&guide(&["a.rs"]));
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the answer", |s| {
        !phase_is(s, |p| matches!(p, Phase::Gathering(_)))
    });
    assert!(phase_is(&rt.state, |p| matches!(p, Phase::Unreadable(_))));
    assert!(shows(&rt, "nothing to review"));
    assert!(rt.find("review/try-again").is_some());
    assert_eq!(fake.runs(), 0);
}

#[test]
fn without_a_connected_coding_tool_the_card_says_where_to_connect() {
    let repo = changed_repo();
    let mut rt = open_local(&repo);
    click(&mut rt, "changes/review");
    click(&mut rt, "review/generate-guide");
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    let x = rt.state.review_ui.real.as_ref().unwrap();
    assert_eq!(x.runner.blocked, Some(Blocked::NotConnected));
    assert!(rt.find("review/guide/not-connected").is_some());
    assert!(
        rt.find("review/guide/generate").is_none(),
        "nothing to start"
    );
    // Generate can't be forced either, and the walkthrough is still there.
    rt.update(job::generate);
    assert!(phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))));
    click(&mut rt, "prs/back");
    assert!(
        rt.find("review/mark").is_some(),
        "the plain walkthrough still works"
    );
}

#[test]
fn a_new_target_cancels_the_running_job() {
    let repo = changed_repo();
    repo.git(&["switch", "-c", "topic"]);
    let fake = Fake::new(&guide(&["a.rs"]));
    fake.touch("slow");
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the job", |_| !fake.read("pid").is_empty());
    let pid = fake.read("pid").trim().to_owned();
    rt.update(|s, tx| job::open(s, ReviewTarget::Branch, tx));
    settle(&mut rt);
    assert_eq!(
        rt.state.review_ui.real.as_ref().unwrap().target,
        ReviewTarget::Branch
    );
    let start = Instant::now();
    while alive(&pid) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the old job still runs"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A remote repository's guide runs on its host: the real Slice server behind a fake `ssh`
/// runs the fake `claude` there (`SLICE_HARNESS_FIXTURE`), in the host's checkout.
#[test]
fn a_remote_repository_writes_its_guide_on_the_host() {
    use crate::remote::test_sshd::{FakeSsh, server_binary, servers};
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "new.rs"]));
    let ssh = FakeSsh::login(&format!(
        "SLICE_HARNESS_FIXTURE='{}'; export SLICE_HARNESS_FIXTURE; ",
        fake.dir.display()
    ));
    let host = crate::remote::Host::parse("guide-host").unwrap();
    crate::remote::Client::register(&host, ssh.transport(servers(server_binary())));
    let mut rt =
        rune::App::new(crate::spec()).headless_runtime((1360., 820.), rune::Env::new(true, 1.0));
    settle(&mut rt);
    let root = repo.root.canonicalize().unwrap();
    rt.update(|s, tx| {
        crate::local::open_remote(
            s,
            host.clone(),
            crate::local::Open::Existing(root.clone()),
            tx,
        )
    });
    settle(&mut rt);
    assert_eq!(rt.state.local.error, None);
    assert!(rt.state.local.remote().is_some());
    rt.state.review_ui.engine = Some(fake.engine());

    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    assert!(shows(&rt, "guide-host"), "the card names the host");
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    let r = rt.state.review.as_ref().unwrap();
    assert_eq!(r.real.as_ref().unwrap().place, "guide-host");
    assert_eq!(r.guide.as_ref().unwrap().unplaced, ["b.rs"]);
    assert_eq!(
        PathBuf::from(fake.read("cwd").trim()),
        root,
        "the job ran in the host's checkout"
    );
}

fn refresh(rt: &mut Runtime<State>) {
    rt.update(crate::local::refresh);
    settle(rt);
}

fn idle_card(rt: &mut Runtime<State>) {
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
}

fn card(s: &State) -> &job::Gathered {
    match &s.review_ui.real.as_ref().unwrap().phase {
        Phase::Idle(g) => g,
        _ => panic!("not on the summary card"),
    }
}

fn wait_dead(pid: &str, what: &str) {
    let start = Instant::now();
    while alive(pid) {
        assert!(start.elapsed() < Duration::from_secs(5), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn settled(s: &State) -> bool {
    !phase_is(s, |p| matches!(p, Phase::Gathering(_) | Phase::Running(_)))
}

#[test]
fn a_checkout_change_during_a_run_cancels_it_and_never_shows_its_guide() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs"]));
    fake.touch("slow");
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the job", |_| !fake.read("pid").is_empty());
    let pid = fake.read("pid").trim().to_owned();

    // The edits go to the stash; the untracked new.rs stays.
    repo.git(&["stash"]);
    repo.git(&["switch", "-c", "other"]);
    refresh(&mut rt);
    wait(&mut rt, "the change read again", settled);
    wait_dead(&pid, "the job for the old checkout still runs");
    let paths: Vec<&str> = card(&rt.state)
        .outgoing
        .files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(paths, ["new.rs"], "the card is for the new checkout");
    fake.remove("slow");
    for _ in 0..20 {
        rt.frame(0.05);
    }
    assert!(!job::ready_shown(&rt.state));
    assert!(rt.state.review.is_none(), "no guide for the old checkout");
    assert_eq!(fake.runs(), 1);
}

#[test]
fn an_edit_during_a_run_brings_back_the_card_with_the_new_patch() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "c.rs", "new.rs"]));
    fake.touch("slow");
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    let before = card(&rt.state).revision.clone();
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the job", |_| !fake.read("pid").is_empty());
    let pid = fake.read("pid").trim().to_owned();

    fs::write(repo.root.join("c.rs"), "fn c() {}\n").unwrap();
    fs::write(repo.root.join("a.rs"), "fn a() { retry(); retry(); }\n").unwrap();
    refresh(&mut rt);
    wait(&mut rt, "the card for the new patch", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    wait_dead(&pid, "the job for the old patch still runs");
    let g = card(&rt.state);
    assert_ne!(g.revision, before);
    assert!(g.outgoing.files.iter().any(|f| f.path == "c.rs"));

    fake.remove("slow");
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    let r = rt.state.review.as_ref().unwrap();
    assert_ne!(r.real.as_ref().unwrap().revision, before);
    assert!(
        r.files
            .iter()
            .any(|f| f.path == "a.rs" && f.unified.contains("retry(); retry();"))
    );
    assert!(
        r.guide.as_ref().unwrap().unplaced.is_empty(),
        "c.rs is placed"
    );
}

/// A run on `repo`'s local changes that waits for `finish`, and its harness's pid.
fn waiting_run(rt: &mut Runtime<State>, fake: &Fake) -> String {
    fake.touch("hold");
    idle_card(rt);
    click(rt, "review/guide/generate");
    wait(rt, "the job", |_| !fake.read("pid").is_empty());
    fake.read("pid").trim().to_owned()
}

/// The fake answers now, and its process ends: its result waits in the session's channel.
fn answer(fake: &Fake, pid: &str) {
    fake.remove("hold");
    wait_dead(pid, "the fake didn't answer");
}

fn is_running(s: &State) -> bool {
    phase_is(s, |p| matches!(p, Phase::Running(_)))
}

#[test]
fn staging_during_a_run_keeps_it() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    let pid = waiting_run(&mut rt, &fake);

    // Stage, unstage, and a fetch that moves a ref: the code is the same each time.
    for git in [
        &["add", "a.rs"][..],
        &["add", "b.rs"],
        &["reset", "-q", "a.rs"],
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    ] {
        repo.git(git);
        refresh(&mut rt);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            rt.frame(0.05);
        }
        assert!(is_running(&rt.state), "still running after git {git:?}");
        assert!(alive(&pid), "the same harness after git {git:?}");
    }
    answer(&fake, &pid);
    wait(&mut rt, "the guide", job::ready_shown);
    assert_eq!(fake.runs(), 1);
    assert!(rt.find("review/out-of-date").is_none(), "up to date");
}

/// Holds the next read of the change at `revision` where it looks for a saved guide: a pipe
/// stands in for that guide's record until the read has opened it.
struct Gate {
    record: PathBuf,
    opened: mpsc::Receiver<()>,
    held: mpsc::Sender<()>,
}

impl Gate {
    fn new(fake: &Fake, revision: &Revision) -> Self {
        let id = serde_json::to_string(&("job", revision, JobKind::Guide)).unwrap();
        let name = format!("{}.json", blake3::hash(id.as_bytes()).to_hex());
        let record = fake.dir.join("store").join(name);
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        let _ = fs::rename(&record, record.with_extension("aside"));
        let made = std::process::Command::new("mkfifo").arg(&record).status();
        assert!(made.unwrap().success());
        let (send, opened) = mpsc::channel();
        let (held, release) = mpsc::channel::<()>();
        let pipe = record.clone();
        std::thread::spawn(move || {
            let mut file = fs::File::options().write(true).open(&pipe).unwrap();
            let _ = send.send(());
            // A test that fails while it holds the read must not hang.
            let _ = release.recv_timeout(Duration::from_secs(30));
            // What a read without the gate finds.
            let _ = file.write_all(&fs::read(&pipe).unwrap_or_default());
        });
        Self {
            record,
            opened,
            held,
        }
    }

    /// The read is waiting; everyone else sees the store as it was. Dropping this lets it go.
    fn reached(self) -> mpsc::Sender<()> {
        let opened = self.opened.recv_timeout(Duration::from_secs(15));
        fs::remove_file(&self.record).unwrap();
        let _ = fs::rename(self.record.with_extension("aside"), &self.record);
        opened.expect("the change is read again");
        self.held
    }
}

fn frames(rt: &mut Runtime<State>) {
    for _ in 0..20 {
        rt.frame(0.05);
    }
}

fn revision(s: &State) -> Revision {
    match &s.review_ui.real.as_ref().unwrap().phase {
        Phase::Running(r) => r.gathered.revision.clone(),
        _ => card(s).revision.clone(),
    }
}

#[test]
fn a_result_waits_for_the_change_to_be_read_again() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    let pid = waiting_run(&mut rt, &fake);
    let gate = Gate::new(&fake, &revision(&rt.state));
    repo.git(&["add", "a.rs"]);
    refresh(&mut rt);
    let read = gate.reached();
    answer(&fake, &pid);
    frames(&mut rt);
    assert!(is_running(&rt.state), "not shown before the code is known");
    drop(read);
    wait(&mut rt, "the guide", job::ready_shown);
    assert_eq!(fake.runs(), 1);
    assert!(rt.find("review/out-of-date").is_none(), "up to date");
}

#[test]
fn a_waiting_result_is_dropped_when_the_code_did_change() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    let (was, edit) = ("fn a() { retry(); }\n", "fn a() { retry(); retry(); }\n");
    // The edit's revision, to hold its read below.
    fs::write(repo.root.join("a.rs"), edit).unwrap();
    refresh(&mut rt);
    idle_card(&mut rt);
    let edited = revision(&rt.state);
    fs::write(repo.root.join("a.rs"), was).unwrap();
    refresh(&mut rt);

    let pid = waiting_run(&mut rt, &fake);
    assert_ne!(revision(&rt.state), edited);
    let gate = Gate::new(&fake, &edited);
    fs::write(repo.root.join("a.rs"), edit).unwrap();
    refresh(&mut rt);
    let read = gate.reached();
    answer(&fake, &pid);
    frames(&mut rt);
    assert!(is_running(&rt.state));
    drop(read);
    wait(&mut rt, "the card", settled);
    assert_eq!(card(&rt.state).revision, edited);
    assert!(
        rt.state.review.is_none(),
        "the old code's guide isn't shown"
    );
}

#[test]
fn a_second_change_during_the_read_is_read_too() {
    for edited in [false, true] {
        let repo = changed_repo();
        let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
        let mut rt = open_with(&repo, &fake);
        let pid = waiting_run(&mut rt, &fake);
        let before = revision(&rt.state);
        let gate = Gate::new(&fake, &before);
        repo.git(&["add", "a.rs"]);
        refresh(&mut rt);
        let read = gate.reached();
        if edited {
            fs::write(repo.root.join("b.rs"), "fn b() { log(); flush(); }\n").unwrap();
        } else {
            repo.git(&["add", "b.rs"]);
        }
        refresh(&mut rt);
        answer(&fake, &pid);
        frames(&mut rt);
        assert!(is_running(&rt.state));
        drop(read);
        wait(&mut rt, "the last read", settled);
        if edited {
            assert_ne!(card(&rt.state).revision, before);
            assert!(
                rt.state.review.is_none(),
                "the old code's guide isn't shown"
            );
        } else {
            assert!(job::ready_shown(&rt.state));
            assert!(rt.find("review/out-of-date").is_none(), "up to date");
        }
        assert_eq!(fake.runs(), 1);
    }
}

#[test]
fn a_read_that_fails_during_a_run_cancels_it() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    let pid = waiting_run(&mut rt, &fake);
    // The checkout moved again since Slice's last look, so its patch is refused.
    rt.state.local.target.as_mut().unwrap().stamp = "earlier".into();
    wait(&mut rt, "the change read again", settled);
    assert!(shows(&rt, "The checkout changed"));
    wait_dead(&pid, "a job for unknown code still runs");
    assert!(rt.state.review.is_none());

    refresh(&mut rt);
    wait(&mut rt, "the card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
}

#[test]
fn staging_during_a_regenerate_keeps_it_and_cancel_brings_the_guide_back() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);

    fake.touch("hold");
    rt.update(job::regenerate);
    wait(&mut rt, "the second run", |s| {
        fake.runs() == 2 && is_running(s)
    });
    let gate = Gate::new(&fake, &revision(&rt.state));
    repo.git(&["add", "a.rs"]);
    refresh(&mut rt);
    let read = gate.reached();
    answer(&fake, &fake.read("pid"));
    frames(&mut rt);
    assert!(is_running(&rt.state));
    drop(read);
    wait(&mut rt, "the new guide", job::ready_shown);
    assert!(!rt.state.review.as_ref().unwrap().cached, "just written");
    assert_eq!(fake.runs(), 2);

    fake.touch("hold");
    rt.update(job::regenerate);
    wait(&mut rt, "the third run", |s| {
        fake.runs() == 3 && is_running(s)
    });
    let gate = Gate::new(&fake, &revision(&rt.state));
    repo.git(&["add", "b.rs"]);
    refresh(&mut rt);
    let read = gate.reached();
    click(&mut rt, "review/guide/cancel");
    assert!(job::ready_shown(&rt.state), "the guide it was replacing");
    drop(read);
    frames(&mut rt);
    wait_dead(&fake.read("pid"), "the cancelled job still runs");
    assert!(job::ready_shown(&rt.state));
}

#[test]
fn cancel_during_the_read_returns_to_the_card() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    let pid = waiting_run(&mut rt, &fake);
    let gate = Gate::new(&fake, &revision(&rt.state));
    repo.git(&["add", "a.rs"]);
    refresh(&mut rt);
    let read = gate.reached();
    click(&mut rt, "review/guide/cancel");
    wait(&mut rt, "the card", settled);
    wait_dead(&pid, "the cancelled job still runs");
    drop(read);
    frames(&mut rt);
    assert!(phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))));
    assert!(rt.state.review.is_none());
    assert_eq!(fake.runs(), 1);

    fake.remove("hold");
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
}

/// The revision is the patch's text, which says nothing of what a binary holds, or of a file
/// taken out of the index and still there.
#[test]
fn an_edit_the_revision_cannot_see_cancels_the_run() {
    for binary in [true, false] {
        let repo = changed_repo();
        let (file, bodies) = if binary {
            ("data.bin", ["\0one", "\0two"])
        } else {
            repo.git(&["rm", "-q", "--cached", "a.rs"]);
            ("a.rs", ["fn a() { one(); }\n", "fn a() { two(); }\n"])
        };
        fs::write(repo.root.join(file), bodies[0]).unwrap();
        let fake = Fake::new(&guide(&["b.rs", "new.rs"]));
        let mut rt = open_with(&repo, &fake);
        let pid = waiting_run(&mut rt, &fake);
        let before = revision(&rt.state);
        fs::write(repo.root.join(file), bodies[1]).unwrap();
        refresh(&mut rt);
        wait(&mut rt, "the card", settled);
        assert_eq!(card(&rt.state).revision, before, "{file}: the same text");
        wait_dead(&pid, "the job for the old code still runs");
        assert!(rt.state.review.is_none());
    }
}

/// Deleting the file itself leaves the patch and the revision as they were, and nothing hidden in
/// the new checkout: only the one the job started on tells that its code went.
#[test]
fn deleting_a_file_already_out_of_the_index_cancels_the_run() {
    let repo = changed_repo();
    repo.git(&["rm", "-q", "--cached", "a.rs"]);
    let fake = Fake::new(&guide(&["b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    let pid = waiting_run(&mut rt, &fake);
    let before = revision(&rt.state);
    fs::remove_file(repo.root.join("a.rs")).unwrap();
    refresh(&mut rt);
    wait(&mut rt, "the card", settled);
    assert_eq!(card(&rt.state).revision, before, "the same text");
    wait_dead(&pid, "the job for the old code still runs");
    assert!(rt.state.review.is_none());
}

#[test]
fn a_ready_guide_says_when_its_change_moved_on_and_regenerate_reads_it_again() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    let before = rt
        .state
        .review
        .as_ref()
        .unwrap()
        .real
        .as_ref()
        .unwrap()
        .revision
        .clone();
    assert!(rt.find("review/out-of-date").is_none());

    fs::write(repo.root.join("a.rs"), "fn a() { retry(); backoff(); }\n").unwrap();
    refresh(&mut rt);
    for _ in 0..5 {
        rt.frame(0.05);
    }
    assert!(job::ready_shown(&rt.state), "the guide stays");
    assert!(rt.find("review/out-of-date").is_some());
    assert!(shows(
        &rt,
        "The changes have moved on since this guide was written."
    ));

    click(&mut rt, "review/out-of-date/regenerate");
    click(&mut rt, "review/regenerate/confirm");
    wait(&mut rt, "the new guide", |s| {
        fake.runs() == 2 && job::ready_shown(s)
    });
    let r = rt.state.review.as_ref().unwrap();
    assert_ne!(r.real.as_ref().unwrap().revision, before);
    assert!(
        r.files
            .iter()
            .any(|f| f.path == "a.rs" && f.unified.contains("backoff()"))
    );
    assert!(rt.find("review/out-of-date").is_none(), "up to date again");
}

#[test]
fn staging_a_new_file_keeps_the_guide_up_to_date() {
    let repo = changed_repo();
    fs::write(repo.root.join("aa.rs"), "fn aa() {}\n").unwrap();
    let fake = Fake::new(&guide(&["a.rs", "aa.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);

    for file in ["aa.rs", "new.rs"] {
        repo.git(&["add", file]);
        refresh(&mut rt);
        // The index moved, so the guide is in doubt until the change is read again.
        wait(&mut rt, "the guide up to date again", |s| {
            !job::out_of_date(s)
        });
        assert!(job::ready_shown(&rt.state), "the guide stays");
        assert!(rt.find("review/out-of-date").is_none());
    }
    assert_eq!(fake.runs(), 1);

    fs::write(repo.root.join("aa.rs"), "fn aa() { edit(); }\n").unwrap();
    refresh(&mut rt);
    wait(&mut rt, "the edit read", |s| {
        let files = &s.review.as_ref().unwrap().files;
        files.iter().any(|f| f.unified.contains("edit()"))
    });
    assert!(rt.find("review/out-of-date").is_some(), "a real edit does");
}

#[test]
fn regenerate_never_writes_for_the_old_patch() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);

    // Slice hasn't noticed the edit yet: reading the change says so instead of reusing the patch.
    fs::write(repo.root.join("b.rs"), "fn b() { log(); flush(); }\n").unwrap();
    rt.update(job::regenerate);
    wait(&mut rt, "the change read", settled);
    assert!(shows(&rt, "The checkout changed"));
    assert_eq!(fake.runs(), 1, "nothing ran on the old patch");

    // Once it has, the card is for the edit, and Generate writes the guide for it.
    refresh(&mut rt);
    wait(&mut rt, "the card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the new guide", |s| {
        fake.runs() == 2 && job::ready_shown(s)
    });
    let r = rt.state.review.as_ref().unwrap();
    assert!(
        r.files
            .iter()
            .any(|f| f.path == "b.rs" && f.unified.contains("flush()")),
        "never the old patch"
    );
}

#[test]
fn standing_instructions_and_read_my_plan_refresh_the_card() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs"]));
    fake.touch("slow");
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    assert!(
        !card(&rt.state)
            .outgoing
            .prompt
            .contains("ZZZ-STANDING-RULE")
    );

    rt.update(|s, _| s.settings.guide.instructions = "  ZZZ-STANDING-RULE  ".into());
    rt.frame(0.05);
    let g = card(&rt.state);
    assert!(
        g.outgoing.prompt.contains("ZZZ-STANDING-RULE"),
        "the card shows what will be sent"
    );
    let key = g.outgoing.prompt.clone();

    // "Read my plan" changes the context: the change is read again, once.
    rt.update(|s, _| s.settings.guide.read_plan = true);
    rt.frame(0.05);
    assert!(phase_is(&rt.state, |p| matches!(p, Phase::Gathering(_))));
    wait(&mut rt, "the card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    for _ in 0..10 {
        rt.frame(0.05);
        assert!(
            phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))),
            "read once"
        );
    }
    assert_eq!(card(&rt.state).outgoing.prompt, key);

    // Emptied instructions leave the prompt too, and the job gets what the card shows.
    rt.update(|s, _| s.settings.guide.instructions.clear());
    rt.frame(0.05);
    let shown = card(&rt.state).outgoing.prompt.clone();
    assert!(!shown.contains("ZZZ-STANDING-RULE"));
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the job", |s| {
        phase_is(s, |p| matches!(p, Phase::Running(_)))
    });
    let Phase::Running(r) = &rt.state.review_ui.real.as_ref().unwrap().phase else {
        unreachable!()
    };
    assert_eq!(r.gathered.outgoing.prompt, shown);
}

#[test]
fn cancel_with_nothing_running_changes_nothing() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, _| job::cancel(s));
    assert!(rt.state.review_ui.real.is_none());
    idle_card(&mut rt);
    rt.update(|s, _| job::cancel(s));
    rt.update(|s, _| job::cancel(s));
    assert!(phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))));
    assert!(rt.find("review/guide/generate").is_some(), "still the card");
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    rt.update(|s, _| job::cancel(s));
    assert!(job::ready_shown(&rt.state), "the guide stays");
}

#[test]
fn a_regenerate_that_is_cancelled_dropped_or_fails_keeps_the_guide() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    let running = |s: &State| phase_is(s, |p| matches!(p, Phase::Running(_)));
    let reopen = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            s.review_ui.real = None;
            s.review = None;
        });
        rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
        wait(rt, "the saved guide", job::ready_shown);
        assert!(rt.state.review.as_ref().unwrap().cached, "from the cache");
    };

    // Cancel: back to the guide Regenerate was replacing.
    fake.touch("slow");
    rt.update(job::regenerate);
    wait(&mut rt, "the second run", |s| {
        fake.runs() == 2 && running(s)
    });
    click(&mut rt, "review/guide/cancel");
    assert!(job::ready_shown(&rt.state), "the guide, not the card");
    let guide = rt.state.review.as_ref().unwrap().guide.as_ref();
    assert_eq!(guide.unwrap().title, "Retry the ledger client");
    reopen(&mut rt);

    // The session dropped mid-run (another target, or Slice quit): the saved guide stays.
    rt.update(job::regenerate);
    wait(&mut rt, "the third run", |s| fake.runs() == 3 && running(s));
    reopen(&mut rt);

    // A usage limit: the error page, and the saved guide for the next session.
    fake.remove("slow");
    fake.touch("overload");
    rt.update(job::regenerate);
    wait(&mut rt, "the failure", |s| {
        phase_is(s, |p| matches!(p, Phase::Failed(..)))
    });
    reopen(&mut rt);
    assert_eq!(fake.runs(), 4, "no run to get it back");
}

#[test]
fn a_save_in_the_checkout_keeps_review_tools_open() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs"]));
    let mut rt = open_with(&repo, &fake);
    click(&mut rt, "changes/review");
    click(&mut rt, "review/tab/tools");
    assert_eq!(rt.state.review_ui.tools, Some(ReviewTarget::LocalChanges));

    fs::write(repo.root.join("a.rs"), "fn a() { retry(); backoff(); }\n").unwrap();
    refresh(&mut rt);
    for _ in 0..5 {
        rt.frame(0.05);
    }
    assert_eq!(
        rt.state.review_ui.tools,
        Some(ReviewTarget::LocalChanges),
        "Review tools stay open"
    );
    assert_eq!(rt.state.route, Route::Review);
    click(&mut rt, "review/tab/guide");
    assert!(
        rt.find("review/next").is_some() || rt.find("review/mark").is_some(),
        "the walkthrough is a tab away"
    );
}

#[test]
fn a_change_of_only_lock_files_starts_no_guide() {
    let repo = Repo::new();
    for (file, body) in [("a.rs", "fn a() {}\n"), ("Cargo.lock", "version = 3\n")] {
        fs::write(repo.root.join(file), body).unwrap();
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    fs::write(repo.root.join("Cargo.lock"), "version = 4\n").unwrap();
    let fake = Fake::new(&guide(&["Cargo.lock"]));
    let mut rt = open_with(&repo, &fake);
    rt.update(|s, tx| job::open(s, ReviewTarget::LocalChanges, tx));
    wait(&mut rt, "the change read", settled);
    assert!(
        phase_is(&rt.state, |p| matches!(p, Phase::Unreadable(_))),
        "no summary card to generate from"
    );
    assert!(shows(&rt, "There is nothing to guide"));
    for _ in 0..5 {
        rt.frame(0.05);
    }
    assert_eq!(fake.runs(), 0, "no paid run");
}

#[test]
fn regenerate_sends_the_typed_instructions() {
    let repo = changed_repo();
    let fake = Fake::new(&guide(&["a.rs", "b.rs", "new.rs"]));
    let mut rt = open_with(&repo, &fake);
    idle_card(&mut rt);
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    fs::write(repo.root.join("a.rs"), "fn a() { retry(); backoff(); }\n").unwrap();
    refresh(&mut rt);
    for _ in 0..5 {
        rt.frame(0.05);
    }
    click(&mut rt, "review/out-of-date/regenerate");
    click(&mut rt, "review/regenerate/instructions");
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("ZZZ-MIGRATION-FIRST".into()),
        mods: rune::Mods::default(),
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.review_ui.dialogs.instructions.text,
        "ZZZ-MIGRATION-FIRST"
    );
    click(&mut rt, "review/regenerate/confirm");
    wait(&mut rt, "the new guide", |s| {
        fake.runs() == 2 && job::ready_shown(s)
    });
    let Phase::Ready(g) = &rt.state.review_ui.real.as_ref().unwrap().phase else {
        unreachable!()
    };
    assert!(g.outgoing.prompt.contains("ZZZ-MIGRATION-FIRST"));
    assert_eq!(
        rt.state.review.as_ref().unwrap().instructions,
        "ZZZ-MIGRATION-FIRST"
    );
}

#[test]
fn test_placement_changes_prompt_separates_tests_and_splits_the_cache() {
    let repo = Repo::new();
    fs::write(repo.root.join("src.rs"), "fn a() {}\n").unwrap();
    fs::create_dir_all(repo.root.join("tests")).unwrap();
    fs::write(repo.root.join("tests/a_test.rs"), "fn t() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    fs::write(repo.root.join("src.rs"), "fn a() { retry(); }\n").unwrap();
    fs::write(repo.root.join("tests/a_test.rs"), "fn t() { assert!(true); }\n").unwrap();

    let answer = json!({
        "title": "Add retry",
        "intent": "Retries once.",
        "sections": [
            {
                "title": "Retry logic",
                "overview": "Retries on transient failure.",
                "diffs": [{ "file": "src.rs", "summary": "Adds retry." }],
                "door": { "kind": "two-way", "reason": "Easy to undo.", "blastRadius": "Small", "ramifications": "" }
            },
            {
                "title": "Tests",
                "overview": "Before: unchecked. After: retry test passes.",
                "diffs": [{ "file": "tests/a_test.rs", "summary": "Covers retry." }],
                "door": { "kind": "two-way", "reason": "Test only.", "blastRadius": "Minimal", "ramifications": "" }
            }
        ],
        "unplacedFiles": []
    });
    let fake = Fake::new(&answer);
    let mut rt = open_with(&repo, &fake);

    // 1. Default (Last): summary card refreshes when setting changes, and Last puts tests in the Tests card.
    idle_card(&mut rt);
    assert_eq!(card(&rt.state).outgoing.tests, crate::guide::TestsMode::Last);
    assert!(card(&rt.state).outgoing.prompt.contains("The reviewer reads tests separately"));
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "last guide", job::ready_shown);
    let g = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap();
    assert_eq!(g.sections.len(), 1);
    assert_eq!(g.tests.len(), 1);
    assert_eq!(g.tests[0].file, "tests/a_test.rs");
    assert_eq!(g.tests_overview, "Before: unchecked. After: retry test passes.");
    assert_eq!(fake.runs(), 1);

    // 2. Switching to Hide changes the cache key and prompt, and drops tests from the guide.
    rt.update(|s, tx| {
        s.settings.guide.tests = crate::guide::TestsMode::Hide;
        s.review_ui.real = None;
        s.review = None;
        job::open(s, ReviewTarget::LocalChanges, tx);
    });
    wait(&mut rt, "hide card", |s| phase_is(s, |p| matches!(p, Phase::Idle(_))));
    assert!(card(&rt.state).outgoing.prompt.contains("The reviewer does not review tests."));
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "hide guide", job::ready_shown);
    let g = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap();
    assert_eq!(g.sections.len(), 1);
    assert!(g.tests.is_empty());
    assert!(g.unplaced.is_empty());
    assert_eq!(fake.runs(), 2);

    // 3. Reopening Hide hits the cache; switching to Inline misses the cache and refreshes
    // an open Idle card in place, then keeps the Tests chapter inline.
    rt.update(|s, tx| {
        s.review_ui.real = None;
        s.review = None;
        job::open(s, ReviewTarget::LocalChanges, tx);
    });
    wait(&mut rt, "reopened cached hide", job::ready_shown);
    assert_eq!(fake.runs(), 2, "Hide guide was cached");

    rt.update(|s, tx| {
        s.review_ui.real = None;
        s.review = None;
        s.settings.guide.tests = crate::guide::TestsMode::Last;
        job::open(s, ReviewTarget::LocalChanges, tx);
    });
    wait(&mut rt, "last idle card", |s| phase_is(s, |p| matches!(p, Phase::Idle(_))));
    assert!(card(&rt.state).outgoing.prompt.contains("The reviewer reads tests separately"));
    rt.update(|s, _| s.settings.guide.tests = crate::guide::TestsMode::Inline);
    rt.frame(0.05);
    assert_eq!(card(&rt.state).outgoing.tests, crate::guide::TestsMode::Inline);
    assert!(!card(&rt.state).outgoing.prompt.contains("Put every test file"));
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "inline guide", job::ready_shown);
    let g = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap();
    assert_eq!(g.sections.len(), 2);
    assert!(g.tests.is_empty());
    assert_eq!(fake.runs(), 3);
}
