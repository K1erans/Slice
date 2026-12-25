//! Suggested edits and draft persistence against the fixture `gh` (lane C).
use super::*;
use crate::guide::Side;

pair!(
    drafts_survive_a_restart,
    drafts_survive_a_restart_on_a_remote_repository,
    restart
);
pair!(
    live_suggestions_post_as_github_suggestions,
    live_suggestions_post_as_github_suggestions_on_a_remote_repository,
    suggestions
);
pair!(
    a_push_keeps_an_open_suggestion,
    a_push_keeps_an_open_suggestion_on_a_remote_repository,
    pushed
);
pair!(
    an_outdated_note_shows_its_lines,
    an_outdated_note_shows_its_lines_on_a_remote_repository,
    outdated
);

fn pick(rt: &mut Runtime<State>, side: Side, text: &str) {
    rt.update(|s, _| {
        s.prs_ui.tab = PrTab::Files;
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side,
            start: 1,
            end: 1,
        });
        s.prs_ui.line_text.replace_text(text);
    });
    settle(rt);
}

fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text.clone())
        .collect()
}

fn reconnect(rt: &mut Runtime<State>) {
    rt.click("prs/disconnect");
    settle(rt);
    assert!(rt.state.github.live.is_none());
    connect(rt);
}

/// Every kind of text draft is written about a second after typing stops and comes back
/// after the in-memory state is gone.
fn restart(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    pick(&mut rt, Side::Additions, "Half a line comment");
    rt.update(|s, _| {
        s.prs_ui.review.replace_text("Summary so far");
        s.prs_ui.review_kind = ReviewKind::RequestChanges;
        s.prs_ui.comment.replace_text("Conversation draft");
        s.prs_ui.reply_draft("PRRT_1").replace_text("Reply draft");
        *s.prs_ui.suggestion_draft() = Some(rune::TextEdit::new("newer"));
    });
    run(&mut rt, 0.3);
    let saved = || fs::read_dir("reviews").map(|d| d.count()).unwrap_or(0);
    assert_eq!(saved(), 0, "nothing is written while typing");
    run(&mut rt, 1.2);
    assert_eq!(saved(), 1, "drafts are written a second after typing stops");
    let file = fs::read_dir("reviews")
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(fs::read_to_string(&file).unwrap().contains("Reply draft"));

    // Forget everything in memory, as a restart does, then reconnect.
    reconnect(&mut rt);
    let ui = &rt.state.prs_ui;
    assert_eq!(ui.review.text, "Summary so far");
    assert_eq!(ui.review_kind, ReviewKind::RequestChanges);
    assert_eq!(ui.comment.text, "Conversation draft");
    assert_eq!(ui.line_text.text, "Half a line comment");
    assert_eq!(
        ui.line_draft.as_ref().map(|d| (d.start, d.side)),
        Some((1, Side::Additions))
    );
    assert_eq!(ui.suggestion_text(), Some("newer"));
    assert_eq!(ui.reply_text("PRRT_1"), Some("Reply draft"));
    assert_eq!(rt.state.github.error, None);
    rt.click("prs/files");
    settle(&mut rt);
    assert!(rt.find("prs/line-composer").is_some());
    assert!(
        texts(&rt).iter().any(|t| t == "Half a line comment"),
        "the composer shows the draft"
    );

    // Clearing every draft deletes the file.
    rt.update(|s, _| {
        s.prs_ui.review.clear();
        s.prs_ui.review_kind = ReviewKind::Comment;
        s.prs_ui.comment.clear();
        s.prs_ui.reply_draft("PRRT_1").clear();
        s.prs_ui.line_draft = None;
        *s.prs_ui.suggestion_draft() = None;
        s.prs_ui.line_text.clear();
    });
    run(&mut rt, 1.5);
    assert_eq!(saved(), 0, "an empty record leaves no file");
}

/// A live suggestion previews, then posts inside a ```suggestion block; an empty one is a
/// deletion. Removed lines and read-only PRs offer no suggestion.
fn suggestions(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    pick(&mut rt, Side::Deletions, "");
    assert!(rt.find("prs/line-composer").is_some());
    assert!(
        rt.find("prs/line-composer/suggest").is_none(),
        "removed lines take no suggestion"
    );
    assert!(
        rt.find("prs/line-composer/ask").is_some(),
        "Ask AI about any picked lines"
    );
    pick(&mut rt, Side::Additions, "Use the newer name");
    rt.click("prs/line-composer/suggest");
    settle(&mut rt);
    assert_eq!(
        rt.state.prs_ui.suggestion_text(),
        Some("new"),
        "starts from the patch line"
    );
    assert!(
        rt.find("prs/line-composer/preview").is_none(),
        "an unchanged suggestion has nothing to post"
    );
    rt.update(|s, _| {
        s.prs_ui
            .suggestion_draft()
            .as_mut()
            .unwrap()
            .replace_text("newer")
    });
    settle(&mut rt);
    assert!(rt.find("prs/line-composer/preview").is_some());
    assert!(texts(&rt).iter().any(|t| t == "Suggested replacement"));
    rt.click("prs/line-composer/save");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    let last = || serde_json::from_str::<Value>(&fs::read_to_string("last-body").unwrap()).unwrap();
    assert_eq!(
        fs::read_to_string("last-request").unwrap().trim(),
        "POST repos/test/project/pulls/42/comments"
    );
    assert_eq!(
        last()["body"],
        "Use the newer name\n\n```suggestion\nnewer\n```"
    );
    assert_eq!(last()["side"], "RIGHT");
    assert!(
        rt.state.prs_ui.line_draft.is_none(),
        "posting closes the composer"
    );

    pick(&mut rt, Side::Additions, "");
    rt.click("prs/line-composer/suggest");
    settle(&mut rt);
    rt.update(|s, _| s.prs_ui.suggestion_draft().as_mut().unwrap().clear());
    settle(&mut rt);
    assert!(texts(&rt).iter().any(|t| t == "Delete selected lines"));
    rt.click("prs/line-composer/queue");
    settle(&mut rt);
    assert_eq!(
        rt.state.prs_ui.queued(42),
        [("```suggestion\n```".to_owned(), false)]
    );
    rt.update(|s, _| s.prs_ui.review.replace_text("Drop it"));
    settle(&mut rt);
    rt.click("prs/finish");
    settle(&mut rt);
    rt.click("prs/pending/confirm");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(last()["comments"][0]["body"], "```suggestion\n```");

    // A merged PR is read-only: no suggestion. The list read after the review would bring the open row back.
    after_write::idle(&mut rt);
    rt.update(|s, _| s.github.live.as_mut().unwrap().prs[0].state = crate::state::PrState::Merged);
    pick(&mut rt, Side::Additions, "");
    assert!(rt.find("prs/line-composer/suggest").is_none());
}

/// A note queued before a push that changed its file shows the lines it was written on.
fn outdated(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    pick(&mut rt, Side::Additions, "Is new right?");
    rt.click("prs/line-composer/queue");
    settle(&mut rt);
    // The next push changes the patch.
    let gh = fs::read_to_string("gh").unwrap();
    let pushed = gh.replace(r#"-old\n+new"}]]"#, r#"-old\n+newest"}]]"#);
    assert_ne!(gh, pushed);
    script(Path::new("gh"), &pushed);
    fs::write("changed", "").unwrap();
    rt.click("prs/refresh");
    settle(&mut rt);
    assert_eq!(
        rt.state.prs_ui.queued(42),
        [("Is new right?".to_owned(), true)]
    );
    rt.update(|s, tx| crate::views::pull_requests::filter(s, crate::state::PrFilter::Pending, tx));
    settle(&mut rt);
    rt.click("prs/conversation");
    settle(&mut rt);
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t.starts_with("Outdated")), "{shown:?}");
    assert!(shown.iter().any(|t| t == "Written on"), "{shown:?}");
    assert!(
        shown.iter().any(|t| t == "new"),
        "the original line: {shown:?}"
    );
    assert!(
        rt.find("prs/view-note/0").is_some(),
        "the note can be reselected"
    );
}

pair!(
    an_unreadable_record_is_set_aside_and_drafts_still_save,
    an_unreadable_record_is_set_aside_and_drafts_still_save_on_a_remote_repository,
    unreadable
);

/// A saved review Slice can't parse shows its error once, moves to `<name>.json.bad`, and the
/// review starts empty, so what is typed next is written as usual.
fn unreadable(opened: Opened) {
    let mut rt = opened.rt;
    let key = "github.com/tester/test/project/42";
    let path = format!("reviews/{}.json", blake3::hash(key.as_bytes()));
    fs::create_dir_all("reviews").unwrap();
    fs::write(&path, r#"{"viewed":[]}"#).unwrap();
    fs::write(format!("{path}.bad"), "older").unwrap();
    rt.click("prs/connect");
    settle(&mut rt);
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    let error = rt.state.github.error.take().unwrap_or_default();
    assert!(error.starts_with("Could not restore review."), "{error}");
    assert_eq!(
        fs::read_to_string(format!("{path}.bad")).unwrap(),
        r#"{"viewed":[]}"#
    );
    assert!(!Path::new(&path).exists());

    rt.update(|s, _| s.prs_ui.review.replace_text("A long review I typed"));
    run(&mut rt, 1.5);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("A long review I typed")
    );
    assert_eq!(rt.state.github.error, None, "the error shows once");

    reconnect(&mut rt);
    assert_eq!(rt.state.prs_ui.review.text, "A long review I typed");
}

/// One auto-refresh interval passes and its read lands.
fn refresh_tick(rt: &mut Runtime<State>) {
    rt.frame(crate::views::pull_requests::REFRESH_SECS + 1.0);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while rt.state.github.refreshing() {
        assert!(
            std::time::Instant::now() < until,
            "stuck waiting for the refresh tick"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        rt.frame(0.08);
    }
    settle(rt);
}

/// An auto-refresh after a push keeps the open composer when its lines are unchanged, and
/// never loses a half-written suggestion, also across a restart.
fn pushed(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    pick(&mut rt, Side::Additions, "Rename it");
    rt.click("prs/line-composer/suggest");
    settle(&mut rt);
    rt.update(|s, _| {
        s.prs_ui
            .suggestion_draft()
            .as_mut()
            .unwrap()
            .replace_text("newer")
    });
    settle(&mut rt);
    // A push that leaves these lines alone.
    fs::write("changed", "").unwrap();
    refresh_tick(&mut rt);
    assert_eq!(
        rt.state.github.live.as_ref().unwrap().sha.as_deref(),
        Some("def")
    );
    assert!(
        rt.state.prs_ui.line_draft.is_some(),
        "unchanged lines keep the composer"
    );
    assert_eq!(rt.state.prs_ui.suggestion_text(), Some("newer"));
    assert_eq!(rt.state.github.error, None);
    // A push that changes them drops the selection, not the text.
    let gh = fs::read_to_string("gh").unwrap();
    script(
        Path::new("gh"),
        &gh.replace(r#"-old\n+new"}]]"#, r#"-old\n+newest"}]]"#),
    );
    fs::remove_file("changed").unwrap();
    refresh_tick(&mut rt);
    assert!(rt.state.prs_ui.line_draft.is_none());
    assert!(
        rt.state
            .github
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Select the lines again"))
    );
    assert_eq!(rt.state.prs_ui.suggestion_text(), Some("newer"));
    assert_eq!(rt.state.prs_ui.line_text.text, "Rename it");
    run(&mut rt, 1.5);
    reconnect(&mut rt);
    assert_eq!(
        rt.state.prs_ui.suggestion_text(),
        Some("newer"),
        "the suggestion survives a restart"
    );
    assert_eq!(rt.state.prs_ui.line_text.text, "Rename it");
}
