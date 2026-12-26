//! One automation action on one pull request head, run to completion on a worker thread. Touches no UI state: the
//! review page, the tools panels and the Send dialog are left alone, so an automatic job never disturbs what the
//! reviewer is looking at.
//!
//! A job builds the same inputs the review page and the tools panel build (the same prompt, schema and cache key for
//! the same engine), so what an automation writes is what those pages find in the store afterwards.

use super::eval::overall;
use super::store::Outcome;
use super::{Action, Engine, Job};
use crate::ai::{self, Tool};
use crate::connectors::{self, Connector, Feedback, Opener, Place};
use crate::github::Repo;
use crate::guide::{DoorKind, GuideSettings};
use crate::jobs::{JobStatus, Revision, Store, Trigger};
use crate::state::{PullRequest, State};
use crate::views::review::job::{self, Inputs, PrChange, Runner};
use slice_core::harness;
use slice_core::job::JobErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Everything an action needs, copied from `State` on the UI thread so the worker never reads it.
#[derive(Clone)]
pub struct Ctx {
    /// The connected repository.
    pub repo: Repo,
    /// The repository's job results store. `None`: no config folder, nothing is recorded.
    pub store: Option<Store>,
    /// This computer's harness tools.
    tools: harness::Tools,
    /// The preferred harness with its saved model and effort, and where it runs.
    preferred: Runner,
    /// Each harness's saved model and effort, and the guide's standing instructions.
    guide: GuideSettings,
    /// The repository's Custom review rules.
    rules: Vec<String>,
    /// The repository's sensitive-path globs (risk tier).
    sensitive: Vec<String>,
    connectors: Vec<Connector>,
    /// Where the connector send log is kept. `None`: nowhere, so nothing is known to be sent already.
    connectors_dir: Option<PathBuf>,
    opener: Opener,
}

impl Ctx {
    /// The sensitive paths the review tools' specialists read the risk tier with.
    #[cfg(test)]
    pub(crate) fn sensitive(&self) -> &[String] {
        &self.sensitive
    }
}

/// One pull request at one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub pr: u32,
    pub head: String,
}

const NEW_COMMITS: &str = "New commits on the pull request";
const CANCELLED: &str = "Cancelled";

/// The context for the connected inbox. `Err`: why no automatic job can run now ("Connect the pull request inbox").
pub fn context(s: &State) -> Result<Ctx, String> {
    let live = s
        .github
        .live
        .as_ref()
        .ok_or("Connect the pull request inbox.")?;
    Ok(Ctx {
        repo: live.repo.clone(),
        store: job::pr_store(s),
        tools: job::this_computer_tools(s),
        preferred: job::runner(s),
        guide: s.settings.guide.clone(),
        rules: ai::Rules::open(&live.repo.location).list().to_vec(),
        sensitive: crate::merge_queue::review_settings(s).sensitive,
        connectors: s.connectors.list.clone(),
        connectors_dir: s.connectors.dir.clone(),
        opener: s.connectors.opener.clone().unwrap_or_else(Opener::system),
    })
}

/// Runs `action` on `target`, blocking until it finishes or `cancel` is set. Reads the pull request at
/// `target.head` first: if GitHub's head moved on, returns `Cancelled("New commits on the pull request")` without
/// running. A job action records its job in the store with `trigger`. `SendFindings` sends the latest AI review or
/// Custom review findings stored for `target` and records the send in the connector log; `PublishDoor` publishes the
/// door assessed for `target`.
pub fn run(
    ctx: &Ctx,
    target: &Target,
    action: &Action,
    trigger: &Trigger,
    cancel: &AtomicBool,
) -> Outcome {
    let (pr, head) = match ctx.repo.detail(target.pr) {
        Ok(read) => read,
        Err(e) => return Outcome::Failed(e),
    };
    if head != target.head {
        return Outcome::Cancelled(NEW_COMMITS.into());
    }
    if cancel.load(Ordering::Acquire) {
        return Outcome::Cancelled(CANCELLED.into());
    }
    match action {
        Action::Run { job, engine } => {
            let inputs = inputs(ctx, &pr, head, runner(ctx, engine.as_ref()));
            match job {
                Job::Guide => guide(inputs, trigger, cancel),
                Job::AiReview => review(ctx, inputs, Tool::Review, trigger, cancel),
                Job::CustomReview => review(ctx, inputs, Tool::Custom, trigger, cancel),
            }
        }
        Action::SendFindings { connector } => send(ctx, target, &pr, connector, cancel),
        Action::PublishDoor => publish(ctx, target),
    }
}

/// `engine`, its `None` fields filled with that harness's saved choice; the preferred runner when `None`.
fn runner(ctx: &Ctx, engine: Option<&Engine>) -> Runner {
    let Some(e) = engine else {
        return ctx.preferred.clone();
    };
    let saved = ctx.guide.choice(e.harness);
    Runner {
        harness: e.harness,
        model: e.model.clone().or_else(|| saved.model.clone()),
        effort: e.effort.clone().or_else(|| saved.effort.clone()),
        place: ctx.preferred.place.clone(),
        blocked: None,
    }
}

fn inputs(ctx: &Ctx, pr: &PullRequest, head: String, runner: Runner) -> Inputs {
    Inputs {
        location: ctx.repo.location.clone(),
        change: PrChange::of(pr, head),
        read_plan: ctx.guide.read_plan,
        instructions: ctx.guide.instructions.clone(),
        tests: ctx.guide.tests,
        runner,
        tools: ctx.tools.clone(),
        store: ctx.store.clone(),
    }
}

fn door_name(door: DoorKind) -> &'static str {
    match door {
        DoorKind::OneWay => "One-way door",
        DoorKind::TwoWay => "Two-way door",
    }
}

fn guide(inputs: Inputs, trigger: &Trigger, cancel: &AtomicBool) -> Outcome {
    match job::headless_guide(inputs, trigger, cancel) {
        Ok(assessed) => Outcome::Done(
            overall(&assessed)
                .map_or("No door assessed", door_name)
                .into(),
        ),
        Err(e) if e.kind == JobErrorKind::Cancelled => Outcome::Cancelled(CANCELLED.into()),
        Err(e) if e.message == job::ONLY_SKIPPED => Outcome::Skipped(e.message),
        Err(e) => Outcome::Failed(e.message),
    }
}

/// AI review or Custom review, run as the tools panel runs it.
fn review(
    ctx: &Ctx,
    inputs: Inputs,
    tool: Tool,
    trigger: &Trigger,
    cancel: &AtomicBool,
) -> Outcome {
    let setup = match job::tools_setup(inputs, ctx.sensitive.clone()) {
        Ok(setup) => setup,
        Err(e) => return Outcome::Failed(e),
    };
    let mut plan = ai::prepare(&setup, tool, &ctx.rules);
    if tool == Tool::Custom && plan.rules.is_empty() {
        return Outcome::Skipped("No Custom review rules for this repository".into());
    }
    plan.trigger = trigger.clone();
    let (place, harness) = (setup.runner.place.clone(), setup.runner.harness);
    let mut run = ai::Run::start(setup, plan);
    loop {
        for update in run.poll() {
            let ai::Update::Done(result) = update else {
                continue;
            };
            return match result {
                Ok(outcome) => Outcome::Done(findings(&outcome)),
                Err(e) if e.kind == JobErrorKind::Cancelled => Outcome::Cancelled(CANCELLED.into()),
                Err(e) => Outcome::Failed(job::explain_for(&e, &place, harness, Some(tool.name()))),
            };
        }
        if cancel.load(Ordering::Acquire) {
            run.cancel();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// "3 findings", "1 finding": the findings not dismissed.
fn findings(outcome: &ai::Outcome) -> String {
    let n = match outcome {
        ai::Outcome::Report(r) => r
            .findings
            .iter()
            .filter(|f| f.state != ai::State::Dismissed)
            .count(),
        _ => 0,
    };
    format!("{n} finding{}", if n == 1 { "" } else { "s" })
}

/// The newest finished AI review or Custom review of `revision` itself.
fn latest_report(store: &Store, revision: &Revision) -> Option<(Tool, ai::Report)> {
    [Tool::Review, Tool::Custom]
        .into_iter()
        .filter_map(|tool| {
            let record = store
                .get(revision, tool.kind()?)
                .filter(|r| r.status == JobStatus::Done)?;
            let finished = record.finished;
            match serde_json::from_value(record.result?).ok()? {
                ai::Outcome::Report(report) => Some((finished, tool, report)),
                _ => None,
            }
        })
        .max_by_key(|(finished, ..)| *finished)
        .map(|(_, tool, report)| (tool, report))
}

/// Sends the open findings of `target`'s latest review that haven't reached `connector` yet.
fn send(
    ctx: &Ctx,
    target: &Target,
    pr: &PullRequest,
    connector: &str,
    cancel: &AtomicBool,
) -> Outcome {
    let Some(c) = ctx
        .connectors
        .iter()
        .find(|c| c.id == connector)
        .or_else(|| {
            ctx.connectors
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(connector))
        })
    else {
        return Outcome::Failed(
            "That connector no longer exists. Pick another in the automation.".into(),
        );
    };
    let revision = Revision::PullRequest {
        number: target.pr,
        head: target.head.clone(),
    };
    let Some((tool, report)) = ctx
        .store
        .as_ref()
        .and_then(|store| latest_report(store, &revision))
    else {
        return Outcome::Skipped("No findings to send".into());
    };
    let items: Vec<connectors::Item> = report
        .findings
        .iter()
        .filter(|f| f.state != ai::State::Dismissed)
        .map(connectors::finding_item)
        .collect();
    if items.is_empty() {
        return Outcome::Skipped("No findings to send".into());
    }
    let log = match ctx.connectors_dir.as_deref() {
        Some(dir) => match connectors::load_log(dir) {
            Ok(log) => log,
            Err(reason) => return Outcome::Failed(reason),
        },
        None => connectors::Log::default(),
    };
    let place = Place {
        location: ctx.repo.location.clone(),
        branch: pr.head_ref.clone(),
        pr: Some(target.pr),
    };
    let scope = place.scope();
    let fresh: Vec<connectors::Item> = items
        .into_iter()
        .filter(|item| log.already_sent(&c.id, &c.command, &scope, std::slice::from_ref(item)) == 0)
        .collect();
    if fresh.is_empty() {
        return Outcome::Skipped(format!("Already sent to {}", c.name));
    }
    let feedback = Feedback {
        title: format!("{} findings", tool.name()),
        target: format!("Pull request #{} in {}", target.pr, ctx.repo.name),
        items: fresh,
        place: place.clone(),
    };
    let prompt = connectors::markdown(&feedback);
    let backend = place.location.backend();
    let outcome = connectors::deliver(c, &place, &prompt, &ctx.opener, &backend, cancel);
    if let Some(dir) = &ctx.connectors_dir {
        connectors::record_sent(dir, c, &feedback, outcome.clone());
    }
    match outcome {
        connectors::Outcome::Sent { .. } => Outcome::Done(format!("Sent to {}", c.name)),
        connectors::Outcome::Opened => Outcome::Done(format!("Opened in {}", c.name)),
        connectors::Outcome::Failed { reason, .. } => Outcome::Failed(reason),
    }
}

/// The assessed door of `target` as a commit status.
fn publish(ctx: &Ctx, target: &Target) -> Outcome {
    let door = ctx
        .store
        .as_ref()
        .and_then(|store| store.assessed_doors(target.pr, &target.head))
        .and_then(|assessed| overall(&assessed));
    let Some(door) = door else {
        return Outcome::Skipped("No assessed door yet".into());
    };
    let description = door_name(door);
    match ctx
        .repo
        .set_status(&target.head, "Slice / door", "success", description)
    {
        Ok(()) => Outcome::Done(format!("Published {}", description.to_lowercase())),
        Err(e) => Outcome::Failed(e),
    }
}
