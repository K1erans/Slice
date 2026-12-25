//! The worked example of `docs/AUTO_WIKI.md` over the connected inbox: `gh` answers for GitHub, Git and the update are
//! real, and nobody presses anything until the results are there.

use super::{Opened, connect, gql, list_reply, pr_42, settle};
use crate::autowiki::LATER;
use crate::state::State;
use crate::tests::autowiki_first::rig::{Rig, click, shows, wait};
use crate::tests::autowiki_update::scene::{
    ARCHITECTURE, CLIENT_FILE, CONFIG_FILE, LEDGER, LEDGER_AFTER, PR_BODY, PR_TITLE, RELEASE,
    RETRY_REASON, STARTED, as_the_table_says, page, raise_the_timeout, set_up, started,
};
use crate::views::pull_requests::REFRESH_SECS;
use rune::Runtime;
use serde_json::{Value, json};
use slice_core::wiki::Owner;
use std::fs;
use std::process::Command;
use std::sync::atomic::Ordering;

#[test]
fn a_merge_updates_the_wiki_by_itself_as_the_worked_example_says() {
    let name = "a_merge_updates_the_wiki_by_itself_as_the_worked_example_says";
    super::variant(module_path!(), name, false, the_worked_example);
}

/// Pull requests shows but the window is hidden: the wiki still hears of a merge, from the branch alone.
#[test]
fn a_hidden_window_still_hears_of_a_merge() {
    let name = "a_hidden_window_still_hears_of_a_merge";
    super::variant(module_path!(), name, false, hidden);
}

fn hidden(_: Opened) {
    let rig = Rig::here();
    let before = set_up(&rig);
    head(&before);
    let mut rt = rig.window();
    click(&mut rt, "sidebar/prs");
    connect(&mut rt);
    settle(&mut rt);
    let after = raise_the_timeout(&rig);
    merged(&before, &after, 60);
    head(&after);
    fs::write("fixture-calls", "").unwrap();
    rt.set_live_visible(false);
    later(&mut rt, 0);
    wait(&mut rt, "what merged", |rt| {
        rt.state.autowiki.updates.due.is_some()
    });
    let calls = fs::read_to_string("fixture-calls").unwrap();
    assert!(calls.lines().any(|c| c == "DefaultBranch"), "{calls}");
    assert!(!calls.lines().any(|c| c == "PullRequests"), "{calls}");

    // Back: the list is overdue, and read at once.
    rt.set_live_visible(true);
    rt.frame(0.0);
    settle(&mut rt);
    wait(&mut rt, "the list", |_| {
        let calls = fs::read_to_string("fixture-calls").unwrap();
        calls.lines().any(|c| c == "PullRequests")
    });
}

/// GitHub's default branch stands at `commit`.
fn head(commit: &str) {
    let branch = json!({"name": "main", "target": {"oid": commit}});
    let mut list = list_reply();
    list["data"]["repository"]["defaultBranchRef"] = branch.clone();
    gql("PullRequests", list);
    gql(
        "DefaultBranch",
        json!({"data": {"repository": {"defaultBranchRef": branch}}}),
    );
}

/// What GitHub says of `before` to `after`: #1524, merged `ago` seconds ago.
fn merged(before: &str, after: &str, ago: u64) {
    let at = Command::new("date")
        .args(["-u", "-d", &format!("{ago} seconds ago"), "+%FT%TZ"])
        .output()
        .unwrap();
    let at = String::from_utf8(at.stdout).unwrap();
    rest(
        &format!("repos/test/project/compare/{before}...{after}?per_page=100&page=1"),
        json!({"status": "ahead", "total_commits": 1,
            "commits": [{"sha": after, "commit": {"message": PR_TITLE}}]}),
    );
    let owner = json!({"number": 1524, "state": "MERGED", "baseRefName": "main",
        "author": {"__typename": "User", "login": "ana"}, "authorAssociation": "MEMBER",
        "headRefOid": "a".repeat(40), "mergeCommit": {"oid": after},
        "baseRepository": {"nameWithOwner": "test/project"}});
    let owners = json!({"pageInfo": {"hasNextPage": false}, "nodes": [owner]});
    gql(
        "MergedCommits",
        json!({"data": {"repository": {"nameWithOwner": "test/project",
            "c0": {"associatedPullRequests": owners}}}}),
    );
    let file = |path: &str| json!({"path": path, "changeType": "MODIFIED"});
    let pr = json!({
        "number": 1524, "title": PR_TITLE, "body": PR_BODY, "mergedAt": at.trim(),
        "author": {"__typename": "User", "login": "ana"}, "authorAssociation": "MEMBER",
        "commits": {"nodes": [{"commit": {"message": PR_TITLE}}]},
        "comments": {"nodes": []}, "reviews": {"nodes": []}, "reviewThreads": {"nodes": []},
        "files": {"pageInfo": {"hasNextPage": false}, "nodes": [file(CONFIG_FILE), file(CLIENT_FILE)]},
    });
    gql(
        "MergedPullRequests",
        json!({"data": {"repository": {"pr1524": pr}}}),
    );
}

fn rest(endpoint: &str, reply: Value) {
    fs::create_dir_all("rest").unwrap();
    let name = endpoint.replace(['/', '?', '='], "_");
    fs::write(format!("rest/{name}.json"), reply.to_string()).unwrap();
}

/// The mark that each page's row ends with, in the order of the table.
fn marks(rt: &Runtime<State>) -> [Option<&'static str>; 4] {
    let all = rt.elements();
    [LEDGER, STARTED, ARCHITECTURE, RELEASE].map(|title| {
        let id = rt.state.autowiki.find(title).unwrap().id;
        let key = format!("autowiki/page/{id}");
        let row = all.iter().find(|e| e.key.as_ref() == Some(&key)).unwrap();
        let [x, y, w, h] = row.rect;
        let inside =
            |[left, top, ..]: [f32; 4]| (x..x + w).contains(&left) && (y..y + h).contains(&top);
        let texts: Vec<_> = all
            .iter()
            .filter(|e| !e.exiting && inside(e.rect))
            .collect();
        let shown = |mark: &&str| texts.iter().any(|e| e.text.as_deref() == Some(*mark));
        ["Behind", "Proposal", "Failed", "Updating"]
            .into_iter()
            .find(|mark| shown(mark))
    })
}

fn open_page(rt: &mut Runtime<State>, rig: &Rig, title: &str) {
    click(rt, &format!("autowiki/page/{}", page(rig, title).id));
}

/// The inbox's next refresh, `minutes` later. Nobody touches Slice.
fn later(rt: &mut Runtime<State>, minutes: u64) {
    LATER.fetch_add(minutes * 60, Ordering::Relaxed);
    rt.frame(REFRESH_SECS + 1.0);
    rt.frame(0.1);
}

fn the_worked_example(_: Opened) {
    let rig = Rig::here();
    let before = set_up(&rig);
    head(&before);
    let mut rt = rig.window();
    click(&mut rt, "sidebar/prs");
    connect(&mut rt);
    click(&mut rt, "sidebar/autowiki");
    settle(&mut rt);
    assert_eq!(marks(&rt), [None; 4]);
    open_page(&mut rt, &rig, LEDGER);
    shows(&rt, &["Current", "Managed by AutoWiki"]);

    // It merges. The next refresh sees it, and the pages that cite its files say so.
    let after = raise_the_timeout(&rig);
    merged(&before, &after, 60);
    head(&after);
    later(&mut rt, 0);
    wait(&mut rt, "what merged", |rt| {
        rt.state.autowiki.updates.due.is_some()
    });
    rt.frame(0.1);
    let behind = Some("Behind");
    assert_eq!(marks(&rt), [behind, behind, behind, None]);
    shows(
        &rt,
        &["1 merged change touches this page's sources", "#1524"],
    );

    // Ten minutes, for more to merge.
    later(&mut rt, 7);
    settle(&mut rt);
    assert!(rt.state.autowiki.updates.running.is_none());
    assert!(rig.calls().is_empty(), "it waits");
    click(&mut rt, "autowiki/updates/open");
    shows(&rt, &["Updates in"]);
    later(&mut rt, 3);
    wait(&mut rt, "the update", |rt| {
        let updates = &rt.state.autowiki.updates;
        updates.running.is_none() && !rt.state.autowiki.busy() && !updates.past.is_empty()
    });
    rt.frame(0.1);

    as_the_table_says(&rig, &before, &after);
    rig.untouched();
    on_screen(&mut rt, &rig);
    accept(&mut rt, &rig);
    from_the_pull_request(&mut rt);
    let calls = rig.calls().len();
    later(&mut rt, 60);
    settle(&mut rt);
    assert_eq!(rig.calls().len(), calls, "nothing more merged");
    rig.untouched();
}

fn on_screen(rt: &mut Runtime<State>, rig: &Rig) {
    assert_eq!(marks(rt), [None, Some("Proposal"), None, None]);
    // The list of updates, still open.
    shows(
        rt,
        &[
            "1 page updated, 1 proposal",
            PR_TITLE,
            "The default timeout is 8 seconds.",
            RETRY_REASON,
            "No change",
            "Change proposed",
            "Automatic",
        ],
    );
    let key = |title: &str| format!("autowiki/updates/1/page/{}", page(rig, title).id);
    for title in [LEDGER, STARTED, ARCHITECTURE] {
        assert!(rt.find(&key(title)).is_some(), "{title}");
    }
    assert!(rt.find(&key(RELEASE)).is_none());

    open_page(rt, rig, LEDGER);
    shows(
        rt,
        &[
            "Current",
            "8 seconds, because larger refund batches",
            "Managed by AutoWiki",
        ],
    );
    open_page(rt, rig, STARTED);
    shows(rt, &["AutoWiki suggests a change", "Your page", "#1524"]);
    for title in [ARCHITECTURE, RELEASE] {
        open_page(rt, rig, title);
        shows(rt, &["Current"]);
    }
}

fn accept(rt: &mut Runtime<State>, rig: &Rig) {
    open_page(rt, rig, STARTED);
    click(rt, "autowiki/proposal/accept");
    wait(rt, "the accepted change", |rt| {
        page(rig, STARTED).proposal.is_none() && !rt.state.autowiki.busy()
    });
    rt.frame(0.1);
    let started_page = page(rig, STARTED);
    assert_eq!(started_page.body(), started(8), "with the teammate's note");
    assert_eq!(started_page.revisions.len(), 3);
    assert_eq!(started_page.owner(), Owner::You);
    assert_eq!(marks(rt), [None; 4]);
    assert!(rt.find("autowiki/proposal").is_none());
    assert_eq!(page(rig, LEDGER).body(), LEDGER_AFTER);
}

/// The merged pull request says what the wiki made of it, and leads to that update.
fn from_the_pull_request(rt: &mut Runtime<State>) {
    let mut pr = pr_42();
    for (key, value) in [
        ("number", json!(1524)),
        ("title", json!(PR_TITLE)),
        ("state", json!("MERGED")),
        ("changedFiles", json!(1)),
        ("reviewRequests", json!({"nodes": []})),
        ("latestOpinionatedReviews", json!({"nodes": []})),
        (
            "commits",
            json!({"nodes": [{"commit": {"statusCheckRollup": null}}]}),
        ),
        ("reviewThreads", json!({"nodes": []})),
    ] {
        pr[key] = value;
    }
    gql(
        "PullRequest",
        json!({"data": {"repository": {"pullRequest": pr}}}),
    );
    rest(
        "repos/test/project/pulls/1524",
        json!({"number": 1524, "state": "closed", "head": {"ref": "feature", "sha": "@SHA@"},
            "base": {"ref": "main"}}),
    );
    click(rt, "sidebar/prs");
    rt.update(|s, _| s.github.search.replace_text("#1524"));
    settle(rt);
    click(rt, "prs/open-number");
    settle(rt);
    assert_eq!(rt.state.github.error, None);
    shows(rt, &["Wiki: 1 page updated, 1 proposal"]);
    click(rt, "prs/wiki");
    shows(rt, &["Past updates", RETRY_REASON]);
}
