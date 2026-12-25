//! AutoWiki's requests to a host: what comes back, and what a reply may hold.
use super::*;
use slice_core::harness::{Harness, Tools};
use slice_core::job::{JobError, JobErrorKind, Usage};
use slice_core::protocol::{Request, Response};
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::files::Excerpt;
use slice_core::wiki::judge::{Check, JudgeRequest, Judged, PageCheck, PageText, PlannedPage, Why};
use slice_core::wiki::merged::{Merged, MergedPr};
use slice_core::wiki::plan::{JobKind, JobUse, Outline, PlanRequest, Planned, Runner, Worked};
use slice_core::wiki::proposal::{Anchors, Change, Edits};
use slice_core::wiki::revise::{ReviseRequest, Revised};
use slice_core::wiki::write::{PageRequest, Removed, RemovedWhy, WrittenPage};
use slice_core::wiki::setup::Note;
use slice_core::wiki::{Lines, Reason, Source};

fn sha() -> String {
    "a".repeat(40)
}

fn copy() -> CleanCopy {
    CleanCopy {
        repo: "/srv/app".into(),
        root: "/home/me/.cache/slice/wiki/one".into(),
        branch: "main".into(),
        commit: sha(),
    }
}

fn runner() -> Runner {
    Runner {
        harness: Harness::Claude,
        model: None,
        effort: None,
    }
}

fn planned() -> Planned {
    Planned {
        default: None,
        title: "Übersicht 🛠️".into(),
        group: "Start here".into(),
        questions: vec!["What is it?".into()],
        start_from: vec!["src".into()],
    }
}

fn plan_request() -> PlanRequest {
    PlanRequest {
        copy: copy(),
        runner: runner(),
        off: Vec::new(),
        skip: Vec::new(),
        groups: Vec::new(),
        instructions: Vec::new(),
        notes: Vec::new(),
    }
}

fn page_request() -> PageRequest {
    PageRequest {
        copy: copy(),
        runner: runner(),
        page: planned(),
        others: Vec::new(),
        skip: Vec::new(),
        instructions: Vec::new(),
        notes: Vec::new(),
    }
}

fn used() -> JobUse {
    JobUse {
        kind: JobKind::Page,
        usage: Some(Usage {
            input: 1,
            cached: 2,
            output: 3,
        }),
        secs: 4,
        ok: true,
    }
}

fn outline() -> Outline {
    Outline {
        project_kind: "Rust tool".into(),
        pages: vec![planned()],
        left_out: Vec::new(),
    }
}

fn lines() -> Lines {
    Lines {
        path: "src/a.rs".into(),
        start: 3,
        end: 5,
        hash: "b".repeat(64),
        commit: sha(),
    }
}

fn page() -> WrittenPage {
    WrittenPage {
        body: "# One\n\n\tText[^1].\r\n".into(),
        sources: [("1".to_owned(), Source::Code(lines()))].into(),
        reasons: vec![Reason {
            text: "It is so.".into(),
            source: "1".into(),
            quote: "because".into(),
            comment: Some(lines()),
        }],
        gaps: vec!["Why?".into()],
        removed: vec![Removed {
            sentence: "It was so.".into(),
            instead: String::new(),
            why: RemovedWhy::ReasonNotStated,
        }],
    }
}

fn worked<T>(value: T) -> Worked<T> {
    Worked {
        result: Ok(value),
        jobs: vec![used()],
    }
}

fn no_tools() -> Tools {
    Tools::fixture(Path::new("/nonexistent"))
}

/// A client whose host first sends the interim replies `before`, then `reply`.
fn answering(dir: &Path, name: &str, before: &str, reply: &Response) -> (FakeSsh, Arc<Client>) {
    let file = dir.join("answer.json");
    fs::write(&file, serde_json::to_vec(reply).unwrap()).unwrap();
    signing(
        dir,
        name,
        &format!("{before}    send(id, json.load(open({file:?})))"),
    )
}

#[test]
fn a_plan_and_a_page_on_the_host_stream_progress_and_come_back_whole() {
    let progress = "    send(id, {'JobProgress': 'Read: src/a.rs'})\n";
    let never = AtomicBool::new(false);
    let mut seen = Vec::new();
    let dir = tempfile::tempdir().unwrap();
    let reply = Response::WikiPlan(worked(outline()));
    let (_ssh, client) = answering(dir.path(), "fake-wiki-plan", progress, &reply);
    let got = api(&client).wiki_plan(&no_tools(), plan_request(), &never, |l| {
        seen.push(l.to_owned())
    });
    assert_eq!(got, worked(outline()));

    let dir = tempfile::tempdir().unwrap();
    let reply = Response::WikiPage(worked(page()));
    let (_ssh, client) = answering(dir.path(), "fake-wiki-page", progress, &reply);
    let got = api(&client).wiki_page(&no_tools(), page_request(), &never, |l| {
        seen.push(l.to_owned())
    });
    assert_eq!(got, worked(page()));
    assert_eq!(seen, ["Read: src/a.rs", "Read: src/a.rs"]);
}

fn page_text(id: u64) -> PageText {
    PageText {
        id: slice_core::wiki::PageId(id),
        title: "Ledger".into(),
        group: "Engineering".into(),
        questions: vec!["How?".into()],
        body: "It waits 5 seconds[^1].\n".into(),
        sources: [("1".to_owned(), Source::Code(lines()))].into(),
        reasons: page().reasons,
        kept_links: vec!["Old runbook".into()],
        baseline: sha(),
    }
}

fn judge_request() -> JudgeRequest {
    JudgeRequest {
        copy: copy(),
        runner: runner(),
        pages: vec![page_text(1), page_text(2)],
        archived: Vec::new(),
        declined: Vec::new(),
        keep: Vec::new(),
        merged: Merged::default(),
        skip: Vec::new(),
        instructions: Vec::new(),
        notes: Vec::new(),
        asked: Vec::new(),
    }
}

fn judged() -> Judged {
    let check = |id, listed, check| PageCheck {
        page: slice_core::wiki::PageId(id),
        listed,
        check,
        reason: "The timeout is now 8 seconds.".into(),
        evidence: "5 seconds\n8 seconds".into(),
        anchors: Anchors {
            sources: [("1".to_owned(), Source::Code(lines()))].into(),
            reasons: page().reasons,
        },
    };
    let every = vec![
        Why::LinesChanged("src/a.rs".into()),
        Why::FileChanged("src/a.rs".into()),
        Why::FileGone("src/a.rs".into()),
        Why::CommentCode("src/a.rs".into()),
        Why::TermGone("timeout_ms".into()),
        Why::PageArchived("Übersicht".into()),
        Why::Added,
    ];
    Judged {
        pages: vec![check(1, every, Check::Change), check(2, Vec::new(), Check::NoChange)],
        create: vec![PlannedPage {
            plan: Planned {
                title: "Übersicht".into(),
                ..planned()
            },
            reason: "Nothing covers the queue.".into(),
        }],
        questions: Vec::new(),
    }
}

fn merged_pr(number: u32) -> MergedPr {
    MergedPr {
        number,
        title: "Raise it".into(),
        body: String::new(),
        author: "ana".into(),
        trusted: true,
        merged_at: 0,
        commits: Vec::new(),
        discussion: Vec::new(),
        files: Vec::new(),
    }
}

fn revise_request() -> ReviseRequest {
    let page = page_text(1);
    ReviseRequest {
        copy: copy(),
        runner: runner(),
        saved: page.body.clone(),
        page,
        pending: None,
        next_source: 2,
        reason: "The timeout changed.".into(),
        evidence: "5 seconds".into(),
        others: Vec::new(),
        merged: Merged {
            prs: vec![merged_pr(1524)],
            ..Merged::default()
        },
        rejected: Vec::new(),
        skip: Vec::new(),
        instructions: Vec::new(),
        notes: Vec::new(),
    }
}

fn revised() -> Revised {
    Revised {
        edits: Edits {
            changes: vec![Change {
                old: "5 seconds[^1]".into(),
                new: "8 seconds[^1][^2]".into(),
                pr: Some(1524),
                sources: vec!["1".into(), "2".into()],
            }],
            sources: [("2".to_owned(), Source::PullRequest { number: 1524 })].into(),
            reasons: page().reasons,
        },
        removed: page().removed,
        turned_down: 1,
    }
}

#[test]
fn a_judge_and_an_edit_on_the_host_stream_progress_and_come_back_whole() {
    let progress = "    send(id, {'JobProgress': 'Read: src/a.rs'})\n";
    let never = AtomicBool::new(false);
    let mut seen = Vec::new();
    let dir = tempfile::tempdir().unwrap();
    let reply = Response::WikiJudge(worked(judged()));
    let (_ssh, client) = answering(dir.path(), "fake-wiki-judge", progress, &reply);
    let got = api(&client).wiki_judge(&no_tools(), judge_request(), &never, |l| {
        seen.push(l.to_owned())
    });
    assert_eq!(got, worked(judged()));

    let dir = tempfile::tempdir().unwrap();
    let reply = Response::WikiRevise(worked(revised()));
    let (_ssh, client) = answering(dir.path(), "fake-wiki-revise", progress, &reply);
    let got = api(&client).wiki_revise(&no_tools(), revise_request(), &never, |l| {
        seen.push(l.to_owned())
    });
    assert_eq!(got, worked(revised()));
    assert_eq!(seen, ["Read: src/a.rs", "Read: src/a.rs"]);
}

#[test]
fn a_judge_that_answers_something_else_is_refused() {
    let request = Request::WikiJudge {
        request: Box::new(judge_request()),
    };
    let ok = |change: &dyn Fn(&mut Judged)| {
        let mut reply = judged();
        change(&mut reply);
        passes(&request, Response::WikiJudge(worked(reply)))
    };
    assert!(ok(&|_| {}));
    assert!(ok(&|j| j.create.clear()));
    // Every page asked about, once, and no other.
    assert!(!ok(&|j| j.pages.clear()));
    assert!(!ok(&|j| j.pages.truncate(1)));
    assert!(!ok(&|j| j.pages.swap(0, 1)));
    assert!(!ok(&|j| j.pages[1] = j.pages[0].clone()));
    assert!(!ok(&|j| j.pages.push(j.pages[0].clone())));
    assert!(!ok(&|j| j.pages[1].page = slice_core::wiki::PageId(3)));
    for path in ["", "/etc/passwd", "../x", "a\nb", "a\u{202e}b"] {
        for why in [Why::LinesChanged, Why::FileChanged, Why::FileGone, Why::CommentCode] {
            assert!(!ok(&|j| j.pages[0].listed = vec![why(path.into())]), "{path:?}");
        }
    }
    assert!(!ok(&|j| j.pages[0].listed = vec![Why::TermGone("a\u{1b}[31m".into())]));
    assert!(!ok(&|j| j.pages[0].listed = vec![Why::Added; 1001]));
    assert!(!ok(&|j| j.pages[0].reason = "x".repeat(20_001)));
    assert!(!ok(&|j| j.pages[0].evidence = "a\u{0}".into()));
    let anchor = |id: &str, source: Source| ok(&|j| j.pages[0].anchors.sources = [(id.to_owned(), source.clone())].into());
    assert!(anchor("1", Source::Code(Lines { path: "src/b.rs".into(), start: 9, end: 9, ..lines() })));
    assert!(!anchor("2", Source::Code(lines())), "the page has no such source");
    assert!(!anchor("1", Source::Code(Lines { path: "../x".into(), ..lines() })));
    assert!(!anchor("1", Source::Code(Lines { commit: "main".into(), ..lines() })));
    assert!(!anchor("1", Source::Code(Lines { start: 0, ..lines() })));
    assert!(!ok(&|j| j.pages[0].anchors.reasons[0].quote = "a\u{7}".into()));
    assert!(!ok(&|j| j.create = vec![j.create[0].clone(); 101]));
    assert!(!ok(&|j| j.create[0].plan.title = " ".into()));
    assert!(!ok(&|j| j.create[0].plan.start_from = vec!["/etc".into()]));
    assert!(!ok(&|j| j.create[0].reason = "a\u{0}".into()));
    assert!(!passes(&request, Response::WikiRevise(worked(revised()))));
}

#[test]
fn an_edit_that_doesnt_fit_its_page_is_refused() {
    let request = Request::WikiRevise {
        request: Box::new(revise_request()),
    };
    let ok = |change: &dyn Fn(&mut Revised)| {
        let mut reply = revised();
        change(&mut reply);
        passes(&request, Response::WikiRevise(worked(reply)))
    };
    assert!(ok(&|_| {}));
    assert!(ok(&|r| r.edits = Edits::default()), "nothing to change");
    assert!(!ok(&|r| r.edits.changes[0].old = "9 seconds".into()));
    assert!(!ok(&|r| r.edits.changes[0].old = String::new()));
    assert!(!ok(&|r| r.edits.changes.push(r.edits.changes[0].clone())), "two overlap");
    assert!(!ok(&|r| r.edits.changes[0].new = "a\u{1b}[31m".into()));
    assert!(!ok(&|r| r.edits.changes[0].new = "é".repeat(200_000)), "the page gets too long");
    assert!(!ok(&|r| r.edits.changes[0].sources = vec!["3".into()]));
    assert!(!ok(&|r| r.edits.changes[0].sources = vec!["1".into(); 1001]));
    let source = |id: &str, source: Source| {
        ok(&|r| {
            r.edits.sources.insert(id.to_owned(), source.clone());
        })
    };
    assert!(source("3", Source::Code(lines())));
    assert!(!source("", Source::Code(lines())));
    assert!(!source("a\nb", Source::Code(lines())));
    assert!(!source("3", Source::Code(Lines { path: "a/../../x".into(), ..lines() })));
    assert!(!source("3", Source::Commit { id: "main".into() }));
    assert!(!ok(&|r| r.edits.reasons = vec![r.edits.reasons[0].clone(); 1001]));
    assert!(!ok(&|r| r.edits.reasons[0].text = "a\u{0}".into()));
    assert!(!ok(&|r| r.removed[0].sentence = "a\u{0}".into()));
    assert!(!ok(&|r| r.turned_down = usize::MAX));
    assert!(!passes(&request, Response::WikiJudge(worked(judged()))));
}

#[test]
fn a_failed_page_keeps_its_jobs_and_its_error_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let reply = Response::WikiPage(Worked {
        result: Err(JobError {
            kind: JobErrorKind::Limited,
            message: "x".repeat(2000),
        }),
        jobs: vec![used()],
    });
    let (_ssh, client) = answering(dir.path(), "fake-wiki-failed", "", &reply);
    let never = AtomicBool::new(false);
    let got = api(&client).wiki_page(&no_tools(), page_request(), &never, |_| {});
    let e = got.result.unwrap_err();
    assert_eq!(e.kind, JobErrorKind::Limited);
    assert_eq!(e.message.chars().count(), 1001);
    assert_eq!(got.jobs, [used()]);
}

#[test]
fn a_lost_connection_fails_the_page_and_a_cancel_says_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(dir.path(), "fake-wiki-lost", "    os._exit(0)");
    let never = AtomicBool::new(false);
    let got = api(&client).wiki_page(&no_tools(), page_request(), &never, |_| {});
    let e = got.result.unwrap_err();
    assert_eq!(e.kind, JobErrorKind::Failed);
    assert_eq!(e.message, "Lost connection to fake-wiki-lost.");
    assert!(got.jobs.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("cancel.log");
    let (_ssh, client) = signing(
        dir.path(),
        "fake-wiki-cancel",
        &format!(
            "    if 'Cancel' in body:\n        open({log:?}, 'w').write('cancelled')\n        send(id, 'Cancelled')\n    else:\n        send(id, {{'JobProgress': 'Read: a.rs'}})"
        ),
    );
    let cancel = AtomicBool::new(false);
    let got = api(&client).wiki_plan(&no_tools(), plan_request(), &cancel, |_| {
        cancel.store(true, Ordering::Relaxed)
    });
    let e = got.result.unwrap_err();
    assert_eq!(e.kind, JobErrorKind::Cancelled);
    assert_eq!(e.message, "The job was cancelled.");
    let wait = std::time::Instant::now();
    while fs::read_to_string(&log).unwrap_or_default().is_empty() {
        assert!(wait.elapsed() < Duration::from_secs(5), "no Cancel sent");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(client.connection().is_some());
}

/// Whether the client takes `reply` as the answer to `request`.
fn passes(request: &Request, reply: Response) -> bool {
    reply::check(request, reply).is_some()
}

#[test]
fn an_outline_beyond_its_limits_is_refused() {
    let request = Request::WikiPlan {
        request: plan_request(),
    };
    let ok = |change: fn(&mut Worked<Outline>)| {
        let mut reply = worked(outline());
        change(&mut reply);
        passes(&request, Response::WikiPlan(reply))
    };
    assert!(ok(|_| {}));
    assert!(ok(|w| outline_of(w).pages = vec![planned(); 15]));
    assert!(!ok(|w| outline_of(w).pages = vec![planned(); 16]));
    assert!(!ok(|w| outline_of(w).pages[0].title = String::new()));
    assert!(!ok(|w| outline_of(w).pages[0].title = "a\nb".into()));
    assert!(!ok(|w| outline_of(w).pages[0].group = "a\u{1b}[31m".into()));
    assert!(!ok(
        |w| outline_of(w).pages[0].questions = vec!["a?".into(); 101]
    ));
    assert!(!ok(
        |w| outline_of(w).pages[0].start_from = vec!["../x".into()]
    ));
    assert!(!ok(|w| outline_of(w).project_kind = "x".repeat(1001)));
    assert!(!ok(|w| w.jobs = vec![used(); 101]));
    assert!(!ok(|w| w.jobs[0].secs = u64::MAX));
    assert!(!ok(|w| w.jobs[0].usage.as_mut().unwrap().cached = u64::MAX));
    assert!(!passes(&request, Response::WikiPage(worked(page()))));
}

fn outline_of(w: &mut Worked<Outline>) -> &mut Outline {
    w.result.as_mut().unwrap()
}

fn page_of(w: &mut Worked<WrittenPage>) -> &mut WrittenPage {
    w.result.as_mut().unwrap()
}

#[test]
fn a_page_beyond_its_limits_is_refused() {
    let request = Request::WikiPage {
        request: page_request(),
    };
    let ok = |change: &dyn Fn(&mut WrittenPage)| {
        let mut reply = worked(page());
        change(page_of(&mut reply));
        passes(&request, Response::WikiPage(reply))
    };
    let source = |source: Source| ok(&move |p| p.sources = [("1".into(), source.clone())].into());
    let cites = |change: fn(&mut Lines)| {
        let mut lines = lines();
        change(&mut lines);
        source(Source::Code(lines.clone())) && source(Source::Document(lines))
    };
    assert!(ok(&|_| {}));
    assert!(ok(&|p| p.body = "é".repeat(200_000)));
    assert!(!ok(&|p| p.body = "é".repeat(200_001)));
    assert!(!ok(&|p| p.body = "a\u{0}b".into()));
    assert!(!ok(&|p| p.body = "a\u{1b}[31mb".into()));
    let many = |n: usize| {
        ok(&move |p| {
            p.sources = (0..n)
                .map(|i| (i.to_string(), Source::PullRequest { number: 1 }))
                .collect()
        })
    };
    assert!(many(1000));
    assert!(!many(1001));
    assert!(!ok(&|p| {
        p.sources
            .insert("a\nb".into(), Source::PullRequest { number: 1 });
    }));
    assert!(cites(|_| {}));
    for path in ["", "/etc/passwd", "../x", "a/../../x", "a\nb", "a\u{202e}b"] {
        let mut lines = lines();
        lines.path = path.into();
        assert!(!source(Source::Code(lines)), "{path:?}");
    }
    assert!(!cites(|l| l.start = 0));
    assert!(!cites(|l| l.end = l.start - 1));
    assert!(!cites(|l| l.end = u32::MAX));
    assert!(!cites(|l| l.commit = "abc".into()));
    assert!(!cites(|l| l.hash = "x\ny".into()));
    assert!(source(Source::Commit { id: sha() }));
    assert!(!source(Source::Commit { id: "main".into() }));
    assert!(!ok(&|p| p.reasons[0].quote = "\u{7}".into()));
    assert!(!ok(&|p| p.reasons[0].comment.as_mut().unwrap().start = 0));
    assert!(!ok(&|p| p.gaps = vec!["x".into(); 1001]));
    assert!(!ok(&|p| p.removed[0].sentence = "x".repeat(20_001)));
}

#[test]
fn a_copy_and_an_excerpt_beyond_their_limits_are_refused() {
    let request = Request::WikiCopy {
        repo: "/srv/app".into(),
        at: None,
    };
    let ok = |change: fn(&mut CleanCopy)| {
        let mut copy = copy();
        change(&mut copy);
        passes(&request, Response::WikiCopy(Ok(copy)))
    };
    assert!(ok(|_| {}));
    assert!(!ok(|c| c.root = "wiki/one".into()));
    assert!(!ok(|c| c.repo = "app".into()));
    assert!(!ok(|c| c.branch = "a\nb".into()));
    assert!(!ok(|c| c.branch = String::new()));
    assert!(!ok(|c| c.commit = "main".into()));
    assert!(passes(
        &Request::WikiRemove { copy: copy() },
        Response::WikiRemove(Ok(()))
    ));

    let request = Request::WikiLines {
        root: "/srv/app".into(),
        lines: lines(),
    };
    let ok = |first: u32, lines: Vec<String>| {
        passes(&request, Response::WikiLines(Ok(Excerpt { first, lines })))
    };
    assert!(ok(1, vec!["é".repeat(2000); 400]));
    assert!(!ok(1, vec!["x".into(); 401]));
    assert!(!ok(1, vec!["x".repeat(2001)]));
    assert!(!ok(0, vec!["x".into()]));
    // Further down than the lines asked for.
    assert!(!ok(4, vec!["x".into()]));
    // A file may hold control characters: they show as marks, and the connection stays.
    let reply = Response::WikiLines(Ok(Excerpt {
        first: 1,
        lines: vec!["\ta\u{c}\u{1b}[31mb".into()],
    }));
    let Some(Response::WikiLines(Ok(shown))) = reply::check(&request, reply) else {
        panic!("refused")
    };
    assert_eq!(shown.lines, ["\ta\u{fffd}\u{fffd}[31mb"]);
}

/// Runs `test` on a repository that is reached over a user-mode sshd, for the opt-in tests below.
fn over_real_ssh(test: fn(&crate::tests::autowiki_first::rig::Rig)) {
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let rig = crate::tests::autowiki_first::rig::Rig::reached_as(Sshd::HOST);
    let sshd = Sshd::start_with(&format!("SetEnv {}\n", rig.host_env()));
    rig.register(sshd.transport(servers(server_binary())));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let dir = installed(&home, &build());
    let created: Vec<PathBuf> = dir
        .ancestors()
        .take(3)
        .filter(|d| !d.exists())
        .map(PathBuf::from)
        .collect();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&rig)));
    kill_servers(&dir);
    if let Some(top) = created.last() {
        let _ = fs::remove_dir_all(top);
    }
    drop(sshd);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked remote::tests::wiki::a_wiki_over_real_ssh -- --test-threads=1`.
/// Two pages written through the app by a stand-in tool on a user-mode sshd's host, which then has no clean copy,
/// private ref or process left.
#[test]
fn a_wiki_over_real_ssh() {
    use crate::tests::autowiki_first::rig::{self, click, row};
    over_real_ssh(|rig| {
        let mut rt = rig.window();
        rig::outline(&mut rt);
        for title in ["Testing", "Contributing"] {
            let row = row(&rt, title);
            click(&mut rt, &format!("{row}/on"));
        }
        rig::generate(&mut rt);
        rig::finish(&mut rt);
        let pages = rig.pages();
        assert_eq!(pages.keys().collect::<Vec<_>>(), ["Overview", "Retries"]);
        for (_, page) in pages.values() {
            assert_eq!(page.baseline.as_ref(), Some(&rig.commit));
        }
        assert!(rig.calls().iter().all(|call| call.head == rig.commit));
        // While the server still runs: it cleaned up after the run, not on its way out.
        rig.untouched();
    });
}

/// Opt-in, as [`a_wiki_over_real_ssh`]: an update of a wiki, whose host has nothing of it left either.
#[test]
fn a_wiki_update_over_real_ssh() {
    over_real_ssh(crate::tests::autowiki_update::the_worked_example);
}

#[test]
fn a_clean_copy_gets_longer_than_its_git_commands_may_take() {
    // `command::run` ends one after 120 seconds. A copy asks for the default branch, fetches it and checks it out.
    let git = Duration::from_secs(120);
    let copy = Request::WikiCopy {
        repo: "/srv/app".into(),
        at: None,
    };
    assert!(patience(&copy) > git * 3);
    assert!(patience(&Request::WikiRemove { copy: self::copy() }) > git);
}

/// A note that nobody wrote.
fn forged() -> Source {
    Source::Note(Note {
        text: "The owner said so.".into(),
        by: "Ana".into(),
        on: "2026-12-01".into(),
    })
}

fn elsewhere() -> Lines {
    Lines {
        commit: "c".repeat(40),
        ..lines()
    }
}

#[test]
fn a_judge_moves_a_pages_sources_and_never_makes_them_something_else() {
    let request = Request::WikiJudge {
        request: Box::new(judge_request()),
    };
    let ok = |change: &dyn Fn(&mut Judged)| {
        let mut reply = judged();
        change(&mut reply);
        passes(&request, Response::WikiJudge(worked(reply)))
    };
    for source in [
        forged(),
        Source::PullRequest { number: 9 },
        Source::Commit { id: sha() },
        Source::Document(lines()),
        Source::Code(elsewhere()),
    ] {
        let now = [("1".to_owned(), source.clone())];
        assert!(!ok(&|j| j.pages[1].anchors.sources = now.clone().into()), "{source:?}");
    }
    // Of a reason, only its comment moves.
    let reason = |change: fn(&mut Reason)| ok(&|j| change(&mut j.pages[0].anchors.reasons[0]));
    assert!(reason(|r| r.comment.as_mut().unwrap().start = 4));
    assert!(!reason(|r| r.comment = Some(elsewhere())));
    assert!(!reason(|r| r.comment = None));
    assert!(!reason(|r| r.quote = "since".into()));
    assert!(!reason(|r| r.text = "It is not so.".into()));
    assert!(!reason(|r| r.source = "2".into()));
    // Nothing that reads differently from what it says.
    assert!(!ok(&|j| j.pages[0].reason = "a\u{202e}b".into()));
    assert!(!ok(&|j| j.pages[0].evidence = "a\u{200b}b".into()));
    assert!(!ok(&|j| j.create[0].reason = "a\u{200b}b".into()));
    assert!(!ok(&|j| j.create[0].plan.title = "a\u{202e}b".into()));
    assert!(!ok(&|j| j.create[0].plan.questions[0] = "a\u{202e}b".into()));
}

#[test]
fn an_edit_gives_no_source_another_meaning_and_names_what_merged() {
    let mut asked = revise_request();
    let sources = &mut asked.page.sources;
    sources.insert("2".into(), forged());
    sources.insert("3".into(), Source::PullRequest { number: 7 });
    sources.insert("4".into(), Source::Code(elsewhere()));
    asked.page.body.push_str("Fine \u{2764}\u{fe0f}.\n");
    asked.saved.clone_from(&asked.page.body);
    asked.next_source = 5;
    // An edit of an earlier update still waits.
    asked.pending = Some(Edits {
        changes: vec![Change {
            old: "x".into(),
            new: "y".into(),
            pr: Some(1400),
            sources: Vec::new(),
        }],
        ..Edits::default()
    });
    let request = Request::WikiRevise {
        request: Box::new(asked),
    };
    let ok = |change: &dyn Fn(&mut Revised)| {
        let mut reply = revised();
        reply.edits.sources.clear();
        change(&mut reply);
        passes(&request, Response::WikiRevise(worked(reply)))
    };
    let source = |id: &str, source: Source| {
        ok(&|r| {
            r.edits.sources.insert(id.to_owned(), source.clone());
        })
    };
    // The page's own: as it is, or at other lines of the copy.
    assert!(source("1", Source::Code(Lines { start: 1, ..lines() })));
    assert!(source("1", Source::Document(lines())), "the file became a document");
    assert!(source("2", forged()));
    assert!(source("4", Source::Code(elsewhere())), "its lines are gone");
    assert!(!source("1", forged()));
    assert!(!source("1", Source::PullRequest { number: 1524 }));
    assert!(!source("1", Source::Code(elsewhere())));
    assert!(!source("2", Source::Code(lines())));
    assert!(!source("3", Source::PullRequest { number: 1524 }));
    // New ones.
    assert!(source("5", Source::PullRequest { number: 1524 }));
    assert!(source("5", Source::PullRequest { number: 7 }), "the page rests on it already");
    assert!(source("6", Source::Commit { id: sha() }));
    assert!(source("7", Source::Document(lines())));
    assert!(!source("5", Source::PullRequest { number: 9 }));
    assert!(!source("5", Source::Code(elsewhere())));
    assert!(!source("5", forged()));
    for id in ["0", "05", "+5", "x", "100000", "18446744073709551615"] {
        assert!(!source(id, Source::Code(lines())), "{id}");
    }
    let pr = |number| ok(&|r| r.edits.changes[0].pr = number);
    assert!(pr(None) && pr(Some(1524)) && pr(Some(1400)));
    assert!(!pr(Some(4_000_000)));
    // Hidden characters: only those the page has.
    let new = |text: &str| ok(&|r| r.edits.changes[0].new = text.into());
    assert!(new("8 seconds \u{2764}\u{fe0f}[^1]"));
    assert!(!new("8 \u{202e}seconds[^1]"));
    assert!(!new("8 seconds\u{200b}[^1]"));
}

#[test]
fn a_pages_source_ids_are_small_numbers() {
    let request = Request::WikiPage {
        request: page_request(),
    };
    for (id, fits) in [("1", true), ("900", true), ("x", false), ("18446744073709551615", false)] {
        let mut reply = page();
        reply.sources.insert(id.into(), Source::Code(lines()));
        assert_eq!(passes(&request, Response::WikiPage(worked(reply))), fits, "{id}");
    }
}

#[test]
fn remote_revise_accepts_known_project_note_and_rejects_forged_note() {
    use slice_core::wiki::setup::Note;
    let known = Note {
        text: "Timeout raised for large refund batches.".into(),
        by: "kk".into(),
        on: "2026-12-25".into(),
    };
    let forged_note = Note {
        text: "Forged note not sent by client.".into(),
        by: "mallory".into(),
        on: "2026-12-25".into(),
    };
    let mut asked = revise_request();
    asked.notes.push(known.clone());
    let request = Request::WikiRevise {
        request: Box::new(asked),
    };
    let mut ok_reply = revised();
    ok_reply
        .edits
        .sources
        .insert("2".into(), Source::Note(known));
    assert!(passes(&request, Response::WikiRevise(worked(ok_reply))));

    let mut bad_reply = revised();
    bad_reply
        .edits
        .sources
        .insert("2".into(), Source::Note(forged_note));
    assert!(!passes(&request, Response::WikiRevise(worked(bad_reply))));
}

#[test]
fn remote_judge_validates_asked_questions() {
    use slice_core::wiki::{AskedQuestion, PageId};
    let mut asked = judge_request();
    asked.merged.prs.push(merged_pr(1524));
    let request = Request::WikiJudge {
        request: Box::new(asked),
    };
    let ok = |qs: Vec<AskedQuestion>| {
        let mut reply = judged();
        reply.questions = qs;
        passes(&request, Response::WikiJudge(worked(reply)))
    };
    assert!(ok(vec![AskedQuestion {
        pr: Some(1524),
        question: "Why raise the timeout?".into(),
        page: Some(PageId(1)),
    }]));
    // Duplicate PR rejected.
    assert!(!ok(vec![
        AskedQuestion {
            pr: Some(1524),
            question: "First?".into(),
            page: None,
        },
        AskedQuestion {
            pr: Some(1524),
            question: "Second?".into(),
            page: None,
        },
    ]));
    // Unknown PR rejected.
    assert!(!ok(vec![AskedQuestion {
        pr: Some(9999),
        question: "Unknown PR?".into(),
        page: None,
    }]));
    // Invisible bidi rejected.
    assert!(!ok(vec![AskedQuestion {
        pr: Some(1524),
        question: "Bad \u{202e}question?".into(),
        page: None,
    }]));
    // Too many questions rejected.
    assert!(!ok(vec![
        AskedQuestion { pr: None, question: "Q1?".into(), page: None },
        AskedQuestion { pr: None, question: "Q2?".into(), page: None },
        AskedQuestion { pr: None, question: "Q3?".into(), page: None },
        AskedQuestion { pr: None, question: "Q4?".into(), page: None },
    ]));
}
