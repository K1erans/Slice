//! Review bot score template validation and matching (`slice_core::rules::bot`) and
//! `.github/slice-review.yml` round-trip (`settings_to_yaml` / `parse_settings`).
//!
//! Core contract: every template accepted by `bot::validate` must actually match a plain post
//! formed by substituting a non-negative score for `{n}`, and must survive `settings_to_yaml`
//! -> `parse_settings`.
use serde::{Deserialize, Serialize};
use slice_core::rules::{self, BotTemplate, ReviewSettings, bot};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum TemplateKind {
    Standard,
    SpaceBeforeMinus,
    DashSpaceBeforeN,
    TrailingDot,
    DotThenWord,
    BulletList,
    Heading,
    DecimalAfterN,
    Parens,
    Brackets,
    ColonSpaces,
    Bold,
    Fraction,
    Unicode,
    PrefixNumber,
    QuotedYaml,
}

impl TemplateKind {
    const ALL: [Self; 16] = [
        Self::Standard,
        Self::SpaceBeforeMinus,
        Self::DashSpaceBeforeN,
        Self::TrailingDot,
        Self::DotThenWord,
        Self::BulletList,
        Self::Heading,
        Self::DecimalAfterN,
        Self::Parens,
        Self::Brackets,
        Self::ColonSpaces,
        Self::Bold,
        Self::Fraction,
        Self::Unicode,
        Self::PrefixNumber,
        Self::QuotedYaml,
    ];

    fn raw(self) -> &'static str {
        match self {
            Self::Standard => "Confidence score: {n}/5",
            Self::SpaceBeforeMinus => "Score -{n}/5",
            Self::DashSpaceBeforeN => "Score - {n}/5",
            Self::TrailingDot => "Score: {n}.",
            Self::DotThenWord => "Score: {n}. Good",
            Self::BulletList => "- Score: {n}/5",
            Self::Heading => "## Score: {n}/5",
            Self::DecimalAfterN => "Score: {n}.0/5",
            Self::Parens => "Quality ({n})",
            Self::Brackets => "Rating [{n}/5]",
            Self::ColonSpaces => "Review : {n} / 10",
            Self::Bold => "**Score**: {n}/5",
            Self::Fraction => "{n}/5",
            Self::Unicode => "Score ★ {n}/5",
            Self::PrefixNumber => "v2 {n}/5",
            Self::QuotedYaml => "Score: \"{n}\" # ok",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum ScoreSample {
    Zero,
    Int,
    Decimal,
    Ten,
}

impl ScoreSample {
    const ALL: [Self; 4] = [Self::Zero, Self::Int, Self::Decimal, Self::Ten];

    fn text(self) -> &'static str {
        match self {
            Self::Zero => "0",
            Self::Int => "4",
            Self::Decimal => "4.5",
            Self::Ten => "10",
        }
    }

    fn value(self) -> f64 {
        match self {
            Self::Zero => 0.0,
            Self::Int => 4.0,
            Self::Decimal => 4.5,
            Self::Ten => 10.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    CheckTemplate {
        template: TemplateKind,
        score: ScoreSample,
    },
    CheckSettingsRoundTrip {
        template: TemplateKind,
        bot_idx: u8,
    },
}

struct BotModel;

impl Host for BotModel {
    type App = ReviewSettings;
    type Action = Step;
    type Reply = ();
    type Snap = usize;

    fn open(&self, _: &HostCtx) -> Result<ReviewSettings, Failure> {
        Ok(ReviewSettings::default())
    }

    fn act(&self, app: &mut ReviewSettings, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        match step {
            Step::CheckTemplate { template, score } => {
                let raw = template.raw();
                if bot::validate(raw).is_err() {
                    return Ok(());
                }
                let post = raw.replace("{n}", score.text());
                let mut found = bot::find(&bot::clean(&post), raw);
                if ctx.bug.as_deref() == Some("miss-score") {
                    found = None;
                }
                ensure(
                    "validated-template-matches-own-post",
                    found == Some(score.value()),
                    format!(
                        "template {raw:?} passed validate() but failed to match post {post:?} (cleaned {:?}): got {found:?}, expected Some({})",
                        bot::clean(&post),
                        score.value()
                    ),
                )?;
            }
            Step::CheckSettingsRoundTrip { template, bot_idx } => {
                let raw = template.raw();
                if bot::validate(raw).is_err() {
                    return Ok(());
                }
                let login = match bot_idx % 3 {
                    0 => "greptile-apps[bot]",
                    1 => "coderabbitai[bot]",
                    _ => "review:bot",
                };
                app.bots.retain(|b| !b.login.eq_ignore_ascii_case(login));
                app.bots.push(BotTemplate {
                    login: login.into(),
                    find: raw.into(),
                });
                let yaml = rules::settings_to_yaml(app).map_err(|e| {
                    Failure::assert(
                        "settings-yaml-roundtrip",
                        format!("settings_to_yaml failed for {login:?} / {raw:?}: {e}"),
                    )
                })?;
                let back = rules::parse_settings(&yaml).map_err(|e| {
                    Failure::assert(
                        "settings-yaml-reparse",
                        format!("parse_settings failed on emitted yaml: {e}\n{yaml}"),
                    )
                })?;
                ensure(
                    "settings-yaml-equal",
                    back == *app,
                    format!("settings changed across YAML round-trip:\nbefore={app:?}\nafter={back:?}\nyaml:\n{yaml}"),
                )?;
            }
        }
        Ok(())
    }

    fn observe(&self, app: &ReviewSettings, _: &HostCtx) -> Option<usize> {
        Some(app.bots.len())
    }
}

impl Test for BotModel {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "bot-score".into(),
            description: Some(
                "Review bot score template validation/matching and slice-review.yml round-trip".into(),
            ),
            max_steps: Some(12),
            bug: Some("miss-score".into()),
            services: None,
            hosts: vec!["bot".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("bot", BotModel)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let mut choices = Vec::new();
        for template in TemplateKind::ALL {
            for score in ScoreSample::ALL {
                choices.push(Choice::exact(Step::CheckTemplate { template, score }));
            }
            for bot_idx in 0..3 {
                choices.push(Choice::exact(Step::CheckSettingsRoundTrip {
                    template,
                    bot_idx,
                }));
            }
        }
        choices
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("bot", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(BotModel)])
}
