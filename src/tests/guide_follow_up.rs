//! One review on a connected PR, posted more than once (lane post): the reader's notes join
//! the guide, the first post records what each comment became on GitHub, and a follow-up
//! sends only what is new, with edits updating what is already there. Mounted under
//! `tests::github_inbox` for its fixture rig; nothing reaches real GitHub.
use super::guide_post::{open_guide, post, posted, queued, review};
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
    posted(rt);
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

/// The guide's comment 1 on line 1 of test.rs.
fn name_it(text: &str) -> LineComment {
    LineComment {
        id: 1,
        file: "test.rs".into(),
        side: Side::Additions,
        start: 1,
        end: 1,
        text: text.into(),
        severity: Severity::Blocking,
        from_last_round: false,
    }
}

fn brand_new() -> LineComment {
    LineComment {
        id: 9,
        text: "Brand new".into(),
        severity: Severity::ShouldFix,
        ..name_it("")
    }
}

#[test]
fn a_failed_read_back_is_tried_again_and_never_holds_back_new_comments() {
    variant(
        module_path!(),
        "a_failed_read_back_is_tried_again_and_never_holds_back_new_comments",
        false,
        read_back,
    );
}

fn read_back(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    open_guide(&mut rt);
    review(&mut rt, |r| r.line_comments.push(name_it("Name it fresh")));

    // The first post lands, but what it became can't be read back.
    let _ = fs::remove_file("gql/PostedReview.json");
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    take_review().expect("the first review");
    assert_eq!(github_ids(&rt, 0), [(1, None)]);

    // An edit of it and a new comment: the read-back is tried again first, and what it
    // learns sends the edit as an update.
    review(&mut rt, |r| {
        r.line_comments[0].text = "Name it newest".into();
        r.line_comments.push(brand_new());
    });
    assert_eq!(unsent(&rt), Unsent { new: 1, edited: 1 });
    landed("PRR_1", &[("PRRC_1", "**Blocking:** Name it fresh")]);
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    let second = take_review().expect("the new comment went out");
    assert_eq!(
        bodies(&second),
        ["Brand new"],
        "the edit is not a second copy"
    );
    assert_eq!(graphql_log(), ["GRAPHQL updatePullRequestReviewComment"]);
    assert_eq!(last_graphql()["variables"]["id"], "PRRC_1");
    assert_eq!(github_ids(&rt, 0), [(1, Some("PRRC_1".into()))]);
    // The same reply read back for the new review doesn't hold its comment: nothing is
    // guessed.
    assert_eq!(github_ids(&rt, 1)[0], (9, None));
    assert!(unsent(&rt).is_empty());

    // The read-back fails again: the new comment still goes out, the edit of the comment
    // whose id is unknown is not sent, and one sentence says so.
    let _ = fs::remove_file("gql/PostedReview.json");
    review(&mut rt, |r| {
        r.line_comments[1].text = "Brand newer".into();
        r.line_comments.push(LineComment {
            id: 10,
            text: "Third".into(),
            ..brand_new()
        });
    });
    assert_eq!(unsent(&rt), Unsent { new: 1, edited: 1 });
    post_as(&mut rt, ReviewAction::Comment);
    let third = take_review().expect("the new comment went out");
    assert_eq!(bodies(&third), ["Third"]);
    assert_eq!(graphql_log().len(), 1, "no update without an id");
    assert_eq!(
        rt.state.review_ui.dialogs.held.as_deref(),
        Some(
            "Slice couldn’t find one edited comment on GitHub, so that edit wasn’t sent. Edit it on GitHub."
        )
    );
    assert_eq!(unsent(&rt), Unsent { new: 0, edited: 1 });
    let r = rt.state.review.as_ref().unwrap();
    assert_eq!(r.posted.len(), 3);
    assert!(r.posted[2].comments.iter().all(|c| c.id == 10));

    // Only the unknown edit left: trying again sends nothing and says so again.
    rt.update(|s, _| s.review_ui.dialogs.held = None);
    post_as(&mut rt, ReviewAction::Comment);
    assert!(take_review().is_none());
    assert_eq!(graphql_log().len(), 1);
    assert!(rt.state.review_ui.dialogs.held.is_some());
    assert_eq!(rt.state.review.as_ref().unwrap().posted.len(), 3);
}

#[test]
fn a_kept_line_comment_that_became_general_is_updated_where_it_was_posted() {
    variant(
        module_path!(),
        "a_kept_line_comment_that_became_general_is_updated_where_it_was_posted",
        false,
        kept_line,
    );
}

fn kept_line(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    open_guide(&mut rt);
    review(&mut rt, |r| r.line_comments.push(name_it("Name it fresh")));
    landed("PRR_1", &[("PRRC_1", "**Blocking:** Name it fresh")]);
    post_as(&mut rt, ReviewAction::Comment);
    take_review().expect("the first review");
    assert_eq!(github_ids(&rt, 0), [(1, Some("PRRC_1".into()))]);

    // Its file left the pull request: the next round keeps it as a general comment, edited.
    review(&mut rt, |r| {
        r.line_comments.clear();
        r.global_comments.push(crate::guide::GlobalComment {
            id: 1,
            text: "Name it newest".into(),
            severity: Severity::Blocking,
        });
    });
    assert_eq!(unsent(&rt), Unsent { new: 0, edited: 1 });
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    assert!(take_review().is_none(), "an edit alone is no new review");
    assert_eq!(graphql_log(), ["GRAPHQL updatePullRequestReviewComment"]);
    let update = last_graphql();
    assert_eq!(update["variables"]["id"], "PRRC_1");
    assert_eq!(update["variables"]["body"], "**Blocking:** Name it newest");
    assert!(unsent(&rt).is_empty());

    // Edited again, it is still that review comment.
    review(&mut rt, |r| {
        r.global_comments[0].text = "Name it newer".into()
    });
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(
        graphql_log(),
        [
            "GRAPHQL updatePullRequestReviewComment",
            "GRAPHQL updatePullRequestReviewComment"
        ]
    );
    assert_eq!(last_graphql()["variables"]["id"], "PRRC_1");
}

#[test]
fn a_post_that_lands_after_another_guide_opened_is_kept_by_its_own_pr() {
    variant(
        module_path!(),
        "a_post_that_lands_after_another_guide_opened_is_kept_by_its_own_pr",
        false,
        switch_mid_post,
    );
}

fn switch_mid_post(opened: Opened) {
    use super::guide_paired::{real_pr_guide, wait};
    use crate::guide::{PostMark, ReviewTarget};
    use crate::views::review::job;
    let mut rt = opened.rt;
    let fake = real_pr_guide(&mut rt);
    review(&mut rt, |r| r.line_comments.push(name_it("Name it fresh")));
    run(&mut rt, 1.5);
    rt.update(|s, _| s.prs_ui.review.replace_text("Summary."));
    landed("PRR_1", &[("PRRC_1", "**Blocking:** Name it fresh")]);
    rt.update(|s, tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
    run(&mut rt, 0.1);
    post(&mut rt);
    assert!(
        rt.state.review_ui.dialogs.sending.is_some(),
        "the post is out"
    );

    // The reader picks another pull request in the inbox (42's state is parked, as switching
    // does) and opens its guide before the post lands.
    let parked = std::mem::take(&mut rt.state.prs_ui);
    rt.state.github.live.as_mut().unwrap().selected = Some(43);
    rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(43), tx));
    let until = Instant::now() + Duration::from_secs(10);
    while rt.state.review_ui.dialogs.sending.is_some() {
        assert!(Instant::now() < until, "stuck posting");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    settle(&mut rt);
    let first = take_review().expect("the review reached GitHub");
    assert_eq!(bodies(&first), ["**Blocking:** Name it fresh"]);

    // Back on PR 42 (its parked state, older than its file, returns): Posted ✓, the comment
    // with what it became, nothing to send again. Picking 42 loads it.
    rt.state.github.live.as_mut().unwrap().selected = None;
    rt.update(|s, tx| crate::views::pull_requests::filter(s, crate::state::PrFilter::All, tx));
    settle(&mut rt);
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(42));
    rt.state.prs_ui = parked;
    rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(42), tx));
    wait(&mut rt, "the guide again", job::ready_shown);
    let r = rt.state.review.as_ref().unwrap();
    assert_eq!(r.posted.len(), 1);
    assert_eq!(github_ids(&rt, 0), [(1, Some("PRRC_1".into()))]);
    let c = r
        .line_comments
        .iter()
        .find(|c| c.id == 1)
        .expect("the comment is kept");
    assert_eq!(r.post_mark(c.id, &c.text, c.severity), PostMark::Posted);
    assert!(unsent(&rt).is_empty());
    assert!(queued(&rt).is_empty());
    assert!(r.last_post().is_some());
    rt.update(|s, _| s.prs_ui.review.replace_text("Summary."));
    post_as(&mut rt, ReviewAction::Comment);
    let again = take_review();
    assert!(
        again.as_ref().is_none_or(|v| bodies(v).is_empty()),
        "sent twice: {again:?}"
    );
    assert!(graphql_log().is_empty());
    assert_eq!(fake.runs(), 1);
}

#[test]
fn removing_a_comment_in_files_closes_its_edit_in_the_guide_and_says_so() {
    variant(
        module_path!(),
        "removing_a_comment_in_files_closes_its_edit_in_the_guide_and_says_so",
        false,
        removed_while_editing,
    );
}

fn removed_while_editing(opened: Opened) {
    use crate::views::review::chapters::lines;
    let mut rt = opened.rt;
    connect(&mut rt);
    open_guide(&mut rt);
    review(&mut rt, |r| r.line_comments.push(name_it("Name it fresh")));
    assert_eq!(queued(&rt), ["**Blocking:** Name it fresh"]);
    rt.update(|s, _| {
        lines::edit_line_comment(s, 1);
        s.review_ui.chapters.draft_text = rune::TextEdit::new("half edit");
    });
    run(&mut rt, 0.1);

    // Removed from the pending review in Files.
    rt.update(|s, _| s.prs_ui.tab = PrTab::Files);
    settle(&mut rt);
    rt.click("prs/finish");
    settle(&mut rt);
    rt.click("prs/remove/0");
    settle(&mut rt);
    let r = rt.state.review.as_ref().unwrap();
    assert!(r.line_comments.is_empty());
    assert!(
        rt.state.review_ui.chapters.draft.is_none(),
        "no composer for a comment that is gone"
    );
    let told: Vec<_> = rt.state.toasts.iter().map(|t| t.message.clone()).collect();
    assert_eq!(
        told,
        ["The comment you were editing was removed in Files, so its edit was closed."]
    );
}

#[test]
fn reopening_a_posted_guide_shows_the_guide_with_posted() {
    variant(
        module_path!(),
        "reopening_a_posted_guide_shows_the_guide_with_posted",
        false,
        reopen_posted,
    );
}

fn reopen_posted(opened: Opened) {
    use super::guide_paired::{press, real_pr_guide};
    use crate::guide::{ReviewTarget, Submitted};
    use crate::views::review::job;
    let mut rt = opened.rt;
    let _fake = real_pr_guide(&mut rt);
    review(&mut rt, |r| r.line_comments.push(name_it("Name it fresh")));
    landed("PRR_1", &[("PRRC_1", "**Blocking:** Name it fresh")]);
    post_as(&mut rt, ReviewAction::RequestChanges);
    take_review().expect("the review");
    assert!(matches!(
        rt.state.review.as_ref().unwrap().submitted,
        Some(Submitted::Posted { .. })
    ));

    // The Guided review tab, still selected on the posted page, goes back to the guide.
    press(&mut rt, "prs/guide-tab");
    assert!(job::ready_shown(&rt.state));
    assert_eq!(rt.state.review.as_ref().unwrap().submitted, None);
    assert!(rt.find("review/done").is_none(), "not the done page");
    assert!(unsent(&rt).is_empty(), "nothing new to send");

    // Back to pull requests, then Resume review: the guide, its header saying Posted ✓.
    review(&mut rt, |r| {
        r.submitted = Some(Submitted::Posted {
            action: ReviewAction::RequestChanges,
            inline: 1,
        })
    });
    press(&mut rt, "review/done/back");
    press(&mut rt, "prs/guided-review");
    assert!(job::ready_shown(&rt.state));
    assert_eq!(rt.state.review.as_ref().unwrap().submitted, None);
    assert!(rt.find("review/done").is_none(), "not the done page");
    assert!(rt.state.review.as_ref().unwrap().has_posted());

    // Back, then the guide again: the same.
    rt.update(|s, _| job::back(s));
    rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(42), tx));
    run(&mut rt, 0.3);
    assert_eq!(rt.state.review.as_ref().unwrap().submitted, None);
    review(&mut rt, |r| r.line_comments.push(brand_new()));
    assert_eq!(posted::follow_up_label(unsent(&rt)), "Post 1 new");

    // An edit alone updates it on GitHub and stays on the guide.
    review(&mut rt, |r| {
        r.line_comments.retain(|c| c.id == 1);
        r.line_comments[0].text = "Name it newest".into();
    });
    post_as(&mut rt, ReviewAction::Comment);
    assert!(take_review().is_none());
    assert_eq!(graphql_log(), ["GRAPHQL updatePullRequestReviewComment"]);
    assert_eq!(
        rt.state.review.as_ref().unwrap().submitted,
        None,
        "no done page"
    );
    let told: Vec<_> = rt.state.toasts.iter().map(|t| t.message.clone()).collect();
    assert!(
        told.contains(&"1 comment updated on GitHub".to_owned()),
        "{told:?}"
    );
}

#[test]
fn a_chapter_edit_never_rewrites_the_same_words_elsewhere_in_the_summary() {
    variant(
        module_path!(),
        "a_chapter_edit_never_rewrites_the_same_words_elsewhere_in_the_summary",
        false,
        same_words,
    );
}

fn same_words(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    open_guide(&mut rt);
    // The reader's summary says the same as the chapter comment.
    rt.update(|s, _| s.prs_ui.review.replace_text("Add tests."));
    review(&mut rt, |r| {
        r.section_comments.push(SectionComment {
            id: 2,
            section: 0,
            text: "Add tests.".into(),
            severity: Severity::ShouldFix,
        })
    });
    landed("PRR_1", &[]);
    post_as(&mut rt, ReviewAction::Comment);
    let first = take_review().expect("the first review");
    let summary = "Add tests.\n\n**The new line**\nAdd tests.";
    assert_eq!(first["body"], summary);
    assert_eq!(github_ids(&rt, 0), [(2, Some("PRR_1".into()))]);

    // Edited: Slice can't tell which "Add tests." is the comment, so nothing is rewritten on
    // GitHub, the edit stays to send, and one sentence says so.
    gql("ReviewBody", json!({"data": {"node": {"body": summary}}}));
    review(&mut rt, |r| {
        r.section_comments[0].text = "Add tests for refunds.".into()
    });
    assert_eq!(unsent(&rt), Unsent { new: 0, edited: 1 });
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.github.error, None);
    assert!(take_review().is_none(), "an edit alone is no new review");
    assert!(
        !graphql_log().contains(&"GRAPHQL updatePullRequestReview".to_owned()),
        "the summary is left as it is: {:?}",
        graphql_log()
    );
    assert_eq!(
        rt.state.review_ui.dialogs.held.as_deref(),
        Some(
            "Slice couldn’t find one edited comment on GitHub, so that edit wasn’t sent. Edit it on GitHub."
        )
    );
    assert_eq!(unsent(&rt), Unsent { new: 0, edited: 1 });

    // Once it is there only once (the reader changed their own words on GitHub), the edit goes.
    gql(
        "ReviewBody",
        json!({"data": {"node": {"body": "Looks good.\n\n**The new line**\nAdd tests."}}}),
    );
    rt.update(|s, _| s.review_ui.dialogs.held = None);
    post_as(&mut rt, ReviewAction::Comment);
    assert_eq!(rt.state.review_ui.dialogs.held, None);
    assert_eq!(graphql_log(), ["GRAPHQL updatePullRequestReview"]);
    assert_eq!(
        last_graphql()["variables"]["body"],
        "Looks good.\n\n**The new line**\nAdd tests for refunds."
    );
    assert!(unsent(&rt).is_empty());
}

#[test]
fn a_guide_never_mirrors_or_posts_into_another_repositorys_pr_of_the_same_number() {
    variant(
        module_path!(),
        "a_guide_never_mirrors_or_posts_into_another_repositorys_pr_of_the_same_number",
        false,
        other_repository,
    );
}

fn other_repository(opened: Opened) {
    use super::guide_paired::real_pr_guide;
    let mut rt = opened.rt;
    let _fake = real_pr_guide(&mut rt);
    review(&mut rt, |r| r.line_comments.push(name_it("Name it fresh")));
    assert_eq!(queued(&rt), ["**Blocking:** Name it fresh"]);

    // The inbox is switched to another repository whose PR #42 has its own pending review
    // (Back to repository, then Connect with that repository's folder); the guide stays open.
    fs::copy(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        "rest/repos_test_other_pulls_42_files_per_page_100.json",
    )
    .unwrap();
    fs::write(
        "rest/repos_test_other.json",
        json!({"full_name": "test/other", "default_branch": "main", "allow_merge_commit": false})
            .to_string(),
    )
    .unwrap();
    let git = fs::read_to_string("git").unwrap();
    let other = git.replace(
        "remote) echo https://github.com/test/project.git",
        "remote) echo https://github.com/test/other.git",
    );
    assert_ne!(git, other);
    fs::write("git", other).unwrap();
    rt.update(|s, _| {
        crate::views::review::job::back(s);
        s.prs_ui.tab = PrTab::Conversation;
    });
    settle(&mut rt);
    rt.click("prs/disconnect");
    settle(&mut rt);
    assert!(rt.state.github.live.is_none());
    connect(&mut rt);
    assert_eq!(
        rt.state.github.live.as_ref().unwrap().repo.name,
        "test/other"
    );
    assert!(rt.state.review.is_some(), "the guide is still open");
    review(&mut rt, |r| {
        r.line_comments.push(LineComment {
            id: 9,
            text: "Brand new".into(),
            ..name_it("")
        });
        r.section_comments.push(SectionComment {
            id: 10,
            section: 0,
            text: "Split this chapter.".into(),
            severity: Severity::Nit,
        });
    });
    run(&mut rt, 0.5);
    assert!(queued(&rt).is_empty(), "nothing mirrored into the other PR");
    assert!(
        rt.state.prs_ui.review.text.is_empty(),
        "nor into its summary"
    );

    // And nothing is posted there.
    let _ = fs::remove_file("last-request");
    rt.update(|s, tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
    run(&mut rt, 0.1);
    post(&mut rt);
    settle(&mut rt);
    assert!(rt.state.review_ui.dialogs.sending.is_none());
    assert!(!Path::new("last-request").exists(), "no review sent");
    assert!(rt.state.review.as_ref().unwrap().posted.is_empty());
    // Nor is its feedback offered to the other repository's connectors.
    assert!(
        crate::connectors::review_feedback(&rt.state).is_none(),
        "no feedback to send there"
    );
    assert!(crate::connectors::chapter_feedback(&rt.state, 0).is_none());
}
