//! AutoWiki's requests to a host: what comes back, and what a reply may hold.
use super::*;
use slice_core::harness::{Harness, Tools};
use slice_core::job::{JobError, JobErrorKind, Usage};
use slice_core::protocol::{Request, Response};
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::files::Excerpt;
use slice_core::wiki::plan::{JobKind, JobUse, Outline, PlanRequest, Planned, Runner, Worked};
use slice_core::wiki::write::{PageRequest, Removed, RemovedWhy, WrittenPage};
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
    }
}

fn page_request() -> PageRequest {
    PageRequest {
        copy: copy(),
        runner: runner(),
        page: planned(),
        others: Vec::new(),
        skip: Vec::new(),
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

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked remote::tests::wiki::a_wiki_over_real_ssh -- --test-threads=1`.
/// Two pages written through the app by a stand-in tool on a user-mode sshd's host, which then has no clean copy,
/// private ref or process left.
#[test]
fn a_wiki_over_real_ssh() {
    use crate::tests::autowiki_first::rig::{self, Rig, click, row};
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let rig = Rig::reached_as(Sshd::HOST);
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
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
    }));
    kill_servers(&dir);
    if let Some(top) = created.last() {
        let _ = fs::remove_dir_all(top);
    }
    drop(sshd);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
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
