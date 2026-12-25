//! The repository, GitHub and the coding tool of the interleaving test. The tool answers truthfully, and only when the
//! test lets a job go.

use crate::autowiki::first::run::Machine;
use crate::autowiki::first::tests::fake::{error, job_use};
use crate::autowiki::first::tests::planned;
use crate::autowiki::update::Merges;
use crate::autowiki::{now, update::tests::merged};
use crate::github::merged::Since;
use slice_core::job::{JobError, JobErrorKind};
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::judge::{Check, JudgeRequest, Judged, PageCheck, PlannedPage, Why};
use slice_core::wiki::plan::{JobKind, Outline, PlanRequest, Worked};
use slice_core::wiki::revise::{ReviseRequest, Revised};
use slice_core::wiki::write::{PageRequest, WrittenPage};
use slice_core::wiki::{Anchors, Change, Edits, Lines, PageId, Rejected, Rejection, Source, text};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Files that merges change.
pub const FILES: [&str; 3] = ["src/a.rs", "src/b.rs", "src/c.rs"];

pub fn number(commit: &str) -> usize {
    commit[1..].parse().unwrap()
}

/// What the page `page` at `from` was told about `to`.
pub struct Verdict {
    pub page: PageId,
    pub from: usize,
    pub to: usize,
    pub check: Check,
    /// The text it was about.
    pub body: String,
}

/// An edit job of `page` that answered.
pub struct Edited {
    pub page: PageId,
    pub to: usize,
    /// It found nothing to change.
    pub nothing: bool,
    /// The text it was about.
    pub saved: String,
}

#[derive(Default)]
pub struct World {
    pub seed: u64,
    /// The files each merge changed. The first one made commit c2.
    pub merges: Mutex<Vec<Vec<&'static str>>>,
    pub verdicts: Mutex<Vec<Verdict>>,
    pub edits: Mutex<Vec<Edited>>,
    /// Pages written whole, by title, and the commit they describe.
    pub written: Mutex<Vec<(String, usize)>>,
    /// Up to here a wiki without pages was judged, so nothing told that a page was missing.
    pub blind: Mutex<usize>,
}

impl World {
    pub fn head(&self) -> usize {
        self.merges.lock().unwrap().len() + 1
    }

    /// How often `path` changed up to commit `at`: what its one line says.
    pub fn version(&self, path: &str, at: usize) -> usize {
        let merges = self.merges.lock().unwrap();
        let until = merges.iter().take(at - 1);
        until.filter(|files| files.contains(&path)).count()
    }

    /// The line of `path` that says its version, at commit `at`.
    pub fn line(&self, path: &str, at: usize) -> Lines {
        let version = self.version(path, at);
        Lines {
            path: path.into(),
            start: version as u32 + 1,
            end: version as u32 + 1,
            hash: format!("{path}@{version}"),
            commit: format!("c{at}"),
        }
    }

    /// The last pull request up to commit `at` that changed `path`.
    fn cause(&self, path: &str, at: usize) -> Option<u32> {
        let merges = self.merges.lock().unwrap();
        let place = merges[..at - 1]
            .iter()
            .rposition(|files| files.contains(&path))?;
        Some(place as u32 + 2)
    }

    /// The page that the wiki lacks since commit `at`, when that merge added something new.
    pub fn adds(&self, at: usize) -> Option<String> {
        let new = mixed(self.seed ^ (at as u64) << 32).is_multiple_of(5);
        new.then(|| format!("Part {at}"))
    }

    /// The new pages that the changes since the oldest page tell of, as the real judge finds them.
    fn missing(&self, request: &JudgeRequest, to: usize) -> Vec<PlannedPage> {
        let baselines = request.pages.iter().map(|page| number(&page.baseline));
        let Some(from) = baselines.min() else {
            *self.blind.lock().unwrap() = to;
            return Vec::new();
        };
        let known = |title: &String| {
            request.pages.iter().any(|page| page.title == *title)
                || request.archived.contains(title)
                || request
                    .declined
                    .iter()
                    .any(|page| page.title == *title && self.still_reads(&page.cited, to))
        };
        let new = (from + 1..=to).filter_map(|at| self.adds(at));
        new.filter(|title| !known(title))
            .map(|title| PlannedPage {
                plan: planned(&title),
                reason: "Nothing covers it.".into(),
            })
            .collect()
    }

    fn still_reads(&self, cited: &[Source], to: usize) -> bool {
        let mut lines = cited.iter().filter_map(Source::lines);
        lines.all(|old| self.line(&old.path, to).hash == old.hash)
    }

    fn write(&self, request: &PageRequest) -> WrittenPage {
        let to = number(&request.copy.commit);
        let mut body = String::new();
        let mut sources = BTreeMap::new();
        for (id, path) in (1..).zip(FILES) {
            body.push_str(&format!(
                "{}[^{id}].\n",
                claim(path, self.version(path, to))
            ));
            sources.insert(id.to_string(), Source::Code(self.line(path, to)));
        }
        let mut written = self.written.lock().unwrap();
        written.push((request.page.title.clone(), to));
        WrittenPage {
            body,
            sources,
            reasons: Vec::new(),
            gaps: Vec::new(),
            removed: Vec::new(),
        }
    }

    fn judge(&self, request: &JudgeRequest) -> Judged {
        let to = number(&request.copy.commit);
        let pages = request.pages.iter().map(|page| {
            let from = number(&page.baseline);
            let mut anchors = Anchors::default();
            for (id, source) in &page.sources {
                let Some(old) = source.lines() else { continue };
                let new = self.line(&old.path, to);
                if new.hash != old.hash {
                    anchors.sources.insert(id.clone(), Source::Code(new));
                }
            }
            let cited = text::cited(&page.body);
            let cited: BTreeSet<&str> = cited
                .iter()
                .filter_map(|id| Some(page.sources.get(id)?.lines()?.path.as_str()))
                .collect();
            let touched = |path: &&str| self.version(path, from) != self.version(path, to);
            let listed: Vec<Why> = cited
                .into_iter()
                .filter(touched)
                .map(|path| Why::LinesChanged(path.into()))
                .collect();
            let wrong = |(path, says): (&str, usize)| self.version(path, to) != says;
            // What is gone stays gone for some merges, so a page that waits to be archived is judged so again.
            let when = to as u64 / 8;
            let archive = !request.keep.iter().any(|(id, _)| *id == page.id)
                && mixed(self.seed ^ when ^ (page.title.len() as u64) << 8).is_multiple_of(9);
            let check = match () {
                _ if listed.is_empty() => Check::NoChange,
                _ if archive => Check::Archive,
                _ if claims(&page.body).into_iter().any(wrong) => Check::Change,
                _ => Check::NoChange,
            };
            PageCheck {
                page: page.id,
                reason: listed.iter().map(Why::to_string).collect(),
                listed,
                check,
                evidence: String::new(),
                anchors,
            }
        });
        let pages: Vec<PageCheck> = pages.collect();
        let mut verdicts = self.verdicts.lock().unwrap();
        for (check, page) in pages.iter().zip(&request.pages) {
            verdicts.push(Verdict {
                page: check.page,
                from: number(&page.baseline),
                to,
                check: check.check,
                body: page.body.clone(),
            });
        }
        Judged {
            pages,
            create: self.missing(request, to),
            questions: Vec::new(),
        }
    }

    /// Makes every claim of the saved text right, but for what a person turned down.
    fn edit(&self, request: &ReviseRequest) -> Revised {
        let to = number(&request.copy.commit);
        let mut out = Revised {
            edits: Edits::default(),
            removed: Vec::new(),
            turned_down: 0,
        };
        let mut next = request.next_source;
        for (path, says) in claims(&request.saved) {
            let version = self.version(path, to);
            if version == says {
                continue;
            }
            let (mut old, mut new) = (claim(path, says), claim(path, version));
            // A text that says it twice: its marker tells which one is meant.
            if let [_, first, _, ..] = request.saved.split(&old).collect::<Vec<_>>()[..] {
                let marker = first.split_inclusive(']').next();
                let marker = marker.filter(|m| m.starts_with("[^")).unwrap_or("");
                old.push_str(marker);
                new.push_str(marker);
            }
            // The marker behind it, or in it.
            let after = request.saved.split_once(&claim(path, says));
            let own = after.and_then(|(_, rest)| rest.strip_prefix("[^")?.split_once(']'));
            let own = own.map(|(id, _)| id.to_owned());
            let own = own.filter(|id| {
                let lines = request.page.sources.get(id).and_then(Source::lines);
                lines.is_some_and(|lines| lines.path == path)
            });
            if self.refused(&request.rejected, &old, &new, to) {
                out.turned_down += 1;
                continue;
            }
            let pr = self.cause(path, to);
            let mut change = Change {
                old,
                new,
                pr,
                sources: own.into_iter().collect(),
            };
            if let Some(number) = pr {
                let source = Source::PullRequest { number };
                let pending = request.pending.iter().flat_map(|edits| &edits.sources);
                let known = pending
                    .chain(&out.edits.sources)
                    .find(|(_, s)| **s == source);
                let id = known.map_or_else(
                    || {
                        next += 1;
                        (next - 1).to_string()
                    },
                    |(id, _)| id.clone(),
                );
                change.new.push_str(&format!("[^{id}]"));
                change.sources.push(id.clone());
                out.edits.sources.insert(id, source);
            }
            out.edits.changes.push(change);
        }
        self.edits.lock().unwrap().push(Edited {
            page: request.page.id,
            to,
            nothing: out.edits.changes.is_empty(),
            saved: request.saved.clone(),
        });
        out
    }

    /// Whether a person turned this change down, over code that reads the same at commit `to`.
    fn refused(&self, rejected: &[Rejection], old: &str, new: &str, to: usize) -> bool {
        rejected.iter().any(|r| match &r.what {
            Rejected::Change(change) => {
                same_change(change, old, new) && self.still_reads(&r.cited, to)
            }
            Rejected::Archive => false,
        })
    }
}

/// Whether `change` makes `new` of `old`, whatever it cites.
pub fn same_change(change: &Change, old: &str, new: &str) -> bool {
    change.old == old && change.new.split('[').next() == new.split('[').next()
}

pub fn claim(path: &str, version: usize) -> String {
    format!("{path} is at {version}")
}

/// The files `body` tells the version of, each once.
pub fn claims(body: &str) -> Vec<(&'static str, usize)> {
    let says = |path: &'static str| {
        let (_, rest) = body.split_once(&format!("{path} is at "))?;
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        Some((path, rest[..digits].parse().ok()?))
    };
    FILES.into_iter().filter_map(says).collect()
}

impl Merges for World {
    fn merged_since(&self, _: &str, from: &str, to: &str) -> Result<Since, String> {
        let prs: Vec<(u32, u64)> = (number(from) + 1..=number(to))
            .map(|n| (n as u32, now() - 3600))
            .collect();
        Ok(Since::Merged(Box::new(merged(from, to, &prs))))
    }
}

/// How a job goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Well,
    Badly,
    OverTheLimit,
}

/// One update's machine. Its copies and jobs wait until the test lets them go.
pub struct Desk {
    pub world: Arc<World>,
    waiting: Mutex<BTreeMap<String, Option<Go>>>,
    told: Condvar,
    /// Nothing waits any more.
    pub open: AtomicBool,
}

impl Desk {
    pub fn new(world: &Arc<World>, open: bool) -> Arc<Desk> {
        Arc::new(Desk {
            world: world.clone(),
            waiting: Mutex::default(),
            told: Condvar::new(),
            open: AtomicBool::new(open),
        })
    }

    /// What waits now, by name.
    pub fn waiting(&self) -> Vec<String> {
        let waiting = self.waiting.lock().unwrap();
        let untold = waiting.iter().filter(|(_, go)| go.is_none());
        untold.map(|(name, _)| name.clone()).collect()
    }

    pub fn tell(&self, name: &str, go: Go) {
        self.waiting.lock().unwrap().insert(name.into(), Some(go));
        self.told.notify_all();
    }

    fn wait(&self, name: &str, cancel: &AtomicBool) -> Result<(), JobError> {
        let mut waiting = self.waiting.lock().unwrap();
        waiting.insert(name.into(), None);
        let go = loop {
            if cancel.load(Ordering::Acquire) {
                waiting.remove(name);
                return Err(error(JobErrorKind::Cancelled, "The job was cancelled."));
            }
            if self.open.load(Ordering::Acquire) {
                break Go::Well;
            }
            if let Some(go) = waiting[name] {
                break go;
            }
            let wait = self.told.wait_timeout(waiting, Duration::from_millis(1));
            waiting = wait.unwrap().0;
        };
        waiting.remove(name);
        match go {
            Go::Well => Ok(()),
            Go::Badly => Err(error(JobErrorKind::InvalidOutput, "No usable answer.")),
            Go::OverTheLimit => Err(error(JobErrorKind::Limited, "You've hit your limit.")),
        }
    }
}

impl Machine for Desk {
    fn connect(&self) -> Result<(), String> {
        Ok(())
    }

    fn connection(&self) -> Option<u64> {
        Some(1)
    }

    fn copy(&self, at: Option<&str>) -> Result<CleanCopy, String> {
        let gone_on = self.wait("copy", &AtomicBool::new(false));
        gone_on.map_err(|e| e.message)?;
        let head = || format!("c{}", self.world.head());
        Ok(CleanCopy {
            repo: "/repo".into(),
            root: "/copy".into(),
            branch: "main".into(),
            commit: at.map_or_else(head, str::to_owned),
        })
    }

    fn remove(&self, _: &CleanCopy) {}

    fn plan(&self, _: PlanRequest, _: &AtomicBool, _: &mut dyn FnMut(&str)) -> Worked<Outline> {
        unreachable!("there is a wiki")
    }

    fn page(
        &self,
        request: PageRequest,
        cancel: &AtomicBool,
        _: &mut dyn FnMut(&str),
    ) -> Worked<WrittenPage> {
        let result = self.wait(&format!("write {}", request.page.title), cancel);
        let result = result.map(|()| self.world.write(&request));
        Worked {
            jobs: vec![job_use(JobKind::Page, 1, result.is_ok())],
            result,
        }
    }

    fn judge(
        &self,
        request: JudgeRequest,
        cancel: &AtomicBool,
        _: &mut dyn FnMut(&str),
    ) -> Worked<Judged> {
        let result = self.wait("judge", cancel);
        let result = result.map(|()| self.world.judge(&request));
        Worked {
            jobs: vec![job_use(JobKind::Judge, 1, result.is_ok())],
            result,
        }
    }

    fn revise(
        &self,
        request: ReviseRequest,
        cancel: &AtomicBool,
        _: &mut dyn FnMut(&str),
    ) -> Worked<Revised> {
        let result = self.wait(&format!("edit {}", request.page.title), cancel);
        let result = result.map(|()| self.world.edit(&request));
        Worked {
            jobs: vec![job_use(JobKind::Edit, 1, result.is_ok())],
            result,
        }
    }
}

/// SplitMix64's mixing step.
pub fn mixed(n: u64) -> u64 {
    let n = n.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let n = (n ^ n >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let n = (n ^ n >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    n ^ n >> 31
}
