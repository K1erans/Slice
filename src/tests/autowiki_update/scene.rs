//! The worked example of `docs/AUTO_WIKI.md`: a payments repository, its wiki of four pages, and PR #1524, which raises
//! the ledger's timeout from 5 to 8 seconds.

use crate::autowiki::new_id;
use crate::autowiki::record::{Outcome, PageUpdate, UpdateRecord};
use crate::tests::autowiki_first::cited;
use crate::tests::autowiki_first::rig::{Rig, entry, lines};
use serde_json::{Value, json};
use slice_core::harness::Harness;
use slice_core::wiki::judge::{Check, Why};
use slice_core::wiki::{Lines, Origin, Owner, Page, Question, Signed, Source, Text, Written};

pub const LEDGER: &str = "Ledger integration";
pub const STARTED: &str = "Getting started";
pub const ARCHITECTURE: &str = "Architecture";
pub const RELEASE: &str = "Release process";

pub const CONFIG_FILE: &str = "src/config/ledger.ts";
pub const CLIENT_FILE: &str = "src/ledger/client.ts";

pub const PR_TITLE: &str = "Raise the default ledger timeout to 8 seconds";
pub const PR_BODY: &str = "Larger refund batches were timing out.";
pub const RETRY_REASON: &str = "Describes the retry flow, which didn't change.";

const CONFIG: &str = "\
// Settings for the ledger client.
export const ledger = {
  url: process.env.LEDGER_URL,
  timeoutMs: 5_000,
};
";
const CLIENT: &str = "\
import { ledger } from \"../config/ledger\";

const TRIES = 3;

export async function send(request: RequestInit) {
  for (let i = 1; ; i++) {
    try {
      return await fetch(ledger.url!, request);
    } catch (e) {
      if (i === TRIES) throw e;
    }
  }
}

export const LONGEST_MS = 15_000;
";
const RELEASING: &str = "# Releasing\n\nPush a tag, and the package is published.\n";

/// What the teammate added to Getting started.
pub const NOTE: &str = "For local testing, ask Priya for a sandbox key.";
const STARTED_BEFORE: &str = "Set `LEDGER_URL`. A call gives up after 5 seconds.[^1]\n";
const LEDGER_BEFORE: &str =
    "Refunds go through the ledger. The default timeout is 5 seconds.[^1]\n";
pub const LEDGER_AFTER: &str = "Refunds go through the ledger. The default timeout is 8 seconds, because larger refund batches were timing out.[^1][^2]\n";

pub fn started(seconds: u32) -> String {
    format!("Set `LEDGER_URL`. A call gives up after {seconds} seconds.[^1]\n\n{NOTE}\n")
}

/// Pushes the code, and saves the wiki that describes it. Returns the commit.
pub fn set_up(rig: &Rig) -> String {
    let commit = rig.push(&[
        (CONFIG_FILE, CONFIG),
        (CLIENT_FILE, CLIENT),
        ("RELEASING.md", RELEASING),
    ]);
    let cites = |path, range, text| Lines {
        commit: commit.clone(),
        ..cited(rig, path, range, text)
    };
    let store = rig.store();
    let page = |order, title, body: &str, source| {
        let page = by_autowiki(order, title, body, source, &commit);
        store.create(&page).unwrap();
        page
    };
    let timeout = || Source::Code(cites(CONFIG_FILE, (4, 4), CONFIG));
    let started_page = page(0, STARTED, STARTED_BEFORE, timeout());
    let flow = Source::Code(cites(CLIENT_FILE, (3, 13), CLIENT));
    let body = "A failed request is sent again, three times at most.[^1]\n";
    page(1, ARCHITECTURE, body, flow);
    page(2, LEDGER, LEDGER_BEFORE, timeout());
    let tag = Source::Document(cites("RELEASING.md", (3, 3), RELEASING));
    page(
        3,
        RELEASE,
        "Pushing a tag publishes the package.[^1]\n",
        tag,
    );
    let text = Text {
        title: STARTED.into(),
        body: started(5),
        summary: "Say how to test locally".into(),
    };
    store
        .change(started_page.id, 1, |p| p.edit(text, by("Ben")))
        .unwrap();
    store.bring_to("main", &commit).unwrap();
    answers(rig);
    commit
}

pub fn by(name: &str) -> Signed {
    Signed {
        name: name.into(),
        initials: "B".into(),
        at: 1_700_000_000,
    }
}

fn by_autowiki(order: u32, title: &str, body: &str, source: Source, commit: &str) -> Page {
    let text = Text {
        title: title.into(),
        body: body.into(),
        summary: String::new(),
    };
    let written = Written {
        prs: Vec::new(),
        commit: commit.into(),
        tool: Harness::Claude,
        model: None,
    };
    let origin = Origin::AutoWiki(written);
    Page {
        baseline: Some(commit.into()),
        lines_at: None,
        questions: vec![Question::Own(format!("What about {title}?"))],
        sources: [("1".to_owned(), source)].into(),
        ..Page::new(new_id(), "Engineering", order, text, by("AutoWiki"), origin)
    }
}

/// PR #1524 lands on the default branch. Returns the commit.
pub fn raise_the_timeout(rig: &Rig) -> String {
    let client = CLIENT.replace("15_000", "TRIES * ledger.timeoutMs");
    let config = CONFIG.replace("5_000", "8_000");
    rig.push(&[(CONFIG_FILE, &config), (CLIENT_FILE, &client)])
}

/// What the tool says about #1524.
fn answers(rig: &Rig) {
    judge_changes(rig, &[LEDGER, STARTED]);
    let sentence =
        "The default timeout is 8 seconds, because larger refund batches were timing out.";
    let pull_request =
        json!({"id": 2, "kind": "pr", "path": "", "start": 0, "end": 0, "ref": "1524"});
    rig.answer(
        &format!("edit {LEDGER}"),
        &json!({
            "replacements": [replacement(
                "The default timeout is 5 seconds.[^1]",
                &format!("{sentence}[^1][^2]"),
            )],
            "sources": [pull_request],
            "reasons": [{"text": sentence, "source": 2, "quote": PR_BODY}],
            "changed": [sentence],
        }),
    );
    rig.answer(
        &format!("check {LEDGER}"),
        &json!({"checked": [entry(2, "stated", PR_BODY, "")]}),
    );
    rig.answer(
        &format!("edit {STARTED}"),
        &json!({
            "replacements": [replacement("after 5 seconds", "after 8 seconds")],
            "sources": [], "reasons": [], "changed": [],
        }),
    );
}

/// The judge wants `titles` changed, and says why Architecture stays.
pub fn judge_changes(rig: &Rig, titles: &[&str]) {
    let change = |title: &&str| {
        json!({"page": title, "check": "change", "reason": "The default timeout is 8 seconds.",
            "evidence": "It says 5 seconds."})
    };
    let mut pages: Vec<Value> = titles.iter().map(change).collect();
    pages.push(
        json!({"page": ARCHITECTURE, "check": "no_change", "reason": RETRY_REASON, "evidence": ""}),
    );
    rig.answer("judge", &json!({"pages": pages, "create": []}));
}

pub fn replacement(old: &str, new: &str) -> Value {
    json!({"old": old, "new": new, "pr": 1524})
}

pub fn page(rig: &Rig, title: &str) -> Page {
    rig.pages().remove(title).unwrap().1
}

/// The pages' baselines, in the order of the table.
pub fn baselines(rig: &Rig) -> [String; 4] {
    [LEDGER, STARTED, ARCHITECTURE, RELEASE].map(|title| page(rig, title).baseline.unwrap())
}

pub fn entry_of<'a>(record: &'a UpdateRecord, title: &str) -> Option<&'a PageUpdate> {
    record.pages.iter().find(|p| p.title == title)
}

/// The table's four results on disk, after the update from `before` to `after`.
pub fn as_the_table_says(rig: &Rig, before: &str, after: &str) {
    let saved = rig.store().saved();
    assert_eq!(saved.past.len(), 1);
    let record = &saved.past[0].1;
    assert!(record.finished.is_some() && record.stopped.is_none() && !record.asked);
    assert_eq!((&*record.from, &*record.commit), (before, after));
    assert_eq!(record.prs, [(1524, PR_TITLE.to_owned())]);
    assert_eq!(record.pages.len(), 3, "{:#?}", record.pages);
    assert_eq!(saved.processed.unwrap().commit, after);
    assert_eq!(baselines(rig), [after; 4], "{:#?}", record.pages);

    let ledger = page(rig, LEDGER);
    assert_eq!(ledger.body(), LEDGER_AFTER);
    let [_, new] = &ledger.revisions[..] else {
        panic!("one new revision")
    };
    assert!(matches!(&new.origin, Origin::AutoWiki(w) if w.prs == [1524] && w.commit == after));
    let Source::Code(line) = &ledger.sources["1"] else {
        panic!("its line of code")
    };
    assert_eq!(
        (&*line.path, line.start, &*line.commit),
        (CONFIG_FILE, 4, after)
    );
    assert_eq!(ledger.sources["2"], Source::PullRequest { number: 1524 });
    let [reason] = &ledger.reasons[..] else {
        panic!("one reason: {:?}", ledger.reasons)
    };
    assert_eq!((&*reason.source, &*reason.quote), ("2", PR_BODY));
    let of = entry_of(record, LEDGER).unwrap();
    assert_eq!(of.check, Check::Change);
    assert!(matches!(of.outcome, Outcome::Saved { revision: 2, .. }));
    assert_eq!(of.listed, [Why::LinesChanged(CONFIG_FILE.into())]);

    let started_page = page(rig, STARTED);
    assert_eq!(started_page.owner(), Owner::You);
    assert_eq!(started_page.body(), started(5));
    assert_eq!(started_page.revisions.len(), 2);
    assert_eq!(started_page.proposed_body().unwrap(), started(8));
    assert_eq!(started_page.pending().unwrap().changes[0].pr, Some(1524));
    let of = entry_of(record, STARTED).unwrap();
    assert!(matches!(of.outcome, Outcome::Proposed { .. }));
    assert_eq!(of.listed, [Why::LinesChanged(CONFIG_FILE.into())]);

    let architecture = page(rig, ARCHITECTURE);
    assert_eq!(
        (architecture.revisions.len(), &architecture.proposal),
        (1, &None)
    );
    let of = entry_of(record, ARCHITECTURE).unwrap();
    assert_eq!((of.check, &*of.reason), (Check::NoChange, RETRY_REASON));
    assert_eq!(of.outcome, Outcome::Unchanged);
    assert_eq!(of.listed, [Why::FileChanged(CLIENT_FILE.into())]);

    let release = page(rig, RELEASE);
    assert_eq!((release.revisions.len(), &release.proposal), (1, &None));
    assert!(entry_of(record, RELEASE).is_none());

    let calls = rig.calls();
    let judge = calls.iter().find(|call| call.ask == "judge").unwrap();
    assert!(judge.prompt.contains(&format!("### {LEDGER}")));
    assert!(!judge.prompt.contains(&format!("### {RELEASE}")));
    assert!(judge.prompt.contains(PR_BODY));
    assert!(calls.iter().all(|call| call.head == after));
    let mut asked: Vec<_> = calls.iter().map(|call| call.ask.clone()).collect();
    asked.sort();
    asked.dedup();
    assert!(
        !asked
            .iter()
            .any(|ask| ask.contains(ARCHITECTURE) || ask.contains(RELEASE))
    );
}

/// A citation of the config's changed line, for an answer of the tool.
pub fn config_line(id: u32) -> Value {
    lines(id, "code", CONFIG_FILE, 4, 4)
}
