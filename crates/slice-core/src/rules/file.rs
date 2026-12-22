//! The shared rules file, `.github/slice-merge.yml` (AM-03): its types, parsing with line numbers, and writing it
//! back.
//!
//! Globs name paths from the repository root. A bare name like `migrations` matches only a file of that name; write
//! `migrations/**` for everything under the folder. A glob that could never match (`migrations/`, `./x`, `a//b`,
//! `!x`) is an error, never a condition that silently stops holding, and so, in `only_touches` and `never_touches`,
//! is a bare name that could be a folder (`migrations`, `src/auth`): write `migrations/**` or `**/migrations`.

use super::condition::{Authors, BotScore, Bound, Condition, JevStatement, Mode, Score};
use super::risk::Tier;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};
use serde_saphyr::{Budget, Location, Options, Spanned};
use std::collections::HashSet;
use std::fmt;

/// The only version this model reads.
pub const VERSION: u32 = 1;

/// A whole rules file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeRules {
    /// Always [`VERSION`]: parsing refuses any other.
    pub version: u32,
    /// Logins whose Slice statuses count, besides maintainers.
    pub trusted: Vec<String>,
    /// In file order: ties go to the first.
    pub rules: Vec<MergeRule>,
}

/// One merge rule: an automation whose action is merging. The floor isn't here: it applies to every merge rule and
/// can't be removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRule {
    /// Unique in its file, ignoring case and surrounding spaces. Reasons and steps name the rule by it.
    pub name: String,
    /// Who merges when the rule is Ready: the merge App on its own, or you with Slice's Merge button.
    pub mode: Mode,
    /// How the pull request merges, limited to what the repository allows.
    pub merge_method: Method,
    /// Approvals needed, counted as `mode` counts them. Zero is allowed.
    pub approvals: u32,
    /// All must hold. Empty: the rule applies to every pull request.
    pub conditions: Vec<Condition>,
}

/// GitHub's merge methods.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    #[default]
    Squash,
    Merge,
    Rebase,
}

/// What the caller allows beyond the file itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseOptions {
    /// Jev conditions may appear in automatic rules. On by default since the Jev spike (AM-01) passed; off, they are
    /// an error that names the line.
    pub jev_automatic_allowed: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        ParseOptions {
            jev_automatic_allowed: true,
        }
    }
}

/// Why a rules file or review settings file can't be used. Every error names its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Counted from 1.
    pub line: usize,
    /// Counted from 1. Zero when only the line is known.
    pub column: usize,
    /// Plain English, without the line ("unknown key `whne`").
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

/// `yaml` as a rules file. Unknown keys (`find` under `bot_score` among them: templates live in the review
/// settings), a key with no value, a glob that can never match, an unknown version, a missing field, a
/// personal-only condition, and a Jev condition in an automatic rule (unless `options` allow it) are each an error
/// naming its line.
///
/// Conditions come out in the order of the `when` keys (author, base_branch, head_branch, label, label_absent,
/// touches, only_touches, never_touches, files_at_most, lines_under, risk_tier, approved_by, no_unresolved_threads,
/// checks_passed, doors, declared_door_matches, bot_score, jev), whatever order the file writes them in.
pub fn parse(yaml: &str, options: ParseOptions) -> Result<MergeRules, ParseError> {
    let file: FileIn = match serde_saphyr::from_str_with_options(yaml, options_for_rules()) {
        Ok(file) => file,
        // A newer file's new keys would hide its version: report the version instead.
        Err(error) => {
            return Err(
                match serde_saphyr::from_str_with_options(yaml, options_for_rules()) {
                    Ok(VersionProbe { version }) if version.value != VERSION => {
                        unknown_version(&version)
                    }
                    _ => library(error, yaml),
                },
            );
        }
    };
    if file.version.value != VERSION {
        return Err(unknown_version(&file.version));
    }
    let trusted = file
        .trusted
        .map(|list| names(list, "trusted"))
        .transpose()?;
    let mut seen = HashSet::new();
    let mut rules = Vec::with_capacity(file.rules.len());
    for rule in file.rules {
        let name = &rule.name;
        if name.value.trim().is_empty() {
            return Err(at(name, "a rule needs a name".into()));
        }
        // Names a person would read as the same name are the same name.
        if !seen.insert(name.value.trim().to_lowercase()) {
            return Err(at(
                name,
                format!("two rules are named `{}`; names must be unique", name.value),
            ));
        }
        let conditions = match needs(rule.when, NO_CONDITIONS)? {
            Some(when) => {
                let place = Spanned::new((), when.referenced, when.defined);
                let conditions = conditions(when.value, rule.mode, options)?;
                if conditions.is_empty() {
                    return Err(at(&place, NO_CONDITIONS.into()));
                }
                conditions
            }
            None => Vec::new(),
        };
        rules.push(MergeRule {
            name: rule.name.value,
            mode: rule.mode,
            merge_method: rule.merge_method,
            approvals: rule.approvals,
            conditions,
        });
    }
    Ok(MergeRules {
        version: VERSION,
        trusted: trusted.unwrap_or_default(),
        rules,
    })
}

/// `rules` as YAML that [`parse`], with Jev allowed in automatic rules, reads back to the same value; anything else
/// is an error, naming the rule when one rule is at fault. That covers a condition the file can't spell
/// (Automations-only or personal-only ones), a value [`parse`] refuses, and conditions out of the `when` keys' order
/// (the order [`parse`] returns them in, which is the canonical one).
pub fn to_yaml(rules: &MergeRules) -> Result<String, String> {
    let yaml = write(rules)?;
    let read = parse(
        &yaml,
        ParseOptions {
            jev_automatic_allowed: true,
        },
    );
    match read {
        Ok(back) if back == *rules => Ok(yaml),
        Ok(back) => Err(reads_back_differently(rules, &back)),
        Err(error) => Err(refused(rules, &error)),
    }
}

fn write(rules: &MergeRules) -> Result<String, String> {
    let file = FileOut {
        version: rules.version,
        trusted: &rules.trusted,
        rules: rules.rules.iter().map(rule_out).collect::<Result<_, _>>()?,
    };
    serde_saphyr::to_string(&file).map_err(|e| e.to_string())
}

/// [`parse`] refused `rules` written out: name the first rule that it refuses on its own, if any.
fn refused(rules: &MergeRules, error: &ParseError) -> String {
    let culprit = rules.rules.iter().find(|rule| {
        let alone = MergeRules {
            version: VERSION,
            trusted: Vec::new(),
            rules: vec![(*rule).clone()],
        };
        write(&alone).is_ok_and(|yaml| {
            parse(
                &yaml,
                ParseOptions {
                    jev_automatic_allowed: true,
                },
            )
            .is_err()
        })
    });
    match culprit {
        Some(rule) => format!(
            "rule `{}`: the rules file would be refused at line {}: {}",
            rule.name, error.line, error.message
        ),
        None => format!(
            "the rules file would be refused at line {}: {}",
            error.line, error.message
        ),
    }
}

/// [`parse`] read `rules` back as `back`: say which rule changed.
fn reads_back_differently(rules: &MergeRules, back: &MergeRules) -> String {
    let Some((rule, read)) = rules
        .rules
        .iter()
        .zip(&back.rules)
        .find(|(rule, read)| rule != read)
    else {
        return "the rules file would read back differently".into();
    };
    if same_items(&rule.conditions, &read.conditions) {
        format!(
            "rule `{}`: conditions must come in the order of the file's `when` keys, as `parse` returns them",
            rule.name
        )
    } else {
        format!(
            "rule `{}`: the rules file would read back differently",
            rule.name
        )
    }
}

/// The same items, each as many times, in any order.
fn same_items<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    let count = |list: &[T], item: &T| list.iter().filter(|x| *x == item).count();
    a.len() == b.len() && a.iter().all(|item| count(a, item) == count(b, item))
}

/// Only the version, read when the whole file doesn't parse.
#[derive(Deserialize)]
struct VersionProbe {
    version: Spanned<u32>,
}

/// A list of strings, each with its place, and the list's own place for "empty list" errors.
type List = Spanned<Vec<Spanned<String>>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIn {
    version: Spanned<u32>,
    trusted: Option<List>,
    rules: Vec<RuleIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleIn {
    name: Spanned<String>,
    mode: Mode,
    #[serde(default)]
    merge_method: Method,
    approvals: u32,
    #[serde(default, deserialize_with = "given")]
    when: Given<WhenIn>,
}

/// The error for a `when` with nothing under it (`when:`, `when: ~`, `when: {}`), which would otherwise read as no
/// conditions and apply the rule to every pull request.
const NO_CONDITIONS: &str = "when needs conditions; leave it out to apply to every pull request";

/// A `when` key: `None` when absent, a `None` value when written with no value (`key:`, `key: ~`), which is an
/// error rather than a condition quietly left out.
pub(super) type Given<T> = Option<Spanned<Option<T>>>;

/// The strings of a [`List`], before the check that the list is there.
type Items = Vec<Spanned<String>>;

/// The `when` keys, in the order conditions come out.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WhenIn {
    #[serde(default, deserialize_with = "given")]
    author: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    base_branch: Given<String>,
    #[serde(default, deserialize_with = "given")]
    head_branch: Given<String>,
    #[serde(default, deserialize_with = "given")]
    label: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    label_absent: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    touches: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    only_touches: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    never_touches: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    files_at_most: Given<usize>,
    #[serde(default, deserialize_with = "given")]
    lines_under: Given<usize>,
    #[serde(default, deserialize_with = "given")]
    risk_tier: Given<Vec<Spanned<TierKey>>>,
    #[serde(default, deserialize_with = "given")]
    approved_by: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    no_unresolved_threads: Given<bool>,
    #[serde(default, deserialize_with = "given")]
    checks_passed: Given<Items>,
    #[serde(default, deserialize_with = "given")]
    doors: Given<Doors>,
    #[serde(default, deserialize_with = "given")]
    declared_door_matches: Given<bool>,
    #[serde(default, deserialize_with = "given")]
    bot_score: Given<BotIn>,
    #[serde(default, deserialize_with = "given")]
    jev: Given<Vec<JevIn>>,
    // Personal-only: refused with their own message rather than as unknown keys, with or without a value.
    #[serde(default, deserialize_with = "given")]
    all_files_reviewed: Given<IgnoredAny>,
    #[serde(default, deserialize_with = "given")]
    no_unpublished_comments: Given<IgnoredAny>,
}

/// A key that is present, null or not. A plain `Option` field would read null as absent.
pub(super) fn given<'de, D, T>(deserializer: D) -> Result<Given<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Spanned::<Option<T>>::deserialize(deserializer).map(Some)
}

/// A present key's value, or an error on its line saying it `needs` one.
pub(super) fn needs<T>(key: Given<T>, needs: &str) -> Result<Option<Spanned<T>>, ParseError> {
    match key {
        None => Ok(None),
        Some(Spanned {
            value: Some(value),
            referenced,
            defined,
        }) => Ok(Some(Spanned::new(value, referenced, defined))),
        Some(null) => Err(at(&null, needs.into())),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TierKey {
    Trivial,
    Lite,
    Full,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Doors {
    TwoWayOnly,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BotIn {
    from: Spanned<String>,
    at_least: Spanned<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JevIn {
    statement: Spanned<String>,
    at_least: Option<Spanned<f64>>,
    at_most: Option<Spanned<f64>>,
}

fn conditions(
    when: WhenIn,
    mode: Mode,
    options: ParseOptions,
) -> Result<Vec<Condition>, ParseError> {
    for (key, value) in [
        ("all_files_reviewed", &when.all_files_reviewed),
        ("no_unpublished_comments", &when.no_unpublished_comments),
    ] {
        if let Some(value) = value {
            return Err(at(
                value,
                format!("only personal Ask me rules can use {key}"),
            ));
        }
    }
    let mut out = Vec::new();
    if let Some(list) = needs(when.author, "author needs at least one login")? {
        out.push(Condition::Author(Authors::List(names(list, "author")?)));
    }
    if let Some(glob) = needs(when.base_branch, "base_branch needs a glob")? {
        out.push(Condition::BaseBranch(checked_glob(glob, KEEP_OUT)?));
    }
    if let Some(glob) = needs(when.head_branch, "head_branch needs a glob")? {
        out.push(Condition::BranchPattern(checked_glob(glob, KEEP_OUT)?));
    }
    if let Some(list) = needs(when.label, "label needs at least one label")? {
        out.extend(names(list, "label")?.into_iter().map(Condition::Label));
    }
    if let Some(list) = needs(when.label_absent, "label_absent needs at least one label")? {
        out.extend(
            names(list, "label_absent")?
                .into_iter()
                .map(Condition::LabelAbsent),
        );
    }
    if let Some(list) = needs(when.touches, "touches needs at least one glob")? {
        out.push(Condition::ChangedPaths(globs(list, "touches", false)?));
    }
    if let Some(list) = needs(when.only_touches, "only_touches needs at least one glob")? {
        out.push(Condition::OnlyTouches(globs(list, "only_touches", true)?));
    }
    if let Some(list) = needs(when.never_touches, "never_touches needs at least one glob")? {
        out.push(Condition::NeverTouches(globs(list, "never_touches", true)?));
    }
    if let Some(n) = needs(when.files_at_most, "files_at_most needs a number")? {
        out.push(Condition::FilesAtMost(n.value));
    }
    if let Some(n) = needs(when.lines_under, "lines_under needs a number")? {
        out.push(Condition::SizeUnder(n.value));
    }
    if let Some(tiers) = needs(when.risk_tier, "risk_tier needs at least one tier")? {
        if tiers.value.is_empty() {
            return Err(empty(&tiers, "risk_tier"));
        }
        let mut seen = Vec::with_capacity(tiers.value.len());
        for tier in &tiers.value {
            if seen.contains(&tier.value) {
                return Err(at(
                    tier,
                    format!("risk_tier lists `{}` twice", tier.value.name()),
                ));
            }
            seen.push(tier.value);
        }
        out.push(Condition::RiskTier(
            seen.into_iter().map(Tier::from).collect(),
        ));
    }
    if let Some(list) = needs(when.approved_by, "approved_by needs at least one login")? {
        out.push(Condition::ApprovedBy(names(list, "approved_by")?));
    }
    if let Some(on) = needs(
        when.no_unresolved_threads,
        "no_unresolved_threads needs `true`",
    )? {
        true_only(&on, "no_unresolved_threads")?;
        out.push(Condition::NoUnresolvedThreads);
    }
    if let Some(list) = needs(
        when.checks_passed,
        "checks_passed needs at least one check name",
    )? {
        out.push(Condition::ChecksPassed(names(list, "checks_passed")?));
    }
    // `two_way_only` is the only value `doors` takes.
    if needs(when.doors, "doors needs `two_way_only`")?.is_some() {
        out.push(Condition::TwoWayDoorsOnly);
    }
    if let Some(on) = needs(
        when.declared_door_matches,
        "declared_door_matches needs `true`",
    )? {
        true_only(&on, "declared_door_matches")?;
        out.push(Condition::DeclaredDoorMatches);
    }
    if let Some(bot_in) = needs(when.bot_score, "bot_score needs `from` and `at_least`")? {
        let bot_in = bot_in.value;
        if bot_in.from.value.trim().is_empty() {
            return Err(at(
                &bot_in.from,
                "bot_score needs the bot's login in `from`".into(),
            ));
        }
        let at_least = score(&bot_in.at_least)?;
        if at_least.0 < 0.0 {
            return Err(at(
                &bot_in.at_least,
                format!("a bot score minimum can't be below 0, not {}", at_least.0),
            ));
        }
        out.push(Condition::BotScore(BotScore {
            from: bot_in.from.value,
            at_least,
        }));
    }
    if let Some(jev) = needs(when.jev, "jev needs at least one statement")? {
        if jev.value.is_empty() {
            return Err(empty(&jev, "jev"));
        }
        if mode == Mode::Automatic && !options.jev_automatic_allowed {
            return Err(at(
                &jev,
                "Jev conditions are allowed only in Ask me rules".into(),
            ));
        }
        let mut statements = Vec::with_capacity(jev.value.len());
        for item in jev.value {
            if item.statement.value.trim().is_empty() {
                return Err(at(&item.statement, "a Jev statement can't be empty".into()));
            }
            let (number, bound, name): (_, fn(Score) -> Bound, _) =
                match (item.at_least, item.at_most) {
                    (Some(n), None) => (n, Bound::AtLeast, "minimum"),
                    (None, Some(n)) => (n, Bound::AtMost, "maximum"),
                    (None, None) => {
                        return Err(at(
                            &item.statement,
                            "a Jev statement needs `at_least` or `at_most`".into(),
                        ));
                    }
                    (Some(_), Some(n)) => {
                        return Err(at(
                            &n,
                            "a Jev statement takes `at_least` or `at_most`, not both".into(),
                        ));
                    }
                };
            let limit = score(&number)?;
            if !(0.0..=1.0).contains(&limit.0) {
                return Err(at(
                    &number,
                    format!("a Jev {name} is between 0 and 1, not {}", limit.0),
                ));
            }
            statements.push(JevStatement {
                statement: item.statement.value,
                bound: bound(limit),
            });
        }
        out.push(Condition::Jev(statements));
    }
    Ok(out)
}

fn unknown_version(version: &Spanned<u32>) -> ParseError {
    at(
        version,
        format!(
            "unknown version {}; this Slice reads version {VERSION}",
            version.value
        ),
    )
}

/// The library's defaults, tightened for a small hand-written file: an alias bomb hits a limit within milliseconds,
/// while a thousand rules still fit.
pub(super) fn options_for_rules() -> Options {
    let mut budget = Budget::default();
    budget.max_nodes = 100_000;
    budget.max_recorded_anchor_events = 10_000;
    let mut options = Options::default();
    options.budget = Some(budget);
    options
}

/// Logins, labels or check names: at least one, none blank.
fn names(list: List, key: &str) -> Result<Vec<String>, ParseError> {
    if list.value.is_empty() {
        return Err(empty(&list, key));
    }
    list.value
        .into_iter()
        .map(|item| {
            if item.value.trim().is_empty() {
                Err(at(&item, format!("{key} has a blank entry")))
            } else {
                Ok(item.value)
            }
        })
        .collect()
}

/// Path globs, at least one, each checked. With `no_bare_names`, a glob that could name a folder or a file is refused
/// too ([`folder_or_file`]).
fn globs(list: List, key: &str, no_bare_names: bool) -> Result<Vec<String>, ParseError> {
    if list.value.is_empty() {
        return Err(empty(&list, key));
    }
    list.value
        .into_iter()
        .map(|glob| {
            let pattern = glob.value.trim();
            let problem = glob_problem(pattern, KEEP_OUT)
                .or_else(|| no_bare_names.then(|| folder_or_file(pattern)).flatten());
            match problem {
                Some(message) => Err(at(&glob, message)),
                None => Ok(glob.value),
            }
        })
        .collect()
}

/// Why `pattern` (already trimmed) is ambiguous in `only_touches` and `never_touches`: with no wildcard (`*`, `?`)
/// and no extension-like dot in its last segment (a dot after its first character and before its last, as in
/// `Cargo.toml` or `src/auth.d`), it reads like a folder (`migrations`, `src/auth`, `.github`) but matches only a
/// file of that name, so a rule meant to keep a folder out would let it through. A leading dot is no extension:
/// `.github` and `.circleci` are folders as often as `.env` is a file. The parser can't tell which was meant, so it
/// asks.
fn folder_or_file(pattern: &str) -> Option<String> {
    let last = pattern.rsplit('/').next().unwrap_or(pattern);
    let dotted = last
        .char_indices()
        .any(|(at, c)| c == '.' && at > 0 && at + 1 < last.len());
    if pattern.contains(['*', '?', '[']) || dotted {
        return None;
    }
    Some(format!(
        "glob `{pattern}` could be a folder: write `{pattern}/**` for everything in it, or `**/{pattern}` for a \
         file of that name"
    ))
}

/// The rules file's advice for a glob starting with `!`.
const KEEP_OUT: &str = "use never_touches for paths to keep out";

/// A glob that [`super::glob::glob`] can match something with. The rest would silently never match. `exclude` is the
/// advice for a glob starting with `!`, which depends on the file.
pub(super) fn checked_glob(glob: Spanned<String>, exclude: &str) -> Result<String, ParseError> {
    match glob_problem(glob.value.trim(), exclude) {
        Some(message) => Err(at(&glob, message)),
        None => Ok(glob.value),
    }
}

/// Why `pattern` (already trimmed) can never match a path, in words that say what to write instead.
fn glob_problem(pattern: &str, exclude: &str) -> Option<String> {
    let segments: Vec<&str> = pattern.split('/').collect();
    let without = |drop: &dyn Fn(&str) -> bool| {
        segments
            .iter()
            .copied()
            .filter(|s| !drop(s))
            .collect::<Vec<_>>()
            .join("/")
    };
    if pattern.is_empty() {
        Some("a glob can't be empty".to_string())
    } else if pattern.starts_with('/') {
        Some(format!(
            "glob `{pattern}` starts with `/`; globs are relative to the repository root"
        ))
    } else if pattern.starts_with('~') {
        Some(format!(
            "glob `{pattern}` starts with `~`; globs are relative to the repository root"
        ))
    } else if pattern.starts_with('!') {
        Some(format!(
            "glob `{pattern}` starts with `!`; globs here can't exclude: {exclude}"
        ))
    } else if pattern.ends_with('/') {
        let base = pattern.trim_end_matches('/');
        Some(if base.ends_with("**") {
            format!("glob `{pattern}` ends with a slash: write `{base}`")
        } else {
            format!(
                "glob `{pattern}` ends with a slash: write `{base}/**` for everything under the folder \
                 (a bare name like `{base}` matches only a file of that name)"
            )
        })
    } else if segments.contains(&"") {
        Some(format!(
            "glob `{pattern}` has an empty segment (`//`), which no path has: write `{}`",
            without(&|s| s.is_empty())
        ))
    } else if segments.contains(&"..") {
        Some(format!(
            "glob `{pattern}` has a `..` segment; globs can't leave the repository root"
        ))
    } else if segments.contains(&".") {
        Some(format!(
            "glob `{pattern}` has a `.` segment, which no path has: write `{}`",
            without(&|s| s == ".")
        ))
    } else if pattern.contains(['[', ']', '{', '}']) {
        Some(format!(
            "glob `{pattern}` uses `[`, `]`, `{{` or `}}`, which globs here don't support"
        ))
    } else if segments
        .iter()
        .any(|segment| *segment != "**" && segment.contains("**"))
    {
        Some(format!(
            "glob `{pattern}` puts `**` inside a segment; use it alone, as in `src/**/*.rs`"
        ))
    } else {
        None
    }
}

fn score(value: &Spanned<f64>) -> Result<Score, ParseError> {
    if value.value.is_finite() {
        Ok(Score(value.value))
    } else {
        Err(at(
            value,
            format!("a score must be a number, not {}", value.value),
        ))
    }
}

fn true_only(value: &Spanned<bool>, key: &str) -> Result<(), ParseError> {
    if value.value {
        Ok(())
    } else {
        Err(at(
            value,
            format!("{key} can only be true; leave it out instead"),
        ))
    }
}

fn empty<T>(value: &Spanned<T>, key: &str) -> ParseError {
    at(
        value,
        format!("{key} can't be an empty list; leave it out instead"),
    )
}

pub(super) fn at<T>(value: &Spanned<T>, message: String) -> ParseError {
    located(Some(value.referenced), message)
}

fn located(location: Option<Location>, message: String) -> ParseError {
    let (line, column) = location.map_or((0, 0), |l| (l.line() as usize, l.column() as usize));
    ParseError {
        line: line.max(1),
        column,
        message,
    }
}

/// Whether `yaml` holds nothing: no lines, or only blank lines and comments (after any byte order mark). Read from
/// the text itself, never from the library's error words, which can quote a key or value of the file.
pub(super) fn blank(yaml: &str) -> bool {
    yaml.trim_start_matches('\u{feff}').lines().all(|line| {
        let line = line.trim();
        line.is_empty() || line.starts_with('#')
    })
}

/// The YAML library's error in plain words, with its position moved into the fields. `yaml` gives the key the
/// error is about, which the library's words often leave out.
pub(super) fn library(error: serde_saphyr::Error, yaml: &str) -> ParseError {
    let mut message = error.without_snippet().to_string();
    if let Some(cut) = message.rfind(" at line ") {
        message.truncate(cut);
    }
    if blank(yaml) {
        // Empty, or only comments: there is no other place to point at.
        return ParseError {
            line: 1,
            column: 0,
            message: "the file is empty; it needs `version` and `rules`".into(),
        };
    }
    let location = error.location();
    let key = location.and_then(|l| key_before(yaml, l));
    let named = |says: &str| match key {
        // Only one version exists, so a wrongly typed one gets the one answer that helps.
        Some("version") => format!("version must be {VERSION}"),
        Some(key) => format!("{key} {says}"),
        None => format!("this value {says}"),
    };
    let message = if message.starts_with("budget breached") {
        "the file is too large, or its aliases repeat too much".into()
    } else if message.starts_with("multiple YAML documents") {
        // The library points past the marker, at the second document's first node.
        let line = location.map_or(1, |l| l.line() as usize);
        let marker = yaml
            .lines()
            .take(line)
            .enumerate()
            .filter(|(_, text)| text.starts_with("---"))
            .last()
            .map_or(line, |(i, _)| i + 1);
        return ParseError {
            line: marker,
            column: 1,
            message: "the file must hold one document; remove the second `---`".into(),
        };
    } else if let Some(rest) = message.strip_prefix("duplicate mapping key: ") {
        let key = rest.split(", set ").next().unwrap_or(rest);
        format!("`{key}` appears twice")
    } else if message.starts_with("tabs disallowed") {
        "tabs can't indent YAML; use spaces".into()
    } else if message.starts_with("recursion limit exceeded") {
        "the file nests too deeply".into()
    } else if let Some(rest) = message.strip_prefix("unknown variant ") {
        // "`Full`, expected one of `trivial`, `lite`, `full`"
        let (value, expected) = rest.split_once(", expected ").unwrap_or((rest, ""));
        let options = expected.strip_prefix("one of ").unwrap_or(expected);
        let options = options.replace('`', "");
        if options.is_empty() {
            named(&format!("can't be {value}"))
        } else {
            named(&format!("can't be {value}; use one of {options}"))
        }
    } else if message.contains("null") {
        named("needs a value")
    } else if ["u8", "u16", "u32", "u64", "usize", "integer"]
        .iter()
        .any(|kind| {
            message.contains(&format!("invalid {kind}"))
                || message.contains(&format!("expected {kind}"))
        })
    {
        named("must be a whole number 0 or more")
    } else if message.contains("floating point") || message.contains("f64") {
        named("must be a number")
    } else if message.contains("bool") {
        named("must be true or false")
    } else if message.contains("sequence") {
        named("must be a list")
    } else if message.contains("mapping") {
        named("must be keys and values")
    } else if message.contains("string") {
        named("must be text")
    } else {
        message
            .replace("unknown field", "unknown key")
            .replace("missing field", "missing key")
    };
    located(location, message)
}

/// The key whose value starts at `location`: the word before the last `:` ahead of it on its line, or, when the
/// library points at the key itself (a null value), the word before the line's first `:`.
fn key_before(yaml: &str, location: Location) -> Option<&str> {
    let line = yaml
        .lines()
        .nth((location.line() as usize).checked_sub(1)?)?;
    let column = (location.column() as usize).saturating_sub(1);
    let before = line
        .char_indices()
        .nth(column)
        .map_or(line, |(byte, _)| &line[..byte]);
    let colon = before.rfind(':').or_else(|| line.find(':'))?;
    let before = line[..colon].trim_end();
    let start = before
        .char_indices()
        .rev()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let key = &before[start..];
    (!key.is_empty()).then_some(key)
}

impl TierKey {
    fn name(self) -> &'static str {
        match self {
            Self::Trivial => "trivial",
            Self::Lite => "lite",
            Self::Full => "full",
        }
    }
}

impl From<TierKey> for Tier {
    fn from(tier: TierKey) -> Self {
        match tier {
            TierKey::Trivial => Self::Trivial,
            TierKey::Lite => Self::Lite,
            TierKey::Full => Self::Full,
        }
    }
}

impl From<Tier> for TierKey {
    fn from(tier: Tier) -> Self {
        match tier {
            Tier::Trivial => Self::Trivial,
            Tier::Lite => Self::Lite,
            Tier::Full => Self::Full,
        }
    }
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    trusted: &'a [String],
    rules: Vec<RuleOut<'a>>,
}

#[derive(Serialize)]
struct RuleOut<'a> {
    name: &'a str,
    mode: Mode,
    merge_method: Method,
    approvals: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<WhenOut<'a>>,
}

/// Mirrors [`WhenIn`], key for key.
#[derive(Default, Serialize)]
struct WhenOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_branch: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    head_branch: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    label: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    label_absent: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    touches: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    only_touches: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    never_touches: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files_at_most: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lines_under: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    risk_tier: Option<Vec<TierKey>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approved_by: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    no_unresolved_threads: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checks_passed: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doors: Option<Doors>,
    #[serde(skip_serializing_if = "Option::is_none")]
    declared_door_matches: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot_score: Option<BotOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jev: Option<Vec<JevOut<'a>>>,
}

#[derive(Serialize)]
struct BotOut<'a> {
    from: &'a str,
    at_least: f64,
}

#[derive(Serialize)]
struct JevOut<'a> {
    statement: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    at_least: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at_most: Option<f64>,
}

fn rule_out(rule: &MergeRule) -> Result<RuleOut<'_>, String> {
    let mut when = WhenOut::default();
    for condition in &rule.conditions {
        let spelled = match condition {
            Condition::Author(Authors::List(logins)) => when.author.replace(logins).is_none(),
            Condition::BaseBranch(glob) => when.base_branch.replace(glob).is_none(),
            Condition::BranchPattern(glob) => when.head_branch.replace(glob).is_none(),
            Condition::Label(label) => {
                when.label.push(label);
                true
            }
            Condition::LabelAbsent(label) => {
                when.label_absent.push(label);
                true
            }
            Condition::ChangedPaths(globs) => when.touches.replace(globs).is_none(),
            Condition::OnlyTouches(globs) => when.only_touches.replace(globs).is_none(),
            Condition::NeverTouches(globs) => when.never_touches.replace(globs).is_none(),
            Condition::FilesAtMost(n) => when.files_at_most.replace(*n).is_none(),
            Condition::SizeUnder(n) => when.lines_under.replace(*n).is_none(),
            Condition::RiskTier(tiers) => when
                .risk_tier
                .replace(tiers.iter().copied().map(TierKey::from).collect())
                .is_none(),
            Condition::ApprovedBy(logins) => when.approved_by.replace(logins).is_none(),
            Condition::NoUnresolvedThreads => when.no_unresolved_threads.replace(true).is_none(),
            Condition::ChecksPassed(names) => when.checks_passed.replace(names).is_none(),
            Condition::TwoWayDoorsOnly => when.doors.replace(Doors::TwoWayOnly).is_none(),
            Condition::DeclaredDoorMatches => when.declared_door_matches.replace(true).is_none(),
            Condition::BotScore(score) => when
                .bot_score
                .replace(BotOut {
                    from: &score.from,
                    at_least: score.at_least.0,
                })
                .is_none(),
            Condition::Jev(statements) => when
                .jev
                .replace(
                    statements
                        .iter()
                        .map(|s| {
                            let (at_least, at_most) = match s.bound {
                                Bound::AtLeast(n) => (Some(n.0), None),
                                Bound::AtMost(n) => (None, Some(n.0)),
                            };
                            JevOut {
                                statement: &s.statement,
                                at_least,
                                at_most,
                            }
                        })
                        .collect(),
                )
                .is_none(),
            Condition::Author(Authors::Me | Authors::Anyone)
            | Condition::Draft(_)
            | Condition::DeclaredDoor(_)
            | Condition::AnyOneWay
            | Condition::DoorsDisagree
            | Condition::AllFilesReviewed
            | Condition::NoUnpublishedComments => {
                return Err(format!(
                    "rule `{}`: the rules file can't hold the {:?} condition ({condition:?})",
                    rule.name,
                    condition.id()
                ));
            }
        };
        if !spelled {
            return Err(format!(
                "rule `{}`: the rules file holds one {:?} condition per rule",
                rule.name,
                condition.id()
            ));
        }
    }
    let has_conditions = !rule.conditions.is_empty();
    Ok(RuleOut {
        name: &rule.name,
        mode: rule.mode,
        merge_method: rule.merge_method,
        approvals: rule.approvals,
        when: has_conditions.then_some(when),
    })
}

#[cfg(test)]
mod tests;
