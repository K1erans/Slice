//! Guided review: the domain model, ported from K1erans/guided-review
//! (`src/core/guide.ts`, `guide-whiteboard.ts`, `guide-deep-read.ts`,
//! `review-memory.ts`, `src/web/comments.ts`).
//!
//! An agent sorts a diff into chapters (the heart of the change first, then
//! its effects, then the glue) and the reviewer reads it chapter by chapter:
//! each chapter puts a short overview next to the real diff. Slice's PR review
//! and "Review changes" both run through this model. A real guide comes from
//! the reviewer's harness through `format::parse`; the demo guides and their
//! timed progress log are in `mock_guide.rs`.

#![allow(dead_code)]

pub mod doors;
pub mod format;
pub mod memory;
pub mod noise;
pub mod prefs;
pub mod prompt;
pub mod send;

use std::collections::{BTreeMap, BTreeSet};

use crate::state::FileDiff;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// The guide (what the agent writes)

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DoorKind {
    /// Cheap and easy to reverse.
    TwoWay,
    /// Destructive or hard to reverse.
    OneWay,
}

impl DoorKind {
    pub fn label(self) -> &'static str {
        match self {
            DoorKind::OneWay => "One-way",
            DoorKind::TwoWay => "Two-way",
        }
    }
}

/// Per-chapter "merge danger" call.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Door {
    pub kind: DoorKind,
    /// Why it is a one-way or two-way door.
    pub reason: String,
    /// One word: "Minimal", "Small", "Medium", "Large", "Localized", "Broad".
    pub blast_radius: String,
    /// What happens if this chapter breaks on merge.
    pub ramifications: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SketchFormat {
    /// +/- line tinting.
    Diff,
    /// Monospaced text.
    Tree,
    Pseudocode,
}

/// Collapsible "Shape" sketch: call tree, component tree, file layout…
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sketch {
    pub format: SketchFormat,
    /// "Call tree", "File layout", "Control flow".
    pub label: String,
    /// 3-18 lines.
    pub content: String,
}

/// A file a chapter points at.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiffRef {
    /// Must match a `FileDiff::path` in `Review::files`.
    pub file: String,
    /// 1-2 sentences on what changed in THIS file.
    pub summary: String,
}

/// Lines `start..=end` of the NEW version of a changed file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeRef {
    pub file: String,
    pub start: u32,
    pub end: u32,
}

impl CodeRef {
    pub fn label(&self) -> String {
        if self.start == self.end {
            format!("{}:{}", self.file, self.start)
        } else {
            format!("{}:{}-{}", self.file, self.start, self.end)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuizKind {
    Why,
    Tradeoff,
    Fails,
    Attack,
    Behaviour,
}

impl QuizKind {
    pub fn label(self) -> &'static str {
        match self {
            QuizKind::Why => "Why",
            QuizKind::Tradeoff => "Trade-off",
            QuizKind::Fails => "Where it fails",
            QuizKind::Attack => "Attack",
            QuizKind::Behaviour => "Behaviour",
        }
    }
}

/// Multiple choice; exactly one option matches the code.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuizQuestion {
    pub kind: QuizKind,
    pub question: String,
    pub options: Vec<String>,
    /// Index into `options` of the answer that matches the code.
    pub answer: usize,
    /// Why that answer is right, for someone who got it wrong.
    pub explanation: String,
    pub refs: Vec<CodeRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provenance {
    /// A person asked for it in words (plan, PR description, commit message).
    Stated,
    /// Existing code or a stated constraint made it the clear choice.
    Inferred,
    /// Nothing specified or forced it: the author's habitual pick.
    Default,
    /// The code itself looks unsure.
    Guess,
}

impl Provenance {
    pub fn label(self) -> &'static str {
        match self {
            Provenance::Stated => "Stated",
            Provenance::Inferred => "Inferred",
            Provenance::Default => "Default",
            Provenance::Guess => "Guess",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    /// "Session storage", "Retry policy".
    pub area: String,
    pub choice: String,
    pub provenance: Provenance,
    pub evidence: String,
    /// The realistic alternative not taken.
    pub alternative: String,
    /// What goes wrong if this choice is wrong.
    pub matters: String,
    pub refs: Vec<CodeRef>,
}

/// Where the code drifted from the reviewer's plan.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Deviation {
    pub planned: String,
    pub built: String,
    pub refs: Vec<CodeRef>,
}

/// The decisions behind the change ("whiteboard defense") and the
/// "Defend it" quiz.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Whiteboard {
    /// The 60-second version.
    pub summary: String,
    pub deviations: Vec<Deviation>,
    pub decisions: Vec<Decision>,
    /// "Look here first".
    pub weakest_point: String,
    pub hardest_question: (String, String),
    /// (trigger, outcome)
    pub failures: Vec<(String, String)>,
    pub not_verified: Vec<String>,
    pub quiz: Vec<QuizQuestion>,
}

/// One step from where execution enters down to the changed code.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallFrame {
    /// `POST /api/refunds`, `RefundService.refund`.
    pub func: String,
    pub file: String,
    pub line: u32,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangeEvidence {
    pub before: String,
    pub after: String,
    /// The test in the diff that shows it, or "".
    pub proof: String,
}

/// Answered in the reviewer's own words; `answer` is the guide's own.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WrittenPrompt {
    pub question: String,
    pub answer: String,
    pub refs: Vec<CodeRef>,
}

/// Read by risk: two-way chapters get pseudocode + one multiple-choice check
/// (code folded); one-way chapters get call stack, evidence, pseudocode, the
/// code in full, then 1-2 written prompts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeepRead {
    pub pseudocode: String,
    /// One-way only. Entry first, changed code last.
    pub call_stack: Vec<CallFrame>,
    /// Two-way only: one question.
    pub checks: Vec<QuizQuestion>,
    /// One-way only.
    pub evidence: Option<ChangeEvidence>,
    /// One-way only.
    pub prompts: Vec<WrittenPrompt>,
}

/// One chapter.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Section {
    /// Concept-level title, never a filename paraphrase.
    pub title: String,
    /// Markdown-ish prose (paragraphs and `- ` bullets, `code` spans).
    pub overview: String,
    pub door: Option<Door>,
    pub sketch: Option<Sketch>,
    pub diffs: Vec<DiffRef>,
    pub deep_read: Option<DeepRead>,
    /// A few words on the chapter's part in the change, for a chapter with no
    /// door call ("typing glue for chapter 01's `emit`"). Shown in the plan.
    pub role: Option<String>,
}

/// The reviewer's plan a guide was written against: the latest Claude Code
/// session on the branch ("Against your plan · Claude Code session, 2 h ago").
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanSource {
    /// "Claude Code session, 2 h ago".
    pub source: String,
    /// How many messages of that session were read.
    pub messages: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Guide {
    /// From the PR title when there is one.
    pub title: String,
    /// 1-2 sentences: why this change exists.
    pub intent: String,
    /// Optional overview above the chapters.
    pub overview: Option<String>,
    /// Core first, consequence next, support last.
    pub sections: Vec<Section>,
    /// Files not placed in a chapter: the "Everything else" card.
    pub unplaced: Vec<String>,
    /// Test files, set aside into the folded "Tests" card.
    pub tests: Vec<DiffRef>,
    pub tests_overview: String,
    pub whiteboard: Option<Whiteboard>,
    /// The plan the guide was checked against (Settings → Guide → "Read my
    /// plan"). `None` when there was none, or reading it is off.
    pub plan: Option<PlanSource>,
}

// ---------------------------------------------------------------------------
// Comments and review memory

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Severity {
    Blocking,
    #[default]
    ShouldFix,
    Nit,
}

impl Severity {
    pub const ALL: [Severity; 3] = [Severity::Blocking, Severity::ShouldFix, Severity::Nit];
    pub fn label(self) -> &'static str {
        match self {
            Severity::Blocking => "Blocking",
            Severity::ShouldFix => "Should fix",
            Severity::Nit => "Nit",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Additions,
    Deletions,
}

/// On a line or a range of one file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineComment {
    pub id: u64,
    pub file: String,
    pub side: Side,
    pub start: u32,
    pub end: u32,
    pub text: String,
    pub severity: Severity,
    /// Kept from the last round with "Still applies".
    #[serde(default)]
    pub from_last_round: bool,
}

/// "Comment on this chapter". `section` indexes `Guide::sections`;
/// `sections.len()` is "Everything else", `sections.len() + 1` is "Tests".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SectionComment {
    pub id: u64,
    pub section: usize,
    pub text: String,
    pub severity: Severity,
}

/// About the whole change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlobalComment {
    pub id: u64,
    pub text: String,
    pub severity: Severity,
}

/// How a comment from the last review you sent relates to the code now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarryStatus {
    /// Lines still there, unchanged: probably not addressed yet.
    Same,
    /// Same lines, elsewhere in the file.
    Moved,
    /// Lines rewritten: probably addressed.
    Changed,
    /// File no longer in the diff.
    Gone,
}

impl CarryStatus {
    pub fn label(self) -> &'static str {
        match self {
            CarryStatus::Same => "code unchanged",
            CarryStatus::Moved => "moved",
            CarryStatus::Changed => "code changed",
            CarryStatus::Gone => "no longer in the diff",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CarryDecision {
    Pending,
    /// "Still applies": back on its line, marked "From last round".
    Kept,
    Resolved,
}

/// What a carried-over comment was written on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CarryPlace {
    /// Lines of a file (`file`, `line`, `anchor`).
    Line,
    /// A chapter, by its title. `Same` while a chapter of that title is still
    /// in the guide, `Gone` when not.
    Chapter(String),
    /// The whole change. Always `Same`.
    General,
}

/// A comment from the last round, listed at the top of the review.
#[derive(Clone, Debug)]
pub struct CarryEntry {
    pub id: u64,
    /// Empty unless `place` is [`CarryPlace::Line`].
    pub file: String,
    /// Its lines, `line..=end` on `side`.
    pub line: u32,
    pub side: Side,
    pub end: u32,
    /// The anchored line's text.
    pub anchor: String,
    pub text: String,
    pub severity: Severity,
    pub status: CarryStatus,
    pub decision: CarryDecision,
    pub place: CarryPlace,
    /// Written last time but never sent (the saved draft), and its lines have
    /// changed since, so it couldn't go back on them by itself: "Never sent".
    pub never_sent: bool,
}

impl CarryEntry {
    /// A comment on lines of a file (the rest of the review pins these to their line).
    pub fn on_lines(&self) -> bool {
        self.place == CarryPlace::Line
    }
}

// ---------------------------------------------------------------------------
// A review session

/// What is being reviewed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewTarget {
    PullRequest(u32),
    /// Working-tree changes of the current branch.
    LocalChanges,
    /// Everything since the merge-base with the default branch.
    Branch,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReviewStatus {
    /// "Review a pull request" box: nothing open.
    Idle,
    /// "Opening the pull request": fetching diff + description. Done at `until`.
    Fetching { until: f64 },
    /// "Writing the guide": progress lines appear over time; ready at `until`.
    Generating { started: f64, until: f64, progress: Vec<String> },
    Ready,
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewAction {
    Comment,
    Approve,
    RequestChanges,
}

impl ReviewAction {
    pub fn label(self) -> &'static str {
        match self {
            ReviewAction::Comment => "Comment",
            ReviewAction::Approve => "Approve",
            ReviewAction::RequestChanges => "Request changes",
        }
    }
}

/// After submitting: the "done" screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submitted {
    /// Posted to the PR as one review.
    Posted { action: ReviewAction, inline: usize },
    /// Printed locally ("Approve" / "Send feedback" / "Don't post, just print it").
    Printed { approved: bool, comments: usize },
}

/// What a comment is written on. Ids are unique across the three kinds; the
/// kind says how a post sends it (on its lines, under its chapter, in the summary).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommentKind {
    Line,
    Chapter,
    Global,
}

/// A comment exactly as one posted review sent it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostedComment {
    pub id: u64,
    pub kind: CommentKind,
    pub text: String,
    pub severity: Severity,
    /// An edit of a comment an earlier review already posted: sent as an
    /// update to that comment, never as a second copy of it.
    #[serde(default)]
    pub update: bool,
    /// The GitHub node id of what it became: the review comment for a line comment, the
    /// review whose summary carried it for a chapter or global comment. `None` until GitHub's
    /// reply was read back (and in the demo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
}

/// One review as it landed on the pull request. A pull request can get
/// several from the same reviewer: the first, then follow-ups that carry only
/// what is new since ([`Review::outgoing`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostedReview {
    /// App clock (seconds) when it landed. Meaningless after a restart: see `unix`.
    #[serde(default)]
    pub at: f64,
    /// Wall clock (Unix seconds) when it landed, so a restart can still say "Posted 2 days ago".
    #[serde(default)]
    pub unix: u64,
    pub action: ReviewAction,
    /// What this review sent. Comments posted before it are not in here.
    #[serde(default)]
    pub comments: Vec<PostedComment>,
}

impl PostedReview {
    pub fn comment_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.comments.iter().map(|c| c.id)
    }
}

/// Where a comment stands against what was posted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostMark {
    /// Never sent.
    Unsent,
    /// On the pull request, as it reads here.
    Posted,
    /// On the pull request, and changed here since ("Edited since posting").
    Edited,
}

/// What a post would send now: comments never sent, and posted ones edited since.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unsent {
    pub new: usize,
    pub edited: usize,
}

impl Unsent {
    pub fn total(self) -> usize {
        self.new + self.edited
    }

    pub fn is_empty(self) -> bool {
        self.total() == 0
    }
}

/// A layer of a stacked PR chain (`main ← #20 ← #21 ← …`).
#[derive(Clone, Debug)]
pub struct StackLayer {
    pub number: u32,
    pub title: String,
    pub head: String,
    pub base: String,
    /// Any chapter is a one-way door.
    pub one_way: bool,
    pub reviewed: usize,
    pub chapters: usize,
    pub posted: bool,
}

/// Jev's grade of a written answer against the code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JevVerdict {
    Matches,
    Generic,
    Partly,
    Contradicts,
}

impl JevVerdict {
    pub fn label(self) -> &'static str {
        match self {
            JevVerdict::Matches => "matches the code",
            JevVerdict::Generic => "true but generic",
            JevVerdict::Partly => "partly matches",
            JevVerdict::Contradicts => "doesn't match the code",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub text: String,
    #[serde(default)]
    pub verdict: Option<JevVerdict>,
}

/// Where a guide for real code came from. A review without one is the demo workspace's.
#[derive(Clone, Debug)]
pub struct RealGuide {
    pub harness: slice_core::harness::Harness,
    /// The model asked for; `None` is the tool's own default.
    pub model: Option<String>,
    /// "This computer", or the repository host's name.
    pub place: String,
    pub revision: crate::jobs::Revision,
    /// Changed files left out of what was sent (noise and generated files). Not missed by the guide.
    pub skipped: Vec<String>,
    /// A pull request's declared door (its Merge Danger section); `None` is "not declared".
    /// Always `None` for local changes and branches.
    pub declared: Option<DoorKind>,
}

/// One guided review (of a PR, or of local changes). Owned by `State::review`.
#[derive(Clone, Debug)]
pub struct Review {
    pub target: ReviewTarget,
    pub status: ReviewStatus,
    /// The exact patch the guide is shown against.
    pub files: Vec<FileDiff>,
    pub guide: Option<Guide>,
    /// Engine label: "Claude · sonnet".
    pub engine: String,
    pub cached: bool,
    /// Standing instructions (Regenerate dialog).
    pub instructions: String,

    /// Per chapter "Reviewed" tick.
    pub reviewed: Vec<bool>,
    pub line_comments: Vec<LineComment>,
    pub section_comments: Vec<SectionComment>,
    pub global_comments: Vec<GlobalComment>,
    pub carry_over: Vec<CarryEntry>,
    /// Chapters flagged "Changed since you read it": read or ticked against an earlier
    /// revision whose files have changed since (see [`memory::Memory::restore`]).
    pub changed: BTreeSet<usize>,
    /// When the last round was sent: "2 days ago".
    pub round_at: String,

    /// "Defend it" answers, per quiz question.
    pub quiz_answers: Vec<Option<usize>>,
    /// Two-way chapter checks: chapter -> answer per question.
    pub check_answers: BTreeMap<usize, Vec<Option<usize>>>,
    /// One-way written prompts: chapter -> per prompt -> attempts (max 2).
    pub attempts: BTreeMap<usize, Vec<Vec<Attempt>>>,
    /// Two-way chapters whose code was unfolded ("Read the code anyway").
    pub code_shown: BTreeSet<usize>,

    pub stack: Option<Vec<StackLayer>>,
    pub submitted: Option<Submitted>,
    /// Every review posted to this pull request from here, oldest first. It
    /// says which comments are already on the pull request, so a follow-up
    /// sends only what is new ([`Review::outgoing`]).
    pub posted: Vec<PostedReview>,
    /// Set for a guide of real code; `None` in the demo workspace.
    pub real: Option<RealGuide>,
}

impl Review {
    pub fn new(target: ReviewTarget, files: Vec<FileDiff>) -> Self {
        Self {
            target,
            status: ReviewStatus::Idle,
            files,
            guide: None,
            engine: "Claude · sonnet".into(),
            cached: false,
            instructions: String::new(),
            reviewed: Vec::new(),
            line_comments: Vec::new(),
            section_comments: Vec::new(),
            global_comments: Vec::new(),
            carry_over: Vec::new(),
            changed: BTreeSet::new(),
            round_at: String::new(),
            quiz_answers: Vec::new(),
            check_answers: BTreeMap::new(),
            attempts: BTreeMap::new(),
            code_shown: BTreeSet::new(),
            stack: None,
            submitted: None,
            posted: Vec::new(),
            real: None,
        }
    }

    pub fn file(&self, path: &str) -> Option<&FileDiff> {
        self.files.iter().find(|f| f.path == path)
    }

    pub fn total_comments(&self) -> usize {
        self.line_comments.len() + self.section_comments.len() + self.global_comments.len()
    }

    /// Every comment of the review: its kind, id, text and severity.
    pub fn comments(&self) -> impl Iterator<Item = (CommentKind, u64, &str, Severity)> + '_ {
        let lines = self.line_comments.iter().map(|c| (CommentKind::Line, c.id, c.text.as_str(), c.severity));
        let chapters = self.section_comments.iter().map(|c| (CommentKind::Chapter, c.id, c.text.as_str(), c.severity));
        let globals = self.global_comments.iter().map(|c| (CommentKind::Global, c.id, c.text.as_str(), c.severity));
        lines.chain(chapters).chain(globals)
    }

    /// A review was posted to the pull request from here.
    pub fn has_posted(&self) -> bool {
        !self.posted.is_empty()
    }

    /// The latest posted review: its decision is the one that stands.
    pub fn last_post(&self) -> Option<&PostedReview> {
        self.posted.last()
    }

    /// Comment `id` as the pull request has it: its latest posted copy.
    pub fn last_sent(&self, id: u64) -> Option<&PostedComment> {
        self.posted.iter().rev().find_map(|p| p.comments.iter().find(|c| c.id == id))
    }

    /// Where a comment stands against its posted copy. Changing its text or
    /// its severity is an edit; changing it back is not.
    pub fn post_mark(&self, id: u64, text: &str, severity: Severity) -> PostMark {
        match self.last_sent(id) {
            None => PostMark::Unsent,
            Some(sent) if sent.text.trim() == text.trim() && sent.severity == severity => PostMark::Posted,
            Some(_) => PostMark::Edited,
        }
    }

    /// What a post would send now, in the review's order: every comment never
    /// sent, and every posted one edited since (as an update). Comments
    /// already on the pull request as they read here are left out, so posting
    /// twice never sends one twice.
    pub fn outgoing(&self) -> Vec<PostedComment> {
        self.comments()
            .filter_map(|(kind, id, text, severity)| {
                let update = match self.post_mark(id, text, severity) {
                    PostMark::Unsent => false,
                    PostMark::Edited => true,
                    PostMark::Posted => return None,
                };
                Some(PostedComment { id, kind, text: text.to_owned(), severity, update, github: None })
            })
            .collect()
    }

    /// How much [`Self::outgoing`] holds.
    pub fn unsent(&self) -> Unsent {
        let out = self.outgoing();
        let edited = out.iter().filter(|c| c.update).count();
        Unsent { new: out.len() - edited, edited }
    }

    /// A post landed at clock `at`: record what it sent. Returns that review.
    ///
    /// Global comments travel in the review's summary. Posted without one
    /// (`with_summary` false) they were not sent, so they stay unsent.
    pub fn record_post(&mut self, at: f64, action: ReviewAction, with_summary: bool) -> &PostedReview {
        let mut comments = self.outgoing();
        comments.retain(|c| with_summary || c.kind != CommentKind::Global);
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.posted.push(PostedReview { at, unix, action, comments });
        self.posted.last().expect("just pushed")
    }

    pub fn reviewed_count(&self) -> usize {
        self.reviewed.iter().filter(|r| **r).count()
    }

    pub fn severities(&self) -> impl Iterator<Item = Severity> + '_ {
        self.line_comments
            .iter()
            .map(|c| c.severity)
            .chain(self.section_comments.iter().map(|c| c.severity))
            .chain(self.global_comments.iter().map(|c| c.severity))
    }

    /// A one-way chapter whose latest written answer contradicts its code.
    pub fn chapter_misread(&self, chapter: usize) -> bool {
        self.attempts.get(&chapter).is_some_and(|prompts| {
            prompts.iter().any(|a| a.last().and_then(|x| x.verdict) == Some(JevVerdict::Contradicts))
        })
    }

    /// "Post review" suggests a decision, and says why with its counts
    /// (review-memory.ts `suggestVerdict`): any blocking → Request changes
    /// ("1 blocking comment."), should-fix → Comment ("2 comments to fix,
    /// nothing blocking."), nits only (or nothing) → Approve ("Only 2 nits.").
    /// A misread or unreviewed one-way chapter holds an approval back to Comment.
    pub fn suggested_action(&self) -> (ReviewAction, String) {
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let sev: Vec<Severity> = self.severities().collect();
        let count = |x: Severity| sev.iter().filter(|s| **s == x).count();
        let (blocking, fix, nits) = (count(Severity::Blocking), count(Severity::ShouldFix), count(Severity::Nit));
        if blocking > 0 {
            return (ReviewAction::RequestChanges, format!("{}.", plural(blocking, "blocking comment")));
        }
        if fix > 0 {
            return (ReviewAction::Comment, format!("{} to fix, nothing blocking.", plural(fix, "comment")));
        }
        if let Some(g) = &self.guide {
            let one_way: Vec<usize> =
                (0..g.sections.len()).filter(|i| g.sections[*i].door.as_ref().is_some_and(|d| d.kind == DoorKind::OneWay)).collect();
            let misread = one_way.iter().filter(|i| self.chapter_misread(**i)).count();
            if misread > 0 {
                let what = plural(misread, "one-way door chapter");
                return (ReviewAction::Comment, format!("Your explanation of {what} doesn’t match the code yet."));
            }
            let unreviewed = one_way.iter().filter(|i| !self.reviewed.get(**i).copied().unwrap_or(false)).count();
            if unreviewed > 0 {
                return (ReviewAction::Comment, format!("{} not marked reviewed yet.", plural(unreviewed, "one-way door chapter")));
            }
        }
        (ReviewAction::Approve, if nits > 0 { format!("Only {}.", plural(nits, "nit")) } else { "No comments.".into() })
    }

    /// Card titles: every chapter, then "Everything else" and "Tests" when present.
    pub fn card_title(&self, index: usize) -> Option<String> {
        let g = self.guide.as_ref()?;
        let n = g.sections.len();
        if index < n {
            Some(g.sections[index].title.clone())
        } else if index == n && !g.unplaced.is_empty() {
            Some("Everything else".into())
        } else if index == n + 1 && !g.tests.is_empty() {
            Some("Tests".into())
        } else {
            None
        }
    }
}

/// Where test files go (`--tests`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestsMode {
    /// One folded "Tests" card at the end (default).
    Last,
    /// Left out of the guide.
    Hide,
    /// In the chapters.
    Inline,
}

/// Guide generation settings (the CLI flags as a Settings page).
#[derive(Clone, Debug)]
pub struct GuideSettings {
    /// "sonnet", "opus", "haiku".
    pub model: String,
    /// "low" … "max".
    pub effort: String,
    /// Standing instructions for the organizer.
    pub instructions: String,
    pub tests: TestsMode,
    /// Read the reviewer's plan (latest Claude Code session on this branch).
    pub use_plan: bool,
    /// Grade written answers with Jev (needs TYPESAFE_API_KEY).
    pub jev: bool,
    /// Generated files start folded.
    pub fold_generated: bool,
    /// Real repositories: read the reviewer's latest coding session on the branch (off by
    /// default). `use_plan` above stays the demo's sample-plan switch.
    pub read_plan: bool,
    /// Real repositories: the model and effort asked of each harness.
    pub claude: HarnessChoice,
    pub codex: HarnessChoice,
    /// Whether a Jev key is stored, and where; `None` when Jev isn't connected. The key itself
    /// is never held in state.
    pub jev_key: Option<crate::jev::KeyStore>,
}

/// The model and effort a guide job asks of one harness. `None` leaves it to the tool.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessChoice {
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl GuideSettings {
    pub fn choice(&self, harness: slice_core::harness::Harness) -> &HarnessChoice {
        match harness {
            slice_core::harness::Harness::Claude => &self.claude,
            slice_core::harness::Harness::Codex => &self.codex,
        }
    }
}

impl Default for GuideSettings {
    fn default() -> Self {
        Self {
            model: "sonnet".into(),
            effort: "medium".into(),
            instructions: String::new(),
            tests: TestsMode::Last,
            use_plan: true,
            jev: false,
            fold_generated: true,
            read_plan: false,
            claude: HarnessChoice {
                model: Some("sonnet".into()),
                effort: None,
            },
            codex: HarnessChoice::default(),
            jev_key: None,
        }
    }
}
