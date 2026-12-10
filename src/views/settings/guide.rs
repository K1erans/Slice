//! Settings → Guided review: every guided-review CLI option as a control
//! (`s.settings.guide`). Copy follows the guided-review README. Options the mock guide
//! doesn't act on yet (effort, tests placement, reading the plan) are shown disabled with
//! "Coming later".

use rune::{El, Tx, col, row, text};
use rune_kit::{Kit, RadioGroup, RadioItem, RadioSurface, Select, SelectAppearance, TextArea};

use super::{group, later_badge, page_title, setting_block, setting_block_ext, setting_row, setting_row_later, switch, switch_later};
use crate::guide::TestsMode;
use crate::state::*;
use crate::theme::{mila, ty};

/// `GUIDE_EXTRA_INSTRUCTIONS_MAX_CHARS` in guided-review.
pub const INSTRUCTIONS_MAX: usize = 12_000;

const MODELS: &[&str] = &["sonnet", "opus", "haiku"];
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const SELECT_MODEL: &str = "settings/guide/model";
const SELECT_EFFORT: &str = "settings/guide/effort";
const CONTROL_W: f32 = super::git::CONTROL_W;

/// Tests modes as radio cards: mode, slug, title, README description.
const TESTS: &[(TestsMode, &str, &str, &str)] = &[
    (
        TestsMode::Last,
        "last",
        "Last (default)",
        "Out of the chapters, into one Tests card at the end, folded until you open it, with a note on what they cover.",
    ),
    (TestsMode::Hide, "hide", "Hide", "Left out of the guide."),
    (TestsMode::Inline, "inline", "Inline", "In the chapters, as before."),
];

/// "12,000".
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn toggle_select(s: &mut State, key: &'static str) {
    let ui = &mut s.settings_ui;
    ui.open_select = if ui.open_select == Some(key) { None } else { Some(key) };
}

pub(super) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = mila();
    let g = &s.settings.guide;
    let ui = &s.settings_ui;

    let model = Select::new(SELECT_MODEL, MODELS)
        .current(Some(g.model.as_str()))
        .label("Model")
        .appearance(SelectAppearance::Field)
        .width(CONTROL_W)
        .open(ui.open_select == Some(SELECT_MODEL))
        .on_toggle(|s: &mut State| toggle_select(s, SELECT_MODEL))
        .on_close(|s: &mut State| s.settings_ui.open_select = None)
        .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
            s.settings.guide.model = v.to_owned();
            s.settings_ui.open_select = None;
        })
        .build(k, layer);
    let effort = Select::new(SELECT_EFFORT, EFFORTS)
        .current(Some(g.effort.as_str()))
        .label("Effort")
        .appearance(SelectAppearance::Field)
        .width(CONTROL_W)
        .disabled(true)
        .open(ui.open_select == Some(SELECT_EFFORT))
        .on_toggle(|s: &mut State| toggle_select(s, SELECT_EFFORT))
        .on_close(|s: &mut State| s.settings_ui.open_select = None)
        .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
            s.settings.guide.effort = v.to_owned();
            s.settings_ui.open_select = None;
        })
        .build(k, layer);

    let count = ui.instructions.text.chars().count();
    let instructions = col()
        .w_full()
        .gap(6.0)
        .child(
            TextArea::new(&ui.instructions)
                .label("Standing instructions")
                .placeholder("Vocabulary, emphasis, ordering. E.g. “Call the ledger ‘the book’. Put migrations first.”")
                .width(None)
                .rows(5)
                .max_len(INSTRUCTIONS_MAX)
                .on_edit(|s: &mut State| &mut s.settings_ui.instructions)
                .on_change(|s: &mut State, _: &mut Tx| {
                    s.settings.guide.instructions = s.settings_ui.instructions.text.clone();
                })
                .build(k)
                .key("settings/guide/instructions"),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .child(
                    text(format!("{} / {}", thousands(count), thousands(INSTRUCTIONS_MAX)))
                        .font(ty::COUNT)
                        .color(if count >= INSTRUCTIONS_MAX { m.warning } else { m.fg_muted })
                        .key("settings/guide/instructions-count"),
                ),
        );

    // Kit radios (arrow keys, focus, disabled state) in place of hand-rolled cards.
    let mut cards = RadioGroup::new().label("Where test files go").surface(RadioSurface::Layer1).disabled(true);
    for &(mode, slug, title, desc) in TESTS {
        cards = cards.item(
            RadioItem::new(format!("{title}  ·  --tests {slug}"), g.tests == mode)
                .description(desc)
                .on_select(move |s: &mut State| s.settings.guide.tests = mode),
        );
    }
    let cards = cards.build(k).key("settings/guide/tests");

    let organizer = group(
        "settings/guide/organizer",
        "Organizer",
        vec![
            setting_row("settings/guide/model-row", "Model", Some("--model"), Some("The Claude model that writes the guide."), model),
            setting_row_later(k, "settings/guide/effort-row", "Effort", Some("--effort"), Some("Claude effort level."), effort),
            setting_block(
                "settings/guide/instructions-row",
                "Standing instructions",
                Some("-i, --instructions"),
                Some("Standing instructions for the organizer: vocabulary, emphasis, ordering. Added to the built-in prompt, never replacing it."),
                instructions,
            ),
        ],
    );
    let tests = group(
        "settings/guide/tests-group",
        "Tests",
        vec![setting_block_ext(
            "settings/guide/tests-row",
            "Where test files go",
            Some("--tests"),
            Some("Test helpers (fakes, mocks, harnesses, testing/ folders) count as tests."),
            cards,
            Some(later_badge(k)),
        )],
    );
    let reading = group(
        "settings/guide/reading",
        "Reading",
        vec![
            setting_row_later(
                k,
                "settings/guide/plan-row",
                "Read my plan",
                Some("--plan / --no-plan"),
                Some("Reads your latest Claude Code session on this repo and branch from the last two weeks. Decisions you made are folded away and never quizzed; “Not what you planned” lists where the code drifted."),
                switch_later(k, "settings/guide/plan", "Read my plan", g.use_plan),
            ),
            setting_row(
                "settings/guide/jev-row",
                "Grade written answers with Jev",
                Some("--jev"),
                Some("Checks your answers on one-way chapters against the code they're about, not against the guide's answer key. Sends that code and your answer to api.typesafe.ai. Needs TYPESAFE_API_KEY."),
                switch(k, "settings/guide/jev", "Grade written answers with Jev", g.jev, |s| s.settings.guide.jev = !s.settings.guide.jev),
            ),
            setting_row(
                "settings/guide/fold-row",
                "Fold generated files",
                None,
                Some("Lockfiles, minified and bundled files, source maps, and any file whose header says @generated or DO NOT EDIT start folded. Migrations never do."),
                switch(k, "settings/guide/fold", "Fold generated files", g.fold_generated, |s| {
                    s.settings.guide.fold_generated = !s.settings.guide.fold_generated
                }),
            ),
        ],
    );

    col()
        .w_full()
        .gap(28.0)
        .child(page_title(
            "Guided review",
            "How the agent sorts a diff into chapters. These mirror guided-review's command-line options.",
        ))
        .child(organizer)
        .child(tests)
        .child(reading)
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts_with_thousands_separators() {
        assert_eq!(super::thousands(12_000), "12,000");
        assert_eq!(super::thousands(999), "999");
        assert_eq!(super::thousands(0), "0");
    }
}
