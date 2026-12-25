//! The paired layout on real reviews: a guide beside the full diff for local changes and
//! branches, and beside a connected PR's tabs (Conversation · Diff · Guided review). Switching
//! between Guided and Diff keeps the file, the chapter and the open comment. Mounted under
//! `tests::github_inbox` for the connected PR's fixture rig.
use super::*;
use crate::guide::{ReviewTarget, Side};
use crate::local::fixture::Repo;
use crate::tests::guide_engine::{Fake, phase_is};
use crate::views::review::chapters::lines;
use crate::views::review::frame::{self, Stop};
use crate::views::review::job::{self, Phase};
use crate::views::review::selection::{Focus, Selection};

/// Two chapters: `first` in the first, `second` in the second.
fn two_chapters(first: &[&str], second: &[&str]) -> Value {
    let diffs = |files: &[&str]| -> Vec<Value> {
        files
            .iter()
            .map(|f| json!({"file": f, "summary": "What changed here."}))
            .collect()
    };
    let door = json!({"kind": "two-way", "reason": "Easy to undo.", "blastRadius": "One file.", "ramifications": "None."});
    json!({
        "title": "Retry the ledger client",
        "intent": "Retries failed ledger calls once.",
        "unplacedFiles": [],
        "sections": [
            {"title": "The retry itself", "overview": "The client retries once.", "diffs": diffs(first), "door": door},
            {"title": "The new helper", "overview": "A helper for the retry.", "diffs": diffs(second), "door": door},
        ],
    })
}

pub(super) fn wait(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let start = Instant::now();
    while !done(&rt.state) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    run(rt, 0.3);
}

pub(super) fn press(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is drawn");
    rt.click(key);
    run(rt, 0.3);
}

/// Open `target`'s guide page and write its guide with the fake.
fn generate(rt: &mut Runtime<State>, target: ReviewTarget) {
    rt.update(|s, tx| job::open(s, target, tx));
    wait(rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    press(rt, "review/guide/generate");
    wait(rt, "the guide", job::ready_shown);
}

/// Open the frame's line composer on `file` line 1 (new side) holding `body`.
fn draft(rt: &mut Runtime<State>, file: &str, body: &str) {
    rt.update(|s, tx| {
        lines::press_line(s, file, Side::Additions, 1, false, tx);
        s.review_ui.chapters.draft_text = rune::TextEdit::new(body);
    });
    run(rt, 0.2);
}

fn frame_draft(s: &State) -> Option<(String, String)> {
    let ui = &s.review_ui.chapters;
    ui.draft
        .as_ref()
        .map(|d| (d.file.clone(), ui.draft_text.text.clone()))
}

/// Full diff → Chapter steps → Full diff keeps the chapter and the open composer.
fn toggle_keeps_the_place(rt: &mut Runtime<State>, file: &str) {
    assert!(
        rt.find("review/full-diff").is_some() && rt.find("review/work-mode").is_some(),
        "a real guide opens on the full diff, like the demo, its chapter steps a toggle away"
    );
    rt.update(|s, _| frame::go(s, Stop::Card(1), 0));
    run(rt, 0.2);
    draft(rt, file, "Name it fresh");
    let place = frame::current(&rt.state);
    let open = frame_draft(&rt.state);
    assert_eq!(open, Some((file.to_owned(), "Name it fresh".to_owned())));

    press(rt, "review/work-mode/segment1");
    assert!(
        rt.find("review/full-diff").is_none() && rt.find("review/work").is_some(),
        "chapter steps"
    );
    assert_eq!(frame::current(&rt.state), place);
    assert_eq!(frame_draft(&rt.state), open);

    press(rt, "review/work-mode/segment0");
    assert!(rt.find("review/full-diff").is_some());
    assert_eq!(frame::current(&rt.state), place);
    assert_eq!(frame_draft(&rt.state), open);

    // A saved comment shows on the full diff too: one review in both modes.
    rt.update(|s, _| lines::save_draft(s));
    run(rt, 0.2);
    assert!(guided_button::shows(rt, "Name it fresh"));
}

#[test]
fn local_changes_pair_the_guide_with_the_full_diff_and_keep_the_place() {
    let repo = Repo::new();
    fs::write(repo.root.join("a.rs"), "fn a() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    fs::write(repo.root.join("a.rs"), "fn a() { retry(); }\n").unwrap();
    fs::write(repo.root.join("new.rs"), "fn new() {}\n").unwrap();
    let fake = Fake::new(&two_chapters(&["a.rs"], &["new.rs"]));
    let mut rt = crate::local::tests::open_local(&repo);
    rt.state.review_ui.engine = Some(fake.engine());
    generate(&mut rt, ReviewTarget::LocalChanges);
    assert!(
        rt.find("prs/sections").is_none(),
        "no PR tabs off a pull request"
    );
    toggle_keeps_the_place(&mut rt, "new.rs");
    assert_eq!(fake.runs(), 1);
}

#[test]
fn a_branch_pairs_the_guide_with_the_full_diff_and_keeps_the_place() {
    let repo = Repo::new();
    fs::write(repo.root.join("base.rs"), "fn base() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["switch", "-c", "topic"]);
    fs::write(repo.root.join("a.rs"), "fn a() {}\n").unwrap();
    fs::write(repo.root.join("b.rs"), "fn b() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "a and b"]);
    let fake = Fake::new(&two_chapters(&["a.rs"], &["b.rs"]));
    let mut rt = crate::local::tests::open_local(&repo);
    rt.state.review_ui.engine = Some(fake.engine());
    generate(&mut rt, ReviewTarget::Branch);
    toggle_keeps_the_place(&mut rt, "b.rs");
    // Back and in again: the same session, the same place, no second run.
    let place = frame::current(&rt.state);
    press(&mut rt, "prs/back");
    rt.update(|s, tx| job::open(s, ReviewTarget::Branch, tx));
    run(&mut rt, 0.3);
    assert!(job::ready_shown(&rt.state));
    assert_eq!(frame::current(&rt.state), place);
    assert_eq!(fake.runs(), 1);
}

#[test]
fn the_shortcut_layout_offers_no_full_diff_on_a_real_guide() {
    let repo = Repo::new();
    fs::write(repo.root.join("a.rs"), "fn a() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    fs::write(repo.root.join("a.rs"), "fn a() { retry(); }\n").unwrap();
    let fake = Fake::new(&crate::tests::guide_engine::guide(&["a.rs"]));
    let mut rt = crate::local::tests::open_local(&repo);
    rt.state.review_ui.engine = Some(fake.engine());
    rt.state.settings.review_layout = crate::state::ReviewLayout::Shortcut;
    generate(&mut rt, ReviewTarget::LocalChanges);
    assert!(rt.find("review/full-diff").is_none() && rt.find("review/work-mode").is_none());
}

#[test]
fn a_selection_from_another_target_is_not_applied() {
    let mut rt = app();
    rt.update(|s, _| {
        crate::views::review::briefing::sample::ready(s, ReviewTarget::PullRequest(212), None);
        s.review_ui.selection = Selection {
            target: Some(ReviewTarget::LocalChanges),
            file: Some("  ".into()),
            chapter: Some(99),
            comment: Some(Focus::Comment(7)),
            ..Selection::default()
        };
        crate::views::review::selection::open_frame(s);
    });
    run(&mut rt, 0.1);
    assert_eq!(frame::current(&rt.state).0, Stop::Briefing);
    assert!(rt.state.review_ui.chapters.draft.is_none());
}

const FILES: &str = "rest/repos_test_project_pulls_42_files_per_page_100.json";

#[test]
fn a_connected_pr_pairs_its_guide_with_the_pr_tabs_and_keeps_the_place() {
    variant(
        module_path!(),
        "a_connected_pr_pairs_its_guide_with_the_pr_tabs_and_keeps_the_place",
        false,
        connected_pr,
    );
}

/// Connected PR #42 over two files, its guide written by a fake harness and on show.
pub(super) fn real_pr_guide(rt: &mut Runtime<State>) -> Fake {
    fs::create_dir_all("rest").unwrap();
    let files = json!([[
        {"filename": "test.rs", "patch": "@@ -1 +1 @@\n-old\n+new"},
        {"filename": "other.rs", "patch": "@@ -0,0 +1,2 @@\n+fn other() {}\n+fn more() {}"},
    ]]);
    fs::write(FILES, files.to_string()).unwrap();
    let mut detail = detail_reply();
    detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(2);
    gql("PullRequest", detail);
    connect(rt);
    let fake = Fake::new(&two_chapters(&["test.rs"], &["other.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    press(rt, "prs/guided-review");
    press(rt, "prs/generate-guide");
    wait(rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    press(rt, "review/guide/generate");
    wait(rt, "the guide", job::ready_shown);
    fake
}

fn connected_pr(opened: Opened) {
    let mut rt = opened.rt;
    let fake = real_pr_guide(&mut rt);

    // The guide page carries the PR's tabs, Guided review on.
    for key in ["prs/conversation", "prs/files", "prs/guide-tab"] {
        assert!(rt.find(key).is_some(), "{key} in the guide's header");
    }
    let path = |rt: &Runtime<State>, i: usize| {
        rt.state.github.live.as_ref().unwrap().prs[0].files[i]
            .path
            .clone()
    };
    let other = (0..2).find(|i| path(&rt, *i) == "other.rs").unwrap();
    let test = 1 - other;

    // Guided → Diff: the Files tab shows the current chapter's file.
    rt.update(|s, _| frame::go(s, Stop::Card(1), 0));
    run(&mut rt, 0.2);
    press(&mut rt, "prs/files");
    assert_eq!(rt.state.prs_ui.tab, PrTab::Files);
    assert!(matches!(
        rt.state.route,
        crate::state::Route::PullRequests(_)
    ));
    assert!(
        rt.find(&format!("prs/42/file/{other}/card")).is_some(),
        "other.rs is shown"
    );
    assert!(
        rt.find(&format!("prs/42/file/{test}/card")).is_none(),
        "only the chapter's file"
    );

    // Another file picked in Files: Guided lands on the chapter holding it, same session.
    press(&mut rt, &format!("prs/path/{test}"));
    press(&mut rt, "prs/guide-tab");
    assert!(job::ready_shown(&rt.state));
    assert_eq!(frame::current(&rt.state).0, Stop::Card(0));

    // The frame's open composer reappears in Files on the same lines, and back again.
    draft(&mut rt, "test.rs", "Name it fresh");
    press(&mut rt, "prs/files");
    let d = rt
        .state
        .prs_ui
        .line_draft
        .as_ref()
        .expect("the composer moved to Files");
    assert_eq!(
        (d.number, d.file.as_str(), d.side, d.start, d.end),
        (42, "test.rs", Side::Additions, 1, 1)
    );
    assert_eq!(rt.state.prs_ui.line_text.text, "Name it fresh");
    assert!(
        rt.state.review_ui.chapters.draft.is_none(),
        "one composer, not two"
    );
    assert!(rt.find("prs/line-composer").is_some(), "drawn in Files");

    rt.update(|s, _| {
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "other.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 2,
        });
        s.prs_ui.line_text = rune::TextEdit::new("Two helpers?");
    });
    run(&mut rt, 0.2);
    press(&mut rt, "prs/guide-tab");
    assert_eq!(
        frame::current(&rt.state).0,
        Stop::Card(1),
        "the chapter holding the composer's file"
    );
    let d = rt
        .state
        .review_ui
        .chapters
        .draft
        .clone()
        .expect("the composer moved to the guide");
    assert_eq!(
        (d.file.as_str(), d.start, d.end, d.editing),
        ("other.rs", 1, 2, None)
    );
    assert_eq!(rt.state.review_ui.chapters.draft_text.text, "Two helpers?");
    assert!(rt.state.prs_ui.line_draft.is_none());

    // Conversation is a tab away; the guide stays for Guided review.
    press(&mut rt, "prs/conversation");
    assert_eq!(rt.state.prs_ui.tab, PrTab::Conversation);
    press(&mut rt, "prs/guide-tab");
    assert!(job::ready_shown(&rt.state));
    assert_eq!(fake.runs(), 1, "never a fresh generation");
    fs::remove_file(FILES).unwrap();
}

#[test]
fn a_file_picked_in_files_is_scrolled_into_view_in_guided() {
    let mut rt = app();
    let target = ReviewTarget::PullRequest(212);
    rt.update(|s, _| crate::views::review::briefing::sample::ready(s, target.clone(), None));
    run(&mut rt, 0.3);
    // The first chapter covers every file: its last is below the others.
    let (path, fi) = {
        let r = rt.state.review.as_mut().unwrap();
        let paths: Vec<String> = r.files.iter().map(|f| f.path.clone()).collect();
        let first = &mut r.guide.as_mut().unwrap().sections[0];
        let model = first.diffs[0].clone();
        first.diffs = paths
            .iter()
            .map(|p| crate::guide::DiffRef {
                file: p.clone(),
                ..model.clone()
            })
            .collect();
        (paths.last().unwrap().clone(), paths.len() - 1)
    };
    rt.update(|s, _| {
        crate::views::review::selection::pick_file(s, &target, &path);
        crate::views::review::selection::open_frame(s);
    });
    run(&mut rt, 0.5);
    let at = rt.find(&format!("{}/header", lines::file_key(fi)));
    assert!(
        at.is_some_and(|(_, y)| y > 0.0 && y < 900.0),
        "{path} is on screen: {at:?}"
    );
}

#[test]
fn returning_to_guided_keeps_an_open_comment_edit() {
    variant(
        module_path!(),
        "returning_to_guided_keeps_an_open_comment_edit",
        false,
        keeps_the_edit,
    );
}

/// A guide comment being edited, then a new comment started in Files: back in Guided, the
/// edit is still open with its unsaved text, and the Files comment waits in Files.
fn keeps_the_edit(opened: Opened) {
    let mut rt = opened.rt;
    real_pr_guide(&mut rt);
    draft(&mut rt, "test.rs", "Name it fresh");
    rt.update(|s, _| lines::save_draft(s));
    run(&mut rt, 0.2);
    let id = rt.state.review.as_ref().unwrap().line_comments[0].id;
    rt.update(|s, _| {
        lines::edit_line_comment(s, id);
        s.review_ui.chapters.draft_text = rune::TextEdit::new("Name it fresh, and say why");
    });
    run(&mut rt, 0.2);

    press(&mut rt, "prs/files");
    rt.update(|s, _| {
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "other.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 2,
        });
        s.prs_ui.line_text = rune::TextEdit::new("Two helpers?");
    });
    run(&mut rt, 0.2);
    press(&mut rt, "prs/guide-tab");

    let ui = &rt.state.review_ui.chapters;
    assert_eq!(
        ui.draft.as_ref().and_then(|d| d.editing),
        Some(id),
        "the edit is still open"
    );
    assert_eq!(ui.draft_text.text, "Name it fresh, and say why");
    assert!(
        rt.state.prs_ui.line_draft.is_some(),
        "the Files comment is kept"
    );
    assert_eq!(rt.state.prs_ui.line_text.text, "Two helpers?");
    fs::remove_file(FILES).unwrap();
}
