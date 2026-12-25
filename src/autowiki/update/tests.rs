//! Updates in the real app loop, with stand-ins for GitHub and for the machine that holds the repository: nothing here
//! runs Git or a coding tool.

mod interleaved;
mod nothing_lost;
mod tried;
mod trouble;

use super::*;
use crate::autowiki::first::tests::fake::{Fake, error};
use crate::autowiki::first::tests::{by_hand, settled, store, toasted, wait, window};
use crate::autowiki::record::Outcome;
use crate::autowiki::store::Attempt;
use crate::autowiki::{Refusal, new_id};
use rune::Runtime;
use slice_core::harness::Harness;
use slice_core::job::JobErrorKind;
use slice_core::wiki::judge::Check;
use slice_core::wiki::merged::MergedPr;
use slice_core::wiki::plan::Runner;
use slice_core::wiki::{
    Change, Lines, Offered, Origin, Owner, Page, Question, Signed, Source, Text, Written,
};
use std::sync::{Arc, Mutex};

const HOUR: u64 = 3600;

pub(super) fn by(name: &str) -> Signed {
    Signed {
        name: name.into(),
        initials: "A".into(),
        at: 5,
    }
}

pub(super) fn written(commit: &str, prs: &[u32]) -> Written {
    Written {
        prs: prs.to_vec(),
        commit: commit.into(),
        tool: Harness::Claude,
        model: None,
    }
}

pub(super) fn change(old: &str, new: &str) -> Change {
    Change {
        old: old.into(),
        new: new.into(),
        pr: Some(7),
        sources: Vec::new(),
    }
}

/// A page by AutoWiki at c1.
pub(super) fn page(title: &str, body: &str) -> Page {
    let text = Text {
        title: title.into(),
        body: body.into(),
        summary: String::new(),
    };
    let origin = Origin::AutoWiki(written("c1", &[]));
    Page {
        baseline: Some("c1".into()),
        lines_at: None,
        questions: vec![Question::Own(format!("What is {title}?"))],
        ..Page::new(new_id(), "Engineering", 0, text, by("AutoWiki"), origin)
    }
}

pub(super) fn merged(from: &str, to: &str, prs: &[(u32, u64)]) -> Merged {
    let pr = |(number, merged_at): &(u32, u64)| MergedPr {
        trusted: true,
        number: *number,
        title: format!("PR {number}"),
        body: String::new(),
        author: "ana".into(),
        merged_at: *merged_at,
        commits: Vec::new(),
        discussion: Vec::new(),
        files: vec![format!("src/{number}.rs")],
    };
    Merged {
        from: from.into(),
        to: to.into(),
        prs: prs.iter().map(pr).collect(),
        ..Merged::default()
    }
}

pub(super) fn record(started: u64) -> UpdateRecord {
    UpdateRecord {
        started,
        finished: None,
        asked: false,
        rebuild: false,
        runner: Runner {
            harness: Harness::Claude,
            model: None,
            effort: None,
        },
        branch: "main".into(),
        from: "c1".into(),
        commit: "c2".into(),
        prs: Vec::new(),
        direct: 0,
        pages: Vec::new(),
        created: Vec::new(),
        jobs: Vec::new(),
        stopped: None,
        waits: None,
    }
}

/// The default branch on GitHub: commits c1, c2 and so on, each but the first a merged PR with the commit's number.
#[derive(Default)]
struct Hub {
    /// When each PR merged.
    merged: Mutex<Vec<u64>>,
    trouble: Mutex<Option<String>>,
    /// Commits before this one were rewritten.
    first: Mutex<usize>,
    asked: Mutex<Vec<(String, String)>>,
    /// Files that commits without a pull request changed, whatever range is asked for.
    direct: Mutex<Vec<String>>,
    /// The most commits it looks up.
    most: Mutex<Option<usize>>,
}

impl Hub {
    fn head(&self) -> Head {
        Head {
            branch: "main".into(),
            commit: format!("c{}", self.merged.lock().unwrap().len() + 1),
        }
    }
}

impl Merges for Hub {
    fn merged_since(&self, _: &str, from: &str, to: &str) -> Result<Since, String> {
        self.asked.lock().unwrap().push((from.into(), to.into()));
        if let Some(why) = self.trouble.lock().unwrap().clone() {
            return Err(why);
        }
        let n = |commit: &str| commit[1..].parse::<usize>().unwrap();
        if n(from) < *self.first.lock().unwrap() {
            return Ok(Since::Rewritten);
        }
        if n(from) > n(to) {
            return Ok(Since::Ahead);
        }
        let all = self.merged.lock().unwrap();
        let most = self.most.lock().unwrap().unwrap_or(usize::MAX);
        let prs: Vec<(u32, u64)> = (n(from) + 1..=n(to))
            .take(most)
            .map(|n| (n as u32, all[n - 2]))
            .collect();
        Ok(Since::Merged(Box::new(Merged {
            direct_files: self.direct.lock().unwrap().clone(),
            cut: n(to) - n(from) > most,
            ..merged(from, to, &prs)
        })))
    }
}

/// A wiki on disk at c1, its repository, and GitHub.
struct Rig {
    dir: tempfile::TempDir,
    fake: Arc<Fake>,
    hub: Arc<Hub>,
}

impl Rig {
    /// Pages with these titles, which all say "5 seconds". The judge wants each changed.
    fn new(titles: &[&str]) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::new(&[]);
        let store = store(dir.path());
        for (order, title) in (0..).zip(titles) {
            let body = format!("{title} waits 5 seconds.\n");
            let page = Page {
                order,
                ..page(title, &body)
            };
            store.create(&page).unwrap();
            fake.checks
                .lock()
                .unwrap()
                .insert((*title).into(), Check::Change);
        }
        store.bring_to("main", "c1").unwrap();
        let hub = Arc::default();
        Rig { dir, fake, hub }
    }

    fn check(&self, title: &str, check: Check) {
        self.fake.checks.lock().unwrap().insert(title.into(), check);
    }

    fn open(&self) -> Runtime<State> {
        let mut rt = window(&self.fake, Some(self.dir.path()));
        rt.state.autowiki.updates.work.merges = Some(self.hub.clone());
        rt
    }

    /// PRs merged `ago` seconds ago, on GitHub. The machine's next copy has them.
    fn merge(&self, ago: &[u64]) {
        let mut all = self.hub.merged.lock().unwrap();
        all.extend(ago.iter().map(|ago| unix() - ago));
        *self.fake.commit.lock().unwrap() = format!("c{}", all.len() + 1);
    }

    /// The inbox refreshes in `rt`, and what merged is read.
    fn refresh(&self, rt: &mut Runtime<State>) {
        let head = self.hub.head();
        rt.update(|s, tx| refreshed(s, Some(head), tx));
        rt.frame(0.1);
        rt.frame(0.1);
        wait(rt, "what merged", |s| !s.autowiki.updates.work.reading());
    }

    /// Its text rests on `path`, too.
    fn cites(&self, title: &str, path: &str) {
        let id = self.page(title).id;
        let lines = Lines {
            path: path.into(),
            start: 1,
            end: 2,
            hash: String::new(),
            commit: "c1".into(),
        };
        store(self.dir.path())
            .revisit(id, |p| {
                p.sources.insert("1".into(), Source::Code(lines));
                let newest = p.revisions.last_mut().unwrap();
                newest.body = format!("{} See[^1].\n", newest.body.trim_end());
            })
            .unwrap();
    }

    fn page(&self, title: &str) -> Page {
        let (pages, _) = store(self.dir.path()).load(Vec::new());
        pages.into_iter().find(|p| p.title() == title).unwrap()
    }

    fn says(&self, title: &str) -> String {
        self.page(title).body().to_owned()
    }

    fn at(&self, title: &str) -> String {
        self.page(title).baseline.unwrap()
    }

    fn processed(&self) -> String {
        store(self.dir.path()).processed().unwrap().commit
    }

    fn records(&self) -> Vec<(u32, UpdateRecord)> {
        store(self.dir.path()).saved().past
    }

    fn judged(&self) -> usize {
        self.fake.seen(|s| s.judged.len())
    }

    /// Titles of the pages whose edit jobs started.
    fn edited(&self) -> Vec<String> {
        self.fake
            .seen(|s| s.revised.iter().map(|r| r.page.title.clone()).collect())
    }

    /// A person saves `title` in another window.
    fn typed(&self, title: &str, body: &str) {
        let page = self.page(title);
        let text = Text {
            title: title.into(),
            body: body.into(),
            summary: String::new(),
        };
        store(self.dir.path())
            .change(page.id, page.current().id, |p| p.edit(text, by("ana")))
            .unwrap();
    }
}

fn idle(s: &State) -> bool {
    let updates = &s.autowiki.updates;
    let at_work = updates.running.is_some() || updates.work.run().is_some();
    !at_work && !updates.work.reading() && !s.autowiki.busy()
}

/// Waits until the update at work, if any, is over and shown.
fn over(rt: &mut Runtime<State>) {
    wait(rt, "the update", idle);
    rt.frame(0.1);
}

fn freshness(rt: &Runtime<State>, title: &str) -> Freshness {
    let wiki = &rt.state.autowiki;
    wiki.freshness(wiki.find(title).unwrap())
}

/// `title` is behind by these pull requests alone.
fn behind(rt: &Runtime<State>, title: &str, prs: &[u32]) -> bool {
    freshness(rt, title)
        == Freshness::Behind {
            prs: prs.to_vec(),
            direct: false,
        }
}

fn stage(s: &State) -> Option<Stage> {
    s.autowiki.updates.running.as_ref().map(|r| r.stage)
}

fn outcomes(record: &UpdateRecord) -> Vec<(&str, &Outcome)> {
    let pages = record.pages.iter();
    pages.map(|p| (p.title.as_str(), &p.outcome)).collect()
}

#[test]
fn a_page_that_fails_is_covered_by_the_next_update_over_its_full_range() {
    let rig = Rig::new(&["One", "Two", "Three", "Four"]);
    rig.fake.checks.lock().unwrap().remove("Four");
    rig.fake.fail(
        "Two",
        vec![error(JobErrorKind::InvalidOutput, "No usable answer.")],
    );
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);

    assert_eq!(rig.says("One"), "One waits 8 seconds.\n");
    assert_eq!(rig.says("Three"), "Three waits 8 seconds.\n");
    assert_eq!(rig.says("Two"), "Two waits 5 seconds.\n");
    let at = |rig: &Rig| ["One", "Two", "Three", "Four"].map(|t| rig.at(t));
    assert_eq!(at(&rig), ["c2", "c1", "c2", "c2"], "one nobody listed too");
    assert_eq!(rig.processed(), "c2");
    let (n, record) = rig.records().remove(0);
    assert_eq!((n, record.prs.len(), record.asked), (1, 1, false));
    assert!(record.finished.is_some() && record.stopped.is_none());
    assert_eq!(outcomes(&record).len(), 3, "not the page nothing touched");
    let two = rt.state.autowiki.find("Two").unwrap();
    let why = Freshness::Failed("No usable answer.".into());
    assert_eq!(rt.state.autowiki.freshness(two), why);
    let one = rig.page("One");
    let Origin::AutoWiki(by) = &one.current().origin else {
        panic!("a person's?")
    };
    assert_eq!((by.commit.as_str(), &by.prs), ("c2", &vec![2]));

    // Nothing starts for it alone, until something merges.
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.judged(), 1);
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.says("Two"), "Two waits 8 seconds.\n");
    let request = rig.fake.seen(|s| {
        let two = s.revised.iter().rfind(|r| r.page.title == "Two");
        two.unwrap().clone()
    });
    assert_eq!(request.page.baseline, "c1");
    let prs: Vec<u32> = request.merged.prs.iter().map(|pr| pr.number).collect();
    assert_eq!(prs, [2, 3]);
    assert_eq!(at(&rig), ["c3"; 4]);
    let two = rt.state.autowiki.find("Two").unwrap();
    assert_eq!(rt.state.autowiki.freshness(two), Freshness::Current);
}

#[test]
fn a_persons_page_gets_one_proposal_that_the_next_update_revises() {
    let rig = Rig::new(&["One"]);
    rig.typed("One", "Mine. One waits 5 seconds.\n");
    for commit in ["c2", "c3"] {
        rig.merge(&[HOUR]);
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        over(&mut rt);
        let page = rig.page("One");
        assert_eq!(page.body(), "Mine. One waits 5 seconds.\n");
        assert_eq!(page.owner(), Owner::You);
        let proposal = page.proposal.as_ref().unwrap();
        assert_eq!(proposal.before.as_deref(), Some("c1"));
        assert_eq!(
            page.proposed_body().unwrap(),
            "Mine. One waits 8 seconds.\n"
        );
        assert_eq!(page.baseline.as_deref(), Some(commit));
    }
    let request = rig.fake.seen(|s| s.revised.last().unwrap().clone());
    assert_eq!(request.pending.unwrap().changes.len(), 1);
}

#[test]
fn with_ask_me_first_a_managed_page_only_gets_a_proposal() {
    let rig = Rig::new(&["One"]);
    let mut rt = rig.open();
    let settings = Settings {
        managed: ManagedPages::Ask,
        ..Settings::default()
    };
    rt.update(|s, tx| set(s, settings, tx));
    over(&mut rt);
    assert_eq!(rt.state.autowiki.updates.settings, settings);
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    let page = rig.page("One");
    assert_eq!(page.revisions.len(), 1);
    assert!(page.proposal.is_some());
}

#[test]
fn a_person_who_saves_during_an_update_keeps_their_text() {
    let rig = Rig::new(&["One", "Two"]);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "the judge", |s| stage(s) == Some(Stage::Judging));
    settled("the judge's job", || rig.judged() == 1);
    rig.fake.pass();
    settled("two edits", || rig.edited().len() == 2);
    // One in another window, where the change still fits; the other in this one, where it doesn't.
    rig.typed("One", "One waits 5 seconds. Ask Ben.\n");
    let two = rig.page("Two");
    let mine = Text {
        title: "Two".into(),
        body: "All mine.\n".into(),
        summary: String::new(),
    };
    rt.state
        .autowiki
        .change(two.id, 1, |p| p.edit(mine, by("kk")))
        .unwrap();
    rig.fake.hold(false);
    over(&mut rt);

    let one = rig.page("One");
    assert_eq!(one.body(), "One waits 5 seconds. Ask Ben.\n");
    assert!(one.proposed_body().unwrap().contains("8 seconds. Ask Ben."));
    let two = rig.page("Two");
    assert_eq!((two.body(), &two.proposal), ("All mine.\n", &None));
    assert_eq!(
        two.baseline.as_deref(),
        Some("c1"),
        "covered again next time"
    );
    let record = rig.records().remove(0).1;
    let says = outcomes(&record);
    assert!(matches!(says[0].1, Outcome::Proposed { .. }));
    assert!(matches!(says[1].1, Outcome::Failed { .. }));
}

#[test]
fn twelve_merges_made_while_slice_was_closed_give_one_update() {
    let rig = Rig::new(&["One"]);
    let ago: Vec<u64> = (0..12).map(|n| 13 * HOUR - n * HOUR).collect();
    rig.merge(&ago);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    rig.refresh(&mut rt);
    over(&mut rt);
    let records = rig.records();
    assert_eq!((records.len(), records[0].1.prs.len()), (1, 12));
    assert_eq!((rig.judged(), rig.processed().as_str()), (1, "c13"));
    assert_eq!(rt.state.autowiki.updates_of(5).count(), 1);
}

#[test]
fn merges_wait_ten_minutes_and_pages_say_that_they_are_behind() {
    let rig = Rig::new(&["One", "Two"]);
    rig.cites("One", "src/2.rs");
    rig.merge(&[60, 30]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "what merged", |s| s.autowiki.updates.due.is_some());
    let due = rt.state.autowiki.updates.due.unwrap();
    assert!((530..=540).contains(&(due - unix())), "{due}");
    assert!(idle(&rt.state));
    assert!(behind(&rt, "One", &[2]));
    assert_eq!(freshness(&rt, "Two"), Freshness::Current);
    assert!(active(&rt.state));

    // A person needn't wait.
    rt.update(now);
    assert!(cannot_start(&rt.state).is_some());
    over(&mut rt);
    assert!(rig.records()[0].1.asked);
    assert_eq!(rig.processed(), "c3");
    rt.update(now);
    over(&mut rt);
    assert_eq!(rig.records().len(), 1, "there was nothing to do");
    assert!(toasted(&rt.state, "up to date"));
}

#[test]
fn the_days_limit_counts_failures_and_holds_after_a_restart() {
    let rig = Rig::new(&["One"]);
    let limits = Limits {
        updates_per_day: 2,
        ..Limits::default()
    };
    store(rig.dir.path())
        .change_setup(|setup| setup.limits = limits)
        .unwrap();
    let failure = || error(JobErrorKind::InvalidOutput, "No usable answer.");
    rig.fake.fail("judge", vec![failure(), failure()]);
    for n in 1..=3 {
        rig.merge(&[HOUR]);
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        over(&mut rt);
        rig.refresh(&mut rt);
        over(&mut rt);
        assert_eq!(rig.judged(), n.min(2), "each merge is tried once");
        if n == 3 {
            let due = rt.state.autowiki.updates.due.unwrap();
            assert!(due > unix() + 23 * HOUR);
            rt.update(now);
            over(&mut rt);
            assert_eq!(rig.judged(), 3, "a person may");
        }
    }
    assert_eq!(rig.processed(), "c4");
}

#[test]
fn too_many_pages_wait_for_a_person() {
    let rig = Rig::new(&["One", "Two", "Three"]);
    rig.check("Three", Check::NoChange);
    let limits = Limits {
        pages_per_update: 1,
        ..Limits::default()
    };
    store(rig.dir.path())
        .change_setup(|setup| setup.limits = limits)
        .unwrap();
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let updates = &rt.state.autowiki.updates;
    assert!(updates.past[0].1.waits.is_some() && updates.due.is_none());
    assert!(rig.edited().is_empty());
    assert_eq!(["One", "Three"].map(|t| rig.at(t)), ["c1", "c2"]);
    assert_eq!(rig.processed(), "c1");

    drop(rt);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.judged(), 1, "it still waits");
    rt.update(go_on);
    over(&mut rt);
    assert_eq!((rig.judged(), rig.edited().len()), (1, 2));
    let records = rig.records();
    assert_eq!(records.len(), 1);
    assert!(records[0].1.finished.is_some() && records[0].1.waits.is_none());
    assert_eq!(rig.processed(), "c2");
}

#[test]
fn a_new_page_is_offered_once_and_joins_the_wiki_by_a_click() {
    let rig = Rig::new(&["One"]);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into(), "Queues".into(), "webhooks".into()];
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let offers = &rt.state.autowiki.updates.offers;
    let titles: Vec<&str> = offers.iter().map(|o| o.page.title()).collect();
    assert_eq!(titles, ["Queues", "Webhooks"]);
    let (queues, webhooks) = (offers[0].id, offers[1].id);
    assert_eq!(rt.state.autowiki.pages.len(), 1);
    rt.update(|s, tx| accept_page(s, webhooks, tx));
    rt.update(|s, tx| accept_page(s, webhooks, tx));
    rt.update(|s, tx| decline_page(s, queues, Some("  ".into()), tx));
    over(&mut rt);
    let page = rig.page("Webhooks");
    assert_eq!(
        (page.id, page.order, page.owner()),
        (webhooks, 1, Owner::AutoWiki)
    );
    let offers = &rt.state.autowiki.updates.offers;
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].declined.as_ref().unwrap().why, None);

    *rig.fake.create.lock().unwrap() = Vec::new();
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    let declined = rig.fake.seen(|s| s.judged.last().unwrap().declined.clone());
    assert_eq!((declined.len(), declined[0].title.as_str()), (1, "Queues"));
    assert_eq!(rig.at("Webhooks"), "c3");

    // A person has a page with that name by now.
    store(rig.dir.path()).create(&by_hand("queues")).unwrap();
    rt.update(|s, tx| accept_page(s, queues, tx));
    over(&mut rt);
    assert!(toasted(&rt.state, "You already have a page named queues."));
}

#[test]
fn a_page_about_something_gone_is_only_offered_for_archiving() {
    let rig = Rig::new(&["One"]);
    rig.check("One", Check::Archive);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let page = rig.page("One");
    let proposal = page.proposal.clone().unwrap();
    assert_eq!((&proposal.what, &page.archived), (&Offered::Archive, &None));
    assert!(rig.edited().is_empty());
    store(rig.dir.path())
        .revisit(page.id, |p| p.accept(&proposal, by("ana")))
        .unwrap();
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    let request = rig.fake.seen(|s| s.judged.last().unwrap().clone());
    assert!(request.pages.is_empty() && request.archived == ["One"]);
    assert_eq!(rig.at("One"), "c2", "caught up once it is back");
}

#[test]
fn an_unchanged_page_catches_up_before_the_next_page_finishes() {
    let rig = Rig::new(&["One", "Two"]);
    rig.check("Two", Check::NoChange);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "the judge", |s| stage(s) == Some(Stage::Judging));
    settled("the judge's job", || rig.judged() == 1);
    rig.fake.pass();
    // Poll while the update moves from Judging into Editing so a poll landing
    // right after take() cannot starve the refresh after settle_the_rest().
    wait(&mut rt, "One's edit", |s| {
        stage(s) == Some(Stage::Editing) && rig.edited().len() == 1
    });
    wait(&mut rt, "Two to catch up", |s| {
        !s.autowiki.busy()
            && s.autowiki
                .find("Two")
                .is_some_and(|p| p.baseline.as_deref() == Some("c2"))
    });
    assert_eq!(freshness(&rt, "Two"), Freshness::Current);
    rig.fake.hold(false);
    over(&mut rt);
}
