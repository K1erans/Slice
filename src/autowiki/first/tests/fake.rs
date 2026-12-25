//! A stand-in for the machine that holds the repository and for its coding tool.

use super::super::*;
use super::planned;
use slice_core::job::{JobError, JobErrorKind};
use slice_core::wiki::judge::{Check, JudgeRequest, Judged, PageCheck, PlannedPage, Why};
use slice_core::wiki::plan::{JobKind, Outline, PlanRequest, Worked};
use slice_core::wiki::revise::{ReviseRequest, Revised};
use slice_core::wiki::write::{PageRequest, Removed, WrittenPage};
use slice_core::wiki::{Anchors, Change, Edits};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;

/// The repository's machine and its coding tool.
pub struct Fake {
    pub outline: Mutex<Result<Outline, JobError>>,
    /// How each page's jobs go, by its title, one entry a call; then they succeed.
    pub replies: Mutex<BTreeMap<String, Vec<JobError>>>,
    /// Page and outline jobs wait while this is set.
    pub hold: AtomicBool,
    /// Jobs that go on although `hold` is set.
    pub passes: Mutex<usize>,
    /// The connection is gone, until the next `connect`.
    pub lost: AtomicBool,
    link: AtomicU64,
    /// Why no connection can be made.
    pub unreachable: Mutex<Option<String>>,
    /// The commit copies are made at, unless an older one is asked for and still there.
    pub commit: Mutex<String>,
    pub rewritten: AtomicBool,
    /// Another branch than `main` that the machine names for a commit it is asked for: what its clone remembers.
    pub remembered: Mutex<Option<String>>,
    /// Removing a copy waits while this is set.
    pub stuck: AtomicBool,
    pub seen: Mutex<Seen>,
    /// What the judge says of a page that isn't at the copy's commit yet, by title. It doesn't list the others.
    pub checks: Mutex<BTreeMap<String, Check>>,
    /// Titles of the pages the judge wants.
    pub create: Mutex<Vec<String>>,
    /// Questions the judge wants to ask a person.
    pub ask_questions: Mutex<Vec<slice_core::wiki::AskedQuestion>>,
    /// What an edit job makes of "5 seconds".
    pub instead: Mutex<String>,
    /// Sentences the checks take out of each edit.
    pub removed: Mutex<Vec<Removed>>,
    /// How many changes of each edit a person turned down before.
    pub turned_down: Mutex<usize>,
}

#[derive(Default)]
pub struct Seen {
    pub running: usize,
    pub most: usize,
    /// Titles, in the order their jobs started.
    pub pages: Vec<String>,
    pub requests: Vec<PageRequest>,
    pub plans: Vec<PlanRequest>,
    pub connects: usize,
    pub asked: Vec<Option<String>>,
    pub copies: Vec<PathBuf>,
    pub judged: Vec<JudgeRequest>,
    pub revised: Vec<ReviseRequest>,
}

pub fn error(kind: JobErrorKind, message: &str) -> JobError {
    JobError {
        kind,
        message: message.into(),
    }
}

pub fn job_use(kind: JobKind, secs: u64, ok: bool) -> JobUse {
    JobUse {
        kind,
        usage: None,
        secs,
        ok,
    }
}

impl Fake {
    pub fn new(titles: &[&str]) -> Arc<Fake> {
        Arc::new(Fake {
            outline: Mutex::new(Ok(Outline {
                project_kind: "Rust command-line tool".into(),
                pages: titles.iter().map(|t| planned(t)).collect(),
                left_out: Vec::new(),
            })),
            replies: Mutex::default(),
            hold: AtomicBool::new(false),
            passes: Mutex::default(),
            lost: AtomicBool::new(false),
            link: AtomicU64::new(0),
            unreachable: Mutex::default(),
            commit: Mutex::new("c1".into()),
            rewritten: AtomicBool::new(false),
            remembered: Mutex::default(),
            stuck: AtomicBool::new(false),
            seen: Mutex::default(),
            checks: Mutex::default(),
            create: Mutex::default(),
            ask_questions: Mutex::default(),
            instead: Mutex::new("8 seconds".into()),
            removed: Mutex::default(),
            turned_down: Mutex::default(),
        })
    }

    pub fn held(titles: &[&str]) -> Arc<Fake> {
        let fake = Fake::new(titles);
        fake.hold(true);
        fake
    }

    pub fn hold(&self, on: bool) {
        self.hold.store(on, Ordering::Release);
    }

    /// Lets one job go on.
    pub fn pass(&self) {
        *self.passes.lock().unwrap() += 1;
    }

    pub fn fail(&self, title: &str, errors: Vec<JobError>) {
        self.replies.lock().unwrap().insert(title.into(), errors);
    }

    pub fn seen<T>(&self, look: impl FnOnce(&mut Seen) -> T) -> T {
        look(&mut self.seen.lock().unwrap())
    }

    pub fn started(&self) -> Vec<String> {
        self.seen(|s| s.pages.clone())
    }

    pub fn copies(&self) -> usize {
        self.seen(|s| s.copies.len())
    }

    /// One job about `title`: waits while held, then goes as [`Fake::replies`] says.
    fn answer(&self, title: &str, cancel: &AtomicBool) -> Result<(), JobError> {
        if !self.job(cancel) {
            return Err(error(JobErrorKind::Cancelled, "The job was cancelled."));
        }
        let mut replies = self.replies.lock().unwrap();
        match replies.get_mut(title).filter(|errors| !errors.is_empty()) {
            Some(errors) => Err(errors.remove(0)),
            None => Ok(()),
        }
    }

    /// One job: waits while held. False when it was cancelled.
    pub fn job(&self, cancel: &AtomicBool) -> bool {
        self.seen(|s| {
            s.running += 1;
            s.most = s.most.max(s.running);
        });
        let mut went_on = true;
        while went_on && self.hold.load(Ordering::Acquire) {
            let mut passes = self.passes.lock().unwrap();
            if *passes > 0 {
                *passes -= 1;
                break;
            }
            drop(passes);
            std::thread::sleep(Duration::from_millis(2));
            went_on = !cancel.load(Ordering::Acquire);
        }
        self.seen(|s| s.running -= 1);
        went_on
    }
}

impl Machine for Fake {
    fn connect(&self) -> Result<(), String> {
        let connects = self.seen(|s| {
            s.connects += 1;
            s.connects as u64
        });
        match self.unreachable.lock().unwrap().clone() {
            Some(why) => Err(why),
            None => {
                // The host removed the copies of the connection that was lost.
                if self.lost.swap(false, Ordering::AcqRel) {
                    self.link.store(connects, Ordering::Release);
                    self.seen(|s| s.copies.clear());
                }
                Ok(())
            }
        }
    }

    fn connection(&self) -> Option<u64> {
        let up = !self.lost.load(Ordering::Acquire);
        up.then(|| self.link.load(Ordering::Acquire))
    }

    fn copy(&self, at: Option<&str>) -> Result<CleanCopy, String> {
        let old = at.filter(|_| !self.rewritten.load(Ordering::Acquire));
        let commit = old.map_or_else(|| self.commit.lock().unwrap().clone(), str::to_owned);
        let remembered = self.remembered.lock().unwrap().clone();
        Ok(self.seen(|s| {
            s.asked.push(at.map(str::to_owned));
            let root = PathBuf::from(format!("/copies/{}", s.asked.len()));
            s.copies.push(root.clone());
            CleanCopy {
                repo: "/repo".into(),
                root,
                branch: remembered.filter(|_| at.is_some()).unwrap_or("main".into()),
                commit,
            }
        }))
    }

    fn remove(&self, copy: &CleanCopy) {
        let start = Instant::now();
        while self.stuck.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.seen(|s| s.copies.retain(|root| *root != copy.root));
    }

    fn plan(
        &self,
        request: PlanRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Outline> {
        self.seen(|s| s.plans.push(request));
        on_progress("Reading README.md");
        let result = if self.job(cancel) {
            self.outline.lock().unwrap().clone()
        } else {
            Err(error(JobErrorKind::Cancelled, "The job was cancelled."))
        };
        Worked {
            jobs: vec![job_use(JobKind::Outline, 20, result.is_ok())],
            result,
        }
    }

    fn page(
        &self,
        request: PageRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<WrittenPage> {
        let title = request.page.title.clone();
        let root = request.copy.root.clone();
        self.seen(|s| {
            s.pages.push(title.clone());
            s.requests.push(request);
        });
        on_progress(&format!("Writing {title}"));
        let went_on = self.job(cancel);
        let failure = self
            .replies
            .lock()
            .unwrap()
            .get_mut(&title)
            .filter(|errors| !errors.is_empty())
            .map(|errors| errors.remove(0));
        let result = match failure {
            _ if !went_on => Err(error(JobErrorKind::Cancelled, "The job was cancelled.")),
            Some(e) => Err(e),
            None if !self.seen(|s| s.copies.contains(&root)) => {
                Err(error(JobErrorKind::Failed, "The folder isn't there."))
            }
            None => Ok(WrittenPage {
                body: format!("About {title}.\n"),
                sources: BTreeMap::new(),
                reasons: Vec::new(),
                gaps: vec!["Who uses it?".into()],
                removed: Vec::new(),
            }),
        };
        let mut jobs = vec![job_use(JobKind::Page, 50, result.is_ok())];
        if result.is_ok() {
            jobs.push(job_use(JobKind::ReasonCheck, 10, true));
        }
        Worked { result, jobs }
    }

    fn judge(
        &self,
        request: JudgeRequest,
        cancel: &AtomicBool,
        _: &mut dyn FnMut(&str),
    ) -> Worked<Judged> {
        self.seen(|s| s.judged.push(request.clone()));
        let answered = self.answer("judge", cancel);
        let checks = self.checks.lock().unwrap();
        let result = answered.map(|()| Judged {
            pages: request
                .pages
                .iter()
                .map(|page| {
                    let behind = page.baseline != request.copy.commit;
                    let check = checks.get(&page.title).filter(|_| behind);
                    PageCheck {
                        page: page.id,
                        listed: check.map(|_| Why::Added).into_iter().collect(),
                        check: check.copied().unwrap_or(Check::NoChange),
                        reason: check
                            .map(|_| "It says 5 seconds.".into())
                            .unwrap_or_default(),
                        evidence: String::new(),
                        anchors: Anchors::default(),
                    }
                })
                .collect(),
            create: (self.create.lock().unwrap().iter())
                .map(|title| PlannedPage {
                    plan: planned(title),
                    reason: "Nothing covers it.".into(),
                })
                .collect(),
            questions: self.ask_questions.lock().unwrap().clone(),
        });
        Worked {
            jobs: vec![job_use(JobKind::Judge, 5, result.is_ok())],
            result,
        }
    }

    /// Finds the 5 seconds that a page still says, and makes them [`Fake::instead`], 8 unless a test says otherwise.
    fn revise(
        &self,
        request: ReviseRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Revised> {
        self.seen(|s| s.revised.push(request.clone()));
        on_progress(&format!("Editing {}", request.page.title));
        let changes = match request.saved.contains("5 seconds") {
            true => vec![Change {
                old: "5 seconds".into(),
                new: self.instead.lock().unwrap().clone(),
                pr: request.merged.prs.last().map(|pr| pr.number),
                sources: Vec::new(),
            }],
            false => Vec::new(),
        };
        let result = self.answer(&request.page.title, cancel).map(|()| Revised {
            edits: Edits {
                changes,
                ..Edits::default()
            },
            removed: self.removed.lock().unwrap().clone(),
            turned_down: *self.turned_down.lock().unwrap(),
        });
        Worked {
            jobs: vec![job_use(JobKind::Edit, 5, result.is_ok())],
            result,
        }
    }
}
