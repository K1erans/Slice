//! One review on a connected PR, posted more than once (lane post): the reader's notes join
//! the guide, the first post records what each comment became on GitHub, and a follow-up
//! sends only what is new, with edits updating what is already there. Mounted under
//! `tests::github_inbox` for its fixture rig; nothing reaches real GitHub.
use super::guide_post::{open_guide, post, queued, review};
use super::*;
use crate::guide::{
    CommentKind, LineComment, ReviewAction, SectionComment, Severity, Side, Unsent,
};
use crate::views::review::dialogs::{self, posted};

#[test]
fn a_follow_up_sends_only_what_is_new_and_updates_what_was_edited() {
    variant(
        module_path!(),
        "a_follow_up_sends_only_what_is_new_and_updates_what_was_edited",
        false,
        follow_up,
    );
}

/// A note written in the PR reader's Files tab, on line 1 of test.rs.
fn reader_note(rt: &mut Runtime<State>, text: &str) {
    rt.update(|s, _| {
        s.prs_ui.tab = PrTab::Files;
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
        });
        s.prs_ui.line_text.replace_text(text);
    });
    settle(rt);
    rt.click("prs/line-composer/queue");
    settle(rt);
}

/// Opens the submit dialog on `action` and posts, then waits until the whole post is through.
fn post_as(rt: &mut Runtime<State>, action: ReviewAction) {
    rt.update(|s, tx| dialogs::open_submit(s, action, tx));
    run(rt, 0.1);
    post(rt);
    let until = Instant::now() + Duration::from_secs(10);
    settle(rt);
    while rt.state.review_ui.dialogs.sending.is_some() {
        assert!(Instant::now() < until, "stuck posting");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    settle(rt);
}

fn unsent(rt: &Runtime<State>) -> Unsent {
    rt.state.review.as_ref().unwrap().unsent()
}

/// The REST review the last post sent, and forgets it so the next check sees only its own.
fn take_review() -> Option<Value> {
    let request = fs::read_to_string("last-request").ok()?;
    assert_eq!(request.trim(), "POST repos/test/project/pulls/42/reviews");
    let body = serde_json::from_str(&fs::read_to_string("last-body").unwrap()).unwrap();
    fs::remove_file("last-request").unwrap();
    Some(body)
}

fn bodies(review: &Value) -> Vec<String> {
    review["comments"]
        .as_array()
        .map_or(&[][..], |c| &c[..])
        .iter()
        .map(|c| c["body"].as_str().unwrap().to_owned())
        .collect()
}

/// What GitHub answers when asked for the review a post became.
fn landed(review: &str, comments: &[(&str, &str)]) {
    let nodes: Vec<Value> = comments
        .iter()
        .map(|(id, body)| json!({"id": id, "path": "test.rs", "body": body}))
        .collect();
    gql(
        "PostedReview",
        json!({"data": {"repository": {"pullRequest": {"reviews": {"nodes": [
            {"id": review, "comments": {"nodes": nodes}}
        ]}}}}}),
    );
}

fn github_ids(rt: &Runtime<State>, post: usize) -> Vec<(u64, Option<String>)> {
    rt.state.review.as_ref().unwrap().posted[post]
        .comments
        .iter()
        .map(|c| (c.id, c.github.clone()))
        .collect()
}

fn follow_up(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    open_guide(&mut rt);

    // One store: the guide's comments and the reader's note are one review.
    review(&mut rt, |r| {
        r.line_comments.push(LineComment {
            id: 1,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
            text: "Name it fresh".into(),
            severity: Severity::Blocking,
            from_last_round: false,
        });
        r.section_comments.push(SectionComment {
            id: 2,
            section: 0,
            text: "Split this chapter.".into(),
            severity: Severity::Nit,
        });
    });
    reader_note(&mut rt, "**Nit:** Written in Files");
    let r = rt.state.review.as_ref().unwrap();
    let note = r
        .line_comments
        .iter()
        .find(|c| c.text == "Written in Files")
        .expect("the reader's note is one of the guide's comments");
    assert_eq!(
        (note.severity, note.side, note.start),
        (Severity::Nit, Side::Additions, 1)
    );
    let note = note.id;
    assert!(note > 2, "a fresh id");
    assert_eq!(unsent(&rt), Unsent { new: 3, edited: 0 });
    assert_eq!(
        queued(&rt),
        ["**Blocking:** Name it fresh", "**Nit:** Written in Files"],
        "adopted, not doubled"
    );

    // A failed first post records nothing; the next try sends the same set.
    fs::write("reject", "").unwrap();
    post_as(&mut rt, ReviewAction::Comment);
    fs::remove_file("reject").unwrap();
    assert_eq!(rt.state.github.error.as_deref(), Some("Permission denied"));
    assert!(rt.state.review.as_ref().unwrap().posted.is_empty());
    assert_eq!(unsent(&rt), Unsent { new: 3, edited: 0 });
    let refused = take_review().expect("the review was tried");

    // The first post sends everything once and learns what each comment became.
    landed(
        "PRR_1",
        &[
            ("PRRC_1", "**Blocking:** Name it fresh"),
            ("PRRC_2", "**Nit:** Written in Files"),
        ],
    );
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    let first = take_review().expect("one review");
    assert_eq!(
        bodies(&first),
        bodies(&refused),
        "the same set as the refused try"
    );
    assert_eq!(
        bodies(&first),
        ["**Blocking:** Name it fresh", "**Nit:** Written in Files"]
    );
    assert_eq!(
        first["body"],
        "**The new line**\n**Nit:** Split this chapter."
    );
    assert!(graphql_log().is_empty(), "nothing to update");
    assert_eq!(
        github_ids(&rt, 0),
        [
            (1, Some("PRRC_1".into())),
            (note, Some("PRRC_2".into())),
            (2, Some("PRR_1".into())),
        ]
    );
    assert!(unsent(&rt).is_empty());
    assert!(queued(&rt).is_empty(), "nothing left pending");
    assert_eq!(rt.state.review_ui.dialogs.open, dialogs::Open::None);

    // Posted ✓: nothing new is not offered, and pressing post anyway sends nothing.
    rt.update(|s, tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
    run(&mut rt, 0.1);
    post(&mut rt);
    settle(&mut rt);
    assert!(take_review().is_none() && graphql_log().is_empty());
    rt.update(|s, _| s.review_ui.dialogs.open = dialogs::Open::None);

    // A new note and an edit of a posted line comment: "Post 1 new, 1 edited".
    reader_note(&mut rt, "One more");
    review(&mut rt, |r| {
        r.line_comments[0].text = "Name it newest".into()
    });
    assert_eq!(unsent(&rt), Unsent { new: 1, edited: 1 });
    assert_eq!(posted::follow_up_label(unsent(&rt)), "Post 1 new, 1 edited");
    assert_eq!(
        queued(&rt),
        ["One more"],
        "the edit is not queued as a new comment"
    );
    // The reader's submit wants a summary with a Comment review.
    rt.update(|s, _| s.prs_ui.review.replace_text("Two more things."));

    // Refused: the edit isn't sent before the review is accepted, and nothing is recorded.
    fs::write("reject", "").unwrap();
    post_as(&mut rt, ReviewAction::Comment);
    fs::remove_file("reject").unwrap();
    assert!(rt.state.github.error.is_some());
    assert_eq!(rt.state.review.as_ref().unwrap().posted.len(), 1);
    assert_eq!(unsent(&rt), Unsent { new: 1, edited: 1 });
    assert!(graphql_log().is_empty());
    take_review();

    landed("PRR_2", &[("PRRC_3", "One more")]);
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    let second = take_review().expect("a follow-up review");
    assert_eq!(bodies(&second), ["One more"], "only the new comment");
    assert_eq!(second["body"], "Two more things.");
    assert_eq!(graphql_log(), ["GRAPHQL updatePullRequestReviewComment"]);
    let update = last_graphql();
    assert_eq!(update["variables"]["id"], "PRRC_1");
    assert_eq!(update["variables"]["body"], "**Blocking:** Name it newest");
    assert!(unsent(&rt).is_empty());
    let r = rt.state.review.as_ref().unwrap();
    assert_eq!(r.posted.len(), 2);
    assert_eq!(
        r.last_post().unwrap().action,
        ReviewAction::Comment,
        "the decision stands"
    );
    let edited = r.posted[1].comments.iter().find(|c| c.id == 1).unwrap();
    assert!(edited.update && edited.github.as_deref() == Some("PRRC_1"));

    // Editing a chapter comment updates the summary of the review that carried it, and only
    // that: no new review.
    gql(
        "ReviewBody",
        json!({"data": {"node": {"body": "Mine.\n\n**The new line**\n**Nit:** Split this chapter."}}}),
    );
    review(&mut rt, |r| {
        r.section_comments[0].text = "Split it in two.".into()
    });
    assert_eq!(unsent(&rt), Unsent { new: 0, edited: 1 });
    assert!(
        !rt.state.prs_ui.review.text.contains("Split"),
        "an edit is not added to the next summary"
    );
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    assert!(take_review().is_none(), "an edit alone is no new review");
    assert_eq!(
        graphql_log(),
        [
            "GRAPHQL updatePullRequestReviewComment",
            "GRAPHQL updatePullRequestReview"
        ]
    );
    let update = last_graphql();
    assert_eq!(update["variables"]["id"], "PRR_1");
    assert_eq!(
        update["variables"]["body"],
        "Mine.\n\n**The new line**\n**Nit:** Split it in two."
    );
    assert!(unsent(&rt).is_empty());

    // Edited back to its posted text, a comment is Posted again: nothing to send.
    review(&mut rt, |r| r.line_comments[0].text = "Name it new".into());
    assert_eq!(unsent(&rt), Unsent { new: 0, edited: 1 });
    review(&mut rt, |r| {
        r.line_comments[0].text = " Name it newest ".into()
    });
    assert!(unsent(&rt).is_empty());
    post_as(&mut rt, ReviewAction::Comment);
    assert!(take_review().is_none());
    assert_eq!(graphql_log().len(), 2, "no update sent");

    // Approve beside Posted ✓ is a follow-up that only changes the decision.
    post_as(&mut rt, ReviewAction::Approve);
    let approval = take_review().expect("the approval");
    assert_eq!(approval["event"], "APPROVE");
    assert!(bodies(&approval).is_empty());
    assert_eq!(
        rt.state
            .review
            .as_ref()
            .unwrap()
            .last_post()
            .unwrap()
            .action,
        ReviewAction::Approve
    );

    // A note the reader removes in the pending review leaves the guide too.
    reader_note(&mut rt, "Take it back");
    assert_eq!(unsent(&rt), Unsent { new: 1, edited: 0 });
    rt.click("prs/finish");
    settle(&mut rt);
    rt.click("prs/remove/0");
    settle(&mut rt);
    assert!(queued(&rt).is_empty());
    let r = rt.state.review.as_ref().unwrap();
    assert!(!r.line_comments.iter().any(|c| c.text == "Take it back"));
    assert!(unsent(&rt).is_empty());
    assert!(
        r.posted[0]
            .comments
            .iter()
            .all(|c| c.kind != CommentKind::Line || c.github.is_some())
    );
}

#[test]
fn line_comments_post_without_a_summary() {
    variant(
        module_path!(),
        "line_comments_post_without_a_summary",
        false,
        no_summary,
    );
}

fn no_summary(opened: Opened) {
    use crate::views::pull_requests::{ReviewKind, pending};
    let mut rt = opened.rt;
    connect(&mut rt);
    open_guide(&mut rt);
    let missing = |rt: &Runtime<State>, kind| pending::blocked(&rt.state, 42, kind);

    // No line comment going out: Comment and Request changes still want a summary, and a
    // blank one is no summary.
    rt.update(|s, _| s.prs_ui.review.replace_text("  \n "));
    for kind in [ReviewKind::Comment, ReviewKind::RequestChanges] {
        assert_eq!(missing(&rt, kind), Some("Add a summary first"));
    }
    assert_eq!(missing(&rt, ReviewKind::Approve), None);
    post_as(&mut rt, ReviewAction::RequestChanges);
    assert!(take_review().is_none(), "nothing sent without a summary");
    assert!(rt.state.review.as_ref().unwrap().posted.is_empty());

    // A guide line comment: Request changes goes out with no summary, as a first post.
    review(&mut rt, |r| {
        r.line_comments.push(LineComment {
            id: 1,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
            text: "Name it fresh".into(),
            severity: Severity::Blocking,
            from_last_round: false,
        })
    });
    assert_eq!(missing(&rt, ReviewKind::RequestChanges), None);
    landed("PRR_1", &[("PRRC_1", "**Blocking:** Name it fresh")]);
    post_as(&mut rt, ReviewAction::RequestChanges);
    assert_eq!(rt.state.github.error, None);
    let first = take_review().expect("the review went out");
    assert_eq!(first["event"], "REQUEST_CHANGES");
    assert_eq!(first["body"].as_str().unwrap_or_default(), "");
    assert_eq!(bodies(&first), ["**Blocking:** Name it fresh"]);
    assert!(unsent(&rt).is_empty());

    // A follow-up Comment with only a new note (written in Files) needs no summary either.
    reader_note(&mut rt, "One more");
    assert_eq!(missing(&rt, ReviewKind::Comment), None);
    landed("PRR_2", &[("PRRC_2", "One more")]);
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    let second = take_review().expect("the follow-up went out");
    assert_eq!(second["event"], "COMMENT");
    assert_eq!(second["body"].as_str().unwrap_or_default(), "");
    assert_eq!(bodies(&second), ["One more"]);
    let r = rt.state.review.as_ref().unwrap();
    assert_eq!(r.posted.len(), 2);
    assert!(r.unsent().is_empty());

    // Nothing left to carry: the summary is required again.
    assert_eq!(
        missing(&rt, ReviewKind::Comment),
        Some("Add a summary first")
    );
}
