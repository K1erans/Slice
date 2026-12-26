//! A real guide on a connected PR: its comments join the PR's pending review (the store the
//! PR reader shows) and Post review sends them through the reader's real submit, against the
//! fixture `gh` (lane post). Mounted under `tests::github_inbox` for its fixture rig.
use super::*;
use crate::guide::{
    GlobalComment, LineComment, RealGuide, Review, ReviewAction, ReviewStatus, ReviewTarget,
    SectionComment, Severity, Side, Submitted,
};
use crate::views::review::dialogs;

#[test]
fn guide_comments_join_the_pending_review_and_post_for_real() {
    variant(
        module_path!(),
        "guide_comments_join_the_pending_review_and_post_for_real",
        false,
        comments_and_post,
    );
}

/// The guide as a harness answered it: one chapter over the PR's one file.
pub(super) fn fixture_guide() -> crate::guide::Guide {
    let answer = json!({
        "title": "Swap old for new",
        "intent": "Replace the old line.",
        "sections": [{ "title": "The new line", "overview": "Why new.", "diffs": [{ "file": "test.rs", "summary": "old → new" }] }],
        "unplacedFiles": [],
    });
    crate::guide::format::parse(
        Some(&answer),
        "",
        &["test.rs".to_owned()],
        &[],
        crate::guide::TestsMode::Last,
    )
        .expect("the fixture guide is valid")
}

/// Opens a ready real guide of connected PR #42 on the Review route.
pub(super) fn open_guide(rt: &mut Runtime<State>) {
    let guide = fixture_guide();
    rt.update(|s, _| {
        let files = s.github.live.as_ref().unwrap().prs[0].files.clone();
        let mut r = Review::new(ReviewTarget::PullRequest(42), files);
        r.status = ReviewStatus::Ready;
        r.reviewed = vec![false; guide.sections.len()];
        r.guide = Some(guide);
        r.real = Some(RealGuide {
            harness: slice_core::harness::Harness::Claude,
            model: None,
            place: "This computer".into(),
            revision: crate::jobs::Revision::PullRequest {
                number: 42,
                head: "abc".into(),
            },
            skipped: Vec::new(),
            declared: None,
        });
        s.review = Some(r);
        s.route = crate::state::Route::Review;
    });
    run(rt, 0.1);
}

pub(super) fn line(id: u64, side: Side, text: &str, severity: Severity) -> LineComment {
    LineComment {
        id,
        file: "test.rs".into(),
        side,
        start: 1,
        end: 1,
        text: text.into(),
        severity,
        from_last_round: false,
    }
}

pub(super) fn review(rt: &mut Runtime<State>, f: impl FnOnce(&mut Review)) {
    rt.update(|s, _| f(s.review.as_mut().unwrap()));
    run(rt, 0.1);
}

/// The PR's saved record, as the PR reader reads it after a restart.
fn saved() -> Value {
    let file = fs::read_dir("reviews")
        .expect("the pending review was written")
        .next()
        .unwrap()
        .unwrap()
        .path();
    serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
}

pub(super) fn queued(rt: &Runtime<State>) -> Vec<String> {
    rt.state
        .prs_ui
        .queued(42)
        .into_iter()
        .map(|(body, _)| body)
        .collect()
}

/// The submit dialog's post button. The connected inbox draws its own page for now, so the
/// dialog isn't on screen to click.
pub(super) fn post(rt: &mut Runtime<State>) {
    rt.update(dialogs::post);
}

/// Frames until the post is through: the review, then reading back what it became.
pub(super) fn posted(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(10);
    settle(rt);
    while rt.state.review_ui.dialogs.sending.is_some() {
        assert!(Instant::now() < until, "stuck posting");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    settle(rt);
}

fn comments_and_post(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    open_guide(&mut rt);
    assert!(
        queued(&rt).is_empty(),
        "no guide comments: nothing in the pending review"
    );
    assert!(!Path::new("reviews").exists(), "and nothing written");

    // The reader's own summary and note stay alongside the guide's.
    rt.update(|s, _| s.prs_ui.review.replace_text("From the reader."));
    review(&mut rt, |r| {
        r.line_comments.push(line(
            1,
            Side::Additions,
            "  Name it fresh  \n",
            Severity::Blocking,
        ));
        r.section_comments.push(SectionComment {
            id: 2,
            section: 0,
            text: "Split this chapter.".into(),
            severity: Severity::Nit,
        });
        r.global_comments.push(GlobalComment {
            id: 3,
            text: "Looks right overall.".into(),
            severity: Severity::ShouldFix,
        });
    });
    assert_eq!(queued(&rt), ["**Blocking:** Name it fresh"]);
    let body = "Looks right overall.\n\n**The new line**\n**Nit:** Split this chapter.";
    assert_eq!(
        rt.state.prs_ui.review.text,
        format!("From the reader.\n\n{body}")
    );
    let record = saved();
    assert_eq!(record["notes"][0]["line"]["path"], "test.rs");
    assert_eq!(record["notes"][0]["line"]["left"], false);
    assert_eq!(record["notes"][0]["line"]["start"], 1);
    assert!(
        record["drafts"]["summary"]
            .as_str()
            .unwrap()
            .ends_with(body),
        "the body is saved with the record"
    );

    // Duplicates on one line, a removed line and a file the PR doesn't have.
    review(&mut rt, |r| {
        r.line_comments.push(line(
            4,
            Side::Deletions,
            "Was old needed?",
            Severity::ShouldFix,
        ));
        r.line_comments
            .push(line(5, Side::Additions, "Name it fresh", Severity::Nit));
        let mut elsewhere = line(6, Side::Additions, "Not in this PR", Severity::Nit);
        elsewhere.file = "gone.rs".into();
        r.line_comments.push(elsewhere);
    });
    assert_eq!(
        queued(&rt),
        [
            "**Blocking:** Name it fresh",
            "Was old needed?",
            "**Nit:** Name it fresh"
        ]
    );
    assert_eq!(
        saved()["notes"][1]["line"]["left"],
        true,
        "a removed line's comment is on the left side"
    );

    // Edits replace, deletes remove: in the notes and in the body, nothing doubled.
    review(&mut rt, |r| {
        r.line_comments[0].text = "Name it newest".into();
        r.section_comments[0].text = "Split it in two.".into();
    });
    rt.update(|s, _| crate::views::review::chapters::lines::delete_line_comment(s, 5));
    run(&mut rt, 0.1);
    assert_eq!(
        queued(&rt),
        ["**Blocking:** Name it newest", "Was old needed?"]
    );
    let body = "Looks right overall.\n\n**The new line**\n**Nit:** Split it in two.";
    assert_eq!(
        rt.state.prs_ui.review.text,
        format!("From the reader.\n\n{body}")
    );
    review(&mut rt, |r| r.line_comments.retain(|c| c.id != 4));
    assert_eq!(queued(&rt), ["**Blocking:** Name it newest"]);
    assert_eq!(
        saved()["notes"].as_array().unwrap().len(),
        1,
        "the deleted note is gone from disk too"
    );

    // A rejected post keeps everything and says why.
    rt.update(|s, tx| dialogs::open_submit(s, ReviewAction::RequestChanges, tx));
    run(&mut rt, 0.1);
    fs::write("reject", "").unwrap();
    post(&mut rt);
    posted(&mut rt);
    fs::remove_file("reject").unwrap();
    assert_eq!(rt.state.github.error.as_deref(), Some("Permission denied"));
    assert_eq!(rt.state.review.as_ref().unwrap().submitted, None);
    assert!(
        rt.state.review.as_ref().unwrap().posted.is_empty(),
        "a refused post records nothing"
    );
    assert_eq!(
        rt.state.review_ui.dialogs.open,
        dialogs::Open::Submit,
        "the dialog stays open to try again"
    );
    assert_eq!(queued(&rt).len(), 1);

    // Posting sends one review with the guide's comments, through GitHub.
    let demo_comments = rt
        .state
        .pull_requests
        .iter()
        .map(|p| p.comments.len())
        .sum::<usize>();
    post(&mut rt);
    posted(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(
        fs::read_to_string("last-request").unwrap().trim(),
        "POST repos/test/project/pulls/42/reviews"
    );
    let sent: Value = serde_json::from_str(&fs::read_to_string("last-body").unwrap()).unwrap();
    assert_eq!(sent["event"], "REQUEST_CHANGES");
    assert_eq!(sent["commit_id"], "abc");
    assert_eq!(sent["body"], format!("From the reader.\n\n{body}"));
    let comments = sent["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0]["body"], "**Blocking:** Name it newest");
    assert_eq!(comments[0]["path"], "test.rs");
    assert_eq!(comments[0]["side"], "RIGHT");
    assert_eq!(comments[0]["line"], 1);
    assert!(
        graphql_log().is_empty(),
        "a review is one REST call, no mutation"
    );
    let r = rt.state.review.as_ref().unwrap();
    assert_eq!(
        r.submitted,
        Some(Submitted::Posted {
            action: ReviewAction::RequestChanges,
            inline: 1
        })
    );
    assert_eq!(rt.state.review_ui.dialogs.open, dialogs::Open::None);
    assert_eq!(
        rt.state
            .pull_requests
            .iter()
            .map(|p| p.comments.len())
            .sum::<usize>(),
        demo_comments,
        "no mock comment is added"
    );

    // What was posted is not mirrored again.
    run(&mut rt, 0.5);
    assert!(queued(&rt).is_empty());
    assert!(rt.state.prs_ui.review.text.is_empty());

    // GitHub's reply couldn't be read back (this fixture has none), so Slice doesn't know which
    // comment an edit would update: it isn't sent, as an update or as a second copy.
    let r = rt.state.review.as_ref().unwrap();
    assert!(r.posted[0].comments.iter().all(|c| c.github.is_none()));
    review(&mut rt, |r| r.line_comments[0].text = "Name it newer".into());
    assert!(queued(&rt).is_empty(), "an edit is never queued as new");
    fs::remove_file("last-request").unwrap();
    rt.update(|s, tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
    post(&mut rt);
    posted(&mut rt);
    assert!(!Path::new("last-request").exists() && graphql_log().is_empty());
    assert_eq!(rt.state.review.as_ref().unwrap().posted.len(), 1);
}

#[test]
fn a_guide_on_an_older_patch_keeps_its_lines_off_the_new_code() {
    variant(
        module_path!(),
        "a_guide_on_an_older_patch_keeps_its_lines_off_the_new_code",
        false,
        older_patch,
    );
}

/// The guide shown is a ready real guide of test.rs as `patch`, not the PR's patch now: as
/// when its read after a push failed (on a remote repository whose connection dropped).
fn read_at(rt: &mut Runtime<State>, patch: &str) {
    rt.update(|s, _| {
        let r = s.review.as_mut().unwrap();
        r.files
            .iter_mut()
            .find(|f| f.path == "test.rs")
            .unwrap()
            .unified = patch.into();
    });
    run(rt, 0.1);
}

/// The guide's line composer on test.rs line 1 (new side) holding `body`.
fn guide_draft(rt: &mut Runtime<State>, body: &str) {
    rt.update(|s, tx| {
        crate::views::review::chapters::lines::press_line(
            s,
            "test.rs",
            Side::Additions,
            1,
            false,
            tx,
        );
        s.review_ui.chapters.draft_text = rune::TextEdit::new(body);
    });
    run(rt, 0.2);
}

fn press(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is drawn");
    rt.click(key);
    run(rt, 0.3);
}

fn older_patch(opened: Opened) {
    use super::guide_paired::real_pr_guide;
    let mut rt = opened.rt;
    let _fake = real_pr_guide(&mut rt);
    review(&mut rt, |r| {
        r.line_comments.push(line(
            1,
            Side::Additions,
            "Name it fresh",
            Severity::Blocking,
        ))
    });
    assert_eq!(queued(&rt), ["**Blocking:** Name it fresh"]);
    read_at(&mut rt, "@@ -1 +1 @@\n-older\n+new");

    // A comment written on the older patch isn't put on the new code's line 1.
    review(&mut rt, |r| {
        r.line_comments
            .push(line(2, Side::Additions, "Brand new", Severity::ShouldFix))
    });
    run(&mut rt, 0.3);
    assert_eq!(queued(&rt), ["**Blocking:** Name it fresh"], "not mirrored");

    // Post review says why it can't go, and sends nothing.
    rt.update(|s, tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
    run(&mut rt, 0.1);
    let _ = fs::remove_file("last-request");
    post(&mut rt);
    posted(&mut rt);
    assert!(!Path::new("last-request").exists(), "no review sent");
    assert!(rt.state.review.as_ref().unwrap().posted.is_empty());
    rt.update(|s, _| s.review_ui.dialogs.open = dialogs::Open::None);
    run(&mut rt, 0.1);

    // Its open composer goes to Files as text only: the lines are picked again on the new code.
    guide_draft(&mut rt, "Half written");
    press(&mut rt, "prs/files");
    assert_eq!(rt.state.prs_ui.tab, PrTab::Files);
    assert!(
        rt.state.prs_ui.line_draft.is_none(),
        "no lines of the older patch"
    );
    assert_eq!(rt.state.prs_ui.line_text.text, "Half written");
    assert_eq!(
        rt.state.github.error.as_deref(),
        Some("This patch changed. Select the lines again to attach your draft.")
    );

    // And lines picked in Files stay there.
    rt.update(|s, _| {
        s.github.error = None;
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
        });
    });
    run(&mut rt, 0.2);
    press(&mut rt, "prs/guide-tab");
    assert!(
        rt.state.review_ui.chapters.draft.is_none(),
        "not on the older patch"
    );
    assert!(rt.state.prs_ui.line_draft.is_some(), "kept in Files");

    // Caught up, the guide's comments go to the pull request again.
    let now = rt.state.github.live.as_ref().unwrap().prs[0]
        .files
        .iter()
        .find(|f| f.path == "test.rs")
        .unwrap()
        .unified
        .clone();
    read_at(&mut rt, &now);
    run(&mut rt, 0.3);
    assert_eq!(queued(&rt), ["**Blocking:** Name it fresh", "Brand new"]);
}

#[test]
fn a_suggestion_moves_to_the_guide_with_its_draft() {
    variant(
        module_path!(),
        "a_suggestion_moves_to_the_guide_with_its_draft",
        false,
        suggestion_moves,
    );
}

fn suggestion_moves(opened: Opened) {
    use super::guide_paired::real_pr_guide;
    let mut rt = opened.rt;
    let _fake = real_pr_guide(&mut rt);
    press(&mut rt, "prs/files");

    // A draft in Files with a suggested edit, then Guided review.
    rt.update(|s, _| {
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
        });
        s.prs_ui.line_text = rune::TextEdit::new("Name it fresh");
        *s.prs_ui.suggestion_draft() = Some(rune::TextEdit::new("fresh"));
    });
    run(&mut rt, 0.2);
    press(&mut rt, "prs/guide-tab");
    assert!(
        rt.state.review_ui.chapters.draft.is_some(),
        "the draft moved to the guide"
    );
    assert_eq!(
        rt.state.review_ui.chapters.draft_text.text, "Name it fresh\n\n```suggestion\nfresh\n```",
        "with its suggestion"
    );
    assert_eq!(
        rt.state.prs_ui.suggestion_text(),
        None,
        "nothing left behind in Files"
    );

    // Back in Files, the draft (its suggestion in its text) is one composer again, with no
    // suggestion left over to go out with other lines.
    press(&mut rt, "prs/files");
    assert!(rt.state.prs_ui.line_draft.is_some());
    assert_eq!(
        rt.state.prs_ui.line_text.text,
        "Name it fresh\n\n```suggestion\nfresh\n```"
    );
    assert_eq!(rt.state.prs_ui.suggestion_text(), None);
}
