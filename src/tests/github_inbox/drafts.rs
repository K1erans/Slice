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
        rt.find("prs/line-composer/ask").is_none(),
        "Ask AI is demo only"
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

    // A merged PR is read-only: no suggestion.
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
