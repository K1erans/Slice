//! Scenes of the real review tools (`app::SCENES`, `prs-tools-real-*`): the state directly, no
//! job, no repository. The pull request scenes use the inbox's live-scene fixture.
use super::real::{self, Panel};
use super::*;
use crate::ai::{self, Finding, Outcome, Report, Source, Tool, Turn};
use crate::guide::{ReviewTarget, Severity};
use crate::views::diff::model::parsed;
use slice_core::harness::Harness;

/// A connected PR #1482 on its Review tools tab, with `method` chosen.
fn live_panel(s: &mut State, method: Method) -> &mut Panel {
    let prs = crate::mock::pull_requests();
    super::super::workspace::scene_live(s, prs, 1482);
    s.prs_ui.tab = PrTab::Tools;
    let files = super::super::progress::pr(s, 1482)
        .map(|p| p.files.clone())
        .unwrap_or_default();
    let p = real::scene_panel(s, ReviewTarget::PullRequest(1482), files);
    p.method = method;
    p
}

/// The first new-side line of `file`, for findings that sit inside its patch.
fn first_line(file: &FileDiff) -> u32 {
    parsed(file)
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .find(|l| l.old.is_none())
        .and_then(|l| l.new)
        .unwrap_or(1)
}

fn finding(
    file: &FileDiff,
    severity: Severity,
    reviewer: &str,
    title: &str,
    body: &str,
    state: ai::State,
) -> Finding {
    let start = first_line(file);
    Finding {
        id: ai::finding_id(&file.path, title, ""),
        file: file.path.clone(),
        start,
        end: start + 1,
        severity,
        title: title.into(),
        body: body.into(),
        source: Source {
            harness: Harness::Claude,
            model: Some("sonnet".into()),
            reviewer: reviewer.into(),
        },
        anchor: String::new(),
        state,
    }
}

fn report(files: &[FileDiff]) -> Report {
    let at = |i: usize| &files[i.min(files.len() - 1)];
    Report {
        findings: vec![
            finding(
                at(1),
                Severity::Blocking,
                "Security",
                "Two refunds can share a retry key",
                "The key is built from the payment and the amount, so two refunds of the same amount collide. Add the refund's own id.",
                ai::State::Open,
            ),
            finding(
                at(0),
                Severity::ShouldFix,
                "Code quality",
                "The receipt is not checked before the event",
                "A failed ledger call still reaches the publish step. Return early when the receipt is missing.",
                ai::State::Queued,
            ),
            finding(
                at(3),
                Severity::Nit,
                "Code quality",
                "Name the batch size",
                "A named constant says why the backfill sends fifty at a time.",
                ai::State::Dismissed,
            ),
        ],
        reviewers: vec!["Code quality".into(), "Security".into()],
        round: 1,
        dropped: 1,
    }
}

/// Review tools on a connected pull request: the summary card, running, findings, an error, Ask
/// AI; and on the review page of local changes.
pub fn summary(s: &mut State) {
    live_panel(s, Method::Ai);
}

pub fn running(s: &mut State) {
    let p = live_panel(s, Method::Ai);
    real::scene_running(
        p,
        Tool::Review,
        &[
            "Code quality: Read: src/refunds/service.ts",
            "Security: Read: src/ledger/client.ts",
            "Security: Bash: git diff --stat",
            "Code quality: done",
        ],
    );
}

pub fn findings(s: &mut State) {
    let p = live_panel(s, Method::Ai);
    let files = p.setup().map(|x| x.files.clone()).unwrap_or_default();
    let r = report(&files);
    let open = r.findings[0].id.clone();
    real::scene_result(p, Tool::Review, Outcome::Report(r));
    let slot = &mut p.slots[real::slot_of(Tool::Review)];
    slot.show_dismissed = true;
    slot.expanded = Some(open);
}

pub fn error(s: &mut State) {
    let p = live_panel(s, Method::Ai);
    real::scene_failed(
        p,
        Tool::Review,
        "Claude Code is busy or over its usage limit, so it stopped before it finished AI review. Try again in a minute.".into(),
    );
}

pub fn ask(s: &mut State) {
    let p = live_panel(s, Method::Ask);
    real::scene_turns(
        p,
        vec![
            Turn {
                question: "Where is the risk?".into(),
                selection: None,
                answer: Some("The retry key is built from the payment and the amount. Two refunds of the same amount on one payment get the same key, so the ledger treats the second as a retry.".into()),
            },
            Turn {
                question: "Which test would catch it?".into(),
                selection: None,
                answer: Some("Book two refunds of the same amount on one payment, then retry the second. The ledger should hold two refunds.".into()),
            },
        ],
    );
}

/// Review tools on the review page of local changes, with a finding queued to send.
pub fn local(s: &mut State) {
    s.local.target = Some(crate::local::Target {
        root: "/srv/app".into(),
        branch: "main".into(),
        head: "0123456789abcdef".into(),
        remote: None,
        upstream: None,
        stamp: String::new(),
        local_stamp: String::new(),
        detached: false,
    });
    let files: Vec<FileDiff> = s.changes.iter().map(|c| c.diff.clone()).collect();
    let p = real::scene_panel(s, ReviewTarget::LocalChanges, files.clone());
    if !files.is_empty() {
        real::scene_result(p, Tool::Review, Outcome::Report(report(&files)));
    }
    s.review_ui.tools = Some(ReviewTarget::LocalChanges);
    s.route = Route::Review;
}
