//! Review threads against the fixture `gh` (lane B).
use super::{Opened, connect, detail_reply, gql, graphql_log, last_graphql, settle};
use crate::tests::{guided_button::shows, type_text};
use crate::views::pull_requests::PrTab;
use rune::Runtime;
use serde_json::json;
use std::fs;

use crate::state::State;

/// PR #42 with four threads on test.rs: `PRRT_1` open (alex, the default), `PRRT_2`
/// resolved (two comments), `PRRT_3` open by a bot, `PRRT_4` outdated and unresolved
/// with its line gone.
fn mixed() {
    gql("PullRequest", mixed_reply());
}

fn mixed_reply() -> serde_json::Value {
    let mut reply = detail_reply();
    let pr = &mut reply["data"]["repository"]["pullRequest"];
    let comment = |login: &str, kind: &str, body: &str, at: &str| {
        json!({"author": {"__typename": kind, "login": login}, "body": body,
               "createdAt": at, "diffHunk": "@@ -1 +1 @@\n-old\n+new"})
    };
    let thread = |id: &str,
                  resolved: bool,
                  outdated: bool,
                  line: Option<u32>,
                  comments: Vec<serde_json::Value>| {
        json!({"id": id, "isResolved": resolved, "isOutdated": outdated, "path": "test.rs",
               "line": line, "originalLine": 3, "comments": {"nodes": comments}})
    };
    let first = pr["reviewThreads"]["nodes"][0].clone();
    pr["reviewThreads"]["nodes"] = json!([
        first,
        thread(
            "PRRT_2",
            true,
            false,
            Some(1),
            vec![
                comment("sam", "User", "Typo here", "2026-12-01T12:00:00Z"),
                comment("alex", "User", "Fixed", "2026-12-01T12:05:00Z"),
            ]
        ),
        thread(
            "PRRT_3",
            false,
            false,
            Some(1),
            vec![comment(
                "renovate[bot]",
                "Bot",
                "Bump available",
                "2026-12-01T13:00:00Z"
            )]
        ),
        thread(
            "PRRT_4",
            false,
            true,
            None,
            vec![comment("alex", "User", "Old line", "2026-12-01T09:00:00Z")]
        ),
    ]);
    reply
}

fn opened(o: Opened) -> Runtime<State> {
    let mut rt = o.rt;
    mixed();
    connect(&mut rt);
    rt
}

fn has(rt: &Runtime<State>, key: &str) -> bool {
    rt.find(key).is_some()
}

fn click(rt: &mut Runtime<State>, key: &str) {
    let target = key.to_owned();
    rt.update(move |_, tx| tx.scroll_into_view(target));
    settle(rt);
    rt.click(key);
    settle(rt);
}

pair!(
    threads_group_and_filter,
    threads_group_and_filter_on_a_remote_repository,
    group_and_filter
);

/// Open threads show expanded with their hunk; resolved and outdated ones collapse to a
/// row that expands in place; Unresolved hides only resolved threads.
fn group_and_filter(o: Opened) {
    let mut rt = opened(o);
    assert!(shows(&rt, "2 unresolved · 1 resolved · 1 outdated"));
    assert!(
        has(&rt, "prs/42/thread/0/hunk"),
        "an open thread shows its hunk"
    );
    assert!(shows(&rt, "Why new?"));
    assert!(has(&rt, "prs/42/thread/0/reply-input"));
    assert!(
        has(&rt, "prs/42/thread/1/row"),
        "a resolved thread is one row"
    );
    assert!(!has(&rt, "prs/42/thread/1/hunk"));
    assert!(shows(&rt, "2 comments") && shows(&rt, "Resolved") && shows(&rt, "Outdated"));
    assert!(
        has(&rt, "prs/42/thread/3/row"),
        "an outdated thread is one row"
    );
    assert!(
        has(&rt, "prs/42/thread/3/resolve"),
        "an unresolved outdated thread offers Resolve"
    );
    assert!(
        shows(&rt, "test.rs:3"),
        "an outdated thread without a line shows its original line"
    );
    assert!(
        has(&rt, "prs/42/comment/0"),
        "the review verdict stays in the timeline"
    );
    assert!(!shows(&rt, "Typo here"));

    click(&mut rt, "prs/42/thread/1/row");
    assert!(
        shows(&rt, "Typo here") && shows(&rt, "Fixed"),
        "the row expands in place"
    );
    assert!(has(&rt, "prs/42/thread/1/reopen"));
    click(&mut rt, "prs/42/thread/1/row");
    assert!(!shows(&rt, "Typo here"), "and collapses again");

    click(&mut rt, "prs/threads/filter/segment1");
    assert!(
        !has(&rt, "prs/42/thread/1/row"),
        "Unresolved hides the resolved thread"
    );
    assert!(has(&rt, "prs/42/thread/0/hunk"));
    assert!(
        has(&rt, "prs/42/thread/3/row"),
        "an unresolved outdated thread stays"
    );
    assert!(has(&rt, "prs/42/comment/0"), "timeline cards stay");
    click(&mut rt, "prs/threads/filter/segment0");
    assert!(has(&rt, "prs/42/thread/1/row"));
}

pair!(
    hide_bots_persists,
    hide_bots_persists_on_a_remote_repository,
    hide_bots
);

/// Hide bots hides a thread a bot started, and the choice survives a reconnect.
fn hide_bots(o: Opened) {
    let mut rt = opened(o);
    assert!(shows(&rt, "Bump available"));
    assert!(has(&rt, "prs/42/thread/2/bot"), "a bot thread is tagged");
    click(&mut rt, "prs/threads/hide-bots");
    assert!(!has(&rt, "prs/42/thread/2/hunk") && !shows(&rt, "Bump available"));
    assert!(has(&rt, "prs/42/thread/0/hunk"), "people's threads stay");
    click(&mut rt, "prs/disconnect");
    assert!(rt.state.github.live.is_none());
    connect(&mut rt);
    assert!(
        !shows(&rt, "Bump available"),
        "the choice persists for the repository"
    );
    click(&mut rt, "prs/threads/hide-bots");
    assert!(shows(&rt, "Bump available"));
}

pair!(
    thread_controls_send,
    thread_controls_send_on_a_remote_repository,
    controls
);

/// Resolve, Reopen and Reply send their mutation for the thread; a posted reply clears its
/// box, a rejected one keeps the text.
fn controls(o: Opened) {
    let mut rt = opened(o);
    click(&mut rt, "prs/42/thread/0/resolve");
    assert_eq!(graphql_log().last().unwrap(), "GRAPHQL resolveReviewThread");
    assert_eq!(last_graphql()["variables"]["thread"], "PRRT_1");
    click(&mut rt, "prs/42/thread/1/reopen");
    assert_eq!(
        graphql_log().last().unwrap(),
        "GRAPHQL unresolveReviewThread"
    );
    assert_eq!(last_graphql()["variables"]["thread"], "PRRT_2");

    click(&mut rt, "prs/42/thread/0/reply-input");
    type_text(&mut rt, "  Because  ");
    assert_eq!(rt.state.prs_ui.reply("PRRT_1"), "  Because  ");
    click(&mut rt, "prs/42/thread/0/reply");
    assert_eq!(rt.state.github.error, None);
    assert_eq!(
        graphql_log().last().unwrap(),
        "GRAPHQL addPullRequestReviewThreadReply"
    );
    assert_eq!(last_graphql()["variables"]["thread"], "PRRT_1");
    assert_eq!(last_graphql()["variables"]["body"], "Because");
    assert!(shows(&rt, "Reply posted"));
    assert_eq!(
        rt.state.prs_ui.reply("PRRT_1"),
        "",
        "a posted reply clears its box"
    );

    let sent = graphql_log().len();
    click(&mut rt, "prs/42/thread/0/reply-input");
    type_text(&mut rt, "   ");
    assert!(
        !has(&rt, "prs/42/thread/0/reply"),
        "a blank reply offers no Reply button"
    );
    assert_eq!(graphql_log().len(), sent);

    click(&mut rt, "prs/42/thread/0/reply-input");
    type_text(&mut rt, "Again");
    fs::write("reject", "").unwrap();
    click(&mut rt, "prs/42/thread/0/reply");
    fs::remove_file("reject").unwrap();
    assert_eq!(rt.state.github.error.as_deref(), Some("Permission denied"));
    assert_eq!(
        rt.state.prs_ui.reply("PRRT_1"),
        "   Again",
        "a rejected reply keeps its text"
    );
}

pair!(
    path_opens_the_file,
    path_opens_the_file_on_a_remote_repository,
    jump
);

/// `path:line` switches to Files with that file focused; so does an outdated thread's.
fn jump(o: Opened) {
    let mut rt = opened(o);
    click(&mut rt, "prs/42/thread/0/path");
    assert_eq!(rt.state.prs_ui.tab, PrTab::Files);
    assert_eq!(rt.state.prs_ui.focused_file(), Some(0));
    assert!(has(&rt, "prs/42/file/0/card"));
    rt.state.prs_ui.tab = PrTab::Conversation;
    settle(&mut rt);
    click(&mut rt, "prs/42/thread/3/path");
    assert_eq!(rt.state.prs_ui.tab, PrTab::Files);
    assert_eq!(rt.state.prs_ui.focused_file(), Some(0));
}

pair!(
    timeline_matches_the_mock,
    timeline_matches_the_mock_on_a_remote_repository,
    timeline
);

/// Resolved and outdated threads in a row share one card; a review verdict is a tag; ages
/// read relative, never as raw timestamps.
fn timeline(o: Opened) {
    let mut rt = o.rt;
    let mut reply = mixed_reply();
    // PRRT_2 (resolved) now comes right before PRRT_4 (outdated, 09:00).
    reply["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"][1]["comments"]["nodes"]
        [0]["createdAt"] = json!("2026-12-01T08:00:00Z");
    gql("PullRequest", reply);
    connect(&mut rt);
    let all = rt.elements();
    let parent = |key: &str| {
        let e = all.iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
        e.parent.and_then(|p| all[p].key.clone())
    };
    let group = Some("prs/42/threads/group/1".to_owned());
    assert_eq!(parent("prs/42/thread/1"), group);
    assert_eq!(parent("prs/42/thread/3"), group, "one card for the run");
    assert_ne!(
        parent("prs/42/thread/0"),
        group,
        "an open thread keeps its own card"
    );
    assert!(has(&rt, "prs/42/comment/0/body/verdict"));
    assert!(shows(&rt, "Approved"));
    let texts: Vec<_> = all.iter().filter_map(|e| e.text.clone()).collect();
    assert!(
        !texts.iter().any(|t| t.contains("2026-12-01")),
        "no raw timestamps"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("opened this ") && t.ends_with(" ago") && !t.contains(" on ")),
        "{texts:?}"
    );
}
