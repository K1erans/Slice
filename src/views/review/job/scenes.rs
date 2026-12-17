//! Scenes of a real target's guide page (`app::SCENES`): no Tx, no repository, the state directly.
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};

use slice_core::context::RepoContext;
use slice_core::harness::Harness;
use slice_core::job::{JobError, JobErrorKind};

use super::gather::{content_hash, key_of, prepare};
use super::{
    Blocked, Gathered, HERE, Owned, Phase, Runner, Running, Session, engine_label, explain,
};
use crate::guide::{RealGuide, ReviewTarget, doors};
use crate::jobs::Revision;
use crate::remote::Host;
use crate::state::*;

fn scene_gathered(s: &State, runner: &Runner) -> Gathered {
    let files: Vec<FileDiff> = s
        .changes
        .iter()
        .map(|c| c.diff.clone())
        .chain([FileDiff::new("Cargo.lock", "@@ -1 +1 @@\n-a\n+b\n")])
        .collect();
    let context = RepoContext {
        glossary: Some("Ledger: the record of money moved.".into()),
        generated: Vec::new(),
        plan: None,
    };
    let subject = Owned::LocalChanges {
        branch: s.branch().name.clone(),
    };
    let instructions = String::new();
    let outgoing = prepare(&subject, &files, &context, &instructions, runner);
    Gathered {
        revision: Revision::LocalChanges {
            hash: content_hash(&files),
        },
        key: key_of(&outgoing),
        files,
        subject,
        context,
        instructions,
        read_plan: false,
        outgoing,
        cwd: PathBuf::from("/"),
        cached: None,
        by: None,
    }
}

fn scene(s: &mut State, runner: Runner, phase: impl FnOnce(&State, &Runner) -> Phase) {
    s.route = Route::Review;
    s.review = None;
    let phase = phase(s, &runner);
    s.review_ui.real = Some(Session {
        target: ReviewTarget::LocalChanges,
        shown: true,
        runner,
        now: 0.0,
        snapshot: None,
        phase,
    });
}

fn claude_here() -> Runner {
    Runner {
        harness: Harness::Claude,
        model: Some("sonnet".into()),
        effort: None,
        place: HERE.into(),
        blocked: None,
    }
}

pub fn scene_summary(s: &mut State) {
    scene(s, claude_here(), |s, r| {
        Phase::Idle(Box::new(scene_gathered(s, r)))
    });
}

pub fn scene_running(s: &mut State) {
    scene(s, claude_here(), |s, r| {
        let (send, events) = mpsc::channel();
        // A scene's job never answers: keep its channel open.
        std::mem::forget(send);
        Phase::Running(Box::new(Running {
            gathered: Box::new(scene_gathered(s, r)),
            started: -72.0,
            last_step: -42.0,
            progress: [
                "Bash: git diff --stat",
                "Read: src/ledger/refund.rs",
                "Grep: RefundError",
                "Read: src/http/routes.rs",
                "Bash: git log --oneline -5",
                "Read: tests/refund_test.rs",
                "Read: src/ledger/mod.rs",
            ]
            .map(String::from)
            .to_vec(),
            runner: r.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            events,
            record: None,
        }))
    });
}

pub fn scene_error(s: &mut State) {
    scene(s, claude_here(), |s, r| {
        let e = JobError {
            kind: JobErrorKind::Limited,
            message: String::new(),
        };
        let message = explain(&e, &r.place, r.harness);
        Phase::Failed(
            Box::new(scene_gathered(s, r)),
            JobError {
                kind: e.kind,
                message,
            },
        )
    });
}

pub fn scene_host_signin(s: &mut State) {
    let host = Host::parse("devbox").expect("a host name");
    let runner = Runner {
        harness: Harness::Codex,
        model: None,
        effort: None,
        place: "devbox".into(),
        blocked: Some(Blocked::HostSignedOut {
            host,
            harness: Harness::Codex,
        }),
    };
    scene(s, runner, |s, r| {
        Phase::Idle(Box::new(scene_gathered(s, r)))
    });
}

/// A connected pull request's real guide, ready: the frame in the connected inbox's shell.
pub fn scene_pr_ready(s: &mut State) {
    crate::views::pull_requests::scene_live_list(s);
    super::super::dialogs::ready_1482(s);
    let Some((title, body, base)) = s
        .github
        .live
        .as_ref()
        .and_then(|l| l.prs.iter().find(|p| p.number == 1482))
        .map(|p| (p.title.clone(), p.body.clone(), p.base.clone()))
    else {
        return;
    };
    let runner = claude_here();
    let mut gathered = scene_gathered(s, &runner);
    let head = "abc123".to_owned();
    let declared = doors::declared(&body);
    gathered.subject = Owned::PullRequest {
        number: 1482,
        title,
        body,
        head: head.clone(),
        base,
        declared,
    };
    gathered.revision = Revision::PullRequest { number: 1482, head };
    let Some(r) = s.review.as_mut() else { return };
    gathered.files = r.files.clone();
    r.carry_over.clear();
    r.round_at.clear();
    r.stack = None;
    r.engine = engine_label(runner.harness, runner.model.as_deref());
    r.real = Some(RealGuide {
        harness: runner.harness,
        model: runner.model.clone(),
        place: runner.place.clone(),
        revision: gathered.revision.clone(),
        skipped: Vec::new(),
        declared,
    });
    s.review_ui.real = Some(Session {
        target: ReviewTarget::PullRequest(1482),
        shown: true,
        runner,
        now: 0.0,
        snapshot: None,
        phase: Phase::Ready(Box::new(gathered)),
    });
}
