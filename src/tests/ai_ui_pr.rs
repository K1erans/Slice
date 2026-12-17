//! Review tools on a connected pull request, end to end through the inbox: the Review tools tab
//! → the summary card → a fake `claude`, read-only with the PR tools → findings → Add to review
//! puts a comment in the PR's pending review and nowhere else. Mounted under
//! `tests::github_inbox` for its fixture rig.
use super::*;
use crate::ai::{self, Tool};
use crate::jobs::Revision;
use crate::tests::ai_ui::{Fake, drawn, shows, wait};

#[test]
fn a_connected_pr_runs_ai_review_and_queues_a_finding_in_its_pending_review() {
    variant(
        module_path!(),
        "a_connected_pr_runs_ai_review_and_queues_a_finding_in_its_pending_review",
        false,
        review_and_queue,
    );
}

fn press(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "missing {key}");
    rt.click(key);
    settle(rt);
}

fn review_and_queue(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake = Fake::new();
    fake.review(["test.rs", "test.rs"]);
    rt.state.review_ui.engine = Some(fake.engine());

    // The tab is there on a connected PR, with no sample text.
    press(&mut rt, "prs/tools-tab");
    wait(&mut rt, "the summary card", drawn("tools/summary"));
    assert!(
        shows(&rt, "Pull request title and description"),
        "the PR text is sent"
    );
    assert!(rt.find("tools/method/stack").is_some(), "a PR has a stack");
    assert!(!shows(&rt, "Sample results only"));
    assert_eq!(fake.runs(), 0);

    press(&mut rt, "tools/run");
    wait(&mut rt, "the findings", drawn("tools/findings"));
    assert!(shows(&rt, "Retry has no limit") && shows(&rt, "test.rs:1"));

    // Add to review: a pending comment on the PR's line, nothing sent to GitHub.
    press(&mut rt, "tools/queue/0");
    let queued = rt.state.prs_ui.queued(42);
    assert_eq!(queued.len(), 1);
    assert!(queued[0].0.starts_with("Retry has no limit"), "{queued:?}");
    assert!(
        graphql_log().is_empty(),
        "pending is local until the review is submitted"
    );
    assert!(shows(&rt, "Queued"));
    let revision = Revision::PullRequest {
        number: 42,
        head: "abc".into(),
    };
    let (_, outcome) = ai::last(&fake.store(), &revision, Tool::Review).expect("a stored review");
    let ai::Outcome::Report(report) = outcome else {
        panic!("a report")
    };
    assert_eq!(report.findings[0].state, ai::State::Queued);
    assert_eq!(report.findings[1].state, ai::State::Open);

    // Send to… opens the dialog on one finding; nothing is sent.
    press(&mut rt, "tools/send/1");
    let send = rt.state.connectors.send.as_ref().expect("the Send dialog");
    assert_eq!(send.feedback.items.len(), 1);
    assert_eq!(send.feedback.place.pr, Some(42));
}

/// Connects, runs AI review on PR 42 and waits for its two findings, both on test.rs:1.
fn findings(rt: &mut Runtime<State>) -> Fake {
    connect(rt);
    let fake = Fake::new();
    fake.review(["test.rs", "test.rs"]);
    rt.state.review_ui.engine = Some(fake.engine());
    press(rt, "prs/tools-tab");
    wait(rt, "the summary card", drawn("tools/summary"));
    press(rt, "tools/run");
    wait(rt, "the findings", drawn("tools/findings"));
    fake
}

#[test]
fn a_push_while_another_tool_runs_takes_add_to_review_off_the_older_findings() {
    variant(
        module_path!(),
        "a_push_while_another_tool_runs_takes_add_to_review_off_the_older_findings",
        false,
        push_while_running,
    );
}

fn push_while_running(opened: Opened) {
    let mut rt = opened.rt;
    let fake = findings(&mut rt);
    assert!(rt.find("tools/queue/0").is_some());

    // Code tour runs on while a push lands.
    fake.touch("tour.slow");
    press(&mut rt, "tools/method/tour");
    wait(&mut rt, "the tour's summary card", drawn("tools/summary"));
    press(&mut rt, "tools/run");
    wait(&mut rt, "the tour running", drawn("tools/running"));
    rt.state.github.live.as_mut().unwrap().sha = Some("def".into());
    press(&mut rt, "tools/method/ai");

    // The findings are of the older head: their lines may hold other code now.
    assert!(rt.find("tools/findings").is_some());
    assert!(
        rt.find("tools/queue/0").is_none() && rt.find("tools/queue/1").is_none(),
        "no Add to review on an older head's findings"
    );
    assert!(rt.find("tools/send/0").is_some(), "Send to… stays");
    assert!(rt.state.prs_ui.queued(42).is_empty());
}
