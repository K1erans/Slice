//! Headless scenes for the live merge queue (`app::SCENES`, `auto-merge-live-*`). Scenes can't read GitHub, so they
//! fill [`MergeQueue`] by hand: snapshots made here, judged by the real `rules::decide` against a parsed rules file,
//! so every reason reads as it will on screen.

use crate::merge_queue::{Entry, MergeQueue, MergeState, Merging};
use crate::state::{Route, State};
use slice_core::rules::{
    self, Changed, CheckKind, CheckState, CommitCheck, Condition, MergeRule, Mergeable, Method,
    Mode, ParseOptions, PrState, Review, ReviewDecision, ReviewState, RulesFile, Snapshot, Viewer,
};

/// The rules file the scenes read.
pub(crate) const RULES: &str = r#"version: 1
rules:
  - name: Docs
    mode: automatic
    approvals: 0
    when:
      only_touches: ["docs/**", "**/*.md"]
      checks_passed: ["ci / test"]
  - name: Reviewed changes
    mode: ask
    approvals: 1
    when:
      lines_under: 400
      checks_passed: ["ci / test"]
      no_unresolved_threads: true
"#;

/// A rules file with a typo on line 6.
pub(crate) const BROKEN: &str =
    "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    approvals: 0\n    whne: {}\n";

/// When the scenes' heads appeared, in Unix seconds.
const SINCE: i64 = 1_766_000_000;

/// The viewer's personal merge rule: read every file before merging.
pub(crate) fn personal() -> Vec<MergeRule> {
    vec![MergeRule {
        name: "Read it myself".into(),
        mode: Mode::Ask,
        merge_method: Method::Squash,
        approvals: 0,
        conditions: vec![Condition::AllFilesReviewed],
    }]
}

fn ci(head: &str, state: CheckState) -> CommitCheck {
    CommitCheck {
        name: "ci / test".into(),
        kind: CheckKind::Run,
        state,
        required: true,
        commit: head.into(),
        poster: None,
        description: String::new(),
        summary: String::new(),
        updated_at: SINCE + 600,
    }
}

fn approval(by: &str, head: &str) -> Review {
    Review {
        author: by.into(),
        state: ReviewState::Approved,
        commit: head.into(),
        body: String::new(),
        can_write: true,
        submitted_at: SINCE + 900,
    }
}

/// An open pull request at `head` by `author`, changing `files`, with every requirement met but the approval.
fn open(author: &str, head: &str, files: &[(&str, usize)]) -> Snapshot {
    Snapshot {
        author: author.into(),
        base: "main".into(),
        head_ref: format!("{author}/work"),
        head: head.into(),
        head_since: Some(SINCE),
        state: PrState::Open,
        files: Some(
            files
                .iter()
                .map(|(path, added)| Changed {
                    path: (*path).into(),
                    added: *added,
                    removed: added / 3,
                })
                .collect(),
        ),
        mergeable: Mergeable::Clean,
        review_decision: Some(ReviewDecision::Approved),
        unresolved_threads: Some(0),
        checks: vec![ci(head, CheckState::Passed)],
        viewer: Some(Viewer {
            login: "you".into(),
            unread_files: Some(0),
            unpublished_comments: Some(0),
        }),
        ..Snapshot::default()
    }
}

/// One snapshot per pull request, newest first: Ready automatic and Ask me, Waiting, Blocked, a draft and one no
/// rule covers.
pub(crate) fn snapshots() -> Vec<(u32, Snapshot)> {
    let docs = open("kk", "1490aa", &[("docs/refunds.md", 40)]);

    let mut unread = open(
        "sam",
        "1488bb",
        &[("src/ledger/retry.rs", 120), ("src/ledger/client.rs", 30)],
    );
    unread.reviews = vec![approval("priya", "1488bb")];
    unread.viewer = Some(Viewer {
        login: "you".into(),
        unread_files: Some(2),
        unpublished_comments: Some(0),
    });

    let mut draft = open("priya", "1486cc", &[("src/ledger/client.rs", 210)]);
    draft.state = PrState::Draft;
    draft.mergeable = Mergeable::Draft;
    draft.review_decision = Some(ReviewDecision::ReviewRequired);
    draft.checks = vec![ci("1486cc", CheckState::Pending)];

    let mut ready = open(
        "priya",
        "1482dd",
        &[("src/refunds/ledger.rs", 180), ("src/refunds/api.rs", 60)],
    );
    ready.reviews = vec![approval("sam", "1482dd")];

    let mut waiting = open("sam", "1479ee", &[("src/refunds/sweeper.rs", 140)]);
    waiting.reviews = vec![approval("kk", "1479ee")];
    waiting.checks = vec![ci("1479ee", CheckState::Pending)];

    let big = open(
        "kk",
        "1475ff",
        &[
            ("src/ledger/config.rs", 620),
            ("src/ledger/timeouts.rs", 310),
        ],
    );

    let mut blocked = open(
        "renovate[bot]",
        "1471ab",
        &[("package.json", 2), ("pnpm-lock.yaml", 40)],
    );
    blocked.mergeable = Mergeable::Dirty;
    blocked.review_decision = Some(ReviewDecision::ReviewRequired);
    blocked.unresolved_threads = Some(2);
    blocked.checks = vec![ci("1471ab", CheckState::Failed)];

    vec![
        (1490, docs),
        (1488, unread),
        (1486, draft),
        (1482, ready),
        (1479, waiting),
        (1475, big),
        (1471, blocked),
    ]
}

/// The inbox's list for the snapshots: the demo pull requests plus three more, for their titles.
fn inbox() -> Vec<crate::state::PullRequest> {
    let mut prs = crate::mock::pull_requests();
    let first = prs[0].clone();
    for (number, title, author) in [
        (1490, "Document the refund states", "kk"),
        (1488, "Retry ledger writes after a timeout", "sam"),
        (1486, "Split the ledger client in two", "priya"),
    ] {
        let mut p = first.clone();
        p.number = number;
        p.title = title.into();
        p.author = author.into();
        prs.push(p);
    }
    prs.sort_by_key(|p| std::cmp::Reverse(p.number));
    prs
}

/// `yaml` parsed as the queue parses it; `None` is no rules file.
pub(crate) fn file(yaml: Option<&str>) -> RulesFile {
    match yaml.map(|y| rules::parse(y, ParseOptions::default())) {
        None => RulesFile::Missing,
        Some(Ok(rules)) => RulesFile::Rules(rules),
        Some(Err(error)) => RulesFile::Broken(error),
    }
}

/// A queue judged from `file` and the scenes' snapshots, as a finished read leaves it.
pub(crate) fn queue(file: RulesFile) -> MergeQueue {
    let personal = personal();
    let entries = snapshots()
        .into_iter()
        .map(|(number, snap)| Entry {
            number,
            decision: rules::decide(&file, &personal, &snap),
            snap,
        })
        .collect();
    MergeQueue {
        file: Some(file),
        entries,
        ..MergeQueue::default()
    }
}

/// A connected `acme/slice` on the merge queue page showing `queue`.
pub(crate) fn connected(s: &mut State, queue: MergeQueue) {
    crate::views::pull_requests::workspace::scene_live(s, inbox(), 1482);
    s.github.live.as_mut().unwrap().merge = queue;
    s.prs_ui.auto_merge.live = Default::default();
    s.route = Route::AutoMerge;
}

/// Ready, Waiting, Blocked and no-rule rows; the draft #1486 expanded; a merge of #1482 that GitHub refused.
pub(crate) fn mix(s: &mut State) {
    let mut q = queue(file(Some(RULES)));
    q.merging = Some(Merging {
        number: 1482,
        state: MergeState::Failed(
            "Head branch was modified. Review and try the merge again.".into(),
        ),
    });
    connected(s, q);
    s.prs_ui.auto_merge.live.expand(1486);
}

/// The repository has no rules file.
pub(crate) fn no_rules(s: &mut State) {
    connected(s, queue(file(None)));
}

/// The rules file has an error on line 6: every pull request is Blocked.
pub(crate) fn broken(s: &mut State) {
    connected(s, queue(file(Some(BROKEN))));
}
