//! AutoWiki's jobs on the server: where they may run, and what they leave behind.
use super::*;
use crate::job::{JobOutput, Usage};
use crate::wiki::plan::{Planned, Runner};
use crate::wiki::write::PageRequest;

/// A cache folder with a clean copy in it, as `wiki::copy` lays one out.
struct Copies {
    cache: Repo,
    copy: CleanCopy,
}

impl Copies {
    fn new() -> Copies {
        let cache = Repo::new();
        let root = cache.root.join("wiki/one");
        fs::create_dir_all(&root).unwrap();
        cache.git(&["init", "wiki/one"]);
        let copy = CleanCopy {
            repo: "/srv/app".into(),
            root,
            branch: "main".into(),
            commit: "a".repeat(40),
        };
        Copies { cache, copy }
    }

    fn at(&self, root: &Path) -> CleanCopy {
        CleanCopy {
            root: root.to_owned(),
            ..self.copy.clone()
        }
    }

    /// Runs `jobs` jobs one after the other in `copy`, as `wiki::plan` and `wiki::write` do: an error ends it.
    fn work(
        &self,
        tools: &Tools,
        copy: &CleanCopy,
        cancel: &AtomicBool,
        jobs: usize,
        send: &dyn Fn(Response),
    ) -> Worked<Vec<JobOutput>> {
        let cache = || Ok(self.cache.root.clone());
        in_copy(tools, copy, cache, cancel, send, |run| Worked {
            result: (0..jobs)
                .map(|_| {
                    run(JobRequest {
                        policy: Policy::CleanCopy {
                            checkout: copy.repo.clone(),
                            skip: Vec::new(),
                        },
                        ..job_request(&copy.root)
                    })
                })
                .collect(),
            jobs: Vec::new(),
        })
    }
}

fn runner() -> Runner {
    Runner {
        harness: Harness::Claude,
        model: None,
        effort: None,
    }
}

fn plan_request(copy: CleanCopy) -> Request {
    Request::WikiPlan {
        request: PlanRequest {
            copy,
            runner: runner(),
            off: Vec::new(),
            skip: Vec::new(),
            groups: Vec::new(),
            instructions: Vec::new(),
            notes: Vec::new(),
        },
    }
}

fn page_request(copy: CleanCopy) -> Request {
    Request::WikiPage {
        request: PageRequest {
            copy,
            runner: runner(),
            page: Planned {
                default: None,
                title: "Overview".into(),
                group: "Start here".into(),
                questions: vec!["What is it?".into()],
                start_from: Vec::new(),
            },
            others: Vec::new(),
            skip: Vec::new(),
            instructions: Vec::new(),
            notes: Vec::new(),
        },
    }
}

/// A killed tool stays listed until the system has cleared it away, which takes a moment on a busy computer.
fn group_ends(pid: &str) -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while group_alive(pid) && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    !group_alive(pid)
}

const USED: &str = r#"echo '{"type":"result","is_error":false,"result":"x","usage":{"input_tokens":1,"cache_creation_input_tokens":2,"cache_read_input_tokens":3,"output_tokens":4}}'"#;

#[test]
fn a_wiki_job_streams_progress_and_leaves_no_tool_before_the_next_one() {
    let scripts = Scripts::new();
    let copies = Copies::new();
    fake_claude(&scripts, &format!("{TOOL_USE}\nsleep 60 &\n{USED}"), "");
    let lines = Mutex::new(Vec::new());
    let send = |response| match response {
        Response::JobProgress(line) => {
            let earlier = pids(&scripts, 1);
            let running = earlier.iter().filter(|p| group_alive(p)).count();
            lock(&lines).push((line, running));
        }
        other => panic!("{other:?}"),
    };
    let worked = copies.work(
        &scripts.tools(),
        &copies.copy,
        &AtomicBool::new(false),
        2,
        &send,
    );
    let outputs = worked.result.unwrap();
    let usage = Some(Usage {
        input: 3,
        cached: 3,
        output: 4,
    });
    assert_eq!(outputs.len(), 2);
    assert!(outputs.iter().all(|o| o.usage == usage), "{outputs:?}");
    let line = ("Read: src/auth.rs".to_owned(), 1);
    assert_eq!(*lock(&lines), [line.clone(), line]);
    assert!(pids(&scripts, 2).iter().all(|p| group_ends(p)));
}

#[test]
fn cancel_stops_a_wiki_job_and_starts_no_other() {
    let scripts = Scripts::new();
    let copies = Copies::new();
    fake_claude(&scripts, &format!("{TOOL_USE}\nsleep 60 &"), STUCK);
    let cancel = AtomicBool::new(false);
    let send = |_| cancel.store(true, Ordering::Release);
    let tools = scripts.tools();
    let worked = copies.work(&tools, &copies.copy, &cancel, 2, &send);
    assert_eq!(worked.result.unwrap_err(), cancelled());
    let started = pids(&scripts, 1);
    assert!(started.iter().all(|p| group_ends(p)));

    // Cancelled between two jobs: the second never starts.
    let worked = copies.work(&tools, &copies.copy, &cancel, 1, &|_| {});
    assert_eq!(worked.result.unwrap_err(), cancelled());
    assert_eq!(pids(&scripts, 1), started);
}

#[test]
fn a_wiki_job_runs_only_in_a_copy_slice_made() {
    let scripts = Scripts::new();
    fake_claude(&scripts, RESULT, "");
    let copies = Copies::new();
    let checkout = Repo::new();
    let sneaky = copies.cache.root.join("wiki/one/../../../");
    let sneaky = sneaky.join(checkout.root.file_name().unwrap());
    let link = copies.cache.root.join("wiki/link");
    std::os::unix::fs::symlink(&checkout.root, &link).unwrap();
    let never = AtomicBool::new(false);
    for root in [&checkout.root, &copies.cache.root, &sneaky, &link] {
        let worked = copies.work(&scripts.tools(), &copies.at(root), &never, 1, &|_| {});
        let e = worked.result.unwrap_err();
        assert_eq!(e.kind, JobErrorKind::Failed);
        assert_eq!(
            e.message, "The folder isn't a clean copy that Slice made.",
            "{root:?}"
        );
    }
    let sub = copies.copy.root.join("src");
    fs::create_dir(&sub).unwrap();
    let worked = copies.work(&scripts.tools(), &copies.at(&sub), &never, 1, &|_| {});
    assert_eq!(worked.result.unwrap_err().message, NOT_ROOT);
    assert!(!scripts.dir.join("pids").exists(), "nothing ran");
}

#[test]
fn wiki_requests_answer_with_their_own_reply() {
    let scripts = Scripts::new();
    fake_claude(&scripts, RESULT, "");
    let mut s = Session::hello_with(scripts.tools());
    let copies = Copies::new();
    let gone = || copies.at(Path::new("/nonexistent/copy"));
    let reply = s.call(2, &plan_request(gone()));
    assert!(
        matches!(&reply, Response::WikiPlan(w) if w.jobs.is_empty() && w.result.as_ref().is_err_and(|e| e.message == NOT_ROOT)),
        "{reply:?}"
    );
    let reply = s.call(3, &page_request(gone()));
    assert!(
        matches!(&reply, Response::WikiPage(w) if w.jobs.is_empty() && w.result.as_ref().is_err_and(|e| e.message == NOT_ROOT)),
        "{reply:?}"
    );
    assert!(!reply.interim());
    s.close().unwrap();
    assert!(!scripts.dir.join("pids").exists(), "nothing ran");
    // They need the server's tools, so `answer` has none for them.
    for request in [plan_request(gone()), page_request(gone())] {
        assert!(matches!(answer(request), Response::Error(_)));
    }
}
