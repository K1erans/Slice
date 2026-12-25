//! Updates with the real Git, clean copies, checks and files, here and on a host. Only the coding tool and the reading
//! of GitHub are stand-ins.

pub(crate) mod scene;

use crate::autowiki::now;
use crate::autowiki::record::{Outcome, UpdateRecord};
use crate::autowiki::update::{self, Merges};
use crate::github::merged::{Head, Since};
use crate::state::State;
use crate::tests::autowiki_first::rig::{Rig, click, settled, shows, wait};
use rune::Runtime;
use scene::{
    ARCHITECTURE, LEDGER, LEDGER_AFTER, PR_BODY, PR_TITLE, RELEASE, STARTED, as_the_table_says,
    baselines, entry_of, page, raise_the_timeout, replacement, set_up, started,
};
use serde_json::json;
use slice_core::wiki::merged::{Merged, MergedPr};
use std::sync::{Arc, Mutex};

const HOUR: u64 = 3600;

/// The default branch as GitHub tells it: its commits, each but the first with the pull request it came from.
pub(crate) struct Branch {
    first: String,
    merged: Mutex<Vec<(String, MergedPr)>>,
}

impl Branch {
    pub fn at(commit: &str) -> Arc<Branch> {
        Arc::new(Branch {
            first: commit.into(),
            merged: Mutex::default(),
        })
    }

    /// `commit` came from pull request `number`, which merged an hour ago.
    pub fn merge(&self, commit: &str, number: u32, title: &str, body: &str) {
        let pr = MergedPr {
            trusted: true,
            number,
            title: title.into(),
            body: body.into(),
            author: "ana".into(),
            merged_at: now() - HOUR,
            commits: vec![title.into()],
            discussion: Vec::new(),
            files: vec![scene::CONFIG_FILE.into(), scene::CLIENT_FILE.into()],
        };
        self.merged.lock().unwrap().push((commit.into(), pr));
    }

    fn head(&self) -> Head {
        let merged = self.merged.lock().unwrap();
        Head {
            branch: "main".into(),
            commit: merged.last().map_or(&self.first, |(id, _)| id).clone(),
        }
    }
}

impl Merges for Branch {
    fn merged_since(&self, _: &str, from: &str, to: &str) -> Result<Since, String> {
        let merged = self.merged.lock().unwrap();
        let place = |commit: &str| match commit == self.first {
            true => Some(0),
            false => Some(merged.iter().position(|(id, _)| id == commit)? + 1),
        };
        let (Some(start), Some(end)) = (place(from), place(to)) else {
            return Ok(Since::Rewritten);
        };
        Ok(Since::Merged(Box::new(Merged {
            from: from.into(),
            to: to.into(),
            prs: merged[start..end]
                .iter()
                .map(|(_, pr)| pr.clone())
                .collect(),
            ..Merged::default()
        })))
    }
}

/// A window of Slice whose inbox reads `branch`.
pub(crate) fn open(rig: &Rig, branch: &Arc<Branch>) -> Runtime<State> {
    let mut rt = rig.window();
    rt.state.autowiki.updates.read_from(branch.clone());
    rt
}

/// The inbox refreshes; whatever update that starts runs to its end.
pub(crate) fn refresh(rt: &mut Runtime<State>, branch: &Branch) {
    let head = branch.head();
    rt.update(|s, tx| update::refreshed(s, Some(head.clone()), tx));
    over(rt, |s| {
        let updates = &s.autowiki.updates;
        let read = updates.waiting.as_ref().map(|merged| &merged.to);
        read == Some(&head.commit) && (updates.due.is_none() || updates.blocked.is_some())
    });
}

fn over(rt: &mut Runtime<State>, done: impl Fn(&State) -> bool) {
    wait(rt, "the update", |rt| {
        let s = &rt.state;
        s.autowiki.updates.running.is_none() && !s.autowiki.busy() && done(s)
    });
    rt.frame(0.1);
}

fn records(rig: &Rig) -> Vec<UpdateRecord> {
    let past = rig.store().saved().past.into_iter();
    past.map(|(_, record)| record).collect()
}

/// The worked example from the notice to its results, by itself, and nothing of it left where the repository is.
pub(crate) fn the_worked_example(rig: &Rig) {
    let before = set_up(rig);
    let branch = Branch::at(&before);
    let mut rt = open(rig, &branch);
    refresh(&mut rt, &branch);
    assert!(rig.calls().is_empty(), "nothing merged");

    let after = raise_the_timeout(rig);
    branch.merge(&after, 1524, PR_TITLE, PR_BODY);
    refresh(&mut rt, &branch);
    as_the_table_says(rig, &before, &after);
    // While the server still runs, if it is on a host.
    rig.untouched();
}

#[test]
fn an_update_on_a_host_gives_the_same_results_and_leaves_nothing_there() {
    the_worked_example(&Rig::on_host("wiki-update-host"));
}

#[test]
fn twelve_merges_while_slice_was_closed_are_one_update() {
    let rig = Rig::here();
    let before = set_up(&rig);
    let branch = Branch::at(&before);
    refresh(&mut open(&rig, &branch), &branch);

    for number in 1..=11 {
        let note = format!("docs/notes/{number}.md");
        let commit = rig.push(&[(&note, "A note.\n")]);
        branch.merge(&commit, number, &format!("Note {number}"), "");
    }
    let after = raise_the_timeout(&rig);
    branch.merge(&after, 1524, PR_TITLE, PR_BODY);

    let mut rt = open(&rig, &branch);
    refresh(&mut rt, &branch);
    refresh(&mut rt, &branch);
    let [record] = &records(&rig)[..] else {
        panic!("one update")
    };
    assert_eq!(
        (record.prs.len(), &*record.from, &*record.commit),
        (12, &*before, &*after)
    );
    assert!(record.finished.is_some());
    assert_eq!(baselines(&rig), [&*after; 4]);
    assert_eq!(page(&rig, LEDGER).body(), LEDGER_AFTER);
    let asked = rig.asked();
    assert_eq!(
        asked.iter().filter(|ask| *ask == "judge").count(),
        1,
        "{asked:?}"
    );
    rig.untouched();
}

#[test]
fn a_page_that_fails_is_brought_up_to_date_by_the_next_update() {
    let rig = Rig::here();
    let before = set_up(&rig);
    let branch = Branch::at(&before);
    let edit = format!("edit {LEDGER}");
    rig.answer(
        &edit,
        &json!({"replacements": [replacement("words it doesn't have", "others")],
            "sources": [], "reasons": [], "changed": []}),
    );
    let after = raise_the_timeout(&rig);
    branch.merge(&after, 1524, PR_TITLE, PR_BODY);
    let mut rt = open(&rig, &branch);
    refresh(&mut rt, &branch);

    let record = records(&rig).remove(0);
    assert!(
        record.finished.is_some(),
        "the others are done: {:?}",
        record.stopped
    );
    let failed = &entry_of(&record, LEDGER).unwrap().outcome;
    assert!(matches!(failed, Outcome::Failed { .. }), "{failed:?}");
    assert_eq!(baselines(&rig), [&*before, &*after, &*after, &*after]);
    assert_eq!(page(&rig, LEDGER).revisions.len(), 1);
    assert_eq!(page(&rig, STARTED).proposed_body().unwrap(), started(8));
    click(&mut rt, &format!("autowiki/page/{}", page(&rig, LEDGER).id));
    shows(
        &rt,
        &[
            "This page couldn't be updated",
            "Try again",
        ],
    );

    // The next merge has nothing to do with it, but its update goes back to where the page stands.
    let last = rig.push(&[("docs/note.md", "A note.\n")]);
    branch.merge(&last, 1525, "Add a note", "");
    scene::judge_changes(&rig, &[LEDGER]);
    let sentence = "The default timeout is 8 seconds.";
    rig.answer(
        &edit,
        &json!({
            "replacements": [replacement("The default timeout is 5 seconds.[^1]", &format!("{sentence}[^2]"))],
            "sources": [scene::config_line(2)], "reasons": [], "changed": [sentence],
        }),
    );
    rig.answer(&format!("check {LEDGER}"), &json!({"checked": []}));
    refresh(&mut rt, &branch);
    let records = records(&rig);
    assert_eq!(records.len(), 2);
    assert_eq!(baselines(&rig), [&*last; 4], "{:#?}", records[0]);
    assert_eq!(
        page(&rig, LEDGER).body(),
        format!("Refunds go through the ledger. {sentence}[^2]\n")
    );
    let calls = rig.calls();
    let edit = calls.iter().rfind(|call| call.ask == edit).unwrap();
    assert!(
        edit.prompt.contains("-  timeoutMs: 5_000"),
        "{}",
        edit.prompt
    );
    assert!(edit.prompt.contains("#1524") && edit.prompt.contains("#1525"));
    let twice = calls
        .iter()
        .filter(|call| call.ask == format!("edit {STARTED}"));
    assert_eq!(twice.count(), 1, "nothing it cites changed again");
    rig.untouched();
}

#[test]
fn a_usage_limit_half_way_keeps_what_is_done_and_the_rest_goes_on_later() {
    let rig = Rig::here();
    let before = set_up(&rig);
    let branch = Branch::at(&before);
    let after = raise_the_timeout(&rig);
    branch.merge(&after, 1524, PR_TITLE, PR_BODY);
    let limited = format!("edit {STARTED}");
    rig.hold(&limited);
    rig.limit(&limited, true);
    let mut rt = open(&rig, &branch);
    let head = branch.head();
    rt.update(|s, tx| update::refreshed(s, Some(head), tx));
    wait(&mut rt, "the ledger's page", |_| {
        page(&rig, LEDGER).revisions.len() == 2
    });
    settled("its result on record", || {
        let record = records(&rig).remove(0);
        let ledger = entry_of(&record, LEDGER);
        ledger.is_some_and(|p| matches!(p.outcome, Outcome::Saved { .. }))
    });
    rig.let_go(&limited);
    over(&mut rt, |s| !s.autowiki.updates.past.is_empty());

    let record = records(&rig).remove(0);
    assert!(record.finished.is_none());
    assert!(
        record.stopped.as_ref().unwrap().contains("limit"),
        "{:?}",
        record.stopped
    );
    assert_eq!(
        entry_of(&record, STARTED).unwrap().outcome,
        Outcome::Waiting
    );
    assert_eq!(baselines(&rig), [&*after, &*before, &*after, &*after]);
    assert_eq!(
        rig.store().processed().unwrap().commit,
        before,
        "it moves last"
    );
    assert_eq!(page(&rig, STARTED).proposal, None);
    let calls = rig.calls().len();
    refresh(&mut rt, &branch);
    assert_eq!(
        rig.calls().len(),
        calls,
        "nothing starts by itself while it is over its limit"
    );
    rig.untouched();

    rig.limit(&limited, false);
    scene::judge_changes(&rig, &[STARTED]);
    click(
        &mut rt,
        &format!("autowiki/page/{}", page(&rig, STARTED).id),
    );
    click(&mut rt, "autowiki/behind/update");
    over(&mut rt, |s| {
        let processed = s.autowiki.updates.processed.as_ref();
        processed.is_some_and(|p| p.commit == after)
    });
    assert_eq!(baselines(&rig), [&*after; 4]);
    assert_eq!(page(&rig, STARTED).proposed_body().unwrap(), started(8));
    for title in [LEDGER, ARCHITECTURE, RELEASE] {
        let revisions = page(&rig, title).revisions.len();
        assert_eq!(revisions, 1 + usize::from(title == LEDGER), "{title}");
    }
    let ledger = rig.asked().into_iter();
    assert_eq!(
        ledger
            .filter(|ask| *ask == format!("edit {LEDGER}"))
            .count(),
        1
    );
    rig.untouched();
}
