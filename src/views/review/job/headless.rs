//! The parts of a guide job that need no UI state: the request, its record, reading the
//! harness's answer and storing it with the doors. The guide page runs them around its own
//! phases; an automation runs them in one go on a worker thread with [`guide`], and reads a
//! pull request for a review tool with [`tools_setup`].
use std::sync::atomic::{AtomicBool, Ordering};

use slice_core::harness;
use slice_core::job::{JobError, JobErrorKind, JobOutput, JobRequest, Policy};

use super::gather::{PrChange, gather_pr};
use super::{Gathered, LIMIT_SECS, Owned, Runner, explain, tools_runner, unix_now};
use crate::guide::{DoorKind, Guide, TestsMode, format};
use crate::jobs::{JobKind, JobRecord, JobStatus, Store, Trigger};
use crate::local::{Backend, Location};

/// Everything a headless job on one pull request needs, copied from `State` beforehand.
pub(crate) struct Inputs {
    /// The connected inbox's checkout.
    pub location: Location,
    pub change: PrChange,
    /// The guide settings: read the coding tool's plan, standing instructions and test placement.
    pub read_plan: bool,
    pub instructions: String,
    pub tests: TestsMode,
    pub runner: Runner,
    /// This computer's harness tools.
    pub tools: harness::Tools,
    pub store: Option<Store>,
}

/// The harness request for `g`: what the summary card says will be sent.
pub(super) fn request(g: &Gathered) -> JobRequest {
    let o = &g.outgoing;
    let policy = if matches!(g.subject, Owned::PullRequest { .. }) {
        Policy::ReadOnlyPr
    } else {
        Policy::ReadOnly
    };
    JobRequest {
        harness: o.harness,
        model: o.model.clone(),
        effort: o.effort.clone(),
        cwd: g.cwd.clone(),
        prompt: o.prompt.clone(),
        schema: Some(format::schema()),
        policy,
        limit_secs: LIMIT_SECS,
    }
}

/// A Running record of `g`'s guide job, started by `trigger`: stored by [`close`] once it ends.
pub(super) fn record(g: &Gathered, trigger: Trigger) -> JobRecord {
    JobRecord {
        revision: g.revision.clone(),
        kind: JobKind::Guide,
        trigger,
        status: JobStatus::Running,
        started: unix_now(),
        finished: None,
        key: g.key.clone(),
        change_key: g.change_key.clone(),
        result: None,
    }
}

/// The guide in the harness's answer, checked against the files that were sent.
pub(super) fn parse(g: &Gathered, result: Result<JobOutput, JobError>) -> Result<Guide, JobError> {
    let o = &g.outgoing;
    let valid: Vec<String> = o
        .changed
        .iter()
        .filter(|p| !o.skipped.contains(p))
        .cloned()
        .collect();
    result.and_then(|out| {
        format::parse(
            out.structured.as_ref(),
            &out.text,
            &valid,
            &o.skipped,
            o.tests,
        )
        .map_err(|message| JobError {
            kind: JobErrorKind::InvalidOutput,
            message,
        })
    })
}

/// Records how the job ended: Done with the guide, Cancelled or Failed. A run that wrote no
/// guide never replaces one the revision already has, so a cancelled or failed Regenerate
/// keeps the last guide.
pub(super) fn close(store: &Store, mut record: JobRecord, outcome: &Result<Guide, JobError>) {
    if outcome.is_err()
        && store
            .get(&record.revision, JobKind::Guide)
            .is_some_and(|r| r.status == JobStatus::Done)
    {
        return;
    }
    record.finished = Some(unix_now());
    match outcome {
        Ok(guide) => {
            record.status = JobStatus::Done;
            record.result = serde_json::to_value(guide).ok();
        }
        Err(e) if e.kind == JobErrorKind::Cancelled => record.status = JobStatus::Cancelled,
        Err(e) => record.status = JobStatus::Failed(e.message.clone()),
    }
    let _ = store.put(&record);
}

/// Each chapter's assessed door, in order.
pub(super) fn assessed(guide: &Guide) -> Vec<Option<DoorKind>> {
    guide
        .sections
        .iter()
        .map(|c| c.door.as_ref().map(|d| d.kind))
        .collect()
}

/// A pull request guide's doors, kept for the head it was written for.
pub(super) fn store_doors(store: &Store, subject: &Owned, guide: &Guide) {
    if let Owned::PullRequest {
        number,
        head,
        declared,
        ..
    } = subject
    {
        let _ = store.set_doors(*number, head, *declared, &assessed(guide));
    }
}

/// Writes the guide of `i.change` with `i.runner`, blocking until it is written or `cancel` is
/// set, and records it with `trigger`. A guide already written for the same request, the pull
/// request's title and description included, is used as it is. `Ok`: each chapter's assessed
/// door. `Err`: why, in the guide page's words.
pub(crate) fn guide(
    i: Inputs,
    trigger: &Trigger,
    cancel: &AtomicBool,
) -> Result<Vec<Option<DoorKind>>, JobError> {
    let failed = |message: String| JobError {
        kind: JobErrorKind::Failed,
        message,
    };
    let backend = i.location.backend();
    let (place, harness) = (i.runner.place.clone(), i.runner.harness);
    let mut g = gather_pr(
        i.location,
        i.change,
        i.read_plan,
        i.instructions,
        i.tests,
        i.runner,
        i.store.clone(),
    )
    .map_err(failed)?;
    if let Some(guide) = g.cached.take().filter(|_| !g.older_words()) {
        if let Some(store) = &i.store {
            store_doors(store, &g.subject, &guide);
        }
        return Ok(assessed(&guide));
    }
    if g.outgoing.files.is_empty() {
        return Err(failed(super::ONLY_SKIPPED.into()));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(JobError {
            kind: JobErrorKind::Cancelled,
            message: "The guide was cancelled.".into(),
        });
    }
    let record = record(&g, trigger.clone());
    let result = backend
        .connect()
        .map_err(failed)
        .and_then(|()| backend.job(&i.tools, request(&g), cancel, |_| {}));
    let outcome = parse(&g, result);
    if let Some(store) = &i.store {
        close(store, record, &outcome);
        if let Ok(guide) = &outcome {
            store_doors(store, &g.subject, guide);
        }
    }
    outcome.as_ref().map(assessed).map_err(|e| JobError {
        kind: e.kind,
        message: explain(e, &place, harness),
    })
}

/// The change a review tool runs on, read the way a guide reads it.
pub(super) fn setup_of(
    g: Gathered,
    backend: Backend,
    tools: harness::Tools,
    runner: &Runner,
    store: Option<Store>,
    sensitive: Vec<String>,
) -> crate::ai::Setup {
    let subject = match g.subject {
        Owned::LocalChanges { branch } => crate::ai::Subject::LocalChanges { branch },
        Owned::Branch { branch, base } => crate::ai::Subject::Branch { branch, base },
        Owned::PullRequest {
            number,
            title,
            body,
            head,
            base,
            ..
        } => crate::ai::Subject::PullRequest {
            number,
            title,
            body,
            head,
            base,
        },
    };
    crate::ai::Setup {
        backend,
        tools,
        cwd: g.cwd,
        revision: g.revision,
        subject,
        files: g.files,
        context: g.context,
        instructions: g.instructions,
        runner: tools_runner(runner),
        store,
        sensitive,
    }
}

/// [`setup_of`] pull request `i.change`, read on this thread.
pub(crate) fn tools_setup(i: Inputs, sensitive: Vec<String>) -> Result<crate::ai::Setup, String> {
    let backend = i.location.backend();
    let runner = i.runner.clone();
    let g = gather_pr(
        i.location,
        i.change,
        i.read_plan,
        i.instructions,
        i.tests,
        i.runner,
        i.store.clone(),
    )?;
    Ok(setup_of(g, backend, i.tools, &runner, i.store, sensitive))
}
