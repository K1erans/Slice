//! Review tools on a real target (a connected pull request, local changes, a branch): each AI
//! tool runs as an AI job through the preferred harness, read-only, on the repository's machine.
//!
//! A panel reads the change once (the way a guide reads it), then each tool goes summary card
//! (what will be sent) → running (progress, Cancel) → results, or an error with Try again. A
//! stored result opens directly; one for an older revision says it is out of date. When the
//! change moves on, an idle panel reads it again. The demo's prototype is in `reviewers` and
//! `explore`; nothing here shows sample text.
use std::thread::JoinHandle;

use slice_core::job::JobErrorKind;

use super::*;
use crate::ai::{self, Outcome, Plan, Setup, Tool};
use crate::guide::{ReviewTarget, Side};
use crate::jobs::Revision;
use crate::local::{Location, Target};
use crate::views::review::job;

/// The tools that run as one job and keep a result, in slot order.
const SLOTS: [Tool; 4] = [Tool::Review, Tool::Custom, Tool::Tour, Tool::Semantic];

/// The review tools of one real target.
pub(crate) struct Panel {
    pub(crate) target: ReviewTarget,
    pub(super) method: Method,
    pub(super) change: Change,
    /// What to do once the change is read again: show a tool's summary card, or run it.
    then: Option<Then>,
    /// The checkout and pull request head the change was read at.
    read_at: (Option<Target>, Option<String>),
    /// The change has moved on since it was read (a run holds off reading it again): every result is out of date.
    moved: bool,
    pub(super) slots: [Slot; 4],
    /// Custom review's rules for this repository, and the editor. Every panel of a repository holds the same list.
    pub(super) rules: Option<ai::Rules>,
    /// The repository `rules` are of.
    rules_at: Option<Location>,
    pub(super) rules_edit: TextEdit,
    pub(super) rules_error: Option<String>,
    pub(super) ask: Option<ai::Ask>,
    /// The revision and runner `ask`'s session was started for.
    ask_for: Option<(Revision, ai::Runner)>,
    /// The conversation so far (a copy of the session's turns).
    pub(super) turns: Vec<ai::Turn>,
    pub(super) question: TextEdit,
    pub(super) selection: Option<ai::Selection>,
    /// When the question being answered was asked, and its latest progress line.
    pub(super) asking: Option<(f64, String)>,
    pub(super) ask_error: Option<String>,
    /// The clock at the last poll (the running page's timer).
    pub(super) now: f64,
    /// A scene's panel: never polled, its runner taken as signed in.
    scene: bool,
}

pub(super) enum Change {
    Unread,
    Reading(JoinHandle<Result<Setup, String>>),
    Failed(String),
    Ready(Box<Setup>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Then {
    Show(Tool),
    Run(Tool),
}

#[derive(Default)]
pub(super) struct Slot {
    pub(super) phase: Phase,
    /// The latest stored result on this target, and the revision it was for.
    pub(super) result: Option<(Revision, Outcome)>,
    /// Who started the job `result` came from, when an automation did ("Started by automation “…”").
    pub(super) by: Option<String>,
    /// Show the summary card even though there is a result (Run again).
    pub(super) summary: bool,
    /// What Run will send, prepared once the change is read.
    pub(super) plan: Option<Plan>,
    pub(super) expanded: Option<String>,
    pub(super) show_dismissed: bool,
    pub(super) stop: usize,
    pub(super) revealed: bool,
    pub(super) visited: Vec<usize>,
    pub(super) open_change: Option<usize>,
}

impl Slot {
    /// Puts `result` on screen. A different result starts its tour, patches and code views
    /// afresh; `fresh` (a run that just finished) always does.
    fn show(&mut self, result: Option<(Revision, Outcome)>, fresh: bool) {
        if fresh || result != self.result {
            self.stop = 0;
            self.revealed = false;
            self.visited.clear();
            self.open_change = None;
            self.expanded = None;
        }
        self.result = result;
    }
}

#[derive(Default)]
pub(super) enum Phase {
    #[default]
    Idle,
    Running(Box<Running>),
    Failed(String),
}

pub(super) struct Running {
    /// `None` only in scenes.
    run: Option<ai::Run>,
    pub(super) started: f64,
    pub(super) last_step: f64,
    pub(super) progress: Vec<String>,
    pub(super) runner: ai::Runner,
    pub(super) files: usize,
}

pub(super) fn slot_of(tool: Tool) -> usize {
    SLOTS.iter().position(|t| *t == tool).unwrap_or(0)
}

pub(super) fn tool_of(method: Method) -> Option<Tool> {
    match method {
        Method::Ai => Some(Tool::Review),
        Method::Custom => Some(Tool::Custom),
        Method::Tour => Some(Tool::Tour),
        Method::Semantic => Some(Tool::Semantic),
        Method::Ask => Some(Tool::Ask),
        Method::Commits | Method::Stack => None,
    }
}

impl Panel {
    fn new(target: ReviewTarget) -> Self {
        Panel {
            target,
            method: Method::Ai,
            change: Change::Unread,
            then: None,
            read_at: (None, None),
            moved: false,
            slots: Default::default(),
            rules: None,
            rules_at: None,
            rules_edit: TextEdit::default(),
            rules_error: None,
            ask: None,
            ask_for: None,
            turns: Vec::new(),
            question: TextEdit::default(),
            selection: None,
            asking: None,
            ask_error: None,
            now: 0.0,
            scene: false,
        }
    }

    pub(super) fn setup(&self) -> Option<&Setup> {
        match &self.change {
            Change::Ready(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn slot(&self, tool: Tool) -> &Slot {
        &self.slots[slot_of(tool)]
    }

    fn slot_mut(&mut self, tool: Tool) -> &mut Slot {
        &mut self.slots[slot_of(tool)]
    }

    fn running(&self) -> bool {
        self.running_tool().is_some()
    }

    /// The tool running now: one runs at a time.
    pub(super) fn running_tool(&self) -> Option<Tool> {
        SLOTS
            .into_iter()
            .zip(&self.slots)
            .find(|(_, s)| matches!(s.phase, Phase::Running(_)))
            .map(|(tool, _)| tool)
    }

    /// The current result of `tool`, and whether it is for an older revision.
    pub(super) fn result(&self, tool: Tool) -> Option<(&Outcome, bool)> {
        let (revision, outcome) = self.slot(tool).result.as_ref()?;
        let old = self.moved || self.setup().is_some_and(|s| s.revision != *revision);
        Some((outcome, old))
    }

    pub(super) fn report(&self, tool: Tool) -> Option<&ai::Report> {
        match self.result(tool)?.0 {
            Outcome::Report(r) => Some(r),
            _ => None,
        }
    }

    /// Open findings, for the method list.
    pub(super) fn count(&self, method: Method) -> usize {
        match method {
            Method::Ask => self.turns.len(),
            m => tool_of(m).and_then(|t| self.report(t)).map_or(0, |r| {
                r.findings
                    .iter()
                    .filter(|f| f.state != ai::State::Dismissed)
                    .count()
            }),
        }
    }
}

/// Why no tool can run now (`None`: they can).
pub(super) fn blocked(s: &State, p: &Panel) -> Option<job::Blocked> {
    if p.scene {
        None
    } else {
        job::runner(s).blocked
    }
}

pub(crate) fn panel<'a>(s: &'a State, target: &ReviewTarget) -> Option<&'a Panel> {
    s.prs_ui.real.iter().find(|p| p.target == *target)
}

pub(super) fn panel_mut<'a>(s: &'a mut State, target: &ReviewTarget) -> Option<&'a mut Panel> {
    s.prs_ui.real.iter_mut().find(|p| p.target == *target)
}

/// The repository `target` lives in.
fn location(s: &State, target: &ReviewTarget) -> Option<Location> {
    match target {
        ReviewTarget::PullRequest(_) => s.github.live.as_ref().map(|l| l.repo.location.clone()),
        _ => s.local.location().cloned(),
    }
}

/// Opens (or keeps) the tools of `target`; the change is read at the next poll.
pub(crate) fn open(s: &mut State, target: ReviewTarget) {
    if panel(s, &target).is_none() {
        s.prs_ui.real.push(Panel::new(target));
    }
}

pub(super) fn choose(s: &mut State, target: &ReviewTarget, method: Method, tx: &mut Tx) {
    if let Some(p) = panel_mut(s, target) {
        p.method = method;
    }
    if matches!(method, Method::Commits | Method::Stack) {
        super::history::ensure(s, target, tx);
    }
}

/// Ask AI about the lines picked in Files changed of a connected pull request.
pub(super) fn ask_about(s: &mut State, d: &LineDraft, tx: &mut Tx) {
    let target = ReviewTarget::PullRequest(d.number);
    let excerpt = super::super::progress::pr(s, d.number)
        .and_then(|p| p.files.iter().find(|f| f.path == d.file))
        .map(|f| super::explore::excerpt(f, d))
        .unwrap_or_default();
    s.prs_ui.tab = PrTab::Tools;
    open(s, target.clone());
    let Some(p) = panel_mut(s, &target) else {
        return;
    };
    p.method = Method::Ask;
    p.selection = Some(ai::Selection {
        file: d.file.clone(),
        side: if d.side == Side::Deletions {
            ai::Side::Old
        } else {
            ai::Side::New
        },
        start: d.start,
        end: d.end,
        excerpt,
    });
    tx.focus("tools/question", false);
}

// ---------------------------------------------------------------------------
// Actions

/// Run on the summary card: starts the tool with what the card shows.
pub(super) fn run(s: &mut State, target: &ReviewTarget, tool: Tool, tx: &mut Tx) {
    if panel(s, target).is_none_or(|p| blocked(s, p).is_some()) {
        return;
    }
    let now = tx.clock();
    let Some(p) = panel_mut(s, target) else {
        return;
    };
    let Some(setup) = p.setup().cloned() else {
        return;
    };
    if p.running() {
        return;
    }
    let rules = p
        .rules
        .as_ref()
        .map(|r| r.list().to_vec())
        .unwrap_or_default();
    let plan = p
        .slot(tool)
        .plan
        .clone()
        .unwrap_or_else(|| ai::prepare(&setup, tool, &rules));
    if tool == Tool::Custom && plan.rules.is_empty() {
        return;
    }
    let runner = setup.runner.clone();
    let files = plan.outgoing.files.len();
    let run = ai::Run::start(setup, plan);
    let slot = p.slot_mut(tool);
    slot.summary = false;
    slot.phase = Phase::Running(Box::new(Running {
        run: Some(run),
        started: now,
        last_step: now,
        progress: Vec::new(),
        runner,
        files,
    }));
    tx.wake_at(now + 0.05);
}

/// Cancel on the running page: the harness is stopped and the summary card comes back.
pub(super) fn cancel(s: &mut State, target: &ReviewTarget, tool: Tool) {
    let Some(p) = panel_mut(s, target) else {
        return;
    };
    let slot = p.slot_mut(tool);
    if let Phase::Running(r) = &slot.phase {
        if let Some(run) = r.run.as_ref().filter(|run| !run.is_done()) {
            run.cancel();
        }
        slot.phase = Phase::Idle;
        slot.summary = true;
    }
}

/// Run again (results) and Try again (an error): read the change again, then show the summary
/// card or run. Ask AI keeps no slot: only the change is read again.
pub(super) fn again(s: &mut State, target: &ReviewTarget, tool: Tool, run_now: bool) {
    let Some(p) = panel_mut(s, target) else {
        return;
    };
    if p.running() {
        return;
    }
    if tool == Tool::Ask {
        p.change = Change::Unread;
        return;
    }
    p.slot_mut(tool).phase = Phase::Idle;
    p.then = Some(if run_now {
        Then::Run(tool)
    } else {
        Then::Show(tool)
    });
    p.change = Change::Unread;
}

/// Back to the last results from the summary card.
pub(super) fn show_results(s: &mut State, target: &ReviewTarget, tool: Tool) {
    if let Some(p) = panel_mut(s, target) {
        p.slot_mut(tool).summary = false;
    }
}

pub(super) fn save_rules(s: &mut State, target: &ReviewTarget) {
    let Some(location) = location(s, target) else {
        return;
    };
    let Some(p) = panel_mut(s, target) else {
        return;
    };
    let lines: Vec<String> = p.rules_edit.text.lines().map(str::to_owned).collect();
    let rules = p.rules.get_or_insert_with(|| ai::Rules::open(&location));
    p.rules_error = rules
        .set(&lines)
        .err()
        .map(|e| format!("The rules could not be saved: {e}"));
    let saved = rules.clone();
    p.rules_at = Some(location.clone());
    // Every panel of the repository holds the saved list, so none shows, sends or saves back an older one. An
    // unsaved edit stays in its editor.
    for p in s
        .prs_ui
        .real
        .iter_mut()
        .filter(|p| p.rules_at.as_ref() == Some(&location))
    {
        let shown = p.rules.as_ref().map(|r| r.list().join("\n"));
        if p.target == *target || p.rules_edit.text.trim() == shown.unwrap_or_default().trim() {
            p.rules_edit = TextEdit::new(saved.list().join("\n"));
        }
        p.rules = Some(saved.clone());
        p.slot_mut(Tool::Custom).plan = None;
    }
}

/// Custom review's rules for `location` as an open panel holds them.
fn rules_of(s: &State, location: &Location) -> Option<ai::Rules> {
    s.prs_ui
        .real
        .iter()
        .find(|p| p.rules_at.as_ref() == Some(location))
        .and_then(|p| p.rules.clone())
}

/// Dismiss, Restore or Add to review (local): the decision is kept with the stored report.
pub(super) fn set_state(
    s: &mut State,
    target: &ReviewTarget,
    tool: Tool,
    id: &str,
    state: ai::State,
) {
    let Some(p) = panel_mut(s, target) else {
        return;
    };
    let store = p.setup().and_then(|s| s.store.clone());
    let Some((revision, Outcome::Report(report))) = p.slot_mut(tool).result.as_mut() else {
        return;
    };
    let Some(f) = report.findings.iter_mut().find(|f| f.id == id) else {
        return;
    };
    f.state = state;
    if let Some(store) = store {
        let _ = ai::set_state(&store, revision, tool, id, state);
    }
}

/// Whether finding `f` can join the connected pull request's pending review: every line it names
/// is on the new side of the PR's patch, and the PR takes a review from you.
pub(super) fn can_queue(s: &State, n: u32, f: &ai::Finding) -> bool {
    let Some(p) = super::super::progress::pr(s, n) else {
        return false;
    };
    let Some(file) = p.files.iter().find(|x| x.path == f.file) else {
        return false;
    };
    let d = LineDraft {
        number: n,
        file: f.file.clone(),
        side: Side::Additions,
        start: f.start,
        end: f.end,
    };
    super::super::can_review(s, p) && super::on_new_side(file, &d)
}

/// The comment finding `f` makes in a pull request's review.
fn note_body(f: &ai::Finding) -> String {
    format!("{}\n\n{}", f.title, f.body)
}

/// Whether finding `f`'s comment is in pull request `n`'s pending review, went out in a submitted
/// review, or is on the pull request. A queued finding that is in none had its note removed from
/// the pending review: it is open again. Notes made before notes named their finding match by text.
pub(super) fn in_review(s: &State, n: u32, f: &ai::Finding) -> bool {
    let body = note_body(f);
    let pending = s.prs_ui.notes(n).iter().any(|note| match &note.finding {
        Some(id) => *id == f.id,
        None => note.line.path == f.file && note.line.body == body,
    });
    let submitted = s.prs_ui.records.get(&n).is_some_and(|r| r.submitted.contains(&f.id));
    let posted = super::super::progress::pr(s, n).is_some_and(|p| {
        p.threads.iter().any(|t| {
            t.path == f.file
                && t.comments
                    .first()
                    .is_some_and(|c| c.body.trim() == body.trim())
        })
    });
    pending || submitted || posted
}

/// Add to review: on a connected pull request, a comment in its pending review (nothing is sent
/// to GitHub until the review is submitted); elsewhere the finding is marked to send later.
pub(super) fn queue(s: &mut State, target: &ReviewTarget, tool: Tool, id: &str, tx: &mut Tx) {
    let Some(p) = panel(s, target) else {
        return;
    };
    // An older revision's lines may name other code now.
    if p.result(tool).is_none_or(|(_, old)| old) || moved_on(s, p) {
        return;
    }
    let Some(f) = p
        .report(tool)
        .and_then(|r| r.findings.iter().find(|f| f.id == id))
        .cloned()
    else {
        return;
    };
    if let ReviewTarget::PullRequest(n) = *target {
        if !can_queue(s, n, &f) || in_review(s, n, &f) {
            return;
        }
        let Some(file) = super::super::progress::pr(s, n)
            .and_then(|p| p.files.iter().find(|x| x.path == f.file))
            .cloned()
        else {
            return;
        };
        let line = crate::github::Inline {
            path: f.file.clone(),
            start: f.start,
            end: f.end,
            left: false,
            body: note_body(&f),
        };
        let mut note = super::super::progress::Note::new(line, &file);
        note.finding = Some(f.id.clone());
        super::super::pending::append(s, n, note, tx);
    }
    set_state(s, target, tool, id, ai::State::Queued);
}

/// "Pull request #42 in acme/slice", "Local changes on main", "Branch topic".
fn target_label(s: &State, target: &ReviewTarget, branch: &str) -> String {
    match target {
        ReviewTarget::PullRequest(n) => match s.github.live.as_ref() {
            Some(live) => format!("Pull request #{n} in {}", live.repo.name),
            None => format!("Pull request #{n}"),
        },
        ReviewTarget::LocalChanges => format!("Local changes on {branch}"),
        ReviewTarget::Branch => format!("Branch {branch}"),
    }
}

/// Send to…: findings `ids` of `tool` to one of the reviewer's connectors.
pub(super) fn send(s: &mut State, target: &ReviewTarget, tool: Tool, ids: &[String]) {
    let Some(report) = panel(s, target).and_then(|p| p.report(tool)) else {
        return;
    };
    let items: Vec<_> = report
        .findings
        .iter()
        .filter(|f| ids.contains(&f.id))
        .map(crate::connectors::finding_item)
        .collect();
    if items.is_empty() {
        return;
    }
    let Some(place) = crate::connectors::place_of(s, target) else {
        return;
    };
    let feedback = crate::connectors::Feedback {
        title: format!("{} findings", tool.name()),
        target: target_label(s, target, &place.branch),
        items,
        place,
    };
    crate::connectors::open_send(s, feedback);
}

/// Ask on the Ask AI page: the question goes to the conversation's session.
pub(super) fn ask(s: &mut State, target: &ReviewTarget, question: Option<&str>, tx: &mut Tx) {
    let now = tx.clock();
    let Some(p) = panel_mut(s, target) else {
        return;
    };
    let q = question.map_or_else(|| p.question.text.trim().to_owned(), str::to_owned);
    if q.is_empty() || p.asking.is_some() {
        return;
    }
    // A new session when the change or who answers has moved on since the last one started: the old one knows
    // only the old patch and runs on the old runner. It carries the conversation so far.
    let now_for = p.setup().map(|s| (s.revision.clone(), s.runner.clone()));
    if p.ask.is_none() || (now_for.is_some() && now_for != p.ask_for) {
        let Some(setup) = p.setup().cloned() else {
            return;
        };
        let plan = ai::prepare(&setup, Tool::Ask, &[]);
        p.ask = Some(ai::Ask::start(setup, plan, p.turns.clone()));
        p.ask_for = now_for;
    }
    let selection = p.selection.clone();
    let asked = p.ask.as_mut().is_some_and(|a| a.ask(&q, selection));
    if asked {
        p.asking = Some((now, String::new()));
        p.ask_error = None;
        if question.is_none() {
            p.question.clear();
        }
        p.turns = p
            .ask
            .as_ref()
            .map(|a| a.turns().to_vec())
            .unwrap_or_default();
        tx.wake_at(now + 0.05);
    }
}

pub(super) fn stop_asking(s: &mut State, target: &ReviewTarget) {
    if let Some(a) = panel(s, target).and_then(|p| p.ask.as_ref()) {
        a.cancel();
    }
}

// ---------------------------------------------------------------------------
// Poll

/// Advances every panel: reading the change, prepared plans, runs and answers.
pub(super) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    for i in 0..s.prs_ui.real.len() {
        changed |= poll_one(s, i, now, tx);
    }
    changed
}

/// The checkout and pull request head `target` is at now.
fn position(s: &State, target: &ReviewTarget) -> (Option<Target>, Option<String>) {
    match target {
        ReviewTarget::PullRequest(n) => (
            None,
            s.github
                .live
                .as_ref()
                .filter(|l| l.selected == Some(*n))
                .and_then(|l| l.sha.clone()),
        ),
        _ => (s.local.target.clone(), None),
    }
}

/// The change has moved on since it was read: local changes on any edit, a branch on a new
/// commit, a pull request on a new head (only known while it is selected).
fn moved_on(s: &State, p: &Panel) -> bool {
    let (checkout, head) = position(s, &p.target);
    match &p.target {
        ReviewTarget::PullRequest(_) => head.is_some() && head != p.read_at.1,
        ReviewTarget::LocalChanges => checkout.is_some() && checkout != p.read_at.0,
        ReviewTarget::Branch => match (&p.read_at.0, &checkout) {
            (Some(was), Some(now)) => {
                (&was.root, &was.branch, &was.head) != (&now.root, &now.branch, &now.head)
            }
            (None, Some(_)) => true,
            _ => false,
        },
    }
}

fn poll_one(s: &mut State, i: usize, now: f64, tx: &mut Tx) -> bool {
    if s.prs_ui.real[i].scene {
        return false;
    }
    let mut changed = false;
    let target = s.prs_ui.real[i].target.clone();
    // A pull request's change is read only while it is the inbox's selected one.
    let readable = match target {
        ReviewTarget::PullRequest(n) => s
            .github
            .live
            .as_ref()
            .is_some_and(|l| l.selected == Some(n) && l.sha.is_some()),
        _ => s.is_local(),
    };
    {
        let p = &s.prs_ui.real[i];
        let stale = matches!(p.change, Change::Ready(_) | Change::Failed(_))
            && !p.running()
            && moved_on(s, p);
        if readable && (matches!(p.change, Change::Unread) || stale) {
            let reading = job::read_for_tools(s, &target);
            let at = position(s, &target);
            let p = &mut s.prs_ui.real[i];
            p.read_at = at;
            p.change = match reading {
                Ok(job) => Change::Reading(job),
                Err(e) => Change::Failed(e),
            };
            tx.wake_at(now + 0.05);
            changed = true;
        }
    }
    let moved = moved_on(s, &s.prs_ui.real[i]);
    changed |= std::mem::replace(&mut s.prs_ui.real[i].moved, moved) != moved;
    let visible = match target {
        ReviewTarget::PullRequest(n) => {
            matches!(s.route, Route::PullRequests(_))
                && s.prs_ui.tab == PrTab::Tools
                && s.github
                    .live
                    .as_ref()
                    .is_some_and(|l| l.selected == Some(n) && l.sha.is_some())
        }
        _ => {
            s.route == Route::Review
                && s.is_local()
                && s.review_ui.tools.as_ref() == Some(&target)
        }
    };
    if visible && matches!(s.prs_ui.real[i].method, Method::Commits | Method::Stack) {
        super::history::ensure(s, &target, tx);
    }
    // Who runs the tools, as of now: a new model or a sign-in changes what would be sent.
    let runner = job::tools_runner(&job::runner(s));
    let location = location(s, &target);
    let wants_rules = s.prs_ui.real[i].rules.is_none() && s.prs_ui.real[i].method == Method::Custom;
    let shared = location
        .as_ref()
        .filter(|_| wants_rules)
        .and_then(|l| rules_of(s, l));
    let p = &mut s.prs_ui.real[i];
    if p.now.floor() != now.floor() && (p.running() || p.asking.is_some()) {
        changed = true;
    }
    p.now = now;
    if let Change::Reading(job) = &p.change {
        if job.is_finished() {
            let Change::Reading(job) = std::mem::replace(&mut p.change, Change::Unread) else {
                unreachable!()
            };
            p.change = match job.join() {
                Ok(Ok(setup)) => Change::Ready(Box::new(setup)),
                Ok(Err(e)) => Change::Failed(e),
                Err(_) => Change::Failed("Slice could not read the change.".into()),
            };
            for slot in &mut p.slots {
                slot.plan = None;
            }
            if let Change::Ready(setup) = &p.change
                && let Some(store) = &setup.store
            {
                for (slot, tool) in p.slots.iter_mut().zip(SLOTS) {
                    if !matches!(slot.phase, Phase::Running(_)) {
                        slot.show(ai::last(store, &setup.revision, tool), false);
                        slot.by = tool
                            .kind()
                            .and_then(|kind| store.latest(&setup.revision, kind))
                            .and_then(|record| crate::automations::engine::label(&record.trigger));
                    }
                }
            }
            changed = true;
            if let Some(then) = p.then.take() {
                match then {
                    Then::Show(tool) => p.slot_mut(tool).summary = true,
                    Then::Run(tool) if matches!(p.change, Change::Ready(_)) => {
                        run(s, &target, tool, tx);
                        return true;
                    }
                    Then::Run(_) => {}
                }
            }
        } else {
            tx.wake_at(now + 0.05);
        }
    }
    let p = &mut s.prs_ui.real[i];
    if let Change::Ready(setup) = &mut p.change
        && setup.runner != runner
        && !p.slots.iter().any(|s| matches!(s.phase, Phase::Running(_)))
    {
        setup.runner = runner;
        for slot in &mut p.slots {
            slot.plan = None;
        }
        changed = true;
    }
    // Custom review's rules, once a panel shows them: as another panel of the repository holds them, else read.
    if wants_rules && let Some(location) = location {
        let rules = shared.unwrap_or_else(|| ai::Rules::open(&location));
        p.rules_edit = TextEdit::new(rules.list().join("\n"));
        p.rules = Some(rules);
        p.rules_at = Some(location);
        changed = true;
    }
    // The plan the summary card shows, for the tool on screen.
    if let (Some(tool), Change::Ready(setup)) = (tool_of(p.method), &p.change)
        && tool != Tool::Ask
        && p.slots[slot_of(tool)].plan.is_none()
    {
        let rules = p
            .rules
            .as_ref()
            .map(|r| r.list().to_vec())
            .unwrap_or_default();
        let plan = ai::prepare(setup, tool, &rules);
        p.slots[slot_of(tool)].plan = Some(plan);
        changed = true;
    }
    changed |= poll_runs(p, now, tx);
    changed |= poll_ask(p, now, tx);
    changed
}

fn poll_runs(p: &mut Panel, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    let revision = p.setup().map(|s| s.revision.clone());
    for (slot, tool) in p.slots.iter_mut().zip(SLOTS) {
        let Phase::Running(r) = &mut slot.phase else {
            continue;
        };
        let Some(run) = r.run.as_mut() else { continue };
        let mut done = None;
        for update in run.poll() {
            match update {
                ai::Update::Progress(line) => {
                    r.progress.push(line);
                    r.last_step = now;
                    changed = true;
                }
                ai::Update::Done(result) => done = Some(result),
            }
        }
        match done {
            Some(Ok(outcome)) => {
                slot.show(revision.clone().map(|rev| (rev, outcome)), true);
                slot.by = None;
                slot.phase = Phase::Idle;
                slot.plan = None;
                changed = true;
            }
            Some(Err(e)) if e.kind == JobErrorKind::Cancelled => {
                slot.phase = Phase::Idle;
                changed = true;
            }
            Some(Err(e)) => {
                let message =
                    job::explain_for(&e, &r.runner.place, r.runner.harness, Some(tool.name()));
                slot.phase = Phase::Failed(message);
                changed = true;
            }
            None => tx.wake_at((now + 0.1).min(now.floor() + 1.0)),
        }
    }
    changed
}

fn poll_ask(p: &mut Panel, now: f64, tx: &mut Tx) -> bool {
    let place = p
        .setup()
        .map(|s| (s.runner.place.clone(), s.runner.harness));
    let Some(a) = p.ask.as_mut() else {
        return false;
    };
    let events = a.poll();
    let changed = !events.is_empty();
    for event in events {
        match event {
            ai::AskEvent::Progress(line) => {
                if let Some((_, last)) = p.asking.as_mut() {
                    *last = line;
                }
            }
            ai::AskEvent::Answer(_) => p.asking = None,
            ai::AskEvent::Failed(e) => {
                p.asking = None;
                if e.kind != JobErrorKind::Cancelled
                    && let Some((place, harness)) = &place
                {
                    p.ask_error = Some(job::explain_for(&e, place, *harness, Some("the answer")));
                }
            }
        }
    }
    if changed {
        p.turns = p
            .ask
            .as_ref()
            .map(|a| a.turns().to_vec())
            .unwrap_or_default();
    }
    if p.ask.as_ref().is_some_and(ai::Ask::busy) {
        tx.wake_at((now + 0.1).min(now.floor() + 1.0));
    }
    changed
}

// ---------------------------------------------------------------------------
// Scenes

/// A panel with a change read from `files`, for scenes: no job, no repository.
pub(super) fn scene_panel(s: &mut State, target: ReviewTarget, files: Vec<FileDiff>) -> &mut Panel {
    let (subject, revision) = match &target {
        ReviewTarget::PullRequest(n) => {
            let p = s
                .github
                .live
                .as_ref()
                .and_then(|l| l.prs.iter().find(|p| p.number == *n));
            (
                ai::Subject::PullRequest {
                    number: *n,
                    title: p.map(|p| p.title.clone()).unwrap_or_default(),
                    body: p.map(|p| p.body.clone()).unwrap_or_default(),
                    head: p.map(|p| p.head.clone()).unwrap_or_default(),
                    base: p.map(|p| p.base.clone()).unwrap_or_default(),
                },
                Revision::PullRequest {
                    number: *n,
                    head: "abc123".into(),
                },
            )
        }
        _ => (
            ai::Subject::LocalChanges {
                branch: s.branch().name.clone(),
            },
            Revision::LocalChanges {
                hash: "scene".into(),
            },
        ),
    };
    let setup = Setup {
        backend: crate::local::Backend::Local,
        tools: s.accounts.harness_tools().clone(),
        cwd: "/".into(),
        revision,
        subject,
        files,
        context: slice_core::context::RepoContext {
            glossary: Some("Ledger: the record of money moved.".into()),
            generated: Vec::new(),
            plan: None,
        },
        instructions: String::new(),
        runner: ai::Runner {
            harness: slice_core::harness::Harness::Claude,
            model: Some("sonnet".into()),
            effort: None,
            place: job::HERE.into(),
        },
        store: None,
        sensitive: crate::automations::risk::defaults(),
    };
    s.prs_ui.real.retain(|p| p.target != target);
    let mut p = Panel::new(target);
    p.scene = true;
    p.read_at = (s.local.target.clone(), Some("abc123".into()));
    for (slot, tool) in p.slots.iter_mut().zip(SLOTS) {
        slot.plan = Some(ai::prepare(&setup, tool, &[]));
    }
    p.change = Change::Ready(Box::new(setup));
    s.prs_ui.real.push(p);
    s.prs_ui.real.last_mut().expect("just pushed")
}

/// The running page of `tool`, a minute in, for scenes.
pub(super) fn scene_running(p: &mut Panel, tool: Tool, progress: &[&str]) {
    let runner = p.setup().map(|s| s.runner.clone()).expect("a scene panel");
    let files = p.setup().map_or(0, |s| s.files.len());
    p.now = 64.0;
    p.slot_mut(tool).phase = Phase::Running(Box::new(Running {
        run: None,
        started: 0.0,
        last_step: 60.0,
        progress: progress.iter().map(|l| (*l).to_owned()).collect(),
        runner,
        files,
    }));
}

pub(super) fn scene_failed(p: &mut Panel, tool: Tool, message: String) {
    p.slot_mut(tool).phase = Phase::Failed(message);
}

pub(super) fn scene_result(p: &mut Panel, tool: Tool, outcome: Outcome) {
    let revision = p
        .setup()
        .map(|s| s.revision.clone())
        .expect("a scene panel");
    p.slot_mut(tool).result = Some((revision, outcome));
}

pub(super) fn scene_turns(p: &mut Panel, turns: Vec<ai::Turn>) {
    p.turns = turns;
}

#[cfg(test)]
#[path = "real_tests.rs"]
mod tests;
