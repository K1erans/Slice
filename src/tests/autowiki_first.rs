//! A first wiki from the empty screen to the saved pages, with everything real but the coding tool ([`rig`]): Git, the
//! clean copy, the checks, the files on disk, and for a host the Slice server.

pub(crate) mod rig;

use crate::autowiki::record::{PageRun, PageState, Record};
use crate::local::Location;
use crate::state::State;
use rig::{
    PROPOSED, RETRY, Rig, UNPUBLISHED, click, finish, generate, kill, outline, paused, proposed,
    row, says, settled, shows, wait, window,
};
use rune::{Key, KeyEvent, Mods, Runtime};
use serde_json::json;
use slice_core::job::Usage;
use slice_core::wiki::plan::{JobKind, JobUse};
use slice_core::wiki::write::{Removed, RemovedWhy};
use slice_core::wiki::{Lines, Origin, Reason, Source, copy};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn type_text(rt: &mut Runtime<State>, text: &str) {
    rt.key(KeyEvent {
        key: Key::Text(text.into()),
        mods: Mods::default(),
    });
    rt.frame(0.1);
}

/// `start` to `end` of `path`, whose text is `text`, as a page stores them.
pub(super) fn cited(rig: &Rig, path: &str, (start, end): (usize, usize), text: &str) -> Lines {
    let lines: Vec<&str> = text.lines().collect();
    let hash = blake3::hash(lines[start - 1..end].join("\n").as_bytes());
    Lines {
        path: path.into(),
        start: start as u32,
        end: end as u32,
        hash: hash.to_hex().to_string(),
        commit: rig.commit.clone(),
    }
}

fn done(page: &PageRun) -> &[Removed] {
    match &page.state {
        PageState::Done { removed } => removed,
        other => panic!("{}: {other:?}", page.plan.title),
    }
}

/// From the empty wiki to its pages, with a row switched off and one renamed. `place` is where it says the tool runs.
fn a_whole_wiki(rig: &Rig, place: &str) {
    let mut rt = rig.window();
    outline(&mut rt);
    let p = proposed(&rt);
    assert_eq!((&*p.copy.branch, &p.copy.commit), ("main", &rig.commit));
    let on = p.rows.iter().filter(|r| r.on);
    let mut on: Vec<_> = on.map(|r| r.plan.title.as_str()).collect();
    on.sort();
    let mut all = PROPOSED;
    all.sort();
    assert_eq!(on, all);
    let size = format!("4 pages · about 8 AI jobs · Claude Code (sonnet) on {place}");
    shows(&rt, &[&size, "Left out: Nothing says how it ships."]);

    let testing = row(&rt, "Testing");
    click(&mut rt, &format!("{testing}/on"));
    let contributing = row(&rt, "Contributing");
    click(&mut rt, &format!("{contributing}/edit"));
    rt.key(KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    type_text(&mut rt, "How to contribute");
    shows(&rt, &["3 pages"]);
    generate(&mut rt);
    finish(&mut rt);

    on_disk(rig);
    on_screen(&mut rt);
    drop(rt);
    rig.untouched();
}

fn on_disk(rig: &Rig) {
    let pages = rig.pages();
    let titles: Vec<_> = pages.keys().map(String::as_str).collect();
    assert_eq!(titles, ["How to contribute", "Overview", "Retries"]);
    for (_, page) in pages.values() {
        assert_eq!(page.baseline.as_ref(), Some(&rig.commit));
        assert!(
            matches!(&page.current().origin, Origin::AutoWiki(w) if w.commit == rig.commit),
            "AutoWiki's, at the commit it read"
        );
    }

    let retries = &pages["Retries"].1;
    assert_eq!(
        retries.body(),
        "A failed payment is tried again, three times at most.[^1]\n\n\
         It waits before the next try, because the provider counts a request even when it times out.[^2] \
         The wait is 30 seconds.[^2]\n"
    );
    // The second was cited as line 7 alone: it now holds the comment that states the reason.
    assert_eq!(
        retries.sources,
        [
            (
                "1".to_owned(),
                Source::Code(cited(rig, "src/retry.rs", (9, 11), RETRY))
            ),
            (
                "2".to_owned(),
                Source::Code(cited(rig, "src/retry.rs", (5, 7), RETRY))
            ),
        ]
        .into()
    );
    assert_eq!(
        retries.reasons,
        [Reason {
            text: "It waits before the next try, because the provider counts a request even when it times out."
                .into(),
            source: "2".into(),
            quote: "The provider counts a request against the limit even when it times out".into(),
            comment: Some(cited(rig, "src/retry.rs", (5, 5), RETRY)),
        }]
    );
    assert_eq!(pages["Overview"].1.gaps, ["Which shops use it?"]);
    // Its quote was only found the second time.
    let contribute = &pages["How to contribute"].1;
    assert!(matches!(&contribute.sources["1"], Source::Document(l) if (l.start, l.end) == (3, 3)));
    assert_eq!(contribute.reasons.len(), 1);

    let record: Record = serde_json::from_value(rig.saved("updates/1.json")).unwrap();
    assert!(record.finished.is_some() && record.stopped.is_none());
    assert_eq!((&*record.branch, &record.commit), ("main", &rig.commit));
    assert_eq!(record.pages.len(), 3);
    for page in &record.pages {
        let removed: &[Removed] = match page.plan.title.as_str() {
            "Retries" => &[Removed {
                sentence: "The wait is 30 seconds so that customers stay calm.[^2]".into(),
                instead: "The wait is 30 seconds.[^2]".into(),
                why: RemovedWhy::ReasonNotStated,
            }],
            _ => &[],
        };
        assert_eq!(done(page), removed, "{}", page.plan.title);
    }
    let used = Some(Usage {
        input: 120,
        cached: 300,
        output: 40,
    });
    let jobs = |kind| record.jobs.iter().filter(move |job| job.kind == kind);
    assert!(record.jobs.iter().all(|job| job.ok && job.usage == used));
    assert_eq!(jobs(JobKind::Outline).count(), 1);
    assert_eq!(jobs(JobKind::Page).count(), 3);
    assert_eq!(jobs(JobKind::ReasonCheck).count(), 4, "one was asked again");
    let head = rig.saved("wiki.json");
    assert_eq!(
        (&head["branch"], &head["commit"]),
        (&json!("main"), &json!(rig.commit))
    );
}

fn on_screen(rt: &mut Runtime<State>) {
    let id = rt.state.autowiki.find("Retries").unwrap().id;
    click(rt, &format!("autowiki/page/{id}"));
    let numbered = ["three times at most.¹", "The wait is 30 seconds.²"];
    shows(rt, &numbered);
    assert!(!says(rt, "customers stay calm"));
    shows(rt, &["Managed by AutoWiki", ":9-11", ":5-7"]);
    click(rt, "autowiki/source/2/row");
    wait(rt, "the source's lines", |rt| {
        rt.find("autowiki/source/2/line/5").is_some()
    });
    // The checkout has another version of this file: the lines are the cited commit's.
    let lines = [
        "// waits before the next try.",
        "pub const WAIT_SECS: u64 = 30;",
    ];
    shows(rt, &lines);

    wait(rt, "the way to the last run", |rt| {
        rt.find("autowiki/updates/open").is_some()
    });
    click(rt, "autowiki/updates/open");
    click(rt, "autowiki/updates/first");
    let run = [
        "3 of 3 pages",
        "Removed by the checks",
        "The wait is 30 seconds so that customers stay calm.",
        "Now reads: The wait is 30 seconds.",
        "It gives a reason that nothing in the repository states.",
    ];
    shows(rt, &run);
}

/// A usage limit stops the run: one page is there, and **Resume** writes only the others, at the same commit.
fn a_usage_limit(rig: &Rig) {
    let mut rt = rig.window();
    outline(&mut rt);
    // In the order they are written: the first one finishes, the limit comes with the next two under way.
    let on = proposed(&rt).rows.iter().filter(|r| r.on);
    let order: Vec<_> = on.map(|r| format!("page {}", r.plan.title)).collect();
    assert_eq!(order[0], "page Overview");
    for ask in &order[1..3] {
        rig.hold(ask);
    }
    generate(&mut rt);
    for ask in &order[1..3] {
        rig.running(ask, 1);
    }
    wait(&mut rt, "the first page", |rt| {
        rt.state.autowiki.pages.len() == 1
    });
    rig.limit(&order[1], true);
    rig.let_go(&order[1]);
    let record = paused(&mut rt);
    let why = "Claude Code is busy or over its usage limit. Try again later.";
    assert_eq!(record.stopped.as_deref(), Some(why));
    assert_eq!(record.done(), 1);
    let waiting = |page: &PageRun| page.state == PageState::Waiting;
    assert_eq!(record.pages.iter().filter(|p| waiting(p)).count(), 3);
    click(&mut rt, "autowiki/strip/open");
    shows(&rt, &[why, "Paused at 1 of 4 pages"]);
    rig.untouched();

    let kept = rig.pages()["Overview"].0.clone();
    let before = fs::read(&kept).unwrap();
    let asked = rig.asked().len();
    assert!(!rig.asked().contains(&order[3]), "nothing starts after it");
    // The default branch moves on meanwhile.
    rig.push(&[("src/retry.rs", "// Gone.\n")]);
    rig.limit(&order[1], false);
    rig.let_go(&order[2]);
    click(&mut rt, "autowiki/run/resume");
    finish(&mut rt);
    let mut again = rig.asked().split_off(asked);
    again.retain(|ask| ask.starts_with("page "));
    again.sort();
    let mut missing = order[1..].to_vec();
    missing.sort();
    assert_eq!(again, missing);
    assert_eq!(fs::read(&kept).unwrap(), before);
    let pages = rig.pages();
    assert_eq!(pages.len(), 4);
    let commits = pages.values().map(|(_, page)| page.baseline.as_ref());
    assert!(
        commits
            .into_iter()
            .all(|commit| commit == Some(&rig.commit))
    );
    drop(rt);
    rig.untouched();
}

#[test]
fn a_repository_here_gets_a_wiki_whose_sources_and_reasons_hold() {
    let rig = Rig::here();
    a_whole_wiki(&rig, "this computer");
    what_the_tool_got(&rig);
}

/// Each run of the tool read the default branch's newest commit in a copy, and could reach nothing of the checkout.
fn what_the_tool_got(rig: &Rig) {
    let mut asked = rig.asked();
    asked.sort();
    assert_eq!(
        asked,
        [
            "again How to contribute",
            "check How to contribute",
            "check Overview",
            "check Retries",
            "outline",
            "page How to contribute",
            "page Overview",
            "page Retries",
        ]
    );
    let copies = copy::cache_dir().unwrap().join("wiki");
    for call in rig.calls() {
        let ask = &call.ask;
        assert_eq!(call.head, rig.commit, "{ask}");
        assert!(call.cwd.starts_with(&copies), "{ask}: {:?}", call.cwd);
        let files: Vec<_> = call.files.keys().map(String::as_str).collect();
        assert_eq!(files, ["CONTRIBUTING.md", "README.md", "src/retry.rs"]);
        assert_eq!(call.files["src/retry.rs"], RETRY);
        assert!(!call.files["README.md"].contains(UNPUBLISHED), "{ask}");
        assert!(!call.prompt.contains(UNPUBLISHED), "{ask}");

        for option in ["--tools", "--allowedTools"] {
            let tools = call.option(option);
            for writes in ["Edit", "Write", "NotebookEdit", "WebFetch"] {
                assert!(!tools.contains(writes), "{ask}: {option} {tools}");
            }
        }
        assert_eq!(call.option("--permission-mode"), "dontAsk");
        let denied: Vec<_> = call.option("--disallowedTools").split(',').collect();
        let checkout = format!("Read(/{}/**)", rig.root().display());
        assert!(denied.contains(&checkout.as_str()), "{ask}: {denied:?}");
        assert!(call.option("--json-schema").contains("\"required\""));
        let repository = rig.root().to_str().unwrap();
        assert!(!call.prompt.contains(repository), "{ask}");
        assert!(!call.env.values().any(|v| v.contains(repository)), "{ask}");
    }
}

#[test]
fn a_usage_limit_here_keeps_what_is_written_and_resume_writes_the_rest() {
    a_usage_limit(&Rig::here());
}

#[test]
fn stopping_ends_the_tool_and_leaves_the_checkout_as_it_was() {
    let rig = Rig::here();
    rig.hold("page Overview");
    let mut rt = rig.window();
    outline(&mut rt);
    generate(&mut rt);
    rig.running("page Overview", 1);
    wait(&mut rt, "another page", |rt| {
        !rt.state.autowiki.pages.is_empty()
    });
    click(&mut rt, "autowiki/run/stop");
    let record = paused(&mut rt);
    assert_eq!(record.stopped, None, "the person did");
    assert!(record.done() >= 1 && record.unfinished());
    rig.untouched();
}

#[test]
fn a_tool_that_is_killed_twice_fails_its_page_and_leaves_the_checkout_as_it_was() {
    let rig = Rig::here();
    rig.hold("page Retries");
    let mut rt = rig.window();
    outline(&mut rt);
    generate(&mut rt);
    for time in 1..=2 {
        kill(rig.running("page Retries", time));
    }
    let record = paused(&mut rt);
    assert_eq!(record.done(), 3, "the others are written");
    let failed = |page: &&PageRun| page.plan.title == "Retries";
    let failed = record.pages.iter().find(failed).unwrap();
    assert_eq!(
        failed.state,
        PageState::Failed {
            why: "Claude Code stopped with an error.".into()
        }
    );
    let lost = |job: &&JobUse| !job.ok;
    assert_eq!(record.jobs.iter().filter(lost).count(), 2);
    rig.untouched();
}

/// Set in the process that [`a_slice_that_dies_leaves_a_copy_that_the_next_start_removes`] kills: the rig's folder.
const DYING: &str = "SLICE_DYING_WIKI";

#[test]
fn a_slice_that_dies_leaves_a_copy_that_the_next_start_removes() {
    if let Some(dir) = std::env::var_os(DYING) {
        return write_until_killed(Path::new(&dir));
    }
    let rig = Rig::here();
    for title in PROPOSED {
        rig.hold(&format!("page {title}"));
    }
    let tmp = rig.dir.path().join("tmp");
    let mut slice = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg("tests::autowiki_first::a_slice_that_dies_leaves_a_copy_that_the_next_start_removes")
        .env(DYING, rig.dir.path())
        .env("TMPDIR", &tmp)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    settled("two pages under way", || {
        assert!(slice.try_wait().unwrap().is_none(), "it ended by itself");
        rig.asked().len() == 3
    });
    slice.kill().unwrap();
    slice.wait().unwrap();
    rig.tools_gone();
    let copy = rig.calls()[0].cwd.clone();
    assert!(copy.join("README.md").exists(), "nobody cleaned up");
    assert_ne!(rig.private_refs(), "");

    // As the next start does, on the folder that process used.
    copy::sweep(&tmp.join(format!("slice-cache-test-{}", slice.id())));
    rig.untouched();

    for title in PROPOSED {
        rig.let_go(&format!("page {title}"));
    }
    let mut rt = rig.window();
    assert_eq!(paused(&mut rt).done(), 0);
    click(&mut rt, "autowiki/strip/resume");
    finish(&mut rt);
    assert_eq!(rig.pages().len(), 4);
    drop(rt);
    rig.untouched();
}

/// The Slice that dies: it draws frames while its two pages are held.
fn write_until_killed(dir: &Path) {
    let root = dir.join("app").canonicalize().unwrap();
    let mut rt = window(dir, &Location::Local(root));
    outline(&mut rt);
    generate(&mut rt);
    let until = Instant::now() + Duration::from_secs(60);
    while Instant::now() < until {
        rt.frame(0.1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_repository_on_a_host_gets_the_same_wiki() {
    a_whole_wiki(&Rig::on_host("fake-whole-wiki"), "fake-whole-wiki");
}

#[test]
fn a_usage_limit_on_a_host_keeps_what_is_written_and_resume_writes_the_rest() {
    a_usage_limit(&Rig::on_host("fake-wiki-limit"));
}

#[test]
fn a_host_that_goes_away_gets_a_new_copy_of_the_same_commit() {
    let rig = Rig::on_host("fake-wiki-away");
    for title in PROPOSED {
        rig.hold(&format!("page {title}"));
    }
    let mut rt = rig.window();
    outline(&mut rt);
    generate(&mut rt);
    settled("two pages under way", || rig.asked().len() == 3);
    let first = rig.calls().pop().unwrap().cwd;
    rig.push(&[("src/retry.rs", "// Gone.\n")]);
    crate::remote::test_sshd::kill_servers(&rig.ssh.as_ref().unwrap().home());
    settled("the same two pages again", || rig.asked().len() == 5);
    for title in PROPOSED {
        rig.let_go(&format!("page {title}"));
    }
    finish(&mut rt);
    let calls = rig.calls();
    assert_ne!(calls[3].cwd, first, "a new copy");
    let mut lost: Vec<_> = calls[1..3].iter().map(|call| &call.ask).collect();
    let mut again: Vec<_> = calls[3..5].iter().map(|call| &call.ask).collect();
    lost.sort();
    again.sort();
    assert_eq!(lost, again);
    assert!(calls.iter().all(|call| call.head == rig.commit));
    let pages = rig.pages();
    assert_eq!(pages.len(), 4);
    assert!(
        pages
            .values()
            .all(|(_, page)| page.baseline.as_ref() == Some(&rig.commit))
    );
    drop(rt);
    rig.untouched();
}

/// Ends the connection to the rig's host, and waits until Slice has seen it.
fn cut(rig: &Rig) {
    let Location::Remote { host, .. } = &rig.at else {
        panic!("the repository is here");
    };
    let client = crate::remote::Client::get(host);
    crate::remote::test_sshd::kill_servers(&rig.ssh.as_ref().unwrap().home());
    settled("the loss to be seen", || !client.connected());
}

#[test]
fn a_host_that_was_away_while_the_outline_waited_gets_a_new_copy_first() {
    let rig = Rig::on_host("fake-wiki-back");
    let mut rt = rig.window();
    outline(&mut rt);
    let first = rig.calls()[0].cwd.clone();
    cut(&rig);
    // Something else in Slice connects again. The host has removed the copy by then.
    rig.at.backend().connect().unwrap();
    settled("the copy to go", || !first.exists());
    generate(&mut rt);
    finish(&mut rt);
    let calls = rig.calls();
    assert!(calls[1..].iter().all(|c| c.cwd != first && c.head == rig.commit));
    let pages = calls.iter().filter(|c| c.ask.starts_with("page "));
    assert_eq!(pages.count(), 4, "each page's job ran once");
    drop(rt);
    rig.untouched();
}

#[test]
fn a_source_opens_after_the_connection_was_lost() {
    let rig = Rig::on_host("fake-wiki-source");
    let mut rt = rig.window();
    outline(&mut rt);
    generate(&mut rt);
    finish(&mut rt);
    let page = rt.state.autowiki.find("Overview").unwrap().id;
    rt.update(|s, _| crate::views::autowiki::open_page(s, page));
    rt.frame(0.1);
    cut(&rig);
    click(&mut rt, "autowiki/source/1/row");
    wait(&mut rt, "the lines", |rt| says(rt, "Takes card payments for shops."));
}
