//! What a person may rely on, whatever happens in whatever order: people's edits, restores, answers to proposals,
//! hand-backs, deletes and answers to offered pages in two windows, at every point of an update or a rebuild, with merges,
//! failures, usage limits, windows that close and computers that lose power in between.
//!
//! Every run is made from its seed alone. `SLICE_WIKI_RUNS=30000` makes more of them, and `SLICE_WIKI_SEED=17` repeats
//! the one that failed.

mod world;

use super::*;
use crate::autowiki::update::run::Run;
use crate::autowiki::{Ask, Store};
use crate::slots::{MAX_RUNNING, Slots};
use slice_core::wiki::{Declined, Proposal, Rejected, Rejection, text};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use world::{Desk, FILES, Go as Job, World, claim, claims, mixed, number, same_change};

const RUNS: u64 = 300;
const STEPS: usize = 100;
/// A claim that no commit makes true.
const WRONG: usize = 99;

/// What must have happened in some of the runs, or they show nothing. As the log says it.
const KINDS: [&str; 24] = [
    "merge",
    "closes",
    "the power goes",
    "stop",
    "is asked",
    "is due",
    "an update goes on",
    "a rebuild starts",
    "a rebuild goes on",
    "write Part",
    "adds Part",
    "turns down Part",
    "brings back",
    "judge goes Well",
    "judge goes Badly",
    "goes OverTheLimit",
    "has a new text by AutoWiki",
    "has a new proposal",
    "hands back",
    "accepts",
    "rejects",
    "deletes",
    "restores",
    "Err(Changed)",
];

/// Random numbers from a seed.
struct Dice(Cell<u64>);

impl Dice {
    /// Below `n`.
    fn below(&self, n: usize) -> usize {
        self.0.set(self.0.get().wrapping_add(1));
        (mixed(self.0.get()) % n as u64) as usize
    }

    fn one_in(&self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T>(&self, of: &'a [T]) -> Option<&'a T> {
        (!of.is_empty()).then(|| &of[self.below(of.len())])
    }
}

/// An update at work in a window.
struct Working {
    run: Arc<Run>,
    desk: Arc<Desk>,
    thread: JoinHandle<()>,
}

/// A window of Slice: the pages as it last read them, and its update.
#[derive(Default)]
struct Window {
    seen: Vec<Page>,
    work: Option<Working>,
}

impl Window {
    /// Waits until its update stands still: over, or with every job it can start waiting.
    fn settle(&mut self, store: &Store) {
        let Some(work) = &self.work else { return };
        let until = Instant::now() + Duration::from_secs(20);
        while !work.thread.is_finished() && !stands_still(work, store) {
            assert!(Instant::now() < until, "stuck");
            std::thread::sleep(Duration::from_micros(50));
        }
        if work.thread.is_finished() {
            let work = self.work.take().unwrap();
            work.thread.join().expect("the update panicked");
        }
    }

    /// The window closes in the middle of whatever it does.
    fn close(&mut self) {
        if let Some(work) = self.work.take() {
            work.run.cancel();
            work.desk.open.store(true, Ordering::Release);
            work.thread.join().expect("the update panicked");
        }
        self.seen.clear();
    }
}

fn stands_still(work: &Working, store: &Store) -> bool {
    let waiting = work.desk.waiting().len();
    let (stage, left, n, record) = {
        let board = work.run.board();
        let left = board.record.count(|o| *o == Outcome::Waiting);
        (board.stage, left, board.n, board.record.clone())
    };
    match stage {
        Stage::Gathering => waiting == 1,
        _ if work.run.cancelled() => false,
        Stage::Judging => waiting == 1,
        // What came of the last page is on disk too.
        Stage::Editing => {
            waiting > 0
                && waiting == left.min(MAX_RUNNING)
                && store.saved().past.first().map(|(m, r)| (Some(*m), r)) == Some((n, &record))
        }
    }
}

/// What a source id of a page stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Meaning {
    /// Someone typed a marker that has no source.
    Nothing,
    File(String),
    PullRequest(u32),
}

fn meaning(source: &Source) -> Meaning {
    match source {
        Source::Code(lines) => Meaning::File(lines.path.clone()),
        Source::PullRequest { number } => Meaning::PullRequest(*number),
        other => panic!("nothing cites {other:?}"),
    }
}

/// Who did the last step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    Slice,
    /// On this page.
    Person(PageId),
}

struct Case {
    dice: Dice,
    world: Arc<World>,
    dir: tempfile::TempDir,
    windows: [Window; 2],
    pages: BTreeMap<PageId, Page>,
    deleted: Vec<PageId>,
    meanings: BTreeMap<(PageId, String), Meaning>,
    /// Numbers what people type.
    typed: usize,
    /// The commit in `wiki.json`, which a page made by hand goes by.
    processed: usize,
    /// A person may press **Rebuild**.
    rebuilds: bool,
    /// Where each page was when a person last chose its text.
    chosen: BTreeMap<PageId, usize>,
    /// What a person refused, a new page or to archive one, since the update with this number began.
    refused: Vec<(u32, PageId)>,
    /// Titles of the deleted pages.
    unwanted: BTreeSet<String>,
    log: Vec<String>,
}

fn folder() -> tempfile::TempDir {
    let memory = Path::new("/dev/shm");
    match memory.is_dir() {
        true => tempfile::tempdir_in(memory).unwrap(),
        false => tempfile::tempdir().unwrap(),
    }
}

impl Case {
    fn new(seed: u64) -> Case {
        let mut case = Case {
            dice: Dice(Cell::new(mixed(seed))),
            world: Arc::new(World {
                seed: mixed(seed),
                ..World::default()
            }),
            dir: folder(),
            windows: Default::default(),
            pages: BTreeMap::new(),
            deleted: Vec::new(),
            meanings: BTreeMap::new(),
            typed: 0,
            processed: 1,
            rebuilds: mixed(seed ^ 1).is_multiple_of(3),
            chosen: BTreeMap::new(),
            refused: Vec::new(),
            unwanted: BTreeSet::new(),
            log: Vec::new(),
        };
        let store = case.store();
        for (order, title) in (0..).zip(["One", "Second", "The third"]) {
            let files = &FILES[..=order as usize];
            let mut body = String::new();
            let mut sources = BTreeMap::new();
            for (id, path) in (1..).zip(files) {
                body.push_str(&format!("{}[^{id}].\n", claim(path, 0)));
                sources.insert(id.to_string(), Source::Code(case.world.line(path, 1)));
            }
            let page = Page {
                order,
                sources,
                ..page(title, &body)
            };
            store.create(&page).unwrap();
        }
        let notes = named(&by_hand("Notes"), &format!("{}[^1].\n", claim(FILES[0], 0)));
        let line = Source::Code(case.world.line(FILES[0], 1));
        store
            .create(&Page {
                order: 3,
                sources: BTreeMap::from([("1".into(), line)]),
                ..Page::new(new_id(), "Notes", 3, notes, by("ana"), Origin::Person)
            })
            .unwrap();
        store.bring_to("main", "c1").unwrap();
        if case.dice.one_in(4) {
            let ask = |setup: &mut Setup| setup.managed_pages = ManagedPages::Ask;
            store.change_setup(ask).unwrap();
        }
        case.pages = case.on_disk();
        for page in case.pages.clone().values() {
            case.learn(page);
            case.chosen.insert(page.id, 1);
        }
        case
    }

    fn store(&self) -> Store {
        store(self.dir.path())
    }

    fn on_disk(&self) -> BTreeMap<PageId, Page> {
        let (pages, trouble) = self.store().load(Vec::new());
        assert!(trouble.unread.is_empty() && trouble.set_aside.is_empty());
        pages.into_iter().map(|page| (page.id, page)).collect()
    }

    fn step(&mut self) {
        let store = self.store();
        let w = self.dice.below(2);
        let who = match self.dice.below(100) {
            0..=9 => {
                let files: Vec<_> = FILES.into_iter().filter(|_| self.dice.one_in(2)).collect();
                self.log.push(format!("merge {files:?}"));
                self.world.merges.lock().unwrap().push(files);
                Who::Slice
            }
            10..=49 => {
                self.go_on(w);
                Who::Slice
            }
            50..=57 => {
                self.log.push(format!("window {w} looks"));
                self.windows[w].seen = store.load(Vec::new()).0;
                Who::Slice
            }
            58..=60 => {
                self.log.push(format!("window {w} closes"));
                self.windows[w].close();
                Who::Slice
            }
            61..=62 => {
                self.power_cut();
                Who::Slice
            }
            63..=64 => {
                if let Some(work) = &self.windows[w].work {
                    self.log.push(format!("stop in window {w}"));
                    work.run.halt("You stopped it.".into());
                }
                Who::Slice
            }
            65..=68 => self.answer(w),
            _ => self.person(w),
        };
        let store = self.store();
        for window in &mut self.windows {
            window.settle(&store);
        }
        self.check(who);
    }

    /// Lets one job of window `w` go, or starts an update there.
    fn go_on(&mut self, w: usize) {
        if let Some(work) = &self.windows[w].work {
            let waiting = work.desk.waiting();
            let name = self.dice.pick(&waiting).expect("it stands still");
            let go = match self.dice.below(12) {
                0..=1 if name != "copy" => Job::Badly,
                2 if name != "copy" => Job::OverTheLimit,
                _ => Job::Well,
            };
            self.log.push(format!("window {w}: {name} goes {go:?}"));
            work.desk.tell(name, go);
            return;
        }
        let behind = self
            .pages
            .values()
            .any(|page| self.at(page) < self.world.head());
        if behind || self.dice.one_in(5) {
            self.start(w, false);
        }
    }

    fn start(&mut self, w: usize, open: bool) {
        let store = self.store();
        let saved = store.saved();
        let cut_off = super::super::schedule::interrupted(&saved.past, saved.newest);
        let waiting = || {
            let from = &saved.processed.as_ref().unwrap().commit;
            let to = format!("c{}", self.world.head());
            match self.world.merged_since("main", from, &to) {
                Ok(Since::Merged(waiting)) => waiting,
                _ => unreachable!("nothing is rewritten"),
            }
        };
        let rebuild = saved.past.first();
        let rebuild = rebuild.filter(|(_, r)| r.rebuild && r.finished.is_none());
        let (asked, go, kind) = match cut_off {
            Some(n) if saved.held.is_none() => {
                (false, Go::On { n, asked: false }, "an update goes on")
            }
            _ if open => (true, Go::New(Start::Asked), "an update is asked"),
            _ if self.rebuilds && self.dice.one_in(4) => match rebuild {
                Some((n, _)) => (true, Go::On { n: *n, asked: true }, "a rebuild goes on"),
                None => (true, Go::Rebuild, "a rebuild starts"),
            },
            _ if self.dice.one_in(2) => (true, Go::New(Start::Asked), "an update is asked"),
            _ => {
                let start = Start::Due {
                    waiting: waiting(),
                    noticed: Some(0),
                };
                (false, Go::New(start), "an update is due")
            }
        };
        self.log.push(format!("window {w}: {kind}"));
        let desk = Desk::new(&self.world, open);
        let record = UpdateRecord {
            asked,
            ..record(unix())
        };
        let merges = self.world.clone();
        let run = Run::new(desk.clone(), merges, Slots::default(), store, record);
        let run = Arc::new(run);
        let worker = run.clone();
        let thread = std::thread::spawn(move || worker.work(go));
        self.windows[w].work = Some(Working { run, desk, thread });
    }

    /// Everything stops at once: what is on disk at this moment is all there is.
    fn power_cut(&mut self) {
        self.log.push("the power goes".into());
        let after = folder();
        copy(self.dir.path(), after.path());
        for window in &mut self.windows {
            window.close();
        }
        self.dir = after;
    }

    /// Someone answers an offered page.
    fn answer(&mut self, w: usize) -> Who {
        let store = self.store();
        let open = store.offers().into_iter();
        let open: Vec<_> = open.filter(|offer| offer.declined.is_none()).collect();
        let Some(offer) = self.dice.pick(&open) else {
            return Who::Slice;
        };
        let (id, title) = (offer.id, offer.page.title());
        if self.dice.one_in(3) {
            let declined = Declined {
                why: None,
                by: "ana".into(),
                at: unix(),
            };
            store.decline_offer(id, declined).unwrap();
            self.refuses(id);
            self.log.push(format!("window {w}: ana turns down {title}"));
        } else {
            store.accept_offer(id).unwrap();
            self.log.push(format!("window {w}: ana adds {title}"));
            let page = store.page_now(id).unwrap();
            assert_eq!(page.body(), offer.page.body(), "not what was offered");
            self.chosen.insert(id, self.at(&page));
            self.pages.insert(id, page);
        }
        Who::Person(id)
    }

    fn refuses(&mut self, id: PageId) {
        if let Some((n, _)) = self.store().saved().past.first() {
            self.refused.push((*n, id));
        }
    }

    /// Someone clicks something in window `w`, on a page as that window last read it.
    fn person(&mut self, w: usize) -> Who {
        if self.windows[w].seen.is_empty() || self.dice.one_in(2) {
            self.windows[w].seen = self.store().load(Vec::new()).0;
            self.windows[w].seen.sort_by_key(|page| page.order);
        }
        let Some(seen) = self.dice.pick(&self.windows[w].seen).cloned() else {
            return Who::Slice;
        };
        let id = seen.id;
        let offered = seen.proposal.clone().filter(|_| !seen.stale());
        let who = by("ana");
        let edited = |change: Box<dyn FnOnce(&mut Page) -> bool + Send>| Ask::Edit {
            id,
            base: seen.current().id,
            change,
        };
        // What the page must say when the click counts.
        let mut says = seen.body().to_owned();
        // An offer is there to be answered.
        let dice = match offered {
            Some(_) if self.dice.one_in(2) => 6 + self.dice.below(7),
            _ => self.dice.below(16),
        };
        let (what, ask) = match (dice, offered) {
            (0, _) if self.pages.len() > 1 && self.dice.one_in(4) => {
                let base = seen.current().id;
                ("deletes", Ask::Delete { id, base })
            }
            (1..=2, _) => {
                let n = self.dice.pick(&seen.revisions).unwrap().id;
                says = seen.revision(n).unwrap().body.clone();
                ("restores", edited(Box::new(move |p| p.restore(n, who))))
            }
            (3..=4, _) => {
                let back = move |p: &mut Page| {
                    p.hand_back("ana", 5);
                    true
                };
                ("hands back", edited(Box::new(back)))
            }
            (5, _) if seen.archived.is_some() => ("brings back", edited(Box::new(Page::unarchive))),
            (6..=9, Some(offer)) => {
                says = seen.proposed_body().unwrap_or(says);
                ("accepts", edited(Box::new(move |p| p.accept(&offer, who))))
            }
            (10..=11, Some(offer)) => {
                let no = move |p: &mut Page| p.reject(&offer, None, "ana", unix());
                ("rejects", edited(Box::new(no)))
            }
            (12, Some(offer)) if seen.pending().is_some() => {
                says = self.words(&seen.proposed_body().unwrap());
                let text = named(&seen, &says);
                let save = move |p: &mut Page| p.accept_edited(&offer, text, who);
                ("accepts an edited change of", edited(Box::new(save)))
            }
            _ => {
                says = self.words(&says);
                let text = named(&seen, &says);
                let save = move |p: &mut Page| {
                    p.edit(text, who);
                    true
                };
                ("edits", edited(Box::new(save)))
            }
        };
        let result = ask.save(&self.store()).map(|_| ());
        let title = seen.title();
        self.log
            .push(format!("window {w}: ana {what} {title}: {result:?}"));

        let now = self.on_disk();
        let (before, after) = (self.pages.get(&id), now.get(&id));
        if what == "deletes" && result.is_ok() {
            assert_eq!(after, None);
            self.pages.remove(&id);
            self.deleted.push(id);
            self.unwanted.insert(title.to_owned());
            return Who::Person(id);
        }
        if result.is_err() {
            assert_eq!(before, after, "a click that didn't count changed the page");
            return Who::Person(id);
        }
        let (before, after) = (before.unwrap(), after.unwrap());
        assert_eq!(
            before.current(),
            seen.current(),
            "a click on an older text went over a newer one"
        );
        assert_eq!(after.body(), says, "the page doesn't say what was clicked");
        let archived = before.archived.as_ref().filter(|_| what == "brings back");
        let stood = archived.and_then(|a| a.before.as_ref());
        let stood = stood.or(before.baseline.as_ref());
        assert_eq!(after.baseline.as_ref(), stood, "nothing was judged");
        let archive = after.rejected.last().map(|r| &r.what) == Some(&Rejected::Archive);
        if after.revisions.len() > before.revisions.len() {
            self.chosen.insert(id, self.at(after));
        }
        if what == "rejects" && archive {
            self.refuses(id);
        }
        Who::Person(id)
    }

    /// `body` as a person changes it.
    fn words(&mut self, body: &str) -> String {
        self.typed += 1;
        let n = self.typed;
        match self.dice.below(6) {
            0 => format!("All mine, take {n}.\n"),
            1 => format!("{body}See[^{}].\n", 1 + self.dice.below(12)),
            2 => match self.dice.pick(&claims(body)) {
                Some((path, says)) => body.replacen(&claim(path, *says), &claim(path, WRONG), 1),
                None => format!("{n}"),
            },
            3 if body.lines().count() > 1 => body.split_once('\n').unwrap().1.to_owned(),
            _ => format!("{body}Note {n} by a person.\n"),
        }
    }

    // -----------------------------------------------------------------------
    // What holds after every step

    fn check(&mut self, who: Who) {
        let now = self.on_disk();
        let processed = number(&self.store().processed().unwrap().commit);
        for id in &self.deleted {
            assert!(!now.contains_key(id), "a deleted page is back");
        }
        for (id, before) in &self.pages {
            let after = now.get(id).expect("a page is gone that nobody deleted");
            let kept = after.revisions.get(..before.revisions.len());
            assert_eq!(kept, Some(&before.revisions[..]), "a revision is gone");
            let kept = after.rejected.get(..before.rejected.len());
            assert_eq!(kept, Some(&before.rejected[..]), "an answer is forgotten");
            match who {
                Who::Person(on) if on == *id => {}
                Who::Person(_) => assert_eq!(before, after, "a click on another page changed it"),
                Who::Slice => self.moved_rightly(before, after, processed),
            }
            one_proposal(after);
        }
        assert_eq!(now.len(), self.pages.len(), "a page came from nowhere");
        self.waits_for_a_person(&now);
        for (id, page) in &now {
            self.learn(page);
            let before = &self.pages[id];
            let title = page.title();
            if who == Who::Slice && page.revisions.len() > before.revisions.len() {
                self.log.push(format!("{title} has a new text by AutoWiki"));
            }
            if who == Who::Slice && page.proposal.is_some() && page.proposal != before.proposal {
                self.log.push(format!("{title} has a new proposal"));
            }
        }
        self.pages = now;
        self.processed = processed;
    }

    /// Nothing goes on by itself, or is asked again, that a person has the say over.
    fn waits_for_a_person(&self, now: &BTreeMap<PageId, Page>) {
        let past = self.store().saved().past;
        for two in past.windows(2) {
            let [(_, newer), (_, older)] = two else {
                unreachable!()
            };
            let unfinished = older.rebuild && older.finished.is_none();
            assert!(newer.asked || !unfinished, "it took a rebuild's place");
        }
        let newest = past.first().map(|(n, _)| *n);
        let offers = self.store().offers();
        for (_, id) in self.refused.iter().filter(|(n, _)| Some(*n) == newest) {
            let archive = now.get(id).and_then(|page| page.proposal.as_ref());
            let archive = archive.is_some_and(|p| p.what == Offered::Archive);
            let mut offers = offers.iter().filter(|offer| offer.id == *id);
            let offered = offers.any(|offer| offer.declined.is_none());
            assert!(!archive && !offered, "asked again by the same update");
        }
        for page in now.values() {
            let pending = page.pending().map_or(&[][..], |edits| &edits.changes);
            // A rebuild offers the whole text, whatever was said of its parts.
            let whole = |change: &&Change| page.revisions.iter().any(|r| r.body == change.old);
            let mut parts = pending.iter().filter(|change| !whole(change));
            let refused = |change: &Change| {
                page.rejected.iter().any(|r| match &r.what {
                    Rejected::Change(no) => same_change(no, &change.old, &change.new),
                    Rejected::Archive => false,
                })
            };
            let again = parts.any(refused);
            assert!(!again, "{}: a refused change is back", page.title());
        }
    }

    /// The commit that `page` was last compared with.
    fn at(&self, page: &Page) -> usize {
        page.baseline.as_deref().map_or(self.processed, number)
    }

    /// Slice changed `before` into `after`, and the wiki is at `processed` now.
    fn moved_rightly(&self, before: &Page, after: &Page, processed: usize) {
        let title = before.title();
        let new = &after.revisions[before.revisions.len()..];
        if before.owner() == Owner::You {
            assert!(new.is_empty(), "{title}: a person's text was changed");
        }
        let asked = before.pending().is_some() && !before.stale();
        assert!(
            !asked || new.is_empty(),
            "{title}: saved what a person was asked"
        );
        let autowiki = |origin: &Origin| matches!(origin, Origin::AutoWiki(_));
        assert!(new.len() < 2 && new.iter().all(|r| autowiki(&r.origin)));
        assert_eq!(
            before.archived, after.archived,
            "{title}: nobody clicked that"
        );
        assert_eq!(before.handed_back, after.handed_back);
        assert_eq!(before.rejected, after.rejected);

        let from = self.at(before);
        let to = after.baseline.as_deref().map_or(processed, number);
        if from == to {
            return;
        }
        let back = before.proposal.as_ref().and_then(|p| p.before.as_deref());
        if before.stale() && back.map(number) == Some(to) {
            return;
        }
        let commit = format!("c{to}");
        let made = |origin: &Origin| matches!(origin, Origin::AutoWiki(w) if w.commit == commit);
        let saved = new.iter().any(|r| made(&r.origin));
        let offers = after.proposal.as_ref();
        let offers = offers.is_some_and(|p: &Proposal| p.written.commit == commit);
        let whole = (title.to_owned(), to);
        if (saved || offers) && self.world.written.lock().unwrap().contains(&whole) {
            return;
        }
        // From where the page was, or from earlier: it covers everything in between.
        let verdicts = self.world.verdicts.lock().unwrap();
        let told = verdicts.iter().rev();
        let mut told = told.filter(|v| v.page == before.id && v.to == to && v.from <= from);
        let verdict = told.next().unwrap_or_else(|| {
            panic!("{title}: its baseline moved from c{from} to c{to} and nothing judged that")
        });
        let text = before.proposed_body();
        let text = text.as_deref().unwrap_or(before.body());
        // The judge may have read it with a change that a person has rejected since.
        let judged = verdict.body == text || !before.rejected.is_empty();
        let edits = self.world.edits.lock().unwrap();
        let edited =
            |e: &&world::Edited| e.page == before.id && e.to == to && e.saved == before.body();
        let landed = match verdict.check {
            Check::NoChange => judged,
            Check::Archive => judged && offers,
            Check::Change => {
                let mut edits = edits.iter().filter(edited);
                edits.any(|e| e.nothing || saved || offers)
            }
            Check::Lost => false,
        };
        assert!(
            landed,
            "{title}: its baseline moved from c{from} to c{to} without the change it needs, or with a text that nobody judged"
        );
    }

    /// Source ids stand for what they always did, and their lines for what the code said at their commit.
    fn learn(&mut self, page: &Page) {
        let bodies = page
            .revisions
            .iter()
            .flat_map(|r| text::markers_in(&r.body));
        let mut ids: Vec<String> = bodies.map(|(_, id)| id.to_owned()).collect();
        ids.extend(page.sources.keys().cloned());
        for id in ids {
            let source = page.sources.get(&id);
            if let Some(Source::Code(lines)) = source {
                let right = self.world.line(&lines.path, number(&lines.commit));
                assert_eq!(*lines, right, "{}: [^{id}]", page.title());
            }
            let means = source.map_or(Meaning::Nothing, meaning);
            let key = (page.id, id);
            let meant = self.meanings.entry(key).or_insert_with(|| means.clone());
            assert_eq!(
                *meant,
                means,
                "{}: a source id changed its meaning",
                page.title()
            );
        }
    }

    /// Without more trouble, updates bring every page to the newest commit, and what only AutoWiki wrote is right.
    fn end(&mut self) {
        for window in &mut self.windows {
            window.close();
        }
        self.check(Who::Slice);
        let head = self.world.head();
        for _ in 0..3 {
            self.start(0, true);
            let store = self.store();
            self.windows[0].settle(&store);
            self.check(Who::Slice);
        }
        for page in self.pages.values().filter(|p| p.archived.is_none()) {
            let title = page.title();
            // Nobody sees a rebuild's text that can't be taken any more, and nothing waits for it.
            let mut page = page.clone();
            page.drop_stale();
            assert_eq!(self.at(&page), head, "{title} was left behind");
            self.tells_of_every_merge(&page, head);
        }
        self.has_every_page(head);
        assert_eq!(self.store().processed().unwrap().commit, format!("c{head}"));
    }
}

impl Case {
    /// What `page` says of the files it cites is right, or will be when a person says yes, or a person wanted it so.
    fn tells_of_every_merge(&self, page: &Page, head: usize) {
        let archive = page.proposal.is_some() && page.pending().is_none();
        let kept = |r: &Rejection| r.what == Rejected::Archive;
        if archive || page.rejected.iter().any(kept) {
            return;
        }
        let ours = |r: &slice_core::wiki::Revision| {
            matches!(r.origin, Origin::AutoWiki(_) | Origin::Accepted(_))
        };
        let ours = page.revisions.iter().all(ours);
        let text = page.proposed_body();
        let text = text.as_deref().unwrap_or(page.body());
        let cited = text::markers_in(text);
        let cites = |path: &str| {
            let mut sources = cited.iter().filter_map(|(_, id)| page.sources.get(*id));
            sources.any(|source| source.lines().is_some_and(|lines| lines.path == path))
        };
        for (path, says) in claims(text) {
            let right = self.world.version(path, head);
            let turned_down = page.rejected.iter().any(|r| match &r.what {
                Rejected::Change(change) => {
                    claims(&change.old).contains(&(path, says))
                        && claims(&change.new).contains(&(path, right))
                }
                Rejected::Archive => false,
            });
            // A person may have typed or brought back what was wrong already.
            let was_right = self.world.version(path, self.chosen[&page.id]) == says;
            let theirs = !ours && !(was_right && cites(path));
            assert!(
                says == right || turned_down || theirs,
                "{}: a merge that changed {path} was lost",
                page.title()
            );
        }
    }

    /// Each page that a merge called for is in the wiki or was offered.
    fn has_every_page(&self, head: usize) {
        let past = self.store().saved().past;
        // A rebuild writes the pages there are, and has no judge.
        let rebuilt = past.iter().filter(|(_, r)| r.rebuild);
        let rebuilt = rebuilt.map(|(_, r)| number(&r.commit)).max().unwrap_or(1);
        let from = rebuilt.max(*self.world.blind.lock().unwrap());
        let offers = self.store().offers();
        for title in (from + 1..=head).filter_map(|at| self.world.adds(at)) {
            let there = self.pages.values().any(|page| page.title() == title)
                || offers.iter().any(|offer| offer.page.title() == title)
                || self.unwanted.contains(&title);
            assert!(there, "{title} was never offered");
        }
    }
}

/// `page`'s title over `body`.
fn named(page: &Page, body: &str) -> Text {
    Text {
        title: page.title().into(),
        body: body.into(),
        summary: String::new(),
    }
}

/// No change stands twice in what `page` offers.
fn one_proposal(page: &Page) {
    let Some(edits) = page.pending() else { return };
    let mut old: Vec<&str> = edits.changes.iter().map(|c| c.old.as_str()).collect();
    old.sort();
    old.dedup();
    assert_eq!(
        old.len(),
        edits.changes.len(),
        "{}: offered twice",
        page.title()
    );
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let (path, name) = entry.map(|e| (e.path(), e.file_name())).unwrap();
        match path.is_dir() {
            true => copy(&path, &to.join(name)),
            false => drop(fs::copy(&path, to.join(name)).unwrap()),
        }
    }
}

/// One run, and its steps. `Err`: what broke, and the steps that led there.
fn run(seed: u64) -> Result<Vec<String>, String> {
    let mut case = Case::new(seed);
    let whole = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for _ in 0..STEPS {
            case.step();
        }
        case.end();
    }));
    let log = std::mem::take(&mut case.log);
    match whole {
        Ok(()) => Ok(log),
        Err(_) => Err(format!("seed {seed}:\n  {}", log.join("\n  "))),
    }
}

fn number_from<T: std::str::FromStr<Err: Debug>>(name: &str) -> Option<T> {
    std::env::var(name).ok().map(|n| n.parse().unwrap())
}

#[test]
fn nothing_a_person_relies_on_breaks_in_any_order_of_things() {
    let (first, runs) = match number_from("SLICE_WIKI_SEED") {
        Some(seed) => (seed, 1),
        None => (0, number_from("SLICE_WIKI_RUNS").unwrap_or(RUNS)),
    };
    let next = AtomicU64::new(first);
    let broken = Mutex::new(Vec::new());
    let steps = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism()
            .map_or(4, usize::from)
            .min(8)
        {
            scope.spawn(|| {
                while broken.lock().unwrap().is_empty() {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed >= first + runs {
                        return;
                    }
                    match run(seed) {
                        Ok(log) => {
                            let mut steps = steps.lock().unwrap();
                            for kind in KINDS {
                                let times = log.iter().filter(|line| line.contains(kind)).count();
                                *steps.entry(kind).or_insert(0) += times;
                            }
                        }
                        Err(why) => broken.lock().unwrap().push(why),
                    }
                }
            });
        }
    });
    let broken = broken.into_inner().unwrap();
    let steps = steps.into_inner().unwrap();
    println!("seeds {first} to {}: {steps:#?}", first + runs - 1);
    assert!(
        broken.is_empty(),
        "repeat with SLICE_WIKI_SEED: {}",
        broken.join("\n")
    );
    let missing: Vec<_> = steps.iter().filter(|(_, times)| **times == 0).collect();
    assert!(
        runs < RUNS || missing.is_empty(),
        "never happened: {missing:?}"
    );
}
