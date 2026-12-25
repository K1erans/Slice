//! AutoWiki's setup file: which questions the wiki answers, how it is written and kept current, and the project notes
//! it may rest on. The same YAML wherever it is kept: on this computer, or shared as `.github/slice-wiki.yml`.
//!
//! ```yaml
//! version: 1
//! updates: after_merges
//! defaults: { off: [dependencies] }
//! sections:
//!   - name: Safety
//!     pages:
//!       - title: Merging safely
//!         questions: ["What prevents an unsafe PR from merging?"]
//! ```
//!
//! Only `version` is required; the rest falls back to [`Setup::default`]. The default pages and their questions are
//! data here ([`DEFAULTS`]), named by ids that never change.

use crate::rules::ParseError;
use crate::rules::yaml::{
    Given, at, blank, checked_glob, given, library, needs, options_for_rules,
};
use serde::{Deserialize, Serialize};
use serde_saphyr::Spanned;
use std::collections::HashSet;
use std::ops::RangeInclusive;

/// The only setup file version this model reads.
pub const VERSION: u32 = 1;

/// Where a shared wiki setup lives on the repository's default branch.
pub const WIKI_SETUP_PATH: &str = ".github/slice-wiki.yml";

const PAGES_PER_UPDATE: RangeInclusive<u32> = 1..=40;
const UPDATES_PER_DAY: RangeInclusive<u32> = 1..=24;

/// A repository's setup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    pub updates: Updates,
    pub managed_pages: ManagedPages,
    pub limits: Limits,
    /// Globs of paths AutoWiki ignores, besides lock files and generated files.
    pub skip: Vec<String>,
    /// Default pages switched off, each once.
    pub off: Vec<DefaultId>,
    /// The user's own pages, by the group they list under (`sections` in the file).
    pub groups: Vec<Group>,
    /// How to write, for every page.
    pub instructions: Vec<String>,
    pub notes: Vec<Note>,
}

/// When the wiki is checked against what merged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Updates {
    #[default]
    AfterMerges,
    Daily,
    Weekly,
    /// Only when the user asks.
    Manual,
}

/// What happens to a change to a page AutoWiki manages. A page of yours is always asked about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedPages {
    #[default]
    Save,
    Ask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Limits {
    /// More pages than this wait for the user. 1 to 40.
    pub pages_per_update: u32,
    /// Automatic updates a day. 1 to 24.
    pub updates_per_day: u32,
}

/// The user's own pages under one heading of the page list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// Unique in its file, ignoring case and surrounding spaces.
    pub name: String,
    /// At least one.
    pub pages: Vec<OwnPage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnPage {
    /// Unique in its file, as links match names.
    pub title: String,
    /// At least one.
    pub questions: Vec<String>,
}

/// Something the code can't say, in a person's words. It counts as a source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    pub by: String,
    /// The day it was written, `2026-12-23`.
    pub on: String,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            pages_per_update: 8,
            updates_per_day: 6,
        }
    }
}

/// Names a default page in setup files and stored pages. Never rename or reuse one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DefaultId {
    Overview,
    GettingStarted,
    Architecture,
    ProjectMap,
    Features,
    Configuration,
    Dependencies,
    Decisions,
    Testing,
    Contributing,
    Release,
    Troubleshooting,
}

/// A page AutoWiki writes unless it is switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultPage {
    pub id: DefaultId,
    /// `None`: one page for each main feature, named after it.
    pub title: Option<&'static str>,
    pub group: &'static str,
    pub questions: &'static [&'static str],
    /// When a repository gets the page, in words for the outline job.
    pub included_when: &'static str,
}

/// The default pages, in the order they list.
pub const DEFAULTS: [DefaultPage; 12] = [
    DefaultPage {
        id: DefaultId::Overview,
        title: Some("Overview"),
        group: "Start here",
        questions: &["What does this project do?", "Who is it for?"],
        included_when: "Always",
    },
    DefaultPage {
        id: DefaultId::GettingStarted,
        title: Some("Getting started"),
        group: "Start here",
        questions: &["How do I install, configure and run it?"],
        included_when: "Always",
    },
    DefaultPage {
        id: DefaultId::Architecture,
        title: Some("Architecture"),
        group: "Engineering",
        questions: &[
            "How is it structured?",
            "How do the parts interact?",
            "How does data move through it?",
        ],
        included_when: "More than one main component",
    },
    DefaultPage {
        id: DefaultId::ProjectMap,
        title: Some("Project map"),
        group: "Engineering",
        questions: &["Where does everything live?"],
        included_when: "Always",
    },
    DefaultPage {
        id: DefaultId::Features,
        title: None,
        group: "Engineering",
        questions: &["What does it do, how does it work and how can it fail?"],
        included_when: "Up to 6 features",
    },
    DefaultPage {
        id: DefaultId::Configuration,
        title: Some("Configuration"),
        group: "Engineering",
        questions: &["What settings and environment variables are there?"],
        included_when: "Settings are found",
    },
    DefaultPage {
        id: DefaultId::Dependencies,
        title: Some("Dependencies"),
        group: "Engineering",
        questions: &["Which outside services and key libraries does it rely on, and what for?"],
        included_when: "Outside services are found",
    },
    DefaultPage {
        id: DefaultId::Decisions,
        title: Some("Decisions"),
        group: "Engineering",
        questions: &["What significant choices were made, and why?"],
        included_when: "PRs or documents state reasons",
    },
    DefaultPage {
        id: DefaultId::Testing,
        title: Some("Testing"),
        group: "Process",
        questions: &["How do I run the tests and check a change?"],
        included_when: "Tests are found",
    },
    DefaultPage {
        id: DefaultId::Contributing,
        title: Some("Contributing"),
        group: "Process",
        questions: &["What conventions should I follow?"],
        included_when: "Always",
    },
    DefaultPage {
        id: DefaultId::Release,
        title: Some("Release and deployment"),
        group: "Process",
        questions: &["How is it built, released and deployed?"],
        included_when: "Build or deploy files are found",
    },
    DefaultPage {
        id: DefaultId::Troubleshooting,
        title: Some("Troubleshooting"),
        group: "Operations",
        questions: &["What known problems exist, and how are they fixed?"],
        included_when: "Issues, PRs or documents describe them",
    },
];

/// `yaml` as a setup. An unknown key, a key with no value, an unknown version, a glob that can never match, a number
/// out of range, a blank entry, a name or title used twice and a date that isn't one are each an error naming its
/// line.
pub fn parse(yaml: &str) -> Result<Setup, ParseError> {
    if blank(yaml) {
        return Err(ParseError {
            line: 1,
            column: 0,
            message: "the file is empty; it needs `version`".into(),
        });
    }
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
    let mut setup = Setup::default();
    if let Some(updates) = needs(file.updates, "updates needs a value")? {
        setup.updates = updates.value;
    }
    if let Some(managed) = needs(file.managed_pages, "managed_pages needs a value")? {
        setup.managed_pages = managed.value;
    }
    if let Some(limits) = needs(file.limits, "limits needs a value")? {
        let LimitsIn {
            pages_per_update,
            updates_per_day,
        } = limits.value;
        if let Some(n) = needs(pages_per_update, "pages_per_update needs a number")? {
            setup.limits.pages_per_update = within(n, "pages_per_update", PAGES_PER_UPDATE)?;
        }
        if let Some(n) = needs(updates_per_day, "updates_per_day needs a number")? {
            setup.limits.updates_per_day = within(n, "updates_per_day", UPDATES_PER_DAY)?;
        }
    }
    if let Some(skip) = needs(file.skip, "skip needs a list of globs")? {
        setup.skip = skip
            .value
            .into_iter()
            .map(|glob| checked_glob(glob, "skip already lists the paths to leave out"))
            .collect::<Result<_, _>>()?;
    }
    if let Some(defaults) = needs(file.defaults, "defaults needs a value")?
        && let Some(off) = needs(defaults.value.off, "off needs a list of default questions")?
    {
        for id in off.value {
            if setup.off.contains(&id.value) {
                return Err(at(&id, "this default question is listed twice".into()));
            }
            setup.off.push(id.value);
        }
    }
    if let Some(sections) = needs(file.sections, "sections needs a list")? {
        setup.groups = groups(sections.value)?;
    }
    if let Some(list) = needs(file.instructions, "instructions needs a list")? {
        setup.instructions = lines(list.value, "an instruction can't be blank")?;
    }
    if let Some(notes) = needs(file.notes, "notes needs a list")? {
        setup.notes = notes
            .value
            .into_iter()
            .map(note)
            .collect::<Result<_, _>>()?;
    }
    Ok(setup)
}

/// `setup` as YAML that [`parse`] reads back to the same value; anything else is an error. Empty lists are left out.
pub fn to_yaml(setup: &Setup) -> Result<String, String> {
    let file = FileOut {
        version: VERSION,
        updates: setup.updates,
        managed_pages: setup.managed_pages,
        limits: setup.limits,
        skip: &setup.skip,
        defaults: (!setup.off.is_empty()).then_some(DefaultsOut { off: &setup.off }),
        sections: &setup.groups,
        instructions: &setup.instructions,
        notes: &setup.notes,
    };
    let yaml = serde_saphyr::to_string(&file).map_err(|e| e.to_string())?;
    match parse(&yaml) {
        Ok(back) if back == *setup => Ok(yaml),
        Ok(_) => Err("the setup file would read back differently".into()),
        Err(error) => Err(format!(
            "the setup file would be refused at line {}: {}",
            error.line, error.message
        )),
    }
}

/// Only the version, read when the whole file doesn't parse.
#[derive(Deserialize)]
struct VersionProbe {
    version: Spanned<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIn {
    version: Spanned<u32>,
    #[serde(default, deserialize_with = "given")]
    updates: Given<Updates>,
    #[serde(default, deserialize_with = "given")]
    managed_pages: Given<ManagedPages>,
    #[serde(default, deserialize_with = "given")]
    limits: Given<LimitsIn>,
    #[serde(default, deserialize_with = "given")]
    skip: Given<Vec<Spanned<String>>>,
    #[serde(default, deserialize_with = "given")]
    defaults: Given<DefaultsIn>,
    #[serde(default, deserialize_with = "given")]
    sections: Given<Vec<GroupIn>>,
    #[serde(default, deserialize_with = "given")]
    instructions: Given<Vec<Spanned<String>>>,
    #[serde(default, deserialize_with = "given")]
    notes: Given<Vec<NoteIn>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsIn {
    #[serde(default, deserialize_with = "given")]
    pages_per_update: Given<u32>,
    #[serde(default, deserialize_with = "given")]
    updates_per_day: Given<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultsIn {
    #[serde(default, deserialize_with = "given")]
    off: Given<Vec<Spanned<DefaultId>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupIn {
    name: Spanned<String>,
    pages: Spanned<Vec<OwnPageIn>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnPageIn {
    title: Spanned<String>,
    questions: Spanned<Vec<Spanned<String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteIn {
    text: Spanned<String>,
    by: Spanned<String>,
    on: Spanned<String>,
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    updates: Updates,
    managed_pages: ManagedPages,
    limits: Limits,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    skip: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    defaults: Option<DefaultsOut<'a>>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    sections: &'a [Group],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    instructions: &'a [String],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    notes: &'a [Note],
}

#[derive(Serialize)]
struct DefaultsOut<'a> {
    off: &'a [DefaultId],
}

fn groups(sections: Vec<GroupIn>) -> Result<Vec<Group>, ParseError> {
    let mut names = HashSet::new();
    let mut titles = HashSet::new();
    let mut out = Vec::with_capacity(sections.len());
    for section in sections {
        let name = &section.name;
        if name.value.trim().is_empty() {
            return Err(at(name, "a section needs a name".into()));
        }
        if !names.insert(name.value.trim().to_lowercase()) {
            return Err(at(name, format!("two sections are named `{}`", name.value)));
        }
        if section.pages.value.is_empty() {
            return Err(at(
                &section.pages,
                "a section needs at least one page".into(),
            ));
        }
        let mut pages = Vec::with_capacity(section.pages.value.len());
        for page in section.pages.value {
            let title = &page.title;
            if title.value.trim().is_empty() {
                return Err(at(title, "a page needs a title".into()));
            }
            if super::breaks_links(&title.value) {
                return Err(at(title, "a title can't contain [[, ]] or |".into()));
            }
            if !titles.insert(super::link_name(&title.value)) {
                return Err(at(title, format!("two pages are titled `{}`", title.value)));
            }
            if page.questions.value.is_empty() {
                return Err(at(
                    &page.questions,
                    "a page needs at least one question".into(),
                ));
            }
            pages.push(OwnPage {
                title: page.title.value,
                questions: lines(page.questions.value, "a question can't be blank")?,
            });
        }
        out.push(Group {
            name: section.name.value,
            pages,
        });
    }
    Ok(out)
}

/// The list's texts, none of them blank.
fn lines(list: Vec<Spanned<String>>, blank: &str) -> Result<Vec<String>, ParseError> {
    list.into_iter().map(|item| filled(item, blank)).collect()
}

fn filled(item: Spanned<String>, blank: &str) -> Result<String, ParseError> {
    if item.value.trim().is_empty() {
        return Err(at(&item, blank.into()));
    }
    Ok(item.value)
}

fn note(note: NoteIn) -> Result<Note, ParseError> {
    if !is_date(&note.on.value) {
        return Err(at(
            &note.on,
            format!("`{}` isn't a date like 2026-12-23", note.on.value),
        ));
    }
    Ok(Note {
        text: filled(note.text, "a note needs its text")?,
        by: filled(note.by, "a note needs who wrote it in `by`")?,
        on: note.on.value,
    })
}

fn within(n: Spanned<u32>, key: &str, range: RangeInclusive<u32>) -> Result<u32, ParseError> {
    if range.contains(&n.value) {
        return Ok(n.value);
    }
    let (from, to) = (range.start(), range.end());
    Err(at(
        &n,
        format!("{key} is from {from} to {to}, not {}", n.value),
    ))
}

/// Whether `text` is a day that exists, written `2026-12-23`.
fn is_date(text: &str) -> bool {
    let b = text.as_bytes();
    let shaped = b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        });
    if !shaped {
        return false;
    }
    let number = |range: std::ops::Range<usize>| text[range].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (number(0..4), number(5..7), number(8..10));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=days).contains(&day)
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

/// Where a new custom question should land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageSuggestion {
    /// Add the question to an existing page.
    Existing(super::PageId),
    /// Start a new page under `group`.
    New { title: String, group: String },
}

/// The effective setup for a repository: when an approved repository file exists, it wins over the device copy,
/// except limits can never be raised above the device's own limits, and the user's own device project notes remain
/// available alongside any shared notes.
pub fn effective(device: &Setup, repo: Option<&Setup>) -> Setup {
    let Some(repo) = repo else {
        return device.clone();
    };
    let mut out = repo.clone();
    out.limits.pages_per_update = repo.limits.pages_per_update.min(device.limits.pages_per_update);
    out.limits.updates_per_day = repo.limits.updates_per_day.min(device.limits.updates_per_day);
    for note in &device.notes {
        add_note(&mut out, note.clone());
    }
    out
}

/// Copies questions, instructions and update settings from `source` onto `target`, keeping `target`'s project notes.
pub fn copy_from(target: &Setup, source: &Setup) -> Setup {
    Setup {
        notes: target.notes.clone(),
        ..source.clone()
    }
}

/// A copy of `setup` ready to share into `.github/slice-wiki.yml`. Notes are included only when `include_notes` is
/// true.
pub fn for_sharing(setup: &Setup, include_notes: bool) -> Setup {
    let mut out = setup.clone();
    if !include_notes {
        out.notes.clear();
    }
    out
}

/// Content hash of a setup file, used to tell whether a repository's `.github/slice-wiki.yml` has been approved or
/// changed since.
pub fn hash(yaml: &str) -> String {
    blake3::hash(yaml.as_bytes()).to_hex().to_string()
}

/// Adds a standing instruction, trimming and deduplicating case-insensitively. Returns true when added.
pub fn add_instruction(setup: &mut Setup, text: &str) -> bool {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty()
        || setup
            .instructions
            .iter()
            .any(|old| old.eq_ignore_ascii_case(&text))
    {
        return false;
    }
    setup.instructions.push(text);
    true
}

/// Adds a project note if its text, author and date are valid and not already present. Returns true when added.
pub fn add_note(setup: &mut Setup, note: Note) -> bool {
    let text = note.text.trim().to_owned();
    let by = note.by.trim().to_owned();
    if text.is_empty()
        || by.is_empty()
        || !is_date(&note.on)
        || setup.notes.iter().any(|old| old.text.trim() == text)
    {
        return false;
    }
    setup.notes.push(Note {
        text,
        by,
        on: note.on,
    });
    true
}

/// Adds `question` under `(group_name, title)` in `setup.groups`. Reuses an existing section (by case-insensitive name)
/// and page (by link name), or creates them.
pub fn add_question(
    setup: &mut Setup,
    group_name: &str,
    title: &str,
    question: &str,
) -> Result<(), String> {
    let group_name = group_name.trim();
    let title = title.trim();
    let question = question.split_whitespace().collect::<Vec<_>>().join(" ");
    if group_name.is_empty() {
        return Err("A section needs a name.".into());
    }
    if title.is_empty() {
        return Err("A page needs a title.".into());
    }
    if super::breaks_links(title) {
        return Err("A title can't contain [[, ]] or |.".into());
    }
    if question.is_empty() {
        return Err("A question can't be blank.".into());
    }
    let key = super::link_name(title);
    // If a page with this title already lives in any section, add the question there so no duplicate title is written.
    for group in &mut setup.groups {
        if let Some(page) = group
            .pages
            .iter_mut()
            .find(|p| super::link_name(&p.title) == key)
        {
            if !page
                .questions
                .iter()
                .any(|q| q.eq_ignore_ascii_case(&question))
            {
                page.questions.push(question);
            }
            return Ok(());
        }
    }
    let new_page = OwnPage {
        title: title.to_owned(),
        questions: vec![question],
    };
    if let Some(group) = setup
        .groups
        .iter_mut()
        .find(|g| g.name.trim().eq_ignore_ascii_case(group_name))
    {
        group.pages.push(new_page);
    } else {
        setup.groups.push(Group {
            name: group_name.to_owned(),
            pages: vec![new_page],
        });
    }
    Ok(())
}

/// Removes `question` from the custom page titled `title`. Drops the page if no questions remain, and drops the section
/// if no pages remain. Returns true when removed.
pub fn remove_question(setup: &mut Setup, title: &str, question: &str) -> bool {
    let key = super::link_name(title);
    let target = question.trim();
    let mut removed = false;
    for group in &mut setup.groups {
        for page in &mut group.pages {
            if super::link_name(&page.title) == key {
                let before = page.questions.len();
                page.questions.retain(|q| !q.trim().eq_ignore_ascii_case(target));
                removed |= page.questions.len() < before;
            }
        }
        group.pages.retain(|p| !p.questions.is_empty());
    }
    setup.groups.retain(|g| !g.pages.is_empty());
    removed
}

/// Suggests an existing page or a new page title and group for a custom `question`.
pub fn suggest_page(question: &str, pages: &[super::Page]) -> PageSuggestion {
    let wanted = keywords(question);
    let mut best: Option<(usize, super::PageId)> = None;
    for page in pages.iter().filter(|p| p.archived.is_none()) {
        let title_words = keywords_set(page.title());
        let q_words: HashSet<String> = page
            .questions
            .iter()
            .flat_map(|q| q.words())
            .flat_map(|w| keywords(&w))
            .collect();
        let body_lower = page.body().to_lowercase();
        let mut score = 0usize;
        for kw in &wanted {
            if title_words.contains(kw) {
                score += 3;
            } else if q_words.contains(kw) {
                score += 2;
            } else if body_lower.contains(kw.as_str()) {
                score += 1;
            }
        }
        if score >= 3 && best.is_none_or(|(s, _)| score > s) {
            best = Some((score, page.id));
        }
    }
    if let Some((_, id)) = best {
        return PageSuggestion::Existing(id);
    }
    PageSuggestion::New {
        title: title_from_question(question),
        group: super::GROUPS[1].to_owned(),
    }
}

fn keywords(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "how", "what", "why", "when", "where", "which", "who", "does", "the", "and", "for", "with",
        "from", "this", "that", "are", "can", "into", "about", "our", "your", "there", "have",
        "has", "been", "not", "all", "any", "elsewhere",
    ];
    let mut out = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let lower = word.to_lowercase();
        if lower.len() >= 3 && !STOP.contains(&lower.as_str()) && !out.contains(&lower) {
            out.push(lower);
        }
    }
    out
}

fn keywords_set(text: &str) -> HashSet<String> {
    keywords(text).into_iter().collect()
}

fn title_from_question(question: &str) -> String {
    let trimmed = question.trim().trim_end_matches(['?', '.', '!']).trim();
    let lower = trimmed.to_lowercase();
    let prefixes = [
        "how does ",
        "how do we ",
        "how do i ",
        "how do ",
        "how is ",
        "how are ",
        "what does ",
        "what is ",
        "what are ",
        "what prevents ",
        "what happens when ",
        "what ",
        "why does ",
        "why do ",
        "why is ",
        "why ",
        "where is ",
        "where are ",
        "where ",
    ];
    let rest = prefixes
        .iter()
        .find_map(|p| lower.starts_with(p).then(|| trimmed[p.len()..].trim()))
        .filter(|r| !r.is_empty())
        .unwrap_or(trimmed);
    let mut clean: String = rest
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | '|'))
        .collect();
    let words: Vec<&str> = clean.split_whitespace().collect();
    clean = words.join(" ");
    if clean.len() > 48 {
        let cut = clean
            .char_indices()
            .take_while(|(i, _)| *i <= 48)
            .map(|(i, _)| i)
            .last()
            .unwrap_or(0);
        let prefix = &clean[..cut];
        clean = prefix
            .rsplit_once(' ')
            .map_or(prefix, |(head, _)| head)
            .to_owned();
    }
    let mut chars = clean.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Custom topic".to_owned(),
    }
}

#[cfg(test)]
mod tests;
