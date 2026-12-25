//! Headless scenes for the live merge queue (`app::SCENES`, `auto-merge-live-*`). Scenes can't read GitHub, so they
//! fill [`MergeQueue`] by hand: snapshots made here, judged by the real `rules::decide` against a parsed rules file,
//! so every reason reads as it will on screen.

use crate::merge_app::Reading;
use crate::merge_queue::{Entry, MergeQueue, MergeState, Merging};
use crate::state::{Route, State};
use slice_core::merge_app::{AppName, Entry as LogEntry, Event, Pause, Pauser, Service, Status};
use slice_core::rules::{
    self, Changed, CheckKind, CheckState, CommitCheck, Condition, MergeRule, Mergeable, Method,
    Mode, ParseOptions, PrState, Review, ReviewDecision, ReviewState, RulesFile, Snapshot, Viewer,
};
use std::time::Instant;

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
        suite: String::new(),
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
    let settings = rules::SettingsFile::Missing.or_device(Vec::new());
    let entries = snapshots()
        .into_iter()
        .map(|(number, snap)| Entry {
            number,
            decision: rules::decide(&file, &settings, &personal, &snap),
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

// --- The merge App (`auto-merge-live-app-*`) ---

/// The scenes' server clock, Unix seconds.
pub(crate) const NOW: i64 = SINCE + 3_600;

/// The App serving `acme`, set up on `devbox`.
pub(crate) fn set_up() -> crate::merge_app::SetUp {
    crate::merge_app::SetUp {
        owner: "acme".into(),
        app: AppName::parse("slice-merge-acme").unwrap(),
        app_id: 101,
        host: crate::remote::Host::parse("devbox").unwrap(),
        replaced_by: None,
    }
}

/// What `status --json` says for the scenes' App: running, polled 12 s ago, nothing paused.
pub(crate) fn status() -> Status {
    Status {
        app: set_up().app,
        app_id: 101,
        version: crate::merge_app::VERSION.into(),
        build: None,
        service: Service::Running,
        interval_secs: 60,
        last_poll: Some(NOW - 12),
        last_error: None,
        pause: Pause::default(),
        linger: Some(true),
        now: NOW,
    }
}

/// A read that has just answered.
pub(crate) fn read<T>(value: T) -> Reading<T> {
    Reading::Read {
        value,
        at: Instant::now(),
        again: false,
    }
}

/// The mixed queue, with the App serving `acme` and its status reading `status`.
pub(crate) fn with_app(s: &mut State, status: Option<Reading<Status>>) {
    mix(s);
    let app = set_up();
    s.merge_apps.status.clear();
    if let Some(status) = status {
        s.merge_apps.status.insert(app.app.clone(), status);
    }
    s.merge_apps.list = vec![app];
}

/// The App runs and polled 12 s ago.
pub(crate) fn app_running(s: &mut State) {
    with_app(s, Some(read(status())));
}

/// The App's service is stopped; its last poll was 25 minutes ago and failed.
pub(crate) fn app_stopped(s: &mut State) {
    let mut st = status();
    st.service = Service::Stopped;
    st.last_poll = Some(NOW - 1_500);
    st.last_error = Some("GitHub's rate limit is used up until 14:05.".into());
    with_app(s, Some(read(st)));
}

/// kk paused acme/slice 5 minutes ago.
pub(crate) fn app_paused(s: &mut State) {
    let mut st = status();
    st.pause.repos.insert(
        "acme/slice".into(),
        Pauser {
            by: "kk".into(),
            at: NOW - 300,
            keep_updating_branches: false,
        },
    );
    with_app(s, Some(read(st)));
}

/// kk paused acme/slice 5 minutes ago and kept branch updates on; the switch for the next pause is on too.
pub(crate) fn app_paused_updating(s: &mut State) {
    let mut st = status();
    st.pause.repos.insert(
        "acme/slice".into(),
        Pauser {
            by: "kk".into(),
            at: NOW - 300,
            keep_updating_branches: true,
        },
    );
    with_app(s, Some(read(st)));
    s.merge_apps.keep_updating_branches.insert(set_up().app);
}

/// The App runs an older version than this Slice's: its version in gold and Upgrade.
pub(crate) fn app_upgrade(s: &mut State) {
    let st = Status {
        version: "0.0.9".into(),
        ..status()
    };
    with_app(s, Some(read(st)));
}

/// The upgrade is on its way to the server.
pub(crate) fn app_upgrading(s: &mut State) {
    app_upgrade(s);
    s.merge_apps.upgrading = Some(set_up().app);
}

/// No App serves `acme`: the quiet Set up merge App link.
pub(crate) fn app_none(s: &mut State) {
    mix(s);
    s.merge_apps.list.clear();
}

/// The App's decision log for acme/slice, oldest first, as `log` prints it.
pub(crate) fn log() -> Vec<LogEntry> {
    let e = |ago: i64, pr: Option<u64>, event: Event| LogEntry {
        at: NOW - ago,
        repo: "acme/slice".into(),
        pr,
        head: pr.map(|n| format!("{n}aa0c3f9e")),
        event,
    };
    let text = |s: &str| s.to_owned();
    vec![
        e(
            7_200,
            Some(1479),
            Event::Verdict {
                verdict: text("waiting"),
                rule: Some(text("Reviewed changes")),
                reasons: vec![text("Waiting for ci / test to finish")],
            },
        ),
        e(
            5_400,
            Some(1475),
            Event::UpdateBranch {
                outcome: text("requested"),
                message: String::new(),
            },
        ),
        e(
            3_000,
            Some(1490),
            Event::Verdict {
                verdict: text("ready"),
                rule: Some(text("Docs")),
                reasons: vec![],
            },
        ),
        e(
            2_940,
            Some(1490),
            Event::Merge {
                method: text("squash"),
                outcome: text("merged"),
                message: String::new(),
                met: vec![
                    text("Required checks passed"),
                    text("No changes requested"),
                    text("Only touches docs/** or **/*.md"),
                ],
            },
        ),
        e(1_800, None, Event::Pause { by: text("kk") }),
        e(1_500, None, Event::Resume { by: text("kk") }),
        e(
            600,
            Some(1471),
            Event::Merge {
                method: text("squash"),
                outcome: text("refused"),
                message: text(
                    "Pull request is not mergeable: the base branch has conflicting changes.",
                ),
                met: Vec::new(),
            },
        ),
        e(
            40,
            None,
            Event::Error {
                message: text("GitHub answered 502 Bad Gateway. Trying again next poll."),
            },
        ),
    ]
}

/// The History panel open on the App's log.
pub(crate) fn app_log(s: &mut State) {
    app_running(s);
    open_log(s);
}

/// The fullest App line: an older App to upgrade, with the History panel open beside the queue.
#[cfg(test)]
pub(crate) fn app_upgrade_log(s: &mut State) {
    app_upgrade(s);
    open_log(s);
}

/// The History panel open on [`log`].
fn open_log(s: &mut State) {
    s.merge_apps
        .logs
        .insert((set_up().app, "acme/slice".into()), read(log()));
    s.prs_ui.auto_merge.live.show_log(true);
}

// --- Personal Jev (`auto-merge-live-jev-*`) ---

/// The viewer's personal rule that asks Jev, beside [`personal`]'s.
fn jev_rule() -> MergeRule {
    let statement = |s: &str, at_least: f64| rules::JevStatement {
        statement: s.into(),
        bound: rules::Bound::AtLeast(rules::Score(at_least)),
    };
    MergeRule {
        name: "Check it with Jev".into(),
        mode: Mode::Ask,
        merge_method: Method::Squash,
        approvals: 0,
        conditions: vec![Condition::Jev(vec![
            statement("keeps card numbers out of logs", 0.8),
            statement("retries a failed refund at most once", 0.7),
        ])],
    }
}

/// The queue with [`jev_rule`] too, its two statements in `states` on every pull request, and #1482 expanded.
fn jev(s: &mut State, states: [rules::JevState; 2]) {
    jev_under(s, RULES, states);
}

/// [`jev`] under the rules file `yaml`.
fn jev_under(s: &mut State, yaml: &str, states: [rules::JevState; 2]) {
    let file = file(Some(yaml));
    let rule = jev_rule();
    let statements = match &rule.conditions[0] {
        Condition::Jev(list) => list.clone(),
        _ => unreachable!("the rule is one Jev condition"),
    };
    let mut personal = personal();
    personal.push(rule.clone());
    let settings = rules::SettingsFile::Missing.or_device(Vec::new());
    let entries = snapshots()
        .into_iter()
        .map(|(number, mut snap)| {
            snap.jev = statements
                .iter()
                .zip(states.clone())
                .map(|(s, state)| rules::JevResult {
                    statement: s.statement.clone(),
                    state,
                })
                .collect();
            Entry {
                number,
                decision: rules::decide(&file, &settings, &personal, &snap),
                snap,
            }
        })
        .collect();
    connected(
        s,
        MergeQueue {
            file: Some(file),
            entries,
            jev_rules: vec![(rule.name, statements)],
            ..MergeQueue::default()
        },
    );
    s.prs_ui.auto_merge.live.expand(1482);
}

fn scored(chunk: &str, score: f64) -> rules::JevState {
    rules::JevState::Scored(vec![rules::ChunkScore {
        chunk: chunk.into(),
        score,
    }])
}

/// Slice scored both statements: one met, one under its minimum.
pub(crate) fn jev_scored(s: &mut State) {
    jev(
        s,
        [
            scored("src/refunds/ledger.rs:41-88", 0.94),
            scored("src/refunds/api.rs:12-30", 0.41),
        ],
    );
}

/// No Jev key is connected: the step waits with a link to Settings.
pub(crate) fn jev_no_key(s: &mut State) {
    let none = || rules::JevState::Unavailable(crate::merge_queue::JEV_NO_KEY.into());
    jev(s, [none(), none()]);
}

/// Jev turned the key down.
pub(crate) fn jev_refused(s: &mut State) {
    let refused = || rules::JevState::Unavailable(crate::jev::REFUSED.into());
    jev(s, [refused(), refused()]);
}

/// Slice is asking Jev.
pub(crate) fn jev_running(s: &mut State) {
    jev(s, [rules::JevState::Pending, rules::JevState::Pending]);
}

/// The shared rule Reviewed changes names the first statement, so on #1482 the merge App scored it and Slice the
/// other: the App's line is marked, and Re-run stays for Slice's.
pub(crate) fn jev_app(s: &mut State) {
    let yaml = RULES.replace(
        "      no_unresolved_threads: true\n",
        "      no_unresolved_threads: true\n      jev:\n        - { statement: \"keeps card numbers out of logs\", at_least: 0.8 }\n",
    );
    jev_under(
        s,
        &yaml,
        [
            scored("src/refunds/ledger.rs:41-88", 0.94),
            scored("src/refunds/api.rs:12-30", 0.83),
        ],
    );
}

/// Both statements scored under their minimums.
#[cfg(test)]
pub(crate) fn jev_both_fail(s: &mut State) {
    jev(
        s,
        [
            scored("src/refunds/ledger.rs:41-88", 0.5),
            scored("src/refunds/api.rs:12-30", 0.41),
        ],
    );
}
