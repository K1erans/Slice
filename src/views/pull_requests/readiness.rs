//! Merge readiness for live PRs: GitHub's verdict gates Merge, and a strip under the detail
//! tabs says why, with the review decision, unresolved threads and the checks.
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::state::{
    Check, ChecksState, MergeStatus, PrState, PullRequest, ReviewDecision, State, Thread,
};
use crate::theme::{colors, size, ty};
use crate::{icons, ui};

/// How the Merge button looks under a verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Merge {
    /// Teal, the next action.
    Primary,
    /// Enabled but neutral.
    Enabled,
    Disabled,
}

/// The verdict's colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Ready,
    Warning,
    Blocked,
    Waiting,
}

/// GitHub's merge verdict for one PR, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gate {
    pub merge: Merge,
    pub tone: Tone,
    pub text: String,
}

/// The gate for a live PR; `None` for demo PRs, which carry no readiness.
pub fn gate(p: &PullRequest) -> Option<Gate> {
    let r = p.readiness.as_ref()?;
    let (merge, tone, text) = match r.status {
        MergeStatus::Clean => (Merge::Primary, Tone::Ready, "Ready to merge".into()),
        MergeStatus::Unstable => {
            let failed = names(&p.check_runs, |c| {
                !c.required && c.state == ChecksState::Failing
            });
            let text = match failed.len() {
                0 => "Ready to merge, but a check failed".into(),
                1 => format!("Optional check {} failed", failed[0]),
                _ => format!("Optional checks {} failed", failed.join(", ")),
            };
            (Merge::Enabled, Tone::Warning, text)
        }
        MergeStatus::Blocked => (Merge::Disabled, Tone::Blocked, blockers(p, r.decision)),
        MergeStatus::Behind => (
            Merge::Disabled,
            Tone::Waiting,
            format!("Behind {}, update the branch on GitHub", p.base),
        ),
        MergeStatus::Dirty => (
            Merge::Disabled,
            Tone::Blocked,
            format!("Conflicts with {}", p.base),
        ),
        MergeStatus::Draft => (
            Merge::Disabled,
            Tone::Waiting,
            "Draft, mark ready first".into(),
        ),
        MergeStatus::Unknown => (Merge::Disabled, Tone::Waiting, "Checking…".into()),
    };
    Some(Gate { merge, tone, text })
}

/// What a BLOCKED PR is missing, as far as Slice can tell.
fn blockers(p: &PullRequest, decision: Option<ReviewDecision>) -> String {
    let mut why = Vec::new();
    match decision {
        Some(ReviewDecision::ReviewRequired) => why.push("Approval required".to_owned()),
        Some(ReviewDecision::ChangesRequested) => why.push("Changes requested".to_owned()),
        _ => {}
    }
    match unresolved(&p.threads) {
        0 => {}
        1 => why.push("1 unresolved thread".into()),
        n => why.push(format!("{n} unresolved threads")),
    }
    for (state, verb) in [
        (ChecksState::Failing, "failed"),
        (ChecksState::Pending, "pending"),
    ] {
        let checks = names(&p.check_runs, |c| c.required && c.state == state);
        if !checks.is_empty() {
            let noun = if checks.len() == 1 { "check" } else { "checks" };
            why.push(format!("Required {noun} {} {verb}", checks.join(", ")));
        }
    }
    if why.is_empty() {
        return "Blocked by branch protection".into();
    }
    why.join(" · ")
}

fn names(checks: &[Check], keep: impl Fn(&Check) -> bool) -> Vec<&str> {
    checks
        .iter()
        .filter(|c| keep(c))
        .map(|c| c.name.as_str())
        .collect()
}

fn unresolved(threads: &[Thread]) -> usize {
    threads.iter().filter(|t| !t.resolved).count()
}

/// "2 passed, 1 failed", or "No checks reported".
fn summary(checks: &[Check]) -> String {
    let count = |state| checks.iter().filter(|c| c.state == state).count();
    let parts: Vec<_> = [
        (ChecksState::Passing, "passed"),
        (ChecksState::Failing, "failed"),
        (ChecksState::Pending, "pending"),
    ]
    .into_iter()
    .filter_map(|(state, word)| {
        Some(count(state))
            .filter(|&n| n > 0)
            .map(|n| format!("{n} {word}"))
    })
    .collect();
    if parts.is_empty() {
        "No checks reported".into()
    } else {
        parts.join(", ")
    }
}

fn decision(r: &crate::state::Readiness) -> Option<String> {
    let by = |verb: &str, who: &[String]| {
        if who.is_empty() {
            verb.to_owned()
        } else {
            format!("{verb} by {}", who.join(", "))
        }
    };
    Some(match r.decision? {
        ReviewDecision::Approved => by("Approved", &r.approved_by),
        ReviewDecision::ChangesRequested => by("Changes requested", &r.changes_by),
        ReviewDecision::ReviewRequired => "Review required".into(),
    })
}

/// The strip's facts beside the verdict: the review decision and unresolved threads, minus
/// what a Blocked verdict already names.
fn facts(p: &PullRequest, r: &crate::state::Readiness) -> Vec<String> {
    let named = r.status == MergeStatus::Blocked;
    let decision = decision(r).filter(|_| {
        !(named
            && matches!(
                r.decision,
                Some(ReviewDecision::ReviewRequired | ReviewDecision::ChangesRequested)
            ))
    });
    let threads = match unresolved(&p.threads) {
        _ if named => None,
        0 => None,
        1 => Some("1 unresolved thread".to_owned()),
        n => Some(format!("{n} unresolved threads")),
    };
    decision.into_iter().chain(threads).collect()
}

/// The readiness strip under the detail tabs: the verdict, then compact facts; the checks
/// summary opens the per-check list in place. Live open PRs only.
pub(super) fn strip(s: &State, p: &PullRequest, k: &Kit) -> Option<El> {
    if !matches!(p.state, PrState::Open | PrState::Draft) {
        return None;
    }
    let g = gate(p)?;
    let r = p.readiness.as_ref()?;
    let m = colors();
    let narrow = s.prs_ui.detail_width > 0.0 && s.prs_ui.detail_width < 680.0;
    let (icon, color) = match g.tone {
        Tone::Ready => (&icons::CIRCLE_CHECK, m.success),
        Tone::Warning => (&icons::CIRCLE_ALERT, m.warning),
        Tone::Blocked => (&icons::CIRCLE_X, m.danger),
        Tone::Waiting => (&icons::CIRCLE_DOT, m.fg_muted),
    };
    let ink = if g.tone == Tone::Waiting {
        m.fg_muted
    } else {
        m.fg
    };
    let verdict = row()
        .gap(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .child(ui::icon(icon, color))
        .child(
            text(g.text.clone())
                .key("prs/readiness/verdict")
                .font(ty::LABEL_MEDIUM)
                .color(ink)
                .truncate()
                .help(g.text.clone())
                .shrink()
                .min_w(0.0),
        );
    let fact = |t: String| {
        text(t)
            .font(ty::META)
            .color(m.fg_muted)
            .truncate()
            .shrink()
            .min_w(0.0)
    };
    let open = s.github.checks_open;
    let toggle = Button::new(summary(&p.check_runs))
        .icon(if open {
            &icons::CHEVRON_UP
        } else {
            &icons::CHEVRON_DOWN
        })
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .expanded(open)
        .help(if open { "Hide checks" } else { "Show checks" })
        .on_press(|s: &mut State| s.github.checks_open = !s.github.checks_open)
        .build(k)
        .key("prs/readiness/checks");
    let line = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .flex_wrap()
        .child(verdict)
        .children(facts(p, r).into_iter().map(fact))
        .child(spacer())
        .child(toggle);
    let mut strip = col()
        .key("prs/readiness")
        .w_full()
        .gap(6.0)
        .px(if narrow { 14.0 } else { size::DETAIL_PX })
        .pb(10.0)
        .child(line);
    if open {
        strip = strip.child(list(&p.check_runs, k));
    }
    Some(strip)
}

/// Each check on the head commit; a failed one links to its log.
fn list(checks: &[Check], k: &Kit) -> El {
    let m = colors();
    if checks.is_empty() {
        return text("No checks reported for this commit")
            .key("prs/checks/none")
            .font(ty::LABEL)
            .color(m.fg_muted);
    }
    col()
        .key("prs/checks/list")
        .w_full()
        .gap(2.0)
        .children(checks.iter().enumerate().map(|(i, c)| {
            let details = c
                .url
                .clone()
                .filter(|_| c.state == ChecksState::Failing)
                .map(|url| {
                    Button::new("Details")
                        .icon(&icons::EXTERNAL_LINK)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .help(format!("Open the {} log on GitHub", c.name))
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if tx.open_url(&url).is_err() {
                                s.toast(
                                    "Slice couldn’t open the link. Open the check on GitHub.",
                                    true,
                                    tx,
                                );
                            }
                        })
                        .build(k)
                        .key(format!("prs/check/{i}/details"))
                });
            row()
                .key(format!("prs/check/{i}"))
                .label(c.name.clone())
                .w_full()
                .h(28.0)
                .gap(8.0)
                .center_y()
                .child(super::checks_glyph(c.state, 14.0))
                .child(
                    text(c.name.clone())
                        .font(ty::LABEL)
                        .color(m.fg)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .children(
                    c.required
                        .then(|| text("Required").font(ty::META).color(m.fg_muted)),
                )
                .child(spacer())
                .children(details)
        }))
}

// ----- Headless scenes (`app::SCENES`, fit-tested as `prs-live-*`)

fn check_run(name: &str, state: ChecksState, required: bool) -> Check {
    let url = (state == ChecksState::Failing)
        .then(|| format!("https://github.com/acme/slice/actions/runs/{name}"));
    Check {
        name: name.into(),
        state,
        required,
        url,
    }
}

/// The connected inbox with #1482 selected at `status`, approved by alex unless edited.
fn scene(s: &mut State, status: MergeStatus, edit: impl FnOnce(&mut PullRequest)) {
    let mut prs = crate::mock::pull_requests();
    let states = [
        ChecksState::Passing,
        ChecksState::Failing,
        ChecksState::Pending,
        ChecksState::Unavailable,
    ];
    for (p, checks) in prs.iter_mut().zip(states.into_iter().cycle()) {
        p.head_ref = p.head.clone();
        p.checks = checks;
        p.readiness = Some(crate::state::Readiness {
            status: MergeStatus::Clean,
            decision: Some(ReviewDecision::Approved),
            approved_by: vec![],
            changes_by: vec![],
        });
    }
    let p = &mut prs[0];
    p.state = PrState::Open;
    p.readiness = Some(crate::state::Readiness {
        status,
        decision: Some(ReviewDecision::Approved),
        approved_by: vec!["alex".into()],
        changes_by: vec![],
    });
    p.check_runs = vec![
        check_run("build", ChecksState::Passing, true),
        check_run("test", ChecksState::Passing, true),
    ];
    edit(p);
    super::workspace::scene_live(s, prs, 1482);
}

/// Every check state in the list, and the per-check list open on a PR with one of each.
pub fn scene_checks(s: &mut State) {
    scene(s, MergeStatus::Unstable, |p| {
        p.checks = ChecksState::Failing;
        p.check_runs = vec![
            check_run("build", ChecksState::Passing, true),
            check_run("lint", ChecksState::Failing, false),
            check_run(
                "integration tests (ubuntu-latest, stable)",
                ChecksState::Pending,
                false,
            ),
        ];
    });
    s.github.checks_open = true;
}

pub fn scene_ready(s: &mut State) {
    scene(s, MergeStatus::Clean, |_| {});
}

/// Ready, with every file viewed and no summary typed: Merge is the next action.
pub fn scene_reviewed(s: &mut State) {
    scene(s, MergeStatus::Clean, |_| {});
    let p = super::progress::pr(s, 1482).unwrap();
    let viewed = p
        .files
        .iter()
        .map(|f| (f.path.clone(), String::new()))
        .collect();
    s.prs_ui.records.entry(1482).or_default().viewed = viewed;
}

pub fn scene_unstable(s: &mut State) {
    scene(s, MergeStatus::Unstable, |p| {
        p.checks = ChecksState::Failing;
        p.check_runs
            .push(check_run("lint", ChecksState::Failing, false));
    });
}

/// Approval missing, one unresolved thread and a failing required check.
pub fn scene_blocked(s: &mut State) {
    scene(s, MergeStatus::Blocked, |p| {
        p.checks = ChecksState::Failing;
        let r = p.readiness.as_mut().unwrap();
        r.decision = Some(ReviewDecision::ReviewRequired);
        r.approved_by.clear();
        p.check_runs[0] = check_run("build", ChecksState::Failing, true);
        p.threads = vec![Thread {
            id: "PRRT_1".into(),
            path: "src/lib.rs".into(),
            line: Some(12),
            original_line: Some(12),
            resolved: false,
            outdated: false,
            hunk: String::new(),
            comments: vec![],
        }];
    });
}

pub fn scene_behind(s: &mut State) {
    scene(s, MergeStatus::Behind, |_| {});
}

pub fn scene_conflicts(s: &mut State) {
    scene(s, MergeStatus::Dirty, |_| {});
}

pub fn scene_draft(s: &mut State) {
    scene(s, MergeStatus::Draft, |p| {
        p.state = PrState::Draft;
        p.readiness.as_mut().unwrap().decision = Some(ReviewDecision::ReviewRequired);
    });
}

pub fn scene_checking(s: &mut State) {
    scene(s, MergeStatus::Unknown, |p| {
        p.checks = ChecksState::Pending;
        p.check_runs[1].state = ChecksState::Pending;
    });
}

/// A failed auto-refresh: the toolbar says how old the data is.
pub fn scene_stale(s: &mut State) {
    scene(s, MergeStatus::Clean, |_| {});
    s.github.stale = Some("Last updated 3 min ago".into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Readiness;

    fn check(name: &str, state: ChecksState, required: bool) -> Check {
        Check {
            name: name.into(),
            state,
            required,
            url: None,
        }
    }

    fn pr(status: MergeStatus, decision: Option<ReviewDecision>) -> PullRequest {
        let mut p = crate::mock::pull_requests().remove(0);
        p.base = "trunk".into();
        p.readiness = Some(Readiness {
            status,
            decision,
            approved_by: vec![],
            changes_by: vec![],
        });
        p
    }

    fn thread(resolved: bool) -> Thread {
        Thread {
            id: "PRRT_1".into(),
            path: "a.rs".into(),
            line: Some(1),
            original_line: Some(1),
            resolved,
            outdated: false,
            hunk: String::new(),
            comments: vec![],
        }
    }

    fn verdict(p: &PullRequest) -> (Merge, Tone, String) {
        let g = gate(p).unwrap();
        (g.merge, g.tone, g.text)
    }

    #[test]
    fn demo_prs_have_no_gate() {
        let mut p = pr(MergeStatus::Clean, None);
        p.readiness = None;
        assert_eq!(gate(&p), None);
    }

    #[test]
    fn clean_is_the_teal_next_action() {
        assert_eq!(
            verdict(&pr(MergeStatus::Clean, None)),
            (Merge::Primary, Tone::Ready, "Ready to merge".into())
        );
    }

    #[test]
    fn unstable_stays_enabled_and_names_the_failed_optional_checks() {
        let mut p = pr(MergeStatus::Unstable, None);
        p.check_runs = vec![
            check("build", ChecksState::Passing, true),
            check("lint", ChecksState::Failing, false),
        ];
        assert_eq!(
            verdict(&p),
            (
                Merge::Enabled,
                Tone::Warning,
                "Optional check lint failed".into()
            )
        );
        p.check_runs.push(check("fmt", ChecksState::Failing, false));
        assert_eq!(verdict(&p).2, "Optional checks lint, fmt failed");
        p.check_runs.clear();
        assert_eq!(
            verdict(&p).2,
            "Ready to merge, but a check failed",
            "the list knows no check names"
        );
    }

    #[test]
    fn blocked_names_each_missing_requirement() {
        let p = pr(MergeStatus::Blocked, Some(ReviewDecision::ReviewRequired));
        assert_eq!(
            verdict(&p),
            (Merge::Disabled, Tone::Blocked, "Approval required".into())
        );
        let p = pr(MergeStatus::Blocked, Some(ReviewDecision::ChangesRequested));
        assert_eq!(verdict(&p).2, "Changes requested");

        let mut p = pr(MergeStatus::Blocked, Some(ReviewDecision::Approved));
        p.threads = vec![thread(false), thread(true)];
        assert_eq!(
            verdict(&p).2,
            "1 unresolved thread",
            "resolved threads don't block"
        );
        p.threads.push(thread(false));
        assert_eq!(verdict(&p).2, "2 unresolved threads");

        let mut p = pr(MergeStatus::Blocked, None);
        p.check_runs = vec![
            check("build", ChecksState::Failing, true),
            check("lint", ChecksState::Failing, false),
        ];
        assert_eq!(
            verdict(&p).2,
            "Required check build failed",
            "optional checks don't block"
        );
        p.check_runs = vec![
            check("build", ChecksState::Pending, true),
            check("test", ChecksState::Pending, true),
        ];
        assert_eq!(verdict(&p).2, "Required checks build, test pending");

        let mut p = pr(MergeStatus::Blocked, Some(ReviewDecision::ReviewRequired));
        p.threads = vec![thread(false)];
        p.check_runs = vec![check("build", ChecksState::Failing, true)];
        assert_eq!(
            verdict(&p).2,
            "Approval required · 1 unresolved thread · Required check build failed"
        );
    }

    #[test]
    fn blocked_without_a_known_reason_blames_branch_protection() {
        let mut p = pr(MergeStatus::Blocked, Some(ReviewDecision::Approved));
        p.check_runs = vec![check("build", ChecksState::Passing, true)];
        p.threads = vec![thread(true)];
        assert_eq!(
            verdict(&p),
            (
                Merge::Disabled,
                Tone::Blocked,
                "Blocked by branch protection".into()
            )
        );
    }

    #[test]
    fn behind_names_the_real_base() {
        assert_eq!(
            verdict(&pr(MergeStatus::Behind, None)),
            (
                Merge::Disabled,
                Tone::Waiting,
                "Behind trunk, update the branch on GitHub".into()
            )
        );
    }

    #[test]
    fn conflicts_name_the_real_base() {
        // GitHub's mergeable CONFLICTING arrives as Dirty.
        assert_eq!(
            verdict(&pr(MergeStatus::Dirty, None)),
            (
                Merge::Disabled,
                Tone::Blocked,
                "Conflicts with trunk".into()
            )
        );
    }

    #[test]
    fn drafts_must_be_marked_ready() {
        assert_eq!(
            verdict(&pr(MergeStatus::Draft, None)),
            (
                Merge::Disabled,
                Tone::Waiting,
                "Draft, mark ready first".into()
            )
        );
    }

    #[test]
    fn unknown_is_still_checking() {
        assert_eq!(
            verdict(&pr(MergeStatus::Unknown, None)),
            (Merge::Disabled, Tone::Waiting, "Checking…".into())
        );
    }

    #[test]
    fn checks_summary_counts_each_state_and_says_when_there_are_none() {
        assert_eq!(summary(&[]), "No checks reported");
        let checks = [
            check("a", ChecksState::Passing, false),
            check("b", ChecksState::Passing, false),
            check("c", ChecksState::Failing, true),
            check("d", ChecksState::Pending, false),
        ];
        assert_eq!(summary(&checks), "2 passed, 1 failed, 1 pending");
    }

    #[test]
    fn blocked_facts_skip_what_the_verdict_names() {
        let mut p = pr(MergeStatus::Blocked, Some(ReviewDecision::ReviewRequired));
        p.threads = vec![thread(false)];
        let facts_of = |p: &PullRequest| facts(p, p.readiness.as_ref().unwrap());
        assert_eq!(facts_of(&p), Vec::<String>::new());
        p.readiness.as_mut().unwrap().decision = Some(ReviewDecision::ChangesRequested);
        assert_eq!(facts_of(&p), Vec::<String>::new());

        // Approved isn't in a Blocked verdict, so it stays.
        let r = p.readiness.as_mut().unwrap();
        r.decision = Some(ReviewDecision::Approved);
        r.approved_by = vec!["alex".into()];
        assert_eq!(facts_of(&p), vec!["Approved by alex".to_owned()]);

        // Other states keep both facts: their verdicts name neither.
        let r = p.readiness.as_mut().unwrap();
        r.status = MergeStatus::Dirty;
        r.decision = Some(ReviewDecision::ReviewRequired);
        assert_eq!(
            facts_of(&p),
            vec!["Review required".to_owned(), "1 unresolved thread".into()]
        );
    }

    #[test]
    fn review_decision_names_the_reviewers() {
        let mut r = pr(MergeStatus::Clean, Some(ReviewDecision::Approved))
            .readiness
            .unwrap();
        assert_eq!(decision(&r).as_deref(), Some("Approved"));
        r.approved_by = vec!["alex".into(), "sam".into()];
        assert_eq!(decision(&r).as_deref(), Some("Approved by alex, sam"));
        r.decision = Some(ReviewDecision::ChangesRequested);
        r.changes_by = vec!["kim".into()];
        assert_eq!(decision(&r).as_deref(), Some("Changes requested by kim"));
        r.decision = Some(ReviewDecision::ReviewRequired);
        assert_eq!(decision(&r).as_deref(), Some("Review required"));
        r.decision = None;
        assert_eq!(decision(&r), None);
    }
}
