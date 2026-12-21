use super::*;
use crate::rules::condition::Id;
use crate::rules::snapshot::{Review, ReviewState, Viewer};
use crate::rules::verdict::Reason;

const HEAD: &str = "head1";
const OLD: &str = "old1";

fn review(author: &str, state: ReviewState, commit: &str) -> Review {
    Review {
        author: author.into(),
        state,
        commit: commit.into(),
        body: String::new(),
        can_write: true,
        submitted_at: 0,
    }
}

fn pr(reviews: Vec<Review>) -> Snapshot {
    Snapshot {
        author: "kk".into(),
        head: HEAD.into(),
        reviews,
        ..Snapshot::default()
    }
}

fn logins(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn viewer(unread_files: Option<usize>, unpublished_comments: Option<usize>) -> Snapshot {
    Snapshot {
        viewer: Some(Viewer {
            login: "kk".into(),
            unread_files,
            unpublished_comments,
        }),
        ..Snapshot::default()
    }
}

use ReviewState::{Approved, ChangesRequested, Commented, Dismissed};

#[test]
fn no_approvals_needed_holds_with_no_reviews() {
    for mode in [Mode::Automatic, Mode::Ask] {
        assert_eq!(
            approvals(0, &pr(vec![]), mode),
            Check::Holds("No approvals needed".into())
        );
    }
}

#[test]
fn approvals_of_the_head_count_in_both_modes() {
    let snap = pr(vec![
        review("sam", Approved, HEAD),
        review("ana", Approved, HEAD),
    ]);
    assert_eq!(
        approvals(2, &snap, Mode::Automatic),
        Check::Holds("2 approvals of the head".into())
    );
    assert_eq!(
        approvals(2, &snap, Mode::Ask),
        Check::Holds("2 approvals".into())
    );
}

#[test]
fn an_approval_of_an_older_commit_counts_only_in_ask_me_rules() {
    let snap = pr(vec![review("sam", Approved, OLD)]);
    assert_eq!(
        approvals(1, &snap, Mode::Automatic),
        Check::Unmet(Reason::blocked(
            Id::Approvals,
            "sam",
            "0 of 1 approval of the head: sam approved an older commit"
        ))
    );
    assert_eq!(
        approvals(1, &snap, Mode::Ask),
        Check::Holds("1 approval".into())
    );
}

#[test]
fn fewer_approvals_than_needed_block() {
    let snap = pr(vec![review("sam", Approved, HEAD)]);
    assert_eq!(
        approvals(2, &snap, Mode::Automatic),
        Check::Unmet(Reason::blocked(
            Id::Approvals,
            "",
            "1 of 2 approvals of the head"
        ))
    );
    assert_eq!(
        approvals(2, &snap, Mode::Ask),
        Check::Unmet(Reason::blocked(Id::Approvals, "", "1 of 2 approvals"))
    );
}

#[test]
fn several_older_approvals_are_all_named() {
    let snap = pr(vec![
        review("sam", Approved, OLD),
        review("ana", Approved, OLD),
        review("lee", Approved, HEAD),
    ]);
    assert_eq!(
        approvals(3, &snap, Mode::Automatic),
        Check::Unmet(Reason::blocked(
            Id::Approvals,
            "sam",
            "1 of 3 approvals of the head: sam and ana approved an older commit"
        ))
    );
}

#[test]
fn a_dismissed_approval_never_counts() {
    let snap = pr(vec![
        review("sam", Approved, HEAD),
        review("sam", Dismissed, HEAD),
    ]);
    for mode in [Mode::Automatic, Mode::Ask] {
        assert!(matches!(approvals(1, &snap, mode), Check::Unmet(_)));
    }
}

#[test]
fn the_authors_own_approval_never_counts() {
    let snap = pr(vec![review(" KK ", Approved, HEAD)]);
    for mode in [Mode::Automatic, Mode::Ask] {
        assert!(matches!(approvals(1, &snap, mode), Check::Unmet(_)));
    }
    assert_eq!(
        approved_by(&logins(&["kk"]), &snap, Mode::Ask),
        Check::Unmet(Reason::blocked(
            Id::ApprovedBy,
            "",
            "Needs an approval from kk"
        ))
    );
}

#[test]
fn requesting_changes_after_approving_takes_the_approval_back() {
    let snap = pr(vec![
        review("sam", Approved, HEAD),
        review("sam", ChangesRequested, HEAD),
    ]);
    assert!(matches!(approvals(1, &snap, Mode::Ask), Check::Unmet(_)));
}

#[test]
fn a_comment_after_an_approval_keeps_the_approval() {
    let snap = pr(vec![
        review("sam", Approved, HEAD),
        review("sam", Commented, HEAD),
    ]);
    assert_eq!(
        approvals(1, &snap, Mode::Automatic),
        Check::Holds("1 approval of the head".into())
    );
}

#[test]
fn approving_again_after_requesting_changes_counts() {
    let snap = pr(vec![
        review("sam", ChangesRequested, OLD),
        review("sam", Approved, HEAD),
    ]);
    assert_eq!(
        approvals(1, &snap, Mode::Automatic),
        Check::Holds("1 approval of the head".into())
    );
}

#[test]
fn one_reviewer_counts_once_whatever_the_case_of_their_login() {
    let snap = pr(vec![
        review("Sam", Approved, HEAD),
        review(" sam", Approved, HEAD),
    ]);
    assert_eq!(
        approvals(2, &snap, Mode::Ask),
        Check::Unmet(Reason::blocked(Id::Approvals, "", "1 of 2 approvals"))
    );
}

#[test]
fn a_reviewers_later_review_in_another_case_replaces_the_earlier_one() {
    let snap = pr(vec![
        review("Sam", Approved, HEAD),
        review("SAM", ChangesRequested, HEAD),
    ]);
    assert!(matches!(approvals(1, &snap, Mode::Ask), Check::Unmet(_)));
}

#[test]
fn approved_by_holds_for_any_listed_login_ignoring_case_and_spaces() {
    let snap = pr(vec![review("Bob", Approved, HEAD)]);
    assert_eq!(
        approved_by(&logins(&["alice", " bob "]), &snap, Mode::Automatic),
        Check::Holds("Approved by Bob".into())
    );
}

#[test]
fn approved_by_blocks_naming_who_can_approve() {
    let snap = pr(vec![review("carol", Approved, HEAD)]);
    assert_eq!(
        approved_by(&logins(&["alice", "bob"]), &snap, Mode::Ask),
        Check::Unmet(Reason::blocked(
            Id::ApprovedBy,
            "",
            "Needs an approval from alice or bob"
        ))
    );
}

#[test]
fn approved_by_says_when_the_approval_was_of_an_older_commit() {
    let snap = pr(vec![review("alice", Approved, OLD)]);
    assert_eq!(
        approved_by(&logins(&["alice", "bob"]), &snap, Mode::Automatic),
        Check::Unmet(Reason::blocked(
            Id::ApprovedBy,
            "alice",
            "Needs an approval from alice or bob: alice approved an older commit"
        ))
    );
    assert_eq!(
        approved_by(&logins(&["alice", "bob"]), &snap, Mode::Ask),
        Check::Holds("Approved by alice".into())
    );
}

#[test]
fn approved_by_ignores_a_dismissed_approval() {
    let snap = pr(vec![
        review("alice", Approved, HEAD),
        review("alice", Dismissed, HEAD),
    ]);
    assert!(matches!(
        approved_by(&logins(&["alice"]), &snap, Mode::Ask),
        Check::Unmet(_)
    ));
}

#[test]
fn approved_by_with_no_logins_blocks() {
    let snap = pr(vec![review("alice", Approved, HEAD)]);
    assert_eq!(
        approved_by(&[], &snap, Mode::Ask),
        Check::Unmet(Reason::blocked(
            Id::ApprovedBy,
            "",
            "No approvers are listed"
        ))
    );
}

#[test]
fn unresolved_threads_wait_until_read() {
    assert_eq!(
        no_unresolved_threads(&Snapshot::default()),
        Check::Unmet(Reason::waiting(
            Id::NoUnresolvedThreads,
            "",
            "Review threads not read yet"
        ))
    );
}

#[test]
fn unresolved_threads_block() {
    let snap = |n| Snapshot {
        unresolved_threads: Some(n),
        ..Snapshot::default()
    };
    assert_eq!(
        no_unresolved_threads(&snap(0)),
        Check::Holds("No unresolved review threads".into())
    );
    assert_eq!(
        no_unresolved_threads(&snap(1)),
        Check::Unmet(Reason::blocked(
            Id::NoUnresolvedThreads,
            "1",
            "1 unresolved review thread"
        ))
    );
    assert_eq!(
        no_unresolved_threads(&snap(2)),
        Check::Unmet(Reason::blocked(
            Id::NoUnresolvedThreads,
            "2",
            "2 unresolved review threads"
        ))
    );
}

#[test]
fn all_files_reviewed_follows_the_viewers_unread_files() {
    assert_eq!(
        all_files_reviewed(&viewer(Some(0), None)),
        Check::Holds("You viewed every file".into())
    );
    assert_eq!(
        all_files_reviewed(&viewer(Some(3), None)),
        Check::Unmet(Reason::blocked(Id::AllFilesReviewed, "3", "3 files unread"))
    );
    assert_eq!(
        all_files_reviewed(&viewer(Some(1), None)),
        Check::Unmet(Reason::blocked(Id::AllFilesReviewed, "1", "1 file unread"))
    );
}

#[test]
fn all_files_reviewed_waits_without_a_viewer_or_their_progress() {
    let waiting = Check::Unmet(Reason::waiting(
        Id::AllFilesReviewed,
        "",
        "Your viewed files not read yet",
    ));
    assert_eq!(all_files_reviewed(&Snapshot::default()), waiting);
    assert_eq!(all_files_reviewed(&viewer(None, Some(0))), waiting);
}

#[test]
fn no_unpublished_comments_follows_the_viewers_drafts() {
    assert_eq!(
        no_unpublished_comments(&viewer(None, Some(0))),
        Check::Holds("No unpublished comments".into())
    );
    assert_eq!(
        no_unpublished_comments(&viewer(None, Some(2))),
        Check::Unmet(Reason::blocked(
            Id::NoUnpublishedComments,
            "2",
            "2 unpublished comments"
        ))
    );
    assert_eq!(
        no_unpublished_comments(&viewer(None, Some(1))),
        Check::Unmet(Reason::blocked(
            Id::NoUnpublishedComments,
            "1",
            "1 unpublished comment"
        ))
    );
}

#[test]
fn no_unpublished_comments_waits_without_a_viewer_or_their_drafts() {
    let waiting = Check::Unmet(Reason::waiting(
        Id::NoUnpublishedComments,
        "",
        "Your drafted comments not read yet",
    ));
    assert_eq!(no_unpublished_comments(&Snapshot::default()), waiting);
    assert_eq!(no_unpublished_comments(&viewer(Some(0), None)), waiting);
}

#[test]
fn an_approval_from_a_reviewer_without_write_access_never_counts() {
    let mut drive_by = review("sam", ReviewState::Approved, HEAD);
    drive_by.can_write = false;
    let snap = pr(vec![drive_by]);
    for mode in [Mode::Automatic, Mode::Ask] {
        assert!(
            matches!(approvals(1, &snap, mode), Check::Unmet(_)),
            "{mode:?}"
        );
        assert!(
            matches!(approved_by(&logins(&["sam"]), &snap, mode), Check::Unmet(_)),
            "{mode:?}"
        );
    }
}

#[test]
fn an_approval_whose_commit_is_gone_counts_only_in_ask_me_rules() {
    let snap = pr(vec![review("alice", Approved, "")]);
    assert!(matches!(approvals(1, &snap, Mode::Ask), Check::Holds(_)));
    assert!(matches!(
        approvals(1, &snap, Mode::Automatic),
        Check::Unmet(_)
    ));
}
