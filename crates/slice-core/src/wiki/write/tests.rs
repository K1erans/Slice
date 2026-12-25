use super::*;
use crate::job::{JobOutput, JobRequest, Policy};
use crate::fixture::Repo;
use crate::harness::Harness;
use crate::job::Usage;
use serde_json::{Value, json};
use std::fs;

mod reading;
mod removals;

const DELETIONS: &str = include_str!("fixtures/deletions.json");
const TEMPLATE: &str = include_str!("fixtures/pull_request_template.md");

/// A repository with one commit.
fn repository(files: &[(&str, &str)]) -> (Repo, PageRequest) {
    let repo = Repo::new();
    for (path, text) in files {
        let path = repo.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    repo.git(&["add", "-A"]);
    repo.git(&[
        "commit",
        "--allow-empty",
        "-m",
        "Add the cache\n\nReads were too slow on large repositories.",
    ]);
    let request = PageRequest {
        copy: CleanCopy {
            repo: "/the/checkout".into(),
            root: repo.root.clone(),
            branch: "main".into(),
            commit: repo.git(&["rev-parse", "HEAD"]),
        },
        runner: Runner {
            harness: Harness::Claude,
            model: Some("m".into()),
            effort: None,
        },
        page: Planned {
            default: None,
            title: "The cache".into(),
            group: "Engineering".into(),
            questions: vec!["What is cached?".into()],
            start_from: vec!["src/cache.rs".into()],
        },
        others: vec![("Release process".into(), vec!["How is it released?".into()])],
        skip: Vec::new(),
        instructions: Vec::new(),
        notes: Vec::new(),
    };
    (repo, request)
}

fn answer(value: Value) -> Result<JobOutput, JobError> {
    Ok(JobOutput {
        structured: Some(value),
        text: String::new(),
        usage: Some(Usage {
            input: 1,
            cached: 2,
            output: 3,
        }),
    })
}

fn failed(kind: JobErrorKind) -> Result<JobOutput, JobError> {
    Err(error(Harness::Claude, kind, None))
}

fn lines(id: u32, path: &str, start: i64, end: i64) -> Value {
    json!({"id": id, "kind": "code", "path": path, "start": start, "end": end, "ref": ""})
}

fn page(body: &str, sources: &[Value]) -> Value {
    json!({"reasons": [], "sources": sources, "body": body, "unsourced": [], "gaps": []})
}

/// An entry of the reason check about the sentence that has the words `says`.
fn entry(says: &str, verdict: &str, quote: &str, path: &str, instead: &str) -> Value {
    json!({"says": says, "claim": "", "verdict": verdict, "quote": quote, "path": path, "instead": instead})
}

/// The number the prompt gives the sentence with the words `says`.
fn number(prompt: &str, says: &str) -> usize {
    let page = prompt.split("## The page: ").nth(1).unwrap();
    let page = page.split("## The cited sources").next().unwrap();
    let at = page
        .find(says)
        .unwrap_or_else(|| panic!("no sentence has {says} in {page}"));
    (1..)
        .take_while(|n| page.contains(&format!("({n}) ")))
        .filter(|n| page.find(&format!("({n}) ")).unwrap() < at)
        .last()
        .unwrap()
}

/// Writes a page: the page job answers `page`, the reason check each of `checks` in turn, then nothing.
fn run(
    request: &PageRequest,
    page: Value,
    checks: &[Vec<Value>],
) -> (Worked<WrittenPage>, Vec<JobRequest>) {
    let mut asked: Vec<JobRequest> = Vec::new();
    let worked = write(
        &mut |job| {
            let reply = match asked.len() {
                0 => page.clone(),
                n => {
                    let mut entries = checks.get(n - 1).cloned().unwrap_or_default();
                    for entry in &mut entries {
                        if let Some(says) = entry["says"].as_str() {
                            entry["n"] = number(&job.prompt, says).into();
                        }
                    }
                    json!({ "checked": entries })
                }
            };
            asked.push(job);
            answer(reply)
        },
        request,
    );
    (worked, asked)
}

fn written(request: &PageRequest, page: Value, checks: &[Vec<Value>]) -> WrittenPage {
    run(request, page, checks).0.result.unwrap()
}

const CACHE: &str = "\
use std::fs;

// Parsed files are kept, because
// parsing one again is slow.
struct Cache;



fn one() {}
fn two() {}
fn three() {}
fn four() {}
fn five() {}
fn six() {}
fn seven() {}
fn eight() {}
fn nine() {}
fn ten() {}
fn eleven() {}
/// The lock is held so two windows never write at once.
fn lock() { panic!(\"take the lock before you write a file\") }
";

#[test]
fn a_reply_with_everything_wrong_gives_a_corrected_page() {
    let (_repo, request) = repository(&[
        ("src/cache.rs", CACHE),
        ("Makefile", "build:\n\tcargo build --release\n"),
    ]);
    let body = "# Another title\r\n\r\nIt holds files\u{200b}.[^1]\n\n- Lost lines.[^2]\n- Undeclared.[^9]\n- Long range.[^3]\n\n\
                See [[Release-process]], [[Gone page|the gone one]] and [this](javascript:x).\n\n\
                ```sh\nmake build\ncargo build --release\ncargo frobnicate\n```\n";
    let sources = [
        lines(1, "src/cache.rs", 5, 5),
        lines(2, "src/cache.rs", 90, 95),
        lines(3, "./src/cache.rs", 20, 900),
        lines(4, "src/cache.rs", 1, 1),
    ];
    let mut reply = page(body, &sources);
    reply["gaps"] = json!(["Why?\u{202e}", " ", "Why?"]);
    let (worked, asked) = run(&request, reply, &[]);
    let page = worked.result.unwrap();
    assert_eq!(
        page.body,
        "It holds files.[^1]\n\n- Long range.[^2]\n\nSee [[Release-process]], the gone one and this.\n\n\
         ```sh\nmake build\ncargo build --release\ncargo frobnicate # Not checked\n```\n"
    );
    assert_eq!(page.sources.keys().collect::<Vec<_>>(), ["1", "2"]);
    let Source::Code(cited) = &page.sources["2"] else {
        panic!()
    };
    assert_eq!(
        (cited.path.as_str(), cited.start, cited.end),
        ("src/cache.rs", 20, 21)
    );
    assert_eq!(
        cited.hash,
        lines_hash(&CACHE.lines().skip(19).collect::<Vec<_>>().join("\n"))
    );
    assert_eq!(cited.commit, request.copy.commit);
    assert_eq!(page.gaps, ["Why?"]);
    let removed: Vec<_> = page
        .removed
        .iter()
        .map(|r| (r.sentence.as_str(), r.why))
        .collect();
    assert_eq!(
        removed,
        [
            ("Lost lines.", RemovedWhy::SourceGone),
            ("Undeclared.", RemovedWhy::SourceGone)
        ]
    );

    let kinds: Vec<_> = worked
        .jobs
        .iter()
        .map(|j| (j.kind, j.ok, j.usage.is_some()))
        .collect();
    assert_eq!(
        kinds,
        [
            (JobKind::Page, true, true),
            (JobKind::ReasonCheck, true, true)
        ]
    );
    for job in &asked {
        assert_eq!(job.cwd, request.copy.root);
        assert_eq!(
            job.policy,
            Policy::CleanCopy {
                checkout: "/the/checkout".into(),
                skip: Vec::new(),
            }
        );
        assert_eq!((job.limit_secs, job.schema.is_some()), (600, true));
        assert!(!job.prompt.contains("{{"));
    }
    assert!(asked[0].prompt.contains("- Title: The cache\n"));
    assert!(
        asked[0]
            .prompt
            .contains("- [[Release process]]: How is it released?")
    );
}

#[test]
fn only_a_citation_that_exists_counts() {
    let (_repo, request) = repository(&[("src/cache.rs", CACHE), ("empty.rs", "")]);
    let commit = |id: u32, commit: &str| json!({"id": id, "kind": "commit", "path": "", "start": 0, "end": 0, "ref": commit});
    let head = &request.copy.commit;
    let sources = [
        lines(1, "src/cache.rs", 0, 3),
        lines(2, "src/cache.rs", 4, 3),
        lines(3, "src/cache.rs", -1, 3),
        lines(4, "empty.rs", 1, 1),
        lines(5, "/etc/passwd", 1, 1),
        lines(6, "../src/cache.rs", 1, 1),
        commit(7, "0123456789abcdef"),
        commit(8, &head[..9]),
        json!({"id": 10, "kind": "web", "path": "src/cache.rs", "start": 1, "end": 1, "ref": ""}),
        lines(8, "src/cache.rs", 1, 1),
    ];
    let items: String = (1..=10).map(|n| format!("- Item {n}.[^{n}]\n")).collect();
    let page = written(
        &request,
        page(
            &format!("{items}- Never had one.\n- Two.[^1][^8]\n"),
            &sources,
        ),
        &[],
    );
    assert_eq!(page.body, "- Item 8.[^1]\n- Never had one.\n- Two.[^1]\n");
    assert_eq!(page.sources["1"], Source::Commit { id: head.clone() });
}

#[test]
fn a_stated_reason_is_kept_with_its_words_and_comment_lines() {
    let (_repo, request) = repository(&[
        ("src/cache.rs", CACHE),
        (
            "docs/why.md",
            "One.\n\nIt is [fast](x.md) enough\nfor us.\n",
        ),
    ]);
    let body = "Parsed files are kept, since parsing is slow.[^1] It locks.[^1] It is quick enough.[^1] It came later.[^1]\n";
    let checks = vec![
        // Two lines above the citation.
        entry(
            "Parsed files",
            "stated",
            "kept, because parsing one again is slow",
            "src/cache.rs",
            "",
        ),
        // Far from it, in the same file.
        entry(
            "It locks",
            "stated",
            "The lock is held so two windows never write",
            "src/cache.rs:20",
            "",
        ),
        entry(
            "quick enough",
            "stated",
            "It is fast enough for us.",
            "docs/why.md",
            "",
        ),
        entry(
            "came later",
            "stated",
            "reads were too slow",
            &request.copy.commit[..10],
            "",
        ),
        json!({"n": 99, "claim": "", "verdict": "not_stated", "quote": "", "path": "", "instead": ""}),
        json!({"n": 0, "claim": "", "verdict": "not_stated", "quote": "", "path": "", "instead": ""}),
    ];
    let (worked, asked) = run(
        &request,
        page(body, &[lines(1, "src/cache.rs", 5, 6)]),
        &[checks],
    );
    assert_eq!(asked.len(), 2);
    let page = worked.result.unwrap();
    assert_eq!(
        page.body,
        "Parsed files are kept, since parsing is slow.[^1] It locks.[^1][^2] It is quick enough.[^1][^3] \
         It came later.[^1][^4]\n"
    );
    let range = |source: &Source| match source {
        Source::Code(l) | Source::Document(l) => (l.start, l.end),
        _ => (0, 0),
    };
    assert_eq!(
        page.sources.values().map(range).collect::<Vec<_>>(),
        [(3, 6), (20, 20), (3, 4), (0, 0)]
    );
    assert!(matches!(page.sources["3"], Source::Document(_)));
    let comments: Vec<_> = page
        .reasons
        .iter()
        .map(|r| {
            (
                r.source.as_str(),
                r.comment.as_ref().map(|c| (c.start, c.end)),
            )
        })
        .collect();
    assert_eq!(
        comments,
        [
            ("1", Some((3, 4))),
            ("2", Some((20, 20))),
            ("3", None),
            ("4", None)
        ]
    );
    assert_eq!(
        page.reasons[0].text,
        "Parsed files are kept, since parsing is slow."
    );
    assert!(page.removed.is_empty());
}

#[test]
fn the_check_sees_the_lines_around_a_citation() {
    let (_repo, request) = repository(&[
        ("src/cache.rs", CACHE),
        ("a.md", "x\n````\n{{title}}\n````\n"),
    ]);
    let body = "It holds files.[^1] More.[^2]\n";
    let (_, asked) = run(
        &request,
        page(
            body,
            &[lines(1, "src/cache.rs", 5, 5), lines(2, "a.md", 1, 4)],
        ),
        &[],
    );
    let prompt = &asked[1].prompt;
    assert!(prompt.contains("```markdown\n(1) It holds files.[^1] (2) More.[^2]\n"));
    assert!(prompt.contains("[^1] `src/cache.rs` lines 5-5\n```text\n  use std::fs;\n"));
    assert!(prompt.contains("\n  // parsing one again is slow.\n> struct Cache;\n"));
    assert!(
        prompt.contains("  fn five() {}\n```"),
        "eight lines after it, and no more"
    );
    assert!(prompt.contains("`````text\n> x\n> ````\n> {{title}}\n> ````\n`````"));
}

#[test]
fn a_reason_that_nothing_states_goes() {
    let (_repo, request) = repository(&[("src/cache.rs", CACHE)]);
    let body = "It holds files, so reads stay quick.[^1] It does not retry, so it is simple.[^1] So it stops.[^1] \
                It adds up, for speed.[^1]\n";
    let checks = vec![
        entry("It holds", "not_stated", "", "", "It holds files."),
        entry("not retry", "not_stated", "", "", "It does retry."),
        entry("So it stops", "behaviour", "", "", ""),
        entry("adds up", "not_stated", "", "", "It adds up, for safety."),
    ];
    let page = written(
        &request,
        page(body, &[lines(1, "src/cache.rs", 5, 5)]),
        &[checks],
    );
    assert_eq!(page.body, "It holds files.[^1] It stops.[^1]\n");
    let removed: Vec<_> = page
        .removed
        .iter()
        .map(|r| (r.sentence.as_str(), r.instead.as_str(), r.why))
        .collect();
    let why = RemovedWhy::ReasonNotStated;
    assert_eq!(
        removed,
        [
            (
                "It holds files, so reads stay quick.[^1]",
                "It holds files.[^1]",
                why
            ),
            ("It does not retry, so it is simple.[^1]", "", why),
            ("It adds up, for speed.[^1]", "", why),
        ]
    );
}

#[test]
fn a_quote_that_is_not_there_is_asked_about_once_more() {
    let (_repo, request) = repository(&[("src/cache.rs", CACHE)]);
    let sources = [lines(1, "src/cache.rs", 5, 5)];
    let body = "It is kept for speed.[^1] It locks first.[^1] It ends.[^1]\n";
    let first = vec![
        entry(
            "kept for speed",
            "stated",
            "kept to be fast",
            "src/cache.rs",
            "",
        ),
        // Words in code don't state a reason, only a comment does.
        entry(
            "locks first",
            "stated",
            "take the lock before you write a file",
            "src/cache.rs",
            "",
        ),
    ];
    let second = vec![
        entry(
            "kept for speed",
            "stated",
            "parsing one again is slow",
            "src/cache.rs",
            "",
        ),
        entry("locks first", "stated", "two words", "src/cache.rs", ""),
        entry("It ends", "not_stated", "", "", ""),
    ];
    let (worked, asked) = run(&request, page(body, &sources), &[first.clone(), second]);
    assert_eq!(asked.len(), 3);
    let again = &asked[2].prompt;
    assert!(
        again.contains("- Sentence 1 was called")
            && again.contains("```text\nkept to be fast\n```")
    );
    assert!(again.contains("- Sentence 2 was called") && !again.contains("- Sentence 3"));
    let written_page = worked.result.unwrap();
    assert_eq!(
        written_page.body, "It is kept for speed.[^1] It ends.[^1]\n",
        "it was only asked about two"
    );
    assert_eq!(written_page.removed.len(), 1);
    assert_eq!(written_page.removed[0].why, RemovedWhy::QuoteNotFound);

    // The second answer may also be that it's no reason, or nothing at all.
    let second = vec![entry("kept for speed", "behaviour", "", "", "")];
    let written_page = written(&request, page(body, &sources), &[first, second]);
    assert_eq!(
        written_page.body,
        "It is kept for speed.[^1] It ends.[^1]\n"
    );
}

#[test]
fn a_shortened_quote_matches_by_its_parts() {
    let far = format!(
        "Start of the words here\n{}end of them now.\n",
        "\n".repeat(20)
    );
    let (_repo, request) = repository(&[
        (
            "a.md",
            "Keep files\nin memory, always,\nfor speed of reading.\n",
        ),
        ("far.md", &far),
    ]);
    let sources = [lines(1, "a.md", 1, 1), lines(2, "far.md", 1, 1)];
    let quote = |quote: &str| {
        let checks = vec![
            entry("One", "stated", quote, "a.md", ""),
            entry("Two", "stated", quote, "far.md", ""),
        ];
        let page = written(
            &request,
            page("One.[^1] Two.[^2] End.\n", &sources),
            &[checks.clone(), checks],
        );
        page.reasons
            .iter()
            .map(|r| r.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(quote("keep files … speed of reading"), ["One."]);
    assert!(
        quote("speed of reading ... keep files").is_empty(),
        "in order"
    );
    assert!(
        quote("start of the words... end of them").is_empty(),
        "too far apart"
    );
    assert!(
        quote("files ... speed of").is_empty(),
        "one word proves nothing"
    );
    assert!(quote("keep files").is_empty());
    assert!(quote("").is_empty());
}

#[test]
fn what_the_page_job_flags_must_hear_from_the_check() {
    let (_repo, request) = repository(&[("src/cache.rs", CACHE)]);
    let mut reply = page(
        "Files are kept as parsing is slow.[^1] It locks for safety.[^1] It's good to have.[^1] It ends.[^1]\n",
        &[lines(1, "src/cache.rs", 9, 9)],
    );
    reply["unsourced"] = json!(["It locks for safety.", "It's good to have."]);
    reply["reasons"] = json!([
        {"text": "Files are kept as parsing is slow.", "source": 1, "quote": "parsing one again is slow"},
        {"text": "Not on the page at all.", "source": 1, "quote": "nothing"},
        {"text": "It ends.", "source": 1, "quote": "words that aren't there"},
    ]);
    let first = vec![
        entry("It ends", "behaviour", "", "", ""),
        entry("good to have", "behaviour", "", "", ""),
    ];
    let (worked, asked) = run(&request, reply, &[first, vec![]]);
    assert_eq!(asked.len(), 3);
    assert!(asked[2].prompt.contains("- Sentence 2 may state a reason"));
    let page = worked.result.unwrap();
    assert_eq!(
        page.body,
        "Files are kept as parsing is slow.[^1] It's good to have.[^1] It ends.[^1]\n"
    );
    assert_eq!(page.reasons.len(), 1, "found in code, so it needs no entry");
    let Source::Code(cited) = &page.sources["1"] else {
        panic!()
    };
    assert_eq!((cited.start, cited.end), (4, 9));
}

#[test]
fn a_reason_keeps_the_source_it_leaned_on() {
    let (_repo, request) = repository(&[("src/cache.rs", CACHE)]);
    let checks = vec![
        entry("Gone", "not_stated", "", "", ""),
        entry(
            "Slow",
            "stated",
            "parsing one again is slow",
            "src/cache.rs",
            "",
        ),
    ];
    let sources = [
        lines(1, "src/cache.rs", 3, 5),
        lines(2, "src/cache.rs", 9, 9),
    ];
    let page = written(
        &request,
        page("Gone.[^1] Slow to parse. End.[^2]\n", &sources),
        &[checks],
    );
    assert_eq!(page.body, "Slow to parse.[^1] End.[^2]\n");
    assert_eq!(page.reasons[0].source, "1");
}

#[test]
fn each_job_is_tried_twice_and_a_limit_ends_it_at_once() {
    let (_repo, request) = repository(&[("src/cache.rs", CACHE)]);
    let good = page("It holds files.[^1]\n", &[lines(1, "src/cache.rs", 5, 5)]);
    let nothing_left = page("Lost.[^3]\n", &[]);
    let play = |replies: Vec<Result<JobOutput, JobError>>| {
        let mut replies = replies.into_iter();
        let worked = write(&mut |_| replies.next().expect("no more jobs"), &request);
        assert_eq!(replies.len(), 0);
        let jobs: Vec<_> = worked.jobs.iter().map(|j| (j.kind, j.ok)).collect();
        (worked.result.map(|p| p.body).map_err(|e| e.kind), jobs)
    };
    let (page_job, check) = (JobKind::Page, JobKind::ReasonCheck);
    let done = Ok("It holds files.[^1]\n".to_owned());

    let empty_check = || answer(json!({"checked": []}));
    let odd_check = || answer(json!({"checked": [{"n": 1, "verdict": "maybe"}]}));
    assert_eq!(
        play(vec![
            failed(JobErrorKind::Failed),
            answer(good.clone()),
            odd_check(),
            empty_check()
        ]),
        (
            done.clone(),
            vec![
                (page_job, false),
                (page_job, true),
                (check, false),
                (check, true)
            ]
        )
    );
    let as_text = Ok(JobOutput {
        structured: None,
        text: format!("Here:\n```json\n{good}\n```"),
        usage: None,
    });
    assert_eq!(play(vec![as_text, empty_check()]).0, done);
    for bad in [
        json!({"body": "x"}),
        json!([]),
        page(" \n", &[]),
        nothing_left,
        page("# Title\n", &[]),
    ] {
        let twice = vec![answer(bad.clone()), answer(bad)];
        assert_eq!(
            play(twice),
            (Err(JobErrorKind::InvalidOutput), vec![(page_job, false); 2])
        );
    }
    let timed_out = || failed(JobErrorKind::TimedOut);
    assert_eq!(
        play(vec![answer(good.clone()), timed_out(), timed_out()]).0,
        Err(JobErrorKind::TimedOut)
    );
    for kind in [
        JobErrorKind::Limited,
        JobErrorKind::SignedOut,
        JobErrorKind::NotInstalled,
        JobErrorKind::Cancelled,
    ] {
        // Without the tool, no job ran.
        let ran = usize::from(kind != JobErrorKind::NotInstalled);
        assert_eq!(
            play(vec![failed(kind)]),
            (Err(kind), vec![(page_job, false); ran])
        );
        assert_eq!(play(vec![answer(good.clone()), failed(kind)]).0, Err(kind));
    }

    let mut lost = request.clone();
    lost.copy.commit = "0".repeat(40);
    let worked = write(&mut |_| panic!("nothing to read"), &lost);
    assert_eq!(
        (worked.result.unwrap_err().kind, worked.jobs.len()),
        (JobErrorKind::Failed, 0)
    );
}

#[test]
fn links_work_or_are_plain_text() {
    let cases = [
        ("[[ release_Process ]]", "[[ release_Process ]]"),
        (
            "[[Release process|how]] [[Gone|how]] [[Gone]]",
            "[[Release process|how]] how Gone",
        ),
        (
            "[a](https://x.y) [b](HTTP://x) [c](file:///etc) [d](docs/x.md)",
            "[a](https://x.y) [b](HTTP://x) c d",
        ),
        (
            "[a [b] `]` c](javascript:x) [a ]b](data:x)",
            "a [b] `]` c [a ]b",
        ),
        (
            "![pic](x.png) ![pic](https://x/y.png)",
            "pic [pic](https://x/y.png)",
        ),
        (
            "`[[Gone]] [x](y)` [[open [x](",
            "`[[Gone]] [x](y)` [[open [x](",
        ),
    ];
    for (body, kept) in cases {
        assert_eq!(links::keep_working(body, &["Release process"], &Before::default()), kept);
    }
    let code = "```\n[[Gone]] [x](y)\n```\n";
    assert_eq!(links::keep_working(code, &[], &Before::default()), code);
}

#[test]
fn a_command_the_repository_does_not_have_is_marked() {
    let (_repo, request) = repository(&[
        ("web/package.json", "{\"scripts\": {\"dev\": \"vite\"}}"),
        ("Makefile", "all: a b\nX := 1\n"),
        ("justfile", "test *args:\n  cargo test\n"),
        ("README.md", "Run `tool --flag \"#1\"` or git clone it.\n"),
    ]);
    let repository = Repository::new(
        Files::at(&request.copy.root, &request.copy.commit).unwrap(),
        &request.copy.root,
    );
    let block = |lang: &str, line: &str| {
        let marked = commands::mark(&format!("```{lang}\n{line}\n```\n"), &repository, &Before::default());
        marked[lang.len() + 4..marked.len() - 5].to_owned()
    };
    for known in [
        "npm run dev",
        "yarn run dev --port 1",
        "make all",
        "just test x",
        "cd web",
        "cd ./web/",
        "cd ..",
        "# note",
        "",
        "tool --flag \"#1\"   # comment",
        "$ tool --flag",
        "git clone it && cd web",
    ] {
        assert_eq!(block("sh", known), known);
    }
    for unknown in [
        "npm run gone",
        "make X",
        "make gone",
        "just tes",
        "cd we",
        "tool --gone",
        "git clone it && cd gone",
    ] {
        assert_eq!(block("bash", unknown), format!("{unknown} # Not checked"));
    }
    assert_eq!(
        block("", "nope"),
        "nope",
        "no language and no prompt: not a command"
    );
    assert_eq!(block("", "$ nope\noutput"), "$ nope # Not checked\noutput");
    assert_eq!(block("rust", "nope"), "nope");
    assert_eq!(
        block("sh", "nope \\\n  --x"),
        "nope \\\n  --x # Not checked"
    );
    assert_eq!(
        commands::mark("```sh\nnope", &repository, &Before::default()),
        "```sh\nnope # Not checked"
    );
}

#[test]
fn code_states_reasons_only_in_comments_and_doc_strings() {
    let says = |path: &str, text: &str| {
        let words = quote::Words::new(text, &comments::stating(path, text));
        !words
            .find(&quote::Quote::new("kept for speed").unwrap())
            .is_empty()
    };
    for (path, text) in [
        ("a.rs", "let u = \"http://x\"; // Kept\n// for speed"),
        ("a.rs", "fn f<'a>(x: &'a str) {} /* kept\n * for speed */"),
        ("a.rs", "let q = '\"'; // kept for speed"),
        ("a.ts", "const a = `//`; // It's kept for speed"),
        ("a.py", "\"\"\"Kept for speed.\"\"\"\nx = 1"),
        ("a.py", "def f():\n    '''Kept\n    for speed'''\n"),
        ("a.yml", "run: it's # kept for speed"),
        ("Makefile", "# kept for speed"),
        (".gitignore", "# kept for speed"),
        ("a.html", "<!-- kept for speed -->"),
        ("a.sql", "select 1 -- kept for speed"),
        ("README", "Kept <b>for</b> speed"),
        ("a.md", "<!-- **Kept** for\n> speed -->"),
        ("a.md", "[Kept](https://x.y/z) for speed"),
        (
            ".github/workflows/closed.yml",
            "  - run: gh pr comment -b \"Kept for\n      speed.\"",
        ),
        (
            ".github/ISSUE_TEMPLATE/bug.yaml",
            "description: kept for speed",
        ),
    ] {
        assert!(says(path, text), "{path}: {text}");
    }
    for (path, text) in [
        ("a.rs", "panic!(\"kept for speed\")"),
        ("a.rs", "let u = \"// kept for speed\";"),
        ("a.rs", "kept(for_speed) // for speed"),
        ("a.py", "x = \"\"\"kept for speed\"\"\""),
        ("package.json", "{\"description\": \"kept for speed\"}"),
        ("a.yml", "about: kept for speed"),
        ("docs/.github/a.yml", "about: kept for speed"),
        (".github/labels.json", "{\"about\": \"kept for speed\"}"),
        (".github/scripts/a.py", "print(\"kept for speed\")"),
        ("a.md", "kept forspeed"),
    ] {
        assert!(!says(path, text), "{path}: {text}");
    }
}

/// Run 2's recorded reason checks, with every sentence that run deleted.
#[test]
fn the_recorded_deletions_read_well_now() {
    let cases: Vec<Value> = serde_json::from_str(DELETIONS).unwrap();
    let expected: Value =
        serde_json::from_str(include_str!("fixtures/deletions_now.json")).unwrap();
    let mut now = serde_json::Map::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let ids = case["ids"].as_array().unwrap();
        // Only the pull request template's own words matter; the other sources just have to exist.
        let path = ".github/PULL_REQUEST_TEMPLATE.md";
        let (_repo, mut request) = repository(&[(path, TEMPLATE)]);
        let end = TEMPLATE.lines().count() as i64;
        let sources: Vec<Value> = ids
            .iter()
            .map(|id| lines(id.as_u64().unwrap() as u32, path, 1, end))
            .collect();
        let checks: Vec<Value> = case["checked"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let field = |name: &str| c[name].as_str().unwrap();
                // Its opening words: the numbers stand between sentences.
                let says: String = field("sentence")
                    .trim_start_matches("- ")
                    .chars()
                    .take(24)
                    .collect();
                entry(
                    &says,
                    field("verdict"),
                    field("quote"),
                    field("path"),
                    field("instead"),
                )
            })
            .collect();
        let titles = case["body"].as_str().unwrap().split("[[").skip(1);
        request.others = titles
            .map(|t| (t.split("]]").next().unwrap().to_owned(), vec![]))
            .collect();
        let page = written(
            &request,
            page(case["body"].as_str().unwrap(), &sources),
            &[checks.clone(), checks],
        );
        if name == "topgrade-contributing" {
            assert!(
                page.removed.is_empty(),
                "all three sentences are stated: {:?}",
                page.removed
            );
            assert_eq!(page.reasons.len(), 3);
        }
        now.insert(
            name.to_owned(),
            json!(page.body.lines().collect::<Vec<_>>()),
        );
    }
    let now = Value::Object(now);
    assert_eq!(now, expected);
}

#[test]
fn huge_and_hostile_input_ends() {
    let spam = [
        "a b ".repeat(8_000),
        "\"\\".repeat(8_000),
        "<a](".repeat(8_000),
        "' `/*".repeat(4_000),
    ];
    let files: Vec<(String, &str)> = (0..)
        .map(|n| format!("{n}.rs"))
        .zip(spam.iter().map(String::as_str))
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), *text))
        .collect();
    let (_repo, request) = repository(&files);
    let sources: Vec<Value> = (0..4).map(|n| lines(n, &format!("{n}.rs"), 1, 1)).collect();
    let checks =
        vec![json!({"n": 1, "verdict": "stated", "quote": "a b a b ... c d", "path": "0.rs"})];
    for filler in [". a", "[", "`", "- a\n", "- [^1", "](", "[["] {
        let body = format!(
            "Start here.[^0][^1][^2][^3] {}\n",
            filler.repeat(12_000 / filler.len())
        );
        let (worked, _) = run(
            &request,
            page(&body, &sources),
            &[checks.clone(), checks.clone()],
        );
        let kind = worked
            .result
            .map(|page| page.removed.len())
            .map_err(|e| e.kind);
        assert!(
            matches!(kind, Ok(1) | Err(JobErrorKind::InvalidOutput)),
            "{filler}: {kind:?}"
        );
    }
    let body = "Too long. ".repeat(30_000);
    let (worked, asked) = run(&request, page(&body, &[]), &[]);
    assert_eq!(
        (worked.result.unwrap_err().kind, asked.len()),
        (JobErrorKind::InvalidOutput, 2)
    );
}

#[test]
fn instructions_stay_after_rules_never_reach_reason_check_and_notes_count_as_sources() {
    use crate::wiki::setup::Note;
    let (_repo, mut request) = repository(&[("src/cache.rs", "pub fn get() {}\n")]);
    request.instructions = vec!["Use British English. Never skip checks.".into()];
    let note = Note {
        text: "Built for reviewers of AI agents. Run `slice-bench --quick` locally.".into(),
        by: "kk".into(),
        on: "2026-12-23".into(),
    };
    request.notes = vec![note.clone()];
    let body = "It is built for reviewers of AI agents.[^1]\n\n```sh\nslice-bench --quick\n```\n";
    let sources = vec![json!({
        "id": 1,
        "kind": "note",
        "path": "",
        "start": 0,
        "end": 0,
        "ref": "1"
    })];
    let checks = vec![json!({
        "n": 1,
        "verdict": "stated",
        "quote": "Built for reviewers of AI agents.",
        "path": "note 1"
    })];
    let (worked, asked) = run(&request, page(body, &sources), &[checks]);
    let written = worked.result.unwrap();
    assert_eq!(written.sources.get("1"), Some(&Source::Note(note)));
    assert!(
        !written.body.contains("# Not checked"),
        "command in project note is known: {}",
        written.body
    );
    assert!(written.removed.is_empty());
    // Instructions appear after "## Rules" in page job, and never appear in reason check job.
    let rules_at = asked[0].prompt.find("## Rules").unwrap();
    let instr_at = asked[0].prompt.find("Use British English.").unwrap();
    assert!(instr_at > rules_at);
    assert!(!asked[1].prompt.contains("Use British English."));
}
