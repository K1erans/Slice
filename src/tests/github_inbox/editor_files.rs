//! Opening the automation editor: changed files the merge queue already read come from its cache, the rest from
//! GitHub, and either way they are the same files with the same line counts.
use super::merge_queue::{fixture, open, pr, prs, q, tick, wait};
use super::*;
use crate::automations::engine;

/// A test running `body: fn(Opened)` in the fixture with the checkout opened locally: the files don't depend on
/// where Git runs.
macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

type Files = Vec<(String, usize, usize)>;

/// The merge queue's fixture with a log of every read endpoint in `gets`.
fn logged_fixture() {
    fixture(None);
    fs::rename("gh", "gh-real").unwrap();
    script(
        Path::new("gh"),
        "#!/bin/sh\nif test \"$5\" = GET; then echo \"$6\" >> gets; fi\nexec \"$(dirname \"$0\")/gh-real\" \"$@\"\n",
    );
}

/// The endpoints read while `body` runs.
fn gets(rt: &mut Runtime<State>, body: impl FnOnce(&mut Runtime<State>)) -> Vec<String> {
    let _ = fs::remove_file("gets");
    body(rt);
    let log = fs::read_to_string("gets").unwrap_or_default();
    log.lines().map(String::from).collect()
}

/// What reading pull request `n`'s files asks GitHub, in order.
fn asks(n: u32) -> [String; 2] {
    let pull = format!("repos/test/project/pulls/{n}");
    [format!("{pull}/files?per_page=100"), pull]
}

fn serve_files(n: u32, files: Value) {
    fs::write(
        format!("rest/repos_test_project_pulls_{n}_files_per_page_100.json"),
        json!([files]).to_string(),
    )
    .unwrap();
}

fn files(rt: &Runtime<State>, n: u32) -> Option<Files> {
    let live = rt.state.github.live.as_ref().unwrap();
    let head = &live.prs.iter().find(|p| p.number == n).unwrap().head_sha;
    engine::files_for_test(&rt.state, n, head)
}

/// What opening the editor calls, then waits until every listed pull request's files are known.
fn want_files(rt: &mut Runtime<State>) {
    rt.update(engine::want_files);
    all_known(rt);
}

fn all_known(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(20);
    let numbers: Vec<u32> = (rt.state.github.live.as_ref().unwrap().prs.iter())
        .map(|p| p.number)
        .collect();
    while numbers.iter().any(|n| files(rt, *n).is_none()) {
        assert!(Instant::now() < until, "stuck waiting for changed files");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.05);
    }
}

/// Forgets what the queue read, so files come from GitHub.
fn forget(rt: &mut Runtime<State>) {
    rt.update(|s, _| s.github.live.as_mut().unwrap().merge = Default::default());
}

one!(opening_the_editor_reads_nothing_the_queue_has, twenty);

/// 20 open pull requests: 40 reads without the queue's files, none with them.
fn twenty(opened: Opened) {
    logged_fixture();
    let rows: Vec<(u32, Value)> = (42..62)
        .map(|n| {
            let head = if n == 42 {
                "@SHA@".into()
            } else {
                format!("{n}{n}{n}a")
            };
            (n, pr(n, &head, "OPEN", &[], "SUCCESS"))
        })
        .collect();
    prs(&rows);
    let mut rt = open(opened);
    assert_eq!(q(&rt).entries.len(), 20);
    rt.click("sidebar/automations");
    run(&mut rt, 0.15);
    let read = gets(&mut rt, |rt| {
        rt.click("automations/new");
        run(rt, 0.15);
        all_known(rt);
    });
    assert_eq!(read, Vec::<String>::new());
}

one!(files_from_the_queue_equal_the_fetched_ones, same_files);

/// Lines are counted from the patches, whatever GitHub's own `additions` and `deletions` say. A binary, a diff too
/// large to show and a pure rename have no patch and count as 0.
fn same_files(opened: Opened) {
    logged_fixture();
    serve_files(
        43,
        json!([
            {"filename": "a.rs", "status": "modified", "additions": 90, "deletions": 80,
             "patch": "@@ -1,3 +1,3 @@\n-old\n---- a rule\n+new\n++++ more\n+last\n same\n\\ No newline at end of file"},
            {"filename": "logo.png", "status": "modified", "additions": 0, "deletions": 0},
            {"filename": "huge.json", "status": "modified", "additions": 50000, "deletions": 7},
            {"filename": "new.rs", "previous_filename": "old.rs", "status": "renamed", "additions": 0, "deletions": 0},
        ]),
    );
    let file = |path: &str, added, removed| (path.to_owned(), added, removed);
    let expected = vec![
        file("a.rs", 3, 2),
        file("logo.png", 0, 0),
        file("huge.json", 0, 0),
        file("new.rs", 0, 0),
    ];
    let mut rt = open(opened);
    let read = gets(&mut rt, want_files);
    assert_eq!(read, Vec::<String>::new(), "the queue had them");
    let cached: Vec<_> = (42..46).map(|n| files(&rt, n)).collect();
    assert_eq!(cached[1].as_ref(), Some(&expected));
    // A new app that asks GitHub gets the same.
    let mut rt = open(demo());
    forget(&mut rt);
    let read = gets(&mut rt, want_files);
    let all: Vec<String> = (42..46).flat_map(asks).collect();
    assert_eq!(read, all, "without the queue's files every one is read");
    let fetched: Vec<_> = (42..46).map(|n| files(&rt, n)).collect();
    assert_eq!(cached, fetched);
}

one!(files_the_queue_cant_vouch_for_are_read, not_reused);

/// Read as before: a list GitHub cut at 3,000 files, a head that moved, a retargeted pull request.
fn not_reused(opened: Opened) {
    logged_fixture();
    let many: Vec<Value> = (0..3000)
        .map(|i| json!({"filename": format!("f{i}.rs"), "patch": "@@ -0,0 +1 @@\n+a"}))
        .collect();
    serve_files(43, json!(many));
    let mut rt = open(opened);
    // The inbox saw #44's push and #45's retarget; the queue hasn't read either yet.
    fs::write(
        "rest/repos_test_project_pulls_44.json",
        r#"{"number":44,"head":{"sha":"4444445"},"base":{"ref":"main"}}"#,
    )
    .unwrap();
    for n in [44, 45] {
        serve_files(
            n,
            json!([{"filename": "now.rs", "patch": "@@ -0,0 +1,2 @@\n+a\n+b"}]),
        );
    }
    rt.update(|s, _| {
        for p in &mut s.github.live.as_mut().unwrap().prs {
            match p.number {
                44 => p.head_sha = "4444445".into(),
                45 => p.base = "release".into(),
                _ => {}
            }
        }
    });
    let read = gets(&mut rt, want_files);
    let expected: Vec<String> = (43..46).flat_map(asks).collect();
    assert_eq!(read, expected, "all but #42");
    assert_eq!(files(&rt, 43).unwrap().len(), 3000);
    for n in [44, 45] {
        assert_eq!(files(&rt, n).unwrap(), [("now.rs".to_owned(), 2, 0)]);
    }
}

one!(after_a_failed_queue_read_files_are_read, failed_read);

/// The queue's last read failed, so its files may be against a base that has moved since.
fn failed_read(opened: Opened) {
    logged_fixture();
    let mut rt = open(opened);
    fs::rename("gql/MergeSnapshots.json", "gql/gone").unwrap();
    tick(&mut rt);
    assert!(q(&rt).error.is_some());
    let read = gets(&mut rt, want_files);
    assert_eq!(read.len(), 8, "{read:?}");
}

one!(another_repository_never_gets_these_files, other_repository);

/// Two repositories with the same pull request numbers and heads: each shows its own files.
fn other_repository(opened: Opened) {
    logged_fixture();
    let mut rt = open(opened);
    want_files(&mut rt);
    assert_eq!(files(&rt, 43).unwrap()[0].0, "test.rs");
    rt.click("prs/disconnect");
    settle(&mut rt);
    let git = fs::read_to_string("git").unwrap();
    script(
        Path::new("git"),
        &git.replace("test/project.git ;;", "test/other.git ;;"),
    );
    let mut replies = vec![(
        String::new(),
        json!({"full_name": "test/other", "default_branch": "main"}),
    )];
    for n in 43..46 {
        let pull = fs::read_to_string(format!("rest/repos_test_project_pulls_{n}.json")).unwrap();
        replies.push((format!("_pulls_{n}"), serde_json::from_str(&pull).unwrap()));
        replies.push((
            format!("_pulls_{n}_files_per_page_100"),
            json!([[{"filename": "other.rs", "patch": "@@ -0,0 +1 @@\n+a"}]]),
        ));
    }
    for (endpoint, reply) in replies {
        fs::write(
            format!("rest/repos_test_other{endpoint}.json"),
            reply.to_string(),
        )
        .unwrap();
    }
    fs::write(
        "rest/repos_test_other_contents_.github_slice-merge.yml_ref_main.err",
        "gh: Not Found (HTTP 404)",
    )
    .unwrap();
    connect(&mut rt);
    wait(&mut rt);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(live.repo.name, "test/other");
    let read = gets(&mut rt, want_files);
    assert_eq!(read, Vec::<String>::new(), "its own queue had them");
    for n in 43..46 {
        assert_eq!(files(&rt, n).unwrap(), [("other.rs".to_owned(), 1, 0)]);
    }
}
