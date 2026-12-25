//! When what a person turned down is offered again.

use super::*;
use crate::wiki::Written;
use crate::wiki::proposal::{Offered, Proposal};
use crate::wiki::{Origin, Page, Signed, Text};

fn rejection(old: &str, new: &str, cited: Source) -> Rejection {
    Rejection {
        what: Rejected::Change(Change {
            old: old.into(),
            new: new.into(),
            pr: None,
            sources: Vec::new(),
        }),
        cited: vec![cited],
        why: None,
        by: "kk".into(),
        at: 0,
    }
}

fn turned_down(world: &World, old: &str, new: &str) -> usize {
    let answer = edit(&[replace(old, new)], &[]);
    let (worked, _) = run(&world.request, &[answer], &[]);
    worked.result.unwrap().turned_down
}

#[test]
fn a_sentence_is_removed_when_other_code_changed_than_the_rejection_was_about() {
    let mut world = world(LEDGER);
    let to = world.request.copy.commit.clone();
    let old = "Calls time out after 5 seconds.[^1]";
    let more = "Calls time out after 5 seconds, a batch at a time.[^1]";
    let about = |line| rejection(old, more, code("src/ledger.ts", NEW, line, line, &to));
    world.request.rejected = vec![about(5)];
    assert_eq!(turned_down(&world, &format!("{old} "), ""), 0);
    world.request.rejected = vec![about(3)];
    assert_eq!(turned_down(&world, &format!("{old} "), ""), 1);
}

#[test]
fn a_sentence_without_a_marker_rests_on_its_paragraphs() {
    let mut world = world("Calls time out after 5 seconds. It is set in the config.[^1]\n");
    let to = world.request.copy.commit.clone();
    let old = "Calls time out after 5 seconds.";
    let more = "Calls time out after 5 seconds, a batch at a time.[^2]";
    let about = |line| rejection(old, more, code("src/ledger.ts", NEW, line, line, &to));
    world.request.rejected = vec![about(5)];
    assert_eq!(
        turned_down(&world, "after 5 seconds.", "after 8 seconds."),
        0
    );
    world.request.rejected = vec![about(3)];
    assert_eq!(
        turned_down(&world, "after 5 seconds.", "after 8 seconds."),
        1
    );
}

#[test]
fn a_rejection_holds_when_its_file_is_only_renamed() {
    let mut world = world(LEDGER);
    let was = world.request.copy.commit.clone();
    let repo = &world._repo;
    repo.git(&["mv", "src/ledger.ts", "src/renamed.ts"]);
    repo.git(&["commit", "-m", "Rename it"]);
    let to = repo.git(&["rev-parse", "HEAD"]);
    let request = &mut world.request;
    request.page.sources = BTreeMap::from([
        ("1".into(), code("src/renamed.ts", NEW, 3, 3, &to)),
        ("2".into(), code("src/renamed.ts", NEW, 4, 5, &to)),
    ]);
    request.copy.commit = to;
    request.rejected = vec![rejection(
        "Calls time out after 5 seconds.[^1]",
        "Calls time out after 8 seconds.[^1]",
        code("src/ledger.ts", NEW, 3, 3, &was),
    )];
    assert_eq!(turned_down(&world, "after 5 seconds", "after 8 seconds"), 1);
}

/// The page of `request`, where a person turns down what `revised` offers at the request's commit.
fn after_rejecting(request: &ReviseRequest, revised: Revised) -> Page {
    let mut page = unanswered(request, revised);
    let seen = page.proposal.clone().unwrap();
    assert!(page.reject(&seen, None, "kk", 2));
    page
}

/// The page of `request`, where what `revised` offers at the request's commit waits for a person.
fn unanswered(request: &ReviseRequest, revised: Revised) -> Page {
    let by = Signed {
        name: "kk".into(),
        initials: "KK".into(),
        at: 1,
    };
    let text = Text {
        title: request.page.title.clone(),
        body: request.saved.clone(),
        summary: String::new(),
    };
    let mut page = Page::new(PageId(1), "Engineering", 0, text, by, Origin::Person);
    page.sources = request.page.sources.clone();
    page.baseline = Some(request.copy.commit.clone());
    let offer = Proposal {
        base: 1,
        what: Offered::Edit(revised.edits),
        reason: "It is gone.".into(),
        written: Written {
            prs: Vec::new(),
            commit: request.copy.commit.clone(),
            tool: Harness::Claude,
            model: None,
        },
        before: None,
        at: 1,
    };
    assert!(page.propose(offer));
    page
}

#[test]
fn a_removal_over_code_that_is_gone_is_offered_once() {
    let mut world = world(LEDGER);
    let request = &mut world.request;
    let gone = code("src/gone.ts", "x", 1, 1, &request.page.baseline);
    request.page.sources.insert("2".into(), gone);
    let old = "- Batches hold 50 refunds.[^2]\n";
    let removal = edit(&[replace(old, "")], &[]);
    let (offered, body) = revised(request, removal, &[]);
    assert_eq!((offered.turned_down, body), (0, LEDGER.replace(old, "")));
    request.rejected = after_rejecting(request, offered).rejected;
    assert_eq!(turned_down(&world, old, ""), 1);

    // The file comes back.
    let repo = &world._repo;
    fs::write(repo.root.join("src/gone.ts"), "x\n").unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-m", "Bring it back"]);
    world.request.copy.commit = repo.git(&["rev-parse", "HEAD"]);
    assert_eq!(turned_down(&world, old, ""), 0);
}

#[test]
fn a_rejection_holds_when_the_page_was_saved_during_the_edit_job() {
    let mut world = world(LEDGER);
    let request = &mut world.request;
    let answer = edit(&[replace("after 5 seconds", "after 8 seconds")], &[]);
    let (offered, _) = revised(request, answer, &[]);
    let mut page = unanswered(request, offered);
    // As the update leaves it: its lines stand at the new commit, and it is still compared from the old one.
    page.baseline = Some(request.page.baseline.clone());
    page.lines_at = Some(request.copy.commit.clone());
    let seen = page.proposal.clone().unwrap();
    assert!(page.reject(&seen, None, "kk", 2));
    request.rejected = page.rejected;
    assert_eq!(turned_down(&world, "after 5 seconds", "after 8 seconds"), 1);
}
