//! One tool run off the UI thread: its passes as one-turn AI jobs (AI review's specialists in parallel), progress
//! lines on a channel, a cancel flag, and the outcome stored in the jobs store under the tool's kind.
//!
//! Dropping a [`Run`] cancels it: every harness it started is stopped within moments.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use slice_core::job::{JobError, JobErrorKind, JobOutput, JobRequest};

use super::patch::Lines;
use super::{Finding, Outcome, Plan, Report, Setup, Source, Specialist, Tool, parse, prompt};
use crate::jobs::{self, JobRecord, JobStatus, Store};

/// One pass's hard limit. The job module stops the harness and says so.
pub const PASS_LIMIT_SECS: u64 = 10 * 60;

pub enum Update {
    /// One line: "<pass>: <what the harness is doing>", or a pass finishing.
    Progress(String),
    /// Always the last update.
    Done(Result<Outcome, JobError>),
}

pub struct Run {
    cancel: Arc<AtomicBool>,
    updates: mpsc::Receiver<Update>,
    done: bool,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Run {
    /// Starts `plan` (made by [`super::prepare`] from `setup`) on its own thread. Ask AI is [`super::Ask`].
    pub fn start(setup: Setup, plan: Plan) -> Run {
        let cancel = Arc::new(AtomicBool::new(false));
        let (send, updates) = mpsc::channel();
        let flag = cancel.clone();
        thread::spawn(move || {
            let outcome = work(&setup, &plan, &flag, &send);
            let _ = send.send(Update::Done(outcome));
        });
        Run {
            cancel,
            updates,
            done: false,
        }
    }

    /// Everything that happened since the last poll, without waiting.
    pub fn poll(&mut self) -> Vec<Update> {
        let mut out = Vec::new();
        while !self.done {
            match self.updates.try_recv() {
                Ok(update) => {
                    self.done = matches!(update, Update::Done(_));
                    out.push(update);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.done = true;
                    out.push(Update::Done(Err(failed("The job stopped unexpectedly."))));
                }
            }
        }
        out
    }

    /// Stops every pass; `Done` with a cancelled error follows.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn is_done(&self) -> bool {
        self.done
    }
}

fn failed(message: &str) -> JobError {
    JobError {
        kind: JobErrorKind::Failed,
        message: message.into(),
    }
}

fn cancelled() -> JobError {
    JobError {
        kind: JobErrorKind::Cancelled,
        message: "The job was cancelled.".into(),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Runs the tool and records how it ended: Done with the outcome (the target's latest round), Failed or Cancelled.
fn work(
    setup: &Setup,
    plan: &Plan,
    cancel: &AtomicBool,
    send: &mpsc::Sender<Update>,
) -> Result<Outcome, JobError> {
    let Some(kind) = plan.tool.kind() else {
        return Err(failed("Ask AI runs as a conversation."));
    };
    let o = &plan.outgoing;
    // Recorded when the job ends: until then the revision's last result stays its own.
    let record = JobRecord {
        revision: setup.revision.clone(),
        kind,
        trigger: plan.trigger.clone(),
        status: JobStatus::Running,
        started: unix_now(),
        finished: None,
        key: jobs::cache_key(
            o.harness,
            o.model.as_deref(),
            o.effort.as_deref(),
            &o.prompt,
            SCHEMA_VERSION,
        ),
        change_key: String::new(),
        result: None,
    };
    let outcome = setup
        .backend
        .connect()
        .map_err(|m| failed(&m))
        .and_then(|()| match plan.tool {
            Tool::Review => review(setup, plan, cancel, send),
            Tool::Custom => custom(setup, plan, cancel, send),
            Tool::Tour => tour(setup, plan, cancel, send),
            Tool::Semantic => semantic(setup, plan, cancel, send),
            Tool::Ask => unreachable!("checked above"),
        })
        .map_err(|e| {
            if cancel.load(Ordering::Acquire) {
                cancelled()
            } else {
                e
            }
        });
    if let Some(store) = &setup.store {
        close(store, record, &outcome);
    }
    outcome
}

/// Records how the job ended. A run that produced nothing never replaces a result the revision already has, so
/// a cancelled, failed or dropped re-run keeps the last finished one.
fn close(store: &Store, mut record: JobRecord, outcome: &Result<Outcome, JobError>) {
    if outcome.is_err()
        && store
            .get(&record.revision, record.kind)
            .is_some_and(|r| r.status == JobStatus::Done)
    {
        return;
    }
    record.finished = Some(unix_now());
    match outcome {
        Ok(o) => {
            record.status = JobStatus::Done;
            record.result = serde_json::to_value(o).ok();
        }
        Err(e) if e.kind == JobErrorKind::Cancelled => record.status = JobStatus::Cancelled,
        Err(e) => record.status = JobStatus::Failed(e.message.clone()),
    }
    let _ = store.put_latest(&record);
}

/// Part of a tool record's key: bump it when a brief, schema or check changes.
pub const SCHEMA_VERSION: u32 = 1;

/// One one-turn pass, its progress lines named after it.
fn pass(
    setup: &Setup,
    name: &str,
    prompt: String,
    schema: Value,
    cancel: &AtomicBool,
    send: &mpsc::Sender<Update>,
) -> Result<JobOutput, JobError> {
    let r = &setup.runner;
    let request = JobRequest {
        harness: r.harness,
        model: r.model.clone(),
        effort: r.effort.clone(),
        cwd: setup.cwd.clone(),
        prompt,
        schema: Some(schema),
        policy: setup.policy(),
        limit_secs: PASS_LIMIT_SECS,
    };
    setup.backend.job(&setup.tools, request, cancel, |line| {
        let _ = send.send(Update::Progress(format!("{name}: {line}")));
    })
}

fn invalid(name: &str) -> JobError {
    JobError {
        kind: JobErrorKind::InvalidOutput,
        message: format!("{name} did not return a usable answer."),
    }
}

fn source(setup: &Setup, reviewer: &str) -> Source {
    Source {
        harness: setup.runner.harness,
        model: setup.runner.model.clone(),
        reviewer: reviewer.into(),
    }
}

fn lines(setup: &Setup, plan: &Plan) -> Lines {
    Lines::new(&setup.files, &plan.outgoing.skipped)
}

fn previous(plan: &Plan) -> &[Finding] {
    plan.previous.as_ref().map_or(&[], |r| &r.findings)
}

/// The report of this round: the fresh findings merged with the last round's, most severe first.
fn report(
    setup: &Setup,
    plan: &Plan,
    fresh: Vec<Finding>,
    reviewers: Vec<String>,
    dropped: u32,
) -> Outcome {
    let mut findings = super::rereview(previous(plan), fresh, &setup.files);
    // Blocking first, then Should fix, then Nit; the reviewers' order within each.
    findings.sort_by_key(|f| crate::guide::Severity::ALL.iter().position(|s| *s == f.severity));
    Outcome::Report(Report {
        findings,
        reviewers,
        round: plan.previous.as_ref().map_or(1, |r| r.round + 1),
        dropped,
    })
}

fn say(send: &mpsc::Sender<Update>, line: String) {
    let _ = send.send(Update::Progress(line));
}

fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// AI review: the specialists in parallel, then the judge on what they found.
fn review(
    setup: &Setup,
    plan: &Plan,
    cancel: &AtomicBool,
    send: &mpsc::Sender<Update>,
) -> Result<Outcome, JobError> {
    let context = &plan.outgoing.prompt;
    let lines = lines(setup, plan);
    let specialists = super::review_specialists(setup, &plan.outgoing);
    let answers: Vec<(Specialist, Result<JobOutput, JobError>)> = thread::scope(|scope| {
        let running: Vec<_> = specialists
            .iter()
            .map(|&s| {
                let prompt = prompt::review(prompt::specialist(s), previous(plan), context);
                let send = send.clone();
                let schema = prompt::findings_schema(false, false);
                scope.spawn(move || (s, pass(setup, s.name(), prompt, schema, cancel, &send)))
            })
            .collect();
        running
            .into_iter()
            .map(|h| h.join().expect("a pass thread does not panic"))
            .collect()
    });
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled());
    }
    let mut candidates: Vec<Finding> = Vec::new();
    let mut reviewers: Vec<String> = Vec::new();
    let mut dropped = 0;
    let mut first_error = None;
    for (s, answer) in answers {
        let name = s.name();
        let parsed =
            answer.and_then(|out| parse::object(&out, "findings").ok_or_else(|| invalid(name)));
        match parsed {
            Ok(raw) => {
                let (found, lost) = parse::findings(&raw, &lines, |_| Some(source(setup, name)));
                say(send, format!("{name}: {}", count(found.len(), "finding")));
                dropped += lost;
                reviewers.push(name.into());
                for f in found {
                    if !candidates.iter().any(|c| c.id == f.id) {
                        candidates.push(f);
                    }
                }
            }
            Err(e) => {
                say(send, format!("{name} failed: {}", e.message));
                first_error.get_or_insert(e);
            }
        }
    }
    if reviewers.is_empty() {
        return Err(first_error.unwrap_or_else(|| failed("No reviewer answered.")));
    }
    if candidates.is_empty() {
        return Ok(report(setup, plan, Vec::new(), reviewers, dropped));
    }
    let listed: Vec<Value> = candidates
        .iter()
        .enumerate()
        .map(|(i, f)| {
            json!({
                "id": format!("c{}", i + 1),
                "reviewer": f.source.reviewer,
                "file": f.file, "start": f.start, "end": f.end,
                "severity": parse::severity_word(f.severity),
                "title": f.title, "body": f.body,
            })
        })
        .collect();
    let judged = pass(
        setup,
        prompt::JUDGE,
        prompt::judge(&Value::from(listed), previous(plan), context),
        prompt::findings_schema(false, true),
        cancel,
        send,
    )
    .and_then(|out| parse::object(&out, "findings").ok_or_else(|| invalid(prompt::JUDGE)));
    let fresh = match judged {
        Ok(raw) => {
            // A judged finding keeps the reviewer of the first candidate it came from; one from nowhere goes.
            let from = |item: &Value| {
                item.get("from")?
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_str)
                    .find_map(|id| {
                        let n: usize = id.trim().strip_prefix('c')?.parse().ok()?;
                        candidates.get(n.checked_sub(1)?).map(|c| c.source.clone())
                    })
            };
            let (kept, lost) = parse::findings(&raw, &lines, from);
            dropped += lost;
            say(
                send,
                format!(
                    "{}: kept {} of {}",
                    prompt::JUDGE,
                    kept.len(),
                    candidates.len()
                ),
            );
            kept
        }
        Err(_) if cancel.load(Ordering::Acquire) => return Err(cancelled()),
        Err(e) => {
            say(
                send,
                format!(
                    "{} failed: {} Showing every reviewer's findings.",
                    prompt::JUDGE,
                    e.message
                ),
            );
            candidates
        }
    };
    Ok(report(setup, plan, fresh, reviewers, dropped))
}

/// Custom review: one pass with the reviewer's rules.
fn custom(
    setup: &Setup,
    plan: &Plan,
    cancel: &AtomicBool,
    send: &mpsc::Sender<Update>,
) -> Result<Outcome, JobError> {
    if plan.rules.is_empty() {
        return Err(failed("Add a rule for this repository first."));
    }
    let name = "Rules";
    let out = pass(
        setup,
        name,
        prompt::custom(previous(plan), &plan.outgoing.prompt),
        prompt::findings_schema(true, false),
        cancel,
        send,
    )?;
    let raw = parse::object(&out, "findings").ok_or_else(|| invalid(name))?;
    let lines = lines(setup, plan);
    let (found, dropped) = parse::findings(&raw, &lines, |item| {
        let n = item.get("rule")?.as_u64()? as usize;
        let rule = plan.rules.get(n.checked_sub(1)?)?;
        Some(source(setup, &super::rules::reviewer(rule)))
    });
    say(send, format!("{name}: {}", count(found.len(), "finding")));
    let reviewers = plan
        .rules
        .iter()
        .map(|r| super::rules::reviewer(r))
        .collect();
    Ok(report(setup, plan, found, reviewers, dropped))
}

fn tour(
    setup: &Setup,
    plan: &Plan,
    cancel: &AtomicBool,
    send: &mpsc::Sender<Update>,
) -> Result<Outcome, JobError> {
    let name = Tool::Tour.name();
    let out = pass(
        setup,
        name,
        prompt::tour(&plan.outgoing.prompt),
        prompt::tour_schema(),
        cancel,
        send,
    )?;
    let raw = parse::object(&out, "stops").ok_or_else(|| invalid(name))?;
    let (stops, dropped) = parse::stops(&raw, &lines(setup, plan));
    if dropped > 0 {
        say(
            send,
            format!(
                "{name}: left out {} outside the change",
                count(dropped as usize, "stop")
            ),
        );
    }
    if stops.is_empty() {
        return Err(JobError {
            kind: JobErrorKind::InvalidOutput,
            message: "The tour had no stops inside the change.".into(),
        });
    }
    Ok(Outcome::Tour(stops))
}

fn semantic(
    setup: &Setup,
    plan: &Plan,
    cancel: &AtomicBool,
    send: &mpsc::Sender<Update>,
) -> Result<Outcome, JobError> {
    let name = Tool::Semantic.name();
    let out = pass(
        setup,
        name,
        prompt::semantic(&plan.outgoing.prompt),
        prompt::semantic_schema(),
        cancel,
        send,
    )?;
    let raw = parse::object(&out, "changes").ok_or_else(|| invalid(name))?;
    let (changes, dropped) = parse::changes(&raw, &lines(setup, plan));
    if dropped > 0 {
        say(
            send,
            format!(
                "{name}: left out {} outside the change",
                count(dropped as usize, "change")
            ),
        );
    }
    // An empty list is an answer (a pure refactor); a list that was all outside the change is not.
    if changes.is_empty() && dropped > 0 {
        return Err(JobError {
            kind: JobErrorKind::InvalidOutput,
            message: "Every semantic change pointed outside the change.".into(),
        });
    }
    Ok(Outcome::Semantic(changes))
}
