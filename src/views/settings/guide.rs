//! Settings → Guided review. The demo workspace keeps the sample review's settings. With a real
//! repository open the page sets what a guide job asks of the preferred harness (model, effort),
//! the standing instructions, "Read my plan" and folding, and connects Jev. Those settings are
//! saved in `<config>/guide.json` ([`crate::guide::prefs`]); the Jev key goes to the keychain.

use std::sync::mpsc;
use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Field, Kit, RadioGroup, RadioItem, RadioSurface, Select, SelectAppearance, TextArea,
    TextInput,
};
use slice_core::harness::Harness;

use super::{group, later_badge, page_title, setting_block, setting_block_ext, setting_row, setting_row_later, switch};
use crate::guide::prefs::{self, CLAUDE_EFFORTS, CODEX_EFFORTS};
use crate::guide::{GuideSettings, HarnessChoice, TestsMode};
use crate::jev::KeyStore;
use crate::state::*;
use crate::theme::{colors, ty};

/// `GUIDE_EXTRA_INSTRUCTIONS_MAX_CHARS` in guided-review.
pub const INSTRUCTIONS_MAX: usize = prefs::INSTRUCTIONS_MAX;

const MODELS: &[&str] = &["sonnet", "opus", "haiku"];
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const SELECT_MODEL: &str = "settings/guide/model";
const SELECT_EFFORT: &str = "settings/guide/effort";
const CONTROL_W: f32 = super::git::CONTROL_W;
/// The Effort choice that leaves effort to the tool (`None`).
const TOOL_DEFAULT: &str = "Tool default";
const SUBTITLE: &str = "Choose how Slice writes and presents guided reviews.";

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
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The page's own edits and the Jev key save in flight.
pub struct GuideUi {
    /// The Typesafe API key being typed; cleared once it is saved.
    pub jev_key: TextEdit,
    /// Codex's model (empty: the model in the user's Codex config).
    pub codex_model: TextEdit,
    pub jev_error: Option<String>,
    saving: Option<mpsc::Receiver<Result<KeyStore, String>>>,
    /// Seams for tests, which must never reach the real keychain.
    pub save_key: fn(&str) -> Result<KeyStore, String>,
    pub forget_key: fn(),
    /// Scroll the Jev group into view once (its scene).
    pub reveal: bool,
}

impl Default for GuideUi {
    fn default() -> Self {
        Self {
            jev_key: TextEdit::default(),
            codex_model: TextEdit::default(),
            jev_error: None,
            saving: None,
            save_key: crate::jev::save_key,
            forget_key: crate::jev::forget_key,
            reveal: false,
        }
    }
}

/// Load the Codex model field from the settings (after outside changes).
pub(super) fn sync_edits(s: &mut State) {
    let model = s.settings.guide.codex.model.clone().unwrap_or_default();
    if s.settings_ui.guide.codex_model.text.trim() != model {
        s.settings_ui.guide.codex_model = TextEdit::new(&model);
    }
}

/// The harness whose model and effort the page sets: the preferred one, else Claude Code.
fn harness(s: &State) -> Harness {
    s.accounts.preferred.and_then(|p| p.harness()).unwrap_or(Harness::Claude)
}

fn tool_name(h: Harness) -> &'static str {
    match h {
        Harness::Claude => "Claude Code",
        Harness::Codex => "Codex",
    }
}

fn choice_mut(g: &mut GuideSettings, h: Harness) -> &mut HarnessChoice {
    match h {
        Harness::Claude => &mut g.claude,
        Harness::Codex => &mut g.codex,
    }
}

/// Only a real repository's settings are kept, so the demo stays a demo.
fn save(s: &State) {
    if s.is_local() {
        prefs::save(&s.settings.guide);
    }
}

/// Connect: the key goes to the keychain on a worker thread, since a keyring may ask to unlock.
fn connect(s: &mut State, tx: &mut Tx) {
    let ui = &mut s.settings_ui.guide;
    let key = ui.jev_key.text.trim().to_owned();
    if key.is_empty() || ui.saving.is_some() {
        return;
    }
    let save_key = ui.save_key;
    let (send, recv) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(save_key(&key));
    });
    ui.saving = Some(recv);
    ui.jev_error = None;
    tx.wake_after(Duration::from_millis(50));
}

fn disconnect(s: &mut State) {
    std::thread::spawn(s.settings_ui.guide.forget_key);
    s.settings.guide.jev_key = None;
    save(s);
}

/// Picks up a finished key save.
pub(super) fn poll(s: &mut State, _now: f64, tx: &mut Tx) -> bool {
    let ui = &mut s.settings_ui.guide;
    if std::mem::take(&mut ui.reveal) {
        tx.scroll_into_view("settings/guide/jev-group");
    }
    let Some(recv) = &ui.saving else { return false };
    let result = match recv.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => {
            tx.wake_after(Duration::from_millis(50));
            return false;
        }
        Err(mpsc::TryRecvError::Disconnected) => Err("Could not save the key.".into()),
    };
    ui.saving = None;
    match result {
        Ok(store) => {
            ui.jev_key = TextEdit::default();
            s.settings.guide.jev_key = Some(store);
            save(s);
        }
        Err(e) => ui.jev_error = Some(e),
    }
    true
}

fn toggle_select(s: &mut State, key: &'static str) {
    let ui = &mut s.settings_ui;
    ui.open_select = if ui.open_select == Some(key) { None } else { Some(key) };
}

pub(super) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    if s.is_local() { real(s, k, layer) } else { demo(s, k, layer) }
}

fn instructions_row(s: &State, k: &Kit) -> El {
    let m = colors();
    let ui = &s.settings_ui;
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
                    save(s);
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
    setting_block(
        "settings/guide/instructions-row",
        "Standing instructions",
        Some("-i, --instructions"),
        Some("Standing instructions for the organizer: vocabulary, emphasis, ordering. Added to the built-in prompt, never replacing it."),
        instructions,
    )
}

fn tests_group(s: &State, k: &Kit) -> El {
    // Kit radios (arrow keys, focus, disabled state) in place of hand-rolled cards.
    let mut cards = RadioGroup::new().surface(RadioSurface::Layer1).disabled(true);
    for &(mode, slug, title, desc) in TESTS {
        cards = cards.item(
            RadioItem::new(format!("{title}  ·  --tests {slug}"), s.settings.guide.tests == mode)
                .description(desc)
                .on_select(move |s: &mut State| s.settings.guide.tests = mode),
        );
    }
    let cards = cards.build(k).label("Where test files go").key("settings/guide/tests");
    group(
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
    )
}

fn fold_row(s: &State, k: &Kit) -> El {
    setting_row(
        "settings/guide/fold-row",
        "Fold generated files",
        None,
        Some("Lockfiles, minified and bundled files, source maps, and any file whose header says @generated or DO NOT EDIT start folded. Migrations never do."),
        switch(k, "settings/guide/fold", "Fold generated files", s.settings.guide.fold_generated, |s| {
            s.settings.guide.fold_generated = !s.settings.guide.fold_generated;
            save(s);
        }),
    )
}

/// The demo workspace: the sample review's settings, as they always were.
fn demo(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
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

    let organizer = group(
        "settings/guide/organizer",
        "Organizer",
        vec![
            setting_row("settings/guide/model-row", "Model", Some("--model"), Some("The Claude model that writes the guide."), model),
            setting_row_later(k, "settings/guide/effort-row", "Effort", Some("--effort"), Some("Claude effort level."), effort),
            instructions_row(s, k),
        ],
    );
    let reading = group(
        "settings/guide/reading",
        "Reading",
        vec![
            setting_row(
                "settings/guide/plan-row",
                "Read my plan",
                Some("--plan / --no-plan"),
                Some("Include the sample plan and any deviations in newly generated reviews."),
                switch(k, "settings/guide/plan", "Read my plan", g.use_plan, |s| s.settings.guide.use_plan = !s.settings.guide.use_plan),
            ),
            setting_row(
                "settings/guide/jev-row",
                "Grade written answers with Jev",
                Some("--jev"),
                Some("Simulate feedback on written answers in one-way chapters."),
                switch(k, "settings/guide/jev", "Grade written answers with Jev", g.jev, |s| s.settings.guide.jev = !s.settings.guide.jev),
            ),
            fold_row(s, k),
        ],
    );

    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Guided review", SUBTITLE))
        .child(organizer)
        .child(tests_group(s, k))
        .child(reading)
}

/// A real repository: what a guide job asks of the preferred harness, kept across restarts.
fn real(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let g = &s.settings.guide;
    let ui = &s.settings_ui;
    let h = harness(s);
    let tool = tool_name(h);
    let choice = g.choice(h);

    let model = match h {
        Harness::Claude => Select::new(SELECT_MODEL, MODELS)
            .current(choice.model.as_deref())
            .label("Model")
            .appearance(SelectAppearance::Field)
            .width(CONTROL_W)
            .open(ui.open_select == Some(SELECT_MODEL))
            .on_toggle(|s: &mut State| toggle_select(s, SELECT_MODEL))
            .on_close(|s: &mut State| s.settings_ui.open_select = None)
            .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
                s.settings.guide.claude.model = Some(v.to_owned());
                s.settings_ui.open_select = None;
                save(s);
            })
            .build(k, layer),
        // Codex lists its models only over the network, so the model is typed.
        Harness::Codex => TextInput::new(&ui.guide.codex_model)
            .label("Model")
            .placeholder("Codex default")
            .width(Some(CONTROL_W))
            .on_edit(|s: &mut State| &mut s.settings_ui.guide.codex_model)
            .on_change(|s: &mut State, _: &mut Tx| {
                let m = s.settings_ui.guide.codex_model.text.trim();
                s.settings.guide.codex.model = (!m.is_empty()).then(|| m.to_owned());
                save(s);
            })
            .build(k)
            .key(SELECT_MODEL),
    };
    let efforts: &[&str] = match h {
        Harness::Claude => &[TOOL_DEFAULT, "low", "medium", "high", "xhigh", "max"],
        Harness::Codex => &[TOOL_DEFAULT, "low", "medium", "high"],
    };
    debug_assert_eq!(&efforts[1..], if h == Harness::Claude { CLAUDE_EFFORTS } else { CODEX_EFFORTS });
    let effort = Select::new(SELECT_EFFORT, efforts)
        .current(Some(choice.effort.as_deref().unwrap_or(TOOL_DEFAULT)))
        .label("Effort")
        .appearance(SelectAppearance::Field)
        .width(CONTROL_W)
        .open(ui.open_select == Some(SELECT_EFFORT))
        .on_toggle(|s: &mut State| toggle_select(s, SELECT_EFFORT))
        .on_close(|s: &mut State| s.settings_ui.open_select = None)
        .on_choose(move |s: &mut State, v: &str, _: &mut Tx| {
            choice_mut(&mut s.settings.guide, h).effort = (v != TOOL_DEFAULT).then(|| v.to_owned());
            s.settings_ui.open_select = None;
            save(s);
        })
        .build(k, layer);

    let model_help = match h {
        Harness::Claude => "The Claude Code model that writes the guide.",
        Harness::Codex => "The Codex model that writes the guide. Leave it empty for the model in your Codex config.",
    };
    let organizer = group(
        "settings/guide/organizer",
        &format!("Organizer · {tool}"),
        vec![
            setting_row("settings/guide/model-row", "Model", Some("--model"), Some(model_help), model),
            setting_row(
                "settings/guide/effort-row",
                "Effort",
                Some("--effort"),
                Some(&format!("How hard {tool} works on the guide. Tool default leaves it to {tool}.")),
                effort,
            ),
            instructions_row(s, k),
        ],
    );
    let reading = group(
        "settings/guide/reading",
        "Reading",
        vec![
            setting_row(
                "settings/guide/plan-row",
                "Read my plan",
                Some("--plan / --no-plan"),
                Some("Compare the change with your latest Claude Code or Codex session on this branch. Slice reads only your own words."),
                switch(k, "settings/guide/plan", "Read my plan", g.read_plan, |s| {
                    s.settings.guide.read_plan = !s.settings.guide.read_plan;
                    save(s);
                }),
            ),
            fold_row(s, k),
        ],
    );

    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Guided review", SUBTITLE))
        .child(organizer)
        .child(tests_group(s, k))
        .child(reading)
        .child(jev(s, k))
}

fn jev(s: &State, k: &Kit) -> El {
    let ui = &s.settings_ui.guide;
    let body = match s.settings.guide.jev_key {
        Some(store) => {
            let kept = match store {
                KeyStore::Keychain => "Your key is in the system keychain.",
                KeyStore::File => {
                    "This computer has no keychain, so your key is kept in a private file in Slice’s settings folder."
                }
            };
            setting_row(
                "settings/guide/jev-row",
                "Jev is connected",
                None,
                Some(&format!("Jev grades your written answers on one-way chapters. {kept}")),
                Button::new("Disconnect")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut State| disconnect(s))
                    .build(k)
                    .key("settings/guide/jev-disconnect"),
            )
        }
        None => {
            let saving = ui.saving.is_some();
            let field = Field::new()
                .control(
                    TextInput::new(&ui.jev_key)
                        .label("Typesafe API key")
                        .placeholder("Typesafe API key")
                        .secure()
                        .width(None)
                        .invalid(ui.jev_error.is_some())
                        .read_only(saving)
                        .on_edit(|s: &mut State| &mut s.settings_ui.guide.jev_key)
                        .on_submit(connect)
                        .build(k)
                        .key("settings/guide/jev-key"),
                )
                .error_opt(ui.jev_error.clone())
                .build(k);
            let button = Button::new(if saving { "Connecting…" } else { "Connect" })
                .variant(ButtonVariant::Neutral)
                .disabled(saving || ui.jev_key.text.trim().is_empty())
                .on_press(connect)
                .build(k)
                .key("settings/guide/jev-connect");
            setting_block(
                "settings/guide/jev-row",
                "Connect Jev",
                None,
                Some(
                    "Jev grades your written answers on one-way chapters. Paste your Typesafe API key; Slice keeps it in the system keychain, or in a private file in Slice’s settings folder if this computer has none.",
                ),
                row().w_full().gap(8.0).child(col().grow(1.0).min_w(0.0).child(field)).child(button),
            )
        }
    };
    group("settings/guide/jev-group", "Jev", vec![body])
}

/// A real repository is open (no repository on disk: the page needs only a target).
pub(super) fn open_real(s: &mut State) {
    s.local.target = Some(crate::local::Target {
        root: "/home/kk/Code/ledger".into(),
        branch: "kk/idempotent-ledger".into(),
        head: "0123456789abcdef".into(),
        remote: Some("origin".into()),
        upstream: Some("origin/kk/idempotent-ledger".into()),
        stamp: String::new(),
        local_stamp: String::new(),
        detached: false,
    });
}

#[cfg(test)]
mod tests {
    use crate::state::{SettingsTab, State};
    use rune::{App, Env, Runtime};

    /// Whether any text on the page contains `part`.
    fn says(rt: &Runtime<State>, part: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.contains(part)))
    }

    #[test]
    fn the_connect_form_says_where_the_key_goes_before_it_is_saved() {
        let mut rt =
            App::new(crate::spec()).headless_runtime((1440.0, 2400.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| {
            super::open_real(s);
            crate::views::settings::open(s, SettingsTab::GuidedReview);
        });
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find("settings/guide/jev-connect").is_some(),
            "the Connect form"
        );
        assert!(says(&rt, "system keychain"));
        assert!(
            says(&rt, "private file"),
            "the fallback is named before Connect"
        );
    }

    #[test]
    fn counts_with_thousands_separators() {
        assert_eq!(super::thousands(12_000), "12,000");
        assert_eq!(super::thousands(999), "999");
        assert_eq!(super::thousands(0), "0");
    }
}
