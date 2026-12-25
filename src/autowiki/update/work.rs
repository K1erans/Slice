//! The interface's side of updates: following the default branch, starting an update when it is due, and showing the one
//! at work.

use super::run::{Board, End, Go, Run, Start};
use super::schedule::{Moment, fresh, interrupted};
use super::state::compared_from;
use super::{Block, Merges, Running, Stage, connected, first_unfinished, no_tool, unix};
use crate::autowiki::first::run::{Stops, not_saved};
use crate::autowiki::first::{self, ELSEWHERE_EVERY, QUIT_WITHIN, SOON, Threads};
use crate::autowiki::record::{Outcome, UpdateRecord};
use crate::autowiki::{Processed, Refusal, Wiki};
use crate::github::merged::{Head, Since};
use crate::state::State;
use rune::Tx;
use slice_core::wiki::Page;
use slice_core::wiki::merged::Merged;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, mpsc};
use std::time::Instant;

/// Seconds before trying again after the first failure, the second, and so on.
const AGAIN: [u64; 4] = [60, 5 * 60, 15 * 60, 60 * 60];
const LAGS: &str = "Slice's copy of the repository doesn't have the newest merges yet.";
/// Seconds between looks at the schedule while an update is due: its minutes are on screen.
const SCHEDULE_EVERY: f64 = 20.0;

/// The threads behind [`Updates`](super::Updates), and what they go by. Dropping it stops them.
#[derive(Default)]
pub struct Work {
    task: Option<Task>,
    threads: Threads,
    /// The number of the update that ran here last, and when this window saw it end.
    ended: Option<(u32, Instant)>,
    /// The default branch as the inbox last saw it, unless the wiki went further since.
    pub(super) head: Option<Head>,
    reading: Option<Reading>,
    /// What `Updates::waiting`, `since` and `rewritten` are about.
    read: Option<Range>,
    /// What merged since the commits that pages are at, where that isn't the wiki's.
    pub(super) since: HashMap<String, Since>,
    /// The commit the wiki is at isn't on the branch any more.
    pub(super) rewritten: bool,
    /// When something that no update covers was first seen here, Unix seconds.
    noticed: Option<u64>,
    /// A person stopped one before it was on disk: none starts by itself until something else merges.
    hushed: bool,
    read_trouble: Option<Trouble>,
    run_trouble: Option<Trouble>,
    /// Why the setup file can't be used.
    pub(super) setup_trouble: Option<String>,
    /// When Slice started an update without being asked.
    pub(super) unasked: Vec<u64>,
    /// The highest number a run has had.
    pub(super) newest: u32,
    /// Something that the schedule goes by changed.
    pub(in crate::autowiki) dirty: bool,
    /// When to look at the schedule, and at another window's update, again. Interface-clock seconds.
    next_look: f64,
    /// What the changes beside the pages have to say, or why one wasn't saved. To toast at the next poll.
    pub(in crate::autowiki) said: Vec<Result<String, Refusal>>,
    /// Stands in for GitHub.
    #[cfg(test)]
    pub(super) merges: Option<Arc<dyn Merges>>,
}

struct Task {
    run: Arc<Run>,
    asked: bool,
    /// `Board::version` as last drawn.
    seen: u64,
    /// `Board::saved` as last drawn.
    saved: u64,
}

/// What to read of the default branch.
#[derive(Clone, PartialEq, Eq)]
struct Range {
    /// The commit the wiki is at.
    from: String,
    /// Other commits that pages are compared from: they failed, went back, or joined the wiki later.
    pages: BTreeSet<String>,
    /// The branch's newest commit.
    to: String,
}

/// What merged since `Range::from`, and since each of `Range::pages`.
type Read = (Since, HashMap<String, Since>);

struct Reading {
    range: Range,
    answer: mpsc::Receiver<Result<Read, String>>,
}

impl Range {
    fn read(&self, branch: &str, merges: &dyn Merges) -> Result<Read, String> {
        let since = |from: &String| merges.merged_since(branch, from, &self.to);
        let pages = self.pages.iter();
        let pages = pages.map(|from| Ok((from.clone(), since(from)?)));
        Ok((since(&self.from)?, pages.collect::<Result<_, String>>()?))
    }
}

/// Something that failed and is tried again, later each time.
struct Trouble {
    why: String,
    times: usize,
    /// Unix seconds.
    at: u64,
}

impl Trouble {
    fn after(before: Option<Trouble>, why: String) -> Trouble {
        Trouble {
            why,
            times: before.map_or(1, |before| before.times + 1),
            at: unix(),
        }
    }

    fn over(&self, now: u64) -> bool {
        let wait = AGAIN[(self.times - 1).min(AGAIN.len() - 1)];
        // Also when the clock was set back.
        now.abs_diff(self.at) >= wait
    }
}

impl Work {
    /// What merged is being read, or was and isn't considered yet: an update may start from it.
    #[cfg(test)]
    pub(super) fn reading(&self) -> bool {
        self.reading.is_some() || self.dirty
    }

    pub(crate) fn run(&self) -> Option<&Run> {
        self.task.as_ref().map(|task| &*task.run)
    }

    /// What merged is read up to where the inbox last saw the branch.
    pub(in crate::autowiki) fn caught_up(&self) -> bool {
        let to = self.read.as_ref().map(|read| &read.to);
        self.head.as_ref().is_none_or(|head| to == Some(&head.commit))
    }

    /// The number of the update that a look at the disk, begun at `begun`, may have found this window at work on. After
    /// one ended here, whoever holds it is another window.
    pub(super) fn ours(&self, begun: Instant) -> Option<u32> {
        let ended = self.ended.filter(|(_, at)| begun <= *at);
        self.run()
            .map_or(ended.map(|(n, _)| n), |run| run.board().n)
    }

    /// The wiki is at `processed` now. What the inbox saw before that may be older.
    pub(super) fn forget_head(&mut self, processed: Option<&Processed>) {
        let at = processed.map(|p| &p.commit);
        self.head = self.head.take().filter(|head| Some(&head.commit) == at);
        self.read = None;
        self.since.clear();
        self.rewritten = false;
        self.noticed = None;
        self.read_trouble = None;
    }

    /// The last failure is long ago.
    #[cfg(test)]
    pub(super) fn a_while_later(&mut self) {
        for trouble in self.run_trouble.iter_mut().chain(&mut self.read_trouble) {
            trouble.at -= 2 * AGAIN[AGAIN.len() - 1];
        }
    }

    fn cancel(&self) {
        if let Some(run) = self.run() {
            run.cancel();
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.cancel();
        self.threads.join(Instant::now() + QUIT_WITHIN);
    }
}

pub fn quit(s: &mut State) {
    let parked = s.local.parked_wikis().map(|(wiki, _)| &*wiki);
    let wikis: Vec<&Wiki> = std::iter::once(&s.autowiki).chain(parked).collect();
    for wiki in &wikis {
        wiki.updates.work.cancel();
    }
    let until = Instant::now() + QUIT_WITHIN;
    for wiki in &wikis {
        wiki.updates.work.threads.join(until);
    }
}

/// Where to read merges from. `None`: no inbox of this repository is connected.
fn merges(s: &State) -> Option<Arc<dyn Merges>> {
    #[cfg(test)]
    if let Some(merges) = &s.autowiki.updates.work.merges {
        return Some(merges.clone());
    }
    if !connected(s) || !crate::merge_queue::reaches_github() {
        return None;
    }
    let live = s.github.live.as_ref()?;
    Some(Arc::new(live.repo.clone()))
}

/// Starts an update on a thread of its own. Nothing happens without a tool, an inbox and a store.
pub fn start(s: &mut State, go: Go, tx: &mut Tx) {
    let (Some(machine), Some(merges), Ok((runner, _)), Some(store)) = (
        first::machine(s),
        merges(s),
        first::runner(s),
        s.autowiki.store.clone(),
    ) else {
        return;
    };
    let updates = &mut s.autowiki.updates;
    let asked = !matches!(go, Go::New(Start::Due { .. }) | Go::On { asked: false, .. });
    let going_on = match &go {
        Go::On { n, .. } => updates.past.iter().position(|(other, _)| other == n),
        _ => None,
    };
    // Until the thread knows better.
    let record = match going_on {
        Some(at) => UpdateRecord {
            stopped: None,
            runner,
            ..updates.past.remove(at).1
        },
        None => {
            let waiting = updates.waiting.iter().flat_map(|m| &m.prs);
            let processed = updates.processed.clone();
            UpdateRecord {
                started: unix(),
                finished: None,
                asked,
                rebuild: matches!(go, Go::Rebuild),
                runner,
                branch: processed
                    .as_ref()
                    .map(|p| p.branch.clone())
                    .unwrap_or_default(),
                from: processed.map(|p| p.commit).unwrap_or_default(),
                commit: String::new(),
                prs: waiting.map(|pr| (pr.number, pr.title.clone())).collect(),
                direct: 0,
                pages: Vec::new(),
                created: Vec::new(),
                jobs: Vec::new(),
                stopped: None,
                waits: None,
            }
        }
    };
    let slots = s.local.slots.clone();
    let run = Arc::new(Run::new(machine, merges, slots, store, record.clone()));
    let worker = run.clone();
    updates.work.threads.spawn(move || worker.work(go));
    updates.work.task = Some(Task {
        run,
        asked,
        seen: 0,
        saved: 0,
    });
    updates.running = Some(Box::new(Running {
        record,
        stage: Stage::Gathering,
        doing: Vec::new(),
        stopping: false,
    }));
    updates.due = None;
    tx.wake_at(tx.clock() + SOON);
}

pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.route == crate::state::Route::AutoWiki
        && matches!(s.autowiki.repo_setup, crate::autowiki::custom::RepoSetup::Unread)
    {
        crate::autowiki::custom::refresh_repo_setup(s, tx);
    }
    changed |= crate::autowiki::custom::poll_repo_setup(s, now, tx);
    changed |= crate::views::pull_requests::automations::merge::save::poll(s, now, tx);
    if s.autowiki.store.is_none() {
        return changed;
    }
    for said in std::mem::take(&mut s.autowiki.updates.work.said) {
        changed = true;
        let refusal = match said {
            Ok(words) => {
                s.toast(words, false, tx);
                continue;
            }
            Err(refusal) => refusal,
        };
        let why = match refusal {
            Refusal::Deleted => "That page isn't offered any more.".into(),
            refusal @ Refusal::TitleTaken(_) => not_saved(refusal),
            Refusal::Failed(why) => format!("Slice couldn't save that: {why}"),
            Refusal::Newer => "Slice couldn't save that: a newer Slice saved it".into(),
            Refusal::Changed => "Slice couldn't save that: it changed meanwhile".into(),
        };
        s.toast(why, true, tx);
    }
    changed |= poll_run(s, tx);
    changed |= poll_reading(s);
    let work = &s.autowiki.updates.work;
    let (at_work, look) = (
        work.task.is_some() || work.reading.is_some(),
        work.dirty || (work.next_look > 0.0 && now >= work.next_look),
    );
    if look {
        if s.autowiki.busy() {
            // What is on its way may change the answer.
            tx.wake_at(now + SOON);
        } else {
            changed |= consider(s, now, tx);
        }
    }
    let next_look = s.autowiki.updates.work.next_look;
    if at_work {
        tx.wake_at(now + SOON);
    } else if next_look > now {
        tx.wake_at(next_look);
    }
    changed
}

fn poll_run(s: &mut State, tx: &mut Tx) -> bool {
    let updates = &mut s.autowiki.updates;
    let Some(task) = &mut updates.work.task else {
        return false;
    };
    let (record, stage, doing, saved, n, end) = {
        let mut board = task.run.board();
        if board.version == task.seen {
            return false;
        }
        task.seen = board.version;
        let Board {
            record,
            stage,
            doing,
            saved,
            n,
            ..
        } = &*board;
        let shown = (record.clone(), *stage, doing.clone(), *saved, *n);
        let (record, stage, doing, saved, n) = shown;
        (record, stage, doing, saved, n, board.end.take())
    };
    let Some(end) = end else {
        let stopping = task.run.cancelled();
        let more = std::mem::replace(&mut task.saved, saved) != saved;
        updates.running = Some(Box::new(Running {
            record,
            stage,
            doing,
            stopping,
        }));
        if more {
            s.autowiki.refresh();
            tx.request_poll();
        }
        return true;
    };
    let asked = task.asked;
    let finished = record.finished.is_some();
    updates.work.task = None;
    updates.running = None;
    // What waits from now on is new since this one.
    updates.work.noticed = None;
    let troubled = updates.work.run_trouble.take();
    let mut say = None;
    let pages = &s.autowiki.pages;
    let still_waits = record.pages.iter().any(|p| {
        let unchanged = matches!(p.outcome, Outcome::Unchanged | Outcome::TurnedDown);
        let asks = |page: &Page| page.id == p.id && !page.unanswered.is_empty();
        unchanged && pages.iter().any(asks)
    });
    match end {
        End::Over => match n {
            Some(n) => {
                updates.work.ended = Some((n, Instant::now()));
                updates.past.retain(|(other, _)| *other != n);
                updates.past.insert(0, (n, record));
                if asked && finished {
                    let words = match still_waits {
                        true => "The update is done, but a question still waits for an answer",
                        false => "The wiki is up to date",
                    };
                    say = Some((words.to_owned(), false));
                }
            }
            None => updates.work.hushed = true,
        },
        End::Nothing if asked => say = Some(("The wiki is up to date".into(), false)),
        // The inbox saw something newer.
        End::Nothing => updates.work.run_trouble = Some(Trouble::after(troubled, LAGS.into())),
        End::Elsewhere if asked => {
            say = Some((
                "Another Slice window has just updated this wiki".into(),
                true,
            ));
        }
        End::Elsewhere => {}
        End::Rewritten => updates.work.rewritten = true,
        End::Trouble(why) => {
            if asked {
                say = Some((format!("The wiki wasn't updated: {why}"), true));
            }
            updates.work.run_trouble = Some(Trouble::after(troubled, why));
        }
    }
    updates.work.dirty = true;
    if let Some((words, error)) = say {
        s.toast(words, error, tx);
    }
    s.autowiki.refresh();
    tx.request_poll();
    true
}

fn poll_reading(s: &mut State) -> bool {
    let updates = &mut s.autowiki.updates;
    let Some(reading) = &updates.work.reading else {
        return false;
    };
    let answer = match reading.answer.try_recv() {
        Err(mpsc::TryRecvError::Empty) => return false,
        Err(mpsc::TryRecvError::Disconnected) => Err("GitHub worker stopped.".into()),
        Ok(answer) => answer,
    };
    let range = reading.range.clone();
    let work = &mut updates.work;
    work.reading = None;
    work.dirty = true;
    // The wiki went on meanwhile: this is about another range.
    if updates.processed.as_ref().map(|p| &p.commit) != Some(&range.from) {
        return false;
    }
    match answer {
        Err(why) => {
            let before = work.read_trouble.take();
            work.read_trouble = Some(Trouble::after(before, why));
        }
        Ok((since, pages)) => {
            work.read_trouble = None;
            work.hushed &= work.read.as_ref().is_some_and(|read| read.to == range.to);
            work.rewritten = !matches!(since, Since::Merged(_));
            work.since = pages;
            updates.waiting = match since {
                Since::Merged(merged) => Some(Merged {
                    from: range.from.clone(),
                    to: range.to.clone(),
                    ..*merged
                }),
                Since::Ahead | Since::Rewritten => None,
            };
            work.read = Some(range);
        }
    }
    true
}

/// Reads what merged up to the branch's newest commit, once.
fn follow(s: &mut State) {
    let merges = merges(s);
    let wiki = &mut s.autowiki;
    let updates = &mut wiki.updates;
    let work = &mut updates.work;
    let (Some(head), Some(processed), Some(merges)) = (&work.head, &updates.processed, merges)
    else {
        return;
    };
    if head.branch != processed.branch {
        work.rewritten = true;
        work.read = None;
        updates.waiting = None;
        return;
    }
    let live = wiki.pages.iter().filter(|page| page.archived.is_none());
    let pages = live.filter_map(compared_from);
    let range = Range {
        from: processed.commit.clone(),
        pages: pages
            .filter(|at| *at != processed.commit && *at != head.commit)
            .map(str::to_owned)
            .collect(),
        to: head.commit.clone(),
    };
    if work.read.as_ref() == Some(&range) {
        return;
    }
    if range.from == range.to && range.pages.is_empty() {
        updates.waiting = Some(Merged {
            from: range.from.clone(),
            to: range.to.clone(),
            ..Merged::default()
        });
        work.rewritten = false;
        work.since.clear();
        work.read = Some(range);
        return;
    }
    let wait = work.read_trouble.as_ref().is_some_and(|t| !t.over(unix()));
    if work.reading.is_some() || wait {
        return;
    }
    let (send, answer) = mpsc::channel();
    let (branch, wanted) = (head.branch.clone(), range.clone());
    // Not among `Work::threads`: it writes nothing, so nobody waits for GitHub's answer when Slice quits.
    std::thread::spawn(move || {
        let _ = send.send(wanted.read(&branch, &*merges));
    });
    work.reading = Some(Reading { range, answer });
}

/// Works out when the next update is due and what is in its way, and starts it when it is time.
fn consider(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    follow(s);
    let now = unix();
    let connected = connected(s);
    let tool = no_tool(s);
    let first = first_unfinished(&s.autowiki);
    let wiki = &mut s.autowiki;
    let lost = wiki.updates.lost_page(&wiki.pages);
    let updates = &mut wiki.updates;
    let work = &mut updates.work;
    work.dirty = false;
    let fresh = fresh(&updates.past, updates.waiting.as_ref());
    work.noticed = fresh.then(|| work.noticed.unwrap_or(now));
    let idle = updates.running.is_none() && !updates.elsewhere && !first;
    let due = match &updates.processed {
        Some(processed) if idle && connected && !work.rewritten && !wiki.pages.is_empty() => {
            Moment {
                settings: &updates.settings,
                paused: processed.paused,
                past: &updates.past,
                newest: work.newest,
                unasked: &work.unasked,
                waiting: updates.waiting.as_ref(),
                noticed: work.noticed,
                now,
            }
            .due()
        }
        _ => None,
    };
    let due = due.filter(|_| !work.hushed && work.setup_trouble.is_none());
    // One that was tried again and failed again is said for longer. Nothing tries this one again.
    let past = work.run_trouble.as_ref().is_some_and(|t| t.over(now));
    if past && due.is_none_or(|at| at > now) {
        work.run_trouble = None;
    }
    let trouble = work.run_trouble.as_ref().or(work.read_trouble.as_ref());
    let trouble = trouble.map(|trouble| trouble.why.clone());
    let no_tool = tool.clone().filter(|_| due.is_some_and(|at| at <= now));
    let blocked = match work.rewritten {
        true => Some(Block::Rewritten),
        false => work
            .setup_trouble
            .clone()
            .or(trouble)
            .or(no_tool)
            .map(Block::Trouble)
            .or(lost),
    };
    let ready = work.run_trouble.as_ref().is_none_or(|t| t.over(now)) && tool.is_none();
    let changed = (&updates.due, &updates.blocked) != (&due, &blocked);
    let ticking = due.is_some();
    updates.due = due;
    updates.blocked = blocked;
    if updates.elsewhere {
        // Its pages and its end are on disk. The next look may still be the schedule's, further off.
        let soon = clock..clock + ELSEWHERE_EVERY + SOON;
        if !soon.contains(&work.next_look) || clock == work.next_look {
            work.next_look = clock + ELSEWHERE_EVERY;
            wiki.refresh();
            tx.request_poll();
        }
        return changed;
    }
    let waits = ticking || work.run_trouble.is_some() || work.read_trouble.is_some();
    let left = due.map(|at| at.saturating_sub(now) as f64);
    let left = left.filter(|left| *left > 0.0);
    let every = left.map_or(SCHEDULE_EVERY, |left| left.min(SCHEDULE_EVERY));
    work.next_look = if waits { clock + every } else { 0.0 };
    if ready && due.is_some_and(|at| at <= now) {
        let go = match (interrupted(&updates.past, work.newest), &updates.waiting) {
            (Some(n), _) => Go::On { n, asked: false },
            (None, Some(waiting)) => Go::New(Start::Due {
                waiting: Box::new(waiting.clone()),
                noticed: work.noticed,
            }),
            (None, None) => return changed,
        };
        start(s, go, tx);
        return true;
    }
    changed || ticking
}
