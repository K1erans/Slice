//! The repository's review settings, `.github/slice-review.yml`: how reviewers look at code. Which paths are
//! sensitive (the risk tier), which files Jev leaves out, and how each review bot's score is read.
//!
//! Merge rules say only what a merge needs; they consume what reviewers report. The two files parse independently:
//! a rule naming a bot with no template here is that condition's problem, not the rules file's.
//!
//! ```yaml
//! risk:
//!   sensitive: ["**/auth/**"]
//! jev:
//!   skip: ["vendor/**"]
//! bots:
//!   "greptile-apps[bot]": { find: "Confidence score: {n}/5" }
//! ```
//!
//! Every section is optional; an empty file or `{}` is the built-in defaults.

use super::bot;
use super::file::{Given, ParseError, at, checked_glob, given, library, needs, options_for_rules};
use super::glob::glob;
use super::risk;
use super::words::same_login;
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_saphyr::Spanned;
use std::fmt;
use std::sync::LazyLock;

/// Where the review settings live, on the default branch.
pub const SETTINGS_PATH: &str = ".github/slice-review.yml";

/// The repository's review settings: how reviewers look at code. [`Default`] is the built-in settings: the
/// [`risk::defaults`] sensitive paths, no Jev skips, no bot templates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewSettings {
    /// Sensitive-path globs (`risk.sensitive`): touching one makes the risk tier full. Absent from the file:
    /// [`risk::defaults`]. Written as `[]`: nothing is sensitive.
    pub sensitive: Vec<String>,
    /// Globs of files Jev leaves out (`jev.skip`). Absent: none.
    pub jev_skip: Vec<String>,
    /// How each review bot's score is read (`bots`), in file order. Absent: none.
    pub bots: Vec<BotTemplate>,
}

/// How one review bot's posts are read: `bots.<login>.find`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotTemplate {
    /// The bot's login (`greptile-apps[bot]`), as written.
    pub login: String,
    /// A template with exactly one `{n}` where the score goes and some text around it (`Confidence score: {n}/5`).
    /// Not a regular expression: post and template are compared as the text GitHub shows (quotes, code, comments,
    /// struck-through text and the like left out, see [`super::bot::clean`]), whitespace collapsed and case ignored,
    /// and spacing between parts doesn't matter (`{n}/5` reads "4 / 5"). `{n}` is a whole number or a decimal
    /// (`4`, `4.5`).
    pub find: String,
}

impl ReviewSettings {
    /// Nothing at all: no sensitive paths, no Jev skips, no bot templates. What a bare condition check sees when
    /// the caller passes no settings ([`super::Ctx::default`]).
    pub const NONE: ReviewSettings = ReviewSettings {
        sensitive: Vec::new(),
        jev_skip: Vec::new(),
        bots: Vec::new(),
    };

    /// The template for `login`'s posts. Logins compare trimmed and case-insensitive.
    pub fn template(&self, login: &str) -> Option<&str> {
        self.bots
            .iter()
            .find(|b| same_login(&b.login, login))
            .map(|b| b.find.as_str())
    }

    /// Whether Jev leaves `path` out: it matches a `jev.skip` glob.
    pub fn jev_skips(&self, path: &str) -> bool {
        self.jev_skip.iter().any(|g| glob(g, path))
    }
}

impl Default for ReviewSettings {
    fn default() -> Self {
        Self {
            sensitive: risk::defaults(),
            jev_skip: Vec::new(),
            bots: Vec::new(),
        }
    }
}

/// The review settings file as the caller found it on the default branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsFile {
    /// The repository has none: the built-in defaults.
    Missing,
    /// It can't be used: every shared verdict is Blocked with the error.
    Broken(ParseError),
    /// Read and valid.
    Settings(ReviewSettings),
}

/// The built-in settings, for [`SettingsFile::in_force`].
static BUILT_IN: LazyLock<ReviewSettings> = LazyLock::new(ReviewSettings::default);

impl SettingsFile {
    /// Slice's fallback: a missing file becomes the device's `sensitive` list with everything else built in. A
    /// broken or valid file is unchanged: the file wins.
    pub fn or_device(self, sensitive: Vec<String>) -> SettingsFile {
        match self {
            Self::Missing => Self::Settings(ReviewSettings {
                sensitive,
                ..ReviewSettings::NONE
            }),
            file => file,
        }
    }

    /// The settings in force: the file's; the built-in defaults when it is missing or broken.
    pub fn in_force(&self) -> &ReviewSettings {
        match self {
            Self::Settings(settings) => settings,
            Self::Missing | Self::Broken(_) => &BUILT_IN,
        }
    }
}

/// `yaml` as review settings. An empty file, one of comments only, `{}`, and a document that is only `---`, `~` or
/// `null` are the built-in defaults. Unknown keys (`version` among them), a key with no value, a glob that can never
/// match, a bot template [`super::bot::find`] can't use (not exactly one `{n}`, no text besides it, or its `{n}`
/// in text a post is read without, such as code or a quote), a blank bot login and a bot listed twice (ignoring case and
/// surrounding spaces) are each an error naming its line.
pub fn parse_settings(yaml: &str) -> Result<ReviewSettings, ParseError> {
    let file: FileIn = match serde_saphyr::from_str_with_options(yaml, options_for_rules()) {
        Ok(Some(file)) => file,
        // A document that is only `---`, `~` or `null`.
        Ok(None) => return Ok(ReviewSettings::default()),
        Err(error) if error.without_snippet().to_string().contains("end of input") => {
            // Empty, or only comments.
            return Ok(ReviewSettings::default());
        }
        Err(error) => return Err(library(error, yaml)),
    };
    let mut settings = ReviewSettings::default();
    if let Some(risk) = needs(
        file.risk,
        "risk needs a value; leave it out for the defaults",
    )? && let Some(list) = needs(
        risk.value.sensitive,
        "sensitive needs a list of globs; write [] for nothing sensitive",
    )? {
        settings.sensitive = globs(list)?;
    }
    if let Some(jev) = needs(file.jev, "jev needs a value; leave it out for the defaults")?
        && let Some(list) = needs(jev.value.skip, "skip needs a list of globs")?
    {
        settings.jev_skip = globs(list)?;
    }
    if let Some(bots) = needs(file.bots, "bots needs a value; leave it out for no bots")? {
        for (login, template) in bots.value.0 {
            settings
                .bots
                .push(template_of(&settings.bots, login, template)?);
        }
    }
    Ok(settings)
}

/// `settings` as YAML that [`parse_settings`] reads back to the same value; anything else is an error. Sections
/// equal to the built-in defaults are left out, so the defaults write `{}`.
pub fn settings_to_yaml(settings: &ReviewSettings) -> Result<String, String> {
    let file = FileOut {
        risk: (settings.sensitive != risk::defaults()).then_some(RiskOut {
            sensitive: &settings.sensitive,
        }),
        jev: (!settings.jev_skip.is_empty()).then_some(JevOut {
            skip: &settings.jev_skip,
        }),
        bots: (!settings.bots.is_empty()).then_some(BotsOut(&settings.bots)),
    };
    let yaml = serde_saphyr::to_string(&file).map_err(|e| e.to_string())?;
    match parse_settings(&yaml) {
        Ok(back) if back == *settings => Ok(yaml),
        Ok(_) => Err("the review settings file would read back differently".into()),
        Err(error) => Err(format!(
            "the review settings file would be refused at line {}: {}",
            error.line, error.message
        )),
    }
}

/// One bot's entry, checked against the bots already read.
fn template_of(
    seen: &[BotTemplate],
    login: Spanned<String>,
    template: Spanned<Option<TemplateIn>>,
) -> Result<BotTemplate, ParseError> {
    if login.value.trim().is_empty() {
        return Err(at(&login, "a bot needs its login".into()));
    }
    if seen.iter().any(|b| same_login(&b.login, &login.value)) {
        return Err(at(
            &login,
            format!("bot `{}` is listed twice", login.value.trim()),
        ));
    }
    let Some(template) = template.value else {
        return Err(at(
            &template,
            format!("`{}` needs `find`", login.value.trim()),
        ));
    };
    let find = needs(template.find, "find needs a template with one {n}")?
        .ok_or_else(|| at(&login, format!("`{}` needs `find`", login.value.trim())))?;
    bot::validate(&find.value).map_err(|message| at(&find, message))?;
    Ok(BotTemplate {
        login: login.value,
        find: find.value,
    })
}

/// A list of globs, each checked; empty is allowed.
fn globs(list: Spanned<Vec<Spanned<String>>>) -> Result<Vec<String>, ParseError> {
    list.value
        .into_iter()
        .map(|glob| checked_glob(glob, "list only the paths to match"))
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIn {
    #[serde(default, deserialize_with = "given")]
    risk: Given<RiskIn>,
    #[serde(default, deserialize_with = "given")]
    jev: Given<JevIn>,
    #[serde(default, deserialize_with = "given")]
    bots: Given<BotsIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RiskIn {
    #[serde(default, deserialize_with = "given")]
    sensitive: Given<Vec<Spanned<String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JevIn {
    #[serde(default, deserialize_with = "given")]
    skip: Given<Vec<Spanned<String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateIn {
    #[serde(default, deserialize_with = "given")]
    find: Given<String>,
}

/// The `bots` mapping in file order, each login and entry with its place.
struct BotsIn(Vec<(Spanned<String>, Spanned<Option<TemplateIn>>)>);

impl<'de> Deserialize<'de> for BotsIn {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InOrder;
        impl<'de> Visitor<'de> for InOrder {
            type Value = BotsIn;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a mapping")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<BotsIn, A::Error> {
                let mut bots = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    bots.push(entry);
                }
                Ok(BotsIn(bots))
            }
        }
        deserializer.deserialize_map(InOrder)
    }
}

#[derive(Serialize)]
struct FileOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    risk: Option<RiskOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jev: Option<JevOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bots: Option<BotsOut<'a>>,
}

#[derive(Serialize)]
struct RiskOut<'a> {
    sensitive: &'a [String],
}

#[derive(Serialize)]
struct JevOut<'a> {
    skip: &'a [String],
}

#[derive(Serialize)]
struct FindOut<'a> {
    find: &'a str,
}

/// The `bots` mapping, in list order.
struct BotsOut<'a>(&'a [BotTemplate]);

impl Serialize for BotsOut<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for bot in self.0 {
            map.serialize_entry(&bot.login, &FindOut { find: &bot.find })?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests;
