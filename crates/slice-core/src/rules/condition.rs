//! Conditions, and one condition's check against a snapshot.
//!
//! A condition either decides whether a rule applies (who and where, what changed) or judges a pull request the rule
//! applies to (review, checks, statuses, scores). [`check`] says which by its answer: [`Check::Skips`] only ever comes
//! from a condition that decides whether the rule applies.

use super::doors::DoorKind;
use super::risk::Tier;
use super::settings::ReviewSettings;
use super::snapshot::Snapshot;
use super::verdict::Reason;
use super::{bot, checks, jev, legacy, paths, review};
use serde::{Deserialize, Serialize};

/// One condition. The first eleven variants are Automations' own and keep their serialized form: saved
/// `<config>/automations/<hash>/rules.json` files must still load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Condition {
    /// Whose pull requests the rule picks.
    Author(Authors),
    /// Glob over the base branch name (`main`, `release/*`).
    BaseBranch(String),
    /// Glob over the head branch name (`headRefName`).
    BranchPattern(String),
    /// `true`: only drafts. `false`: only pull requests ready for review.
    Draft(bool),
    /// The pull request carries this label (case-insensitive).
    Label(String),
    /// At least one changed file matches at least one glob.
    ChangedPaths(Vec<String>),
    /// Added plus removed lines, lock files left out, are fewer than this.
    SizeUnder(usize),
    /// The risk tier is one of these.
    RiskTier(Vec<Tier>),
    /// The PR body declares this door. `None`: it declares none.
    DeclaredDoor(Option<DoorKind>),
    /// A guide for this head assessed at least one chapter one-way. Waits for that guide.
    AnyOneWay,
    /// The declared door and the assessed door (one-way if any chapter is) differ. Waits for a guide.
    DoorsDisagree,
    /// The pull request doesn't carry this label (case-insensitive).
    LabelAbsent(String),
    /// Every changed file, and every old path of a renamed one, matches at least one glob.
    OnlyTouches(Vec<String>),
    /// No changed file, and no old path of a renamed one, matches any glob (ignoring case).
    NeverTouches(Vec<String>),
    /// At most this many changed files, noise files included.
    FilesAtMost(usize),
    /// One of these logins approved (counted as the rule's mode counts approvals).
    ApprovedBy(Vec<String>),
    /// No review thread is unresolved.
    NoUnresolvedThreads,
    /// Each named check run or status passed on the head.
    ChecksPassed(Vec<String>),
    /// A trusted `Slice / door` status on the head says two-way.
    TwoWayDoorsOnly,
    /// The door the body declares matches a trusted `Slice / door` status on the head.
    DeclaredDoorMatches,
    /// A review bot's score is at or above a minimum.
    BotScore(BotScore),
    /// Every statement, scored by Jev on every chunk of changed code, within its bound.
    Jev(Vec<JevStatement>),
    /// Personal Ask me rules only: the viewer marked every changed file viewed.
    AllFilesReviewed,
    /// Personal Ask me rules only: the viewer has no drafted, unpublished review comments.
    NoUnpublishedComments,
}

/// Whose pull requests an author condition picks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Authors {
    /// The viewer's own.
    Me,
    /// Anyone's.
    Anyone,
    /// GitHub logins, case-insensitive.
    List(Vec<String>),
}

/// A review bot's score: the newest current post by `from`, read with that bot's template in the review settings
/// ([`ReviewSettings::template`]) (AM-11). Older saved rules with a `find` field still load: it is ignored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotScore {
    /// The bot's login (`greptile-apps[bot]`).
    pub from: String,
    /// The lowest score that holds.
    pub at_least: Score,
}

/// One statement Jev scores the changed code against, with the bound every chunk's score must keep.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JevStatement {
    /// Plain language about the changed code ("makes network calls").
    pub statement: String,
    /// Stored beside the statement as `at_least` or `at_most`, as the rules file spells it, so rules saved before
    /// `at_most` existed still load.
    #[serde(flatten)]
    pub bound: Bound,
}

/// Where every chunk's Jev score must sit, from 0 to 1. Exactly one per statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bound {
    /// At or above the number: the statement should be true of the changed code.
    AtLeast(Score),
    /// At or below the number: the statement should be false of the changed code.
    AtMost(Score),
}

impl Bound {
    /// The number, whichever way it bounds.
    pub fn score(self) -> Score {
        match self {
            Self::AtLeast(n) | Self::AtMost(n) => n,
        }
    }

    /// The same direction with another number.
    pub fn with_score(self, n: Score) -> Bound {
        match self {
            Self::AtLeast(_) => Self::AtLeast(n),
            Self::AtMost(_) => Self::AtMost(n),
        }
    }
}

/// A score bound. Always finite: parsing refuses anything else, which is what makes it `Eq`.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Score(pub f64);

impl Eq for Score {}

/// Which condition (or floor item, or rule field) a reason is about. Stable: callers may store and match on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Id {
    // The floor.
    /// A draft (the floor), or the draft condition.
    Draft,
    /// Merged or closed.
    Closed,
    /// Opened from a fork.
    Fork,
    /// The head commit isn't known yet.
    Head,
    /// GitHub's mergeability.
    Mergeable,
    /// A check branch protection requires.
    RequiredChecks,
    /// A reviewer requested changes.
    ChangesRequested,
    /// The do-not-merge label.
    DoNotMerge,
    /// Automatic rules only: the pull request changes the merge rules, the review settings, a workflow or the code
    /// owners, so it never merges itself.
    RulesChange,
    // A rule's own field.
    /// The rule's `approvals`.
    Approvals,
    // Conditions.
    /// [`Condition::Author`].
    Author,
    /// [`Condition::BaseBranch`].
    BaseBranch,
    /// [`Condition::BranchPattern`].
    HeadBranch,
    /// [`Condition::Label`].
    Label,
    /// [`Condition::ChangedPaths`].
    ChangedPaths,
    /// [`Condition::SizeUnder`].
    SizeUnder,
    /// [`Condition::RiskTier`].
    RiskTier,
    /// [`Condition::DeclaredDoor`].
    DeclaredDoor,
    /// [`Condition::AnyOneWay`].
    AnyOneWay,
    /// [`Condition::DoorsDisagree`].
    DoorsDisagree,
    /// [`Condition::LabelAbsent`].
    LabelAbsent,
    /// [`Condition::OnlyTouches`].
    OnlyTouches,
    /// [`Condition::NeverTouches`].
    NeverTouches,
    /// [`Condition::FilesAtMost`].
    FilesAtMost,
    /// [`Condition::ApprovedBy`].
    ApprovedBy,
    /// [`Condition::NoUnresolvedThreads`].
    NoUnresolvedThreads,
    /// [`Condition::ChecksPassed`].
    ChecksPassed,
    /// [`Condition::TwoWayDoorsOnly`].
    TwoWayDoorsOnly,
    /// [`Condition::DeclaredDoorMatches`].
    DeclaredDoorMatches,
    /// [`Condition::BotScore`].
    BotScore,
    /// [`Condition::Jev`].
    Jev,
    /// [`Condition::AllFilesReviewed`].
    AllFilesReviewed,
    /// [`Condition::NoUnpublishedComments`].
    NoUnpublishedComments,
    /// The rules file can't be read.
    RulesFile,
    /// The review settings file can't be read.
    SettingsFile,
}

/// How a rule counts approvals: its mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The merge App merges on its own. Only approvals of the head count.
    Automatic,
    /// Slice shows a Merge button. Approvals follow GitHub: any commit, not dismissed.
    #[default]
    Ask,
}

/// What a check needs besides the snapshot.
#[derive(Clone, Copy, Debug)]
pub struct Ctx<'a> {
    /// The rule's mode.
    pub mode: Mode,
    /// Logins whose `Slice / door` statuses count, besides maintainers (the rules file's `trusted`).
    pub trusted: &'a [String],
    /// The review settings in force: sensitive paths for the risk tier, bot templates for bot scores.
    pub settings: &'a ReviewSettings,
}

/// [`ReviewSettings::NONE`] with a static home, for [`Ctx::default`].
static NO_SETTINGS: ReviewSettings = ReviewSettings::NONE;

impl Default for Ctx<'_> {
    /// Ask me, nobody trusted, and [`ReviewSettings::NONE`]: nothing sensitive, no bot templates.
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            trusted: &[],
            settings: &NO_SETTINGS,
        }
    }
}

/// One condition's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// It holds. One plain-English line ("Author is you").
    Holds(String),
    /// A condition that decides whether the rule applies is false: the rule doesn't apply. One plain-English line
    /// ("Base branch is develop, not main").
    Skips(String),
    /// A judging condition isn't met, or any condition can't be decided yet (Waiting).
    Unmet(Reason),
}

impl Condition {
    /// The [`Id`] its reasons carry.
    pub fn id(&self) -> Id {
        match self {
            Self::Author(_) => Id::Author,
            Self::BaseBranch(_) => Id::BaseBranch,
            Self::BranchPattern(_) => Id::HeadBranch,
            Self::Draft(_) => Id::Draft,
            Self::Label(_) => Id::Label,
            Self::ChangedPaths(_) => Id::ChangedPaths,
            Self::SizeUnder(_) => Id::SizeUnder,
            Self::RiskTier(_) => Id::RiskTier,
            Self::DeclaredDoor(_) => Id::DeclaredDoor,
            Self::AnyOneWay => Id::AnyOneWay,
            Self::DoorsDisagree => Id::DoorsDisagree,
            Self::LabelAbsent(_) => Id::LabelAbsent,
            Self::OnlyTouches(_) => Id::OnlyTouches,
            Self::NeverTouches(_) => Id::NeverTouches,
            Self::FilesAtMost(_) => Id::FilesAtMost,
            Self::ApprovedBy(_) => Id::ApprovedBy,
            Self::NoUnresolvedThreads => Id::NoUnresolvedThreads,
            Self::ChecksPassed(_) => Id::ChecksPassed,
            Self::TwoWayDoorsOnly => Id::TwoWayDoorsOnly,
            Self::DeclaredDoorMatches => Id::DeclaredDoorMatches,
            Self::BotScore(_) => Id::BotScore,
            Self::Jev(_) => Id::Jev,
            Self::AllFilesReviewed => Id::AllFilesReviewed,
            Self::NoUnpublishedComments => Id::NoUnpublishedComments,
        }
    }
}

/// `condition` against `snap`. Pure.
pub fn check(condition: &Condition, snap: &Snapshot, ctx: &Ctx) -> Check {
    use Condition as C;
    match condition {
        C::Author(authors) => legacy::author(authors, snap),
        C::BaseBranch(pattern) => legacy::base_branch(pattern, snap),
        C::BranchPattern(pattern) => legacy::branch_pattern(pattern, snap),
        C::Draft(want) => legacy::draft(*want, snap),
        C::Label(label) => legacy::label(label, snap),
        C::ChangedPaths(patterns) => legacy::changed_paths(patterns, snap),
        C::SizeUnder(limit) => legacy::size_under(*limit, snap),
        C::RiskTier(tiers) => legacy::risk_tier(tiers, snap, &ctx.settings.sensitive),
        C::DeclaredDoor(want) => legacy::declared_door(*want, snap),
        C::AnyOneWay => legacy::any_one_way(snap),
        C::DoorsDisagree => legacy::doors_disagree(snap),
        C::LabelAbsent(label) => paths::label_absent(label, snap),
        C::OnlyTouches(globs) => paths::only_touches(globs, snap),
        C::NeverTouches(globs) => paths::never_touches(globs, snap),
        C::FilesAtMost(n) => paths::files_at_most(*n, snap),
        C::ApprovedBy(logins) => review::approved_by(logins, snap, ctx.mode),
        C::NoUnresolvedThreads => review::no_unresolved_threads(snap),
        C::AllFilesReviewed => review::all_files_reviewed(snap),
        C::NoUnpublishedComments => review::no_unpublished_comments(snap),
        C::ChecksPassed(names) => checks::checks_passed(names, snap),
        C::TwoWayDoorsOnly => checks::two_way_doors_only(snap, ctx.trusted),
        C::DeclaredDoorMatches => checks::declared_door_matches(snap, ctx.trusted),
        C::BotScore(score) => bot::check(score, snap, ctx.settings),
        C::Jev(statements) => jev::check(statements, snap),
    }
}
