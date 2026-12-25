//! The rule editor: a dialog with the live preview on the left and the rule on the right (name, When, If, Then).
//! Save checks the rule and hands the whole rule set to [`engine::save_rules`]; a rule it can't save keeps the
//! dialog open with the reason. A merge rule opens in the same dialog: its merge settings and the floor stand in
//! for When and Then, and [`merge::save`] saves it.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Kit, Select, SelectAppearance, SelectOption, TextInput};

use super::{actions, conditions, merge, preview, ui, ui_mut};
use crate::automations::{Action, Authors, Condition, Event, Rule, engine, store};
use crate::state::State;
use slice_core::rules::{Bound, Score};
use crate::theme::{colors, ty};

/// Height of the dialog's two columns: what the window leaves after the dialog's title and footer. The rule
/// scrolls inside it.
pub(super) fn body_h(s: &State) -> f32 {
    (ui(s).height - 228.0).clamp(340.0, 640.0)
}

pub(super) struct Editor {
    pub(super) draft: Rule,
    /// Not saved yet.
    new: bool,
    pub(super) name: TextEdit,
    /// The typed text of each condition, by index (authors, globs, label, size). Empty for the rest.
    pub(super) texts: Vec<TextEdit>,
    pub(super) error: Option<String>,
    /// Stands in for a condition's text when the index no longer exists (a stale handler).
    spare: TextEdit,
    /// `Some` when this draft is a merge rule: When and Then give way to its merge settings, and only
    /// `draft.name` and `draft.conditions` count.
    pub(super) merge: Option<super::merge::Settings>,
}

/// The text a condition is edited as. A Jev condition's is its statements, one per line; each statement's number,
/// and a bot score's fields, live beside the editor (`bots::Field`).
pub(super) fn text_of(c: &Condition) -> String {
    match c {
        Condition::Author(Authors::List(who)) => who.join(", "),
        Condition::BaseBranch(g)
        | Condition::BranchPattern(g)
        | Condition::Label(g)
        | Condition::LabelAbsent(g) => g.clone(),
        Condition::ChangedPaths(list)
        | Condition::OnlyTouches(list)
        | Condition::NeverTouches(list)
        | Condition::ApprovedBy(list)
        | Condition::ChecksPassed(list) => list.join(", "),
        Condition::SizeUnder(n) | Condition::FilesAtMost(n) => n.to_string(),
        Condition::Jev(statements) => statements
            .iter()
            .map(|s| s.statement.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn split(text: &str) -> Vec<String> {
    words(text.split([',', '\n']))
}

/// Check names, split like [`split`] but not at a comma inside parentheses: a matrix job such as
/// `test (ubuntu-latest, stable)` is one check.
fn split_checks(text: &str) -> Vec<String> {
    let mut depth = 0usize;
    words(text.split(move |c| match c {
        '(' => {
            depth += 1;
            false
        }
        ')' => {
            depth = depth.saturating_sub(1);
            false
        }
        ',' => depth == 0,
        '\n' => {
            depth = 0;
            true
        }
        _ => false,
    }))
}

fn words<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<String> {
    parts
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A Jev statement's starting number when it should be true (`at_least`) and when it should be false (`at_most`),
/// from TypeSafe's guidance.
pub(super) const WHEN_TRUE: f64 = 0.7;
pub(super) const WHEN_FALSE: f64 = 0.3;

/// How a new Jev statement starts: it should be true, scoring at least [`WHEN_TRUE`].
const NEW_STATEMENT: Bound = Bound::AtLeast(Score(WHEN_TRUE));

/// Reads `text` into `c`. A number that isn't one leaves the number as it was; Save says so. A Jev statement keeps
/// its direction and number while its words stay, or, while the number of statements stays, while it stays on its
/// line (an edit in place); any other starts as [`NEW_STATEMENT`]. Text that still reads as `c` ([`text_of`]) leaves
/// it as it is, so Save never rewrites a condition the user didn't edit (a check named `build, deploy` stays one).
pub(super) fn apply_text(c: &mut Condition, text: &str) {
    if text == text_of(c) {
        return;
    }
    match c {
        Condition::Author(Authors::List(list))
        | Condition::ChangedPaths(list)
        | Condition::OnlyTouches(list)
        | Condition::NeverTouches(list)
        | Condition::ApprovedBy(list) => *list = split(text),
        Condition::ChecksPassed(list) => *list = split_checks(text),
        Condition::BaseBranch(g)
        | Condition::BranchPattern(g)
        | Condition::Label(g)
        | Condition::LabelAbsent(g) => *g = text.trim().to_owned(),
        Condition::SizeUnder(n) | Condition::FilesAtMost(n) => {
            if let Ok(v) = text.trim().parse() {
                *n = v;
            }
        }
        Condition::Jev(statements) => {
            let lines: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let in_place = lines.len() == statements.len();
            *statements = lines
                .iter()
                .enumerate()
                .map(|(j, line)| slice_core::rules::JevStatement {
                    statement: (*line).to_owned(),
                    bound: statements
                        .iter()
                        .find(|s| s.statement == *line)
                        .or_else(|| statements.get(j).filter(|_| in_place))
                        .map_or(NEW_STATEMENT, |s| s.bound),
                })
                .collect();
        }
        _ => {}
    }
}

/// Opens the editor on rule `id`, or on a new rule.
pub(super) fn open(s: &mut State, id: Option<&str>, tx: &mut Tx) {
    let (draft, new) = match id.and_then(|id| engine::rules(s).rules.iter().find(|r| r.id == id)) {
        Some(rule) => (rule.clone(), false),
        None => (store::new_rule(""), true),
    };
    let ui = ui_mut(s);
    ui.open = None;
    ui.editor = Some(Editor::new(draft, new));
    engine::want_files(s, tx);
}

impl Editor {
    /// Editing `draft`; `new` when it isn't saved yet.
    pub(super) fn new(draft: Rule, new: bool) -> Self {
        Self {
            name: TextEdit::new(&draft.name),
            texts: draft
                .conditions
                .iter()
                .map(|c| TextEdit::new(text_of(c)))
                .collect(),
            draft,
            new,
            error: None,
            spare: TextEdit::default(),
            merge: None,
        }
    }
}

/// Closes the editor. A merge rule editor put aside for the automation editor (AM-19) comes back.
pub(super) fn close(s: &mut State) {
    let ui = ui_mut(s);
    ui.editor = ui.merge.parked.take();
    ui.open = None;
}

/// Changes the open draft. Any change clears the last save error.
pub(super) fn change(s: &mut State, f: impl FnOnce(&mut Editor)) {
    if let Some(ed) = ui_mut(s).editor.as_mut() {
        f(ed);
        ed.error = None;
    }
}

/// The text field of condition `i`, for `TextInput::on_edit`.
pub(super) fn text_mut(s: &mut State, i: usize) -> &mut TextEdit {
    let ed = ui_mut(s)
        .editor
        .as_mut()
        .expect("the editor is open while its fields are");
    if i < ed.texts.len() {
        &mut ed.texts[i]
    } else {
        &mut ed.spare
    }
}

/// Condition `i` follows its text as it is typed, so the preview does too.
pub(super) fn typed(s: &mut State, i: usize) {
    change(s, |ed| {
        if let (Some(c), Some(t)) = (ed.draft.conditions.get_mut(i), ed.texts.get(i)) {
            apply_text(c, &t.text);
        }
    });
}

/// Why the rule can't be saved yet, if it can't: a missing name, a condition its kind of rule can't hold, a
/// condition left blank or that the rules file would refuse, or (automations) a missing action.
fn problem(ed: &Editor, s: &State) -> Option<String> {
    let rule = &ed.draft;
    let target = super::describe::target(ed);
    if ed.name.text.trim().is_empty() {
        return Some(if ed.merge.is_some() {
            "Name the rule.".into()
        } else {
            "Name the automation.".into()
        });
    }
    for (i, (c, t)) in rule.conditions.iter().zip(&ed.texts).enumerate() {
        if let Some(why) = super::describe::not_allowed(c, target) {
            return Some(why);
        }
        let empty = t.text.split([',', '\n']).all(|w| w.trim().is_empty());
        let name = super::describe::kind(c);
        match c {
            Condition::SizeUnder(_) if t.text.trim().parse::<usize>().is_err() => {
                return Some("Size takes a whole number of lines.".into());
            }
            Condition::FilesAtMost(_) if !matches!(t.text.trim().parse::<usize>(), Ok(n) if n > 0) => {
                return Some("File count takes a whole number of files, 1 or more.".into());
            }
            Condition::Author(Authors::List(_))
            | Condition::BaseBranch(_)
            | Condition::BranchPattern(_)
            | Condition::Label(_)
            | Condition::ChangedPaths(_)
            | Condition::LabelAbsent(_)
            | Condition::OnlyTouches(_)
            | Condition::NeverTouches(_)
            | Condition::ApprovedBy(_)
            | Condition::ChecksPassed(_)
            | Condition::Jev(_)
                if empty =>
            {
                return Some(format!("Fill in {name} or remove it."));
            }
            Condition::RiskTier(tiers) if tiers.is_empty() => {
                return Some("Pick at least one risk tier or remove the condition.".into());
            }
            _ => {}
        }
        if let Some(why) = super::conditions::field_problem(s, ed, i) {
            return Some(why);
        }
        if let Some(why) = super::conditions::refused(c) {
            return Some(format!("{name}: {why}"));
        }
    }
    if ed.merge.is_some() {
        return None;
    }
    if rule.actions.is_empty() {
        return Some("Add at least one action.".into());
    }
    for a in &rule.actions {
        if let Action::SendFindings { connector } = a
            && s.connectors.get(connector).is_none()
        {
            return Some("Choose a connector to send findings to.".into());
        }
    }
    None
}

/// [`problem`] for a merge draft, whose name and settings [`merge`] checks.
pub(super) fn condition_problem(ed: &Editor, s: &State) -> Option<String> {
    problem(ed, s)
}

fn save(s: &mut State, tx: &mut Tx) {
    let Some(ed) = ui(s).editor.as_ref() else {
        return;
    };
    if ed.merge.is_some() {
        merge::save(s, tx);
        return;
    }
    if let Some(why) = problem(ed, s) {
        if let Some(ed) = ui_mut(s).editor.as_mut() {
            ed.error = Some(why);
        }
        return;
    }
    let mut rule = ed.draft.clone();
    rule.name = ed.name.text.trim().to_owned();
    for (c, t) in rule.conditions.iter_mut().zip(&ed.texts) {
        apply_text(c, &t.text);
    }
    let starts_off = ed.new && !ed.draft.enabled;
    let mut rules = engine::rules(s).clone();
    match rules.rules.iter_mut().find(|r| r.id == rule.id) {
        Some(r) => *r = rule,
        None => rules.rules.push(rule),
    }
    match engine::save_rules(s, rules) {
        Ok(()) => {
            close(s);
            s.toast(
                if starts_off {
                    "Automation saved · Turn it on to run it"
                } else {
                    "Automation saved"
                },
                false,
                tx,
            );
        }
        Err(e) => {
            if let Some(ed) = ui_mut(s).editor.as_mut() {
                ed.error = Some(e);
            } else {
                s.toast(e, true, tx);
            }
        }
    }
}

/// What a dropdown in the editor shows: `options` as (id, label), `current` an id.
pub(super) struct Pick<'a> {
    pub key: String,
    pub label: &'a str,
    pub options: &'a [(String, String)],
    pub current: Option<&'a str>,
}

/// A dropdown in the editor. Only one is open at a time.
pub(super) fn pick(
    s: &State,
    k: &Kit,
    layer: &mut Vec<El>,
    Pick {
        key,
        label,
        options,
        current,
    }: Pick,
    on: impl Fn(&mut State, &str) + Clone + 'static,
) -> El {
    let open = ui(s).open.as_deref() == Some(key.as_str());
    let toggle_key = key.clone();
    let opts: Vec<SelectOption> = options
        .iter()
        .map(|(id, l)| SelectOption::new(id.clone(), l.clone()))
        .collect();
    Select::options(key, opts)
        .current(current)
        .placeholder(label.to_owned())
        .label(label.to_owned())
        .appearance(SelectAppearance::Field)
        .fill()
        .open(open)
        .on_toggle(move |s: &mut State| {
            let ui = ui_mut(s);
            ui.open = if ui.open.as_deref() == Some(toggle_key.as_str()) {
                None
            } else {
                Some(toggle_key.clone())
            };
        })
        .on_close(|s: &mut State| ui_mut(s).open = None)
        .on_choose(move |s: &mut State, v: &str, _: &mut Tx| {
            ui_mut(s).open = None;
            on(s, v);
        })
        .build(k, layer)
}

/// Opens or closes the menu or select `key`.
pub(super) fn toggle_open(s: &mut State, key: &str) {
    let ui = ui_mut(s);
    ui.open = if ui.open.as_deref() == Some(key) {
        None
    } else {
        Some(key.to_owned())
    };
}

/// A heading inside the editor column.
pub(super) fn heading(title: &str, hint: &str) -> El {
    let m = colors();
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(title).font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(
            text(hint)
                .font(ty::META)
                .color(m.fg_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
}

fn when(s: &State, ed: &Editor, k: &Kit, layer: &mut Vec<El>) -> El {
    let options: Vec<(String, String)> = Event::ALL
        .iter()
        .enumerate()
        .map(|(i, e)| (i.to_string(), e.label().to_owned()))
        .collect();
    let current = Event::ALL
        .iter()
        .position(|&e| e == ed.draft.when)
        .map(|i| i.to_string());
    let select = pick(
        s,
        k,
        layer,
        Pick {
            key: "automations/editor/when".into(),
            label: "When",
            options: &options,
            current: current.as_deref(),
        },
        |s, v| {
            if let Ok(i) = v.parse::<usize>() {
                change(s, |ed| ed.draft.when = Event::ALL[i]);
            }
        },
    );
    col()
        .w_full()
        .gap(8.0)
        .child(heading("When", "Checked on each inbox refresh"))
        .child(row().w(280.0).child(select))
}

pub(super) fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(ed) = &ui(s).editor else { return };
    // The shared save dialog stands in for the editor until it closes; the draft waits.
    if ui(s).merge.save.is_some() {
        return;
    }
    let m = colors();
    let name = TextInput::new(&ed.name)
        .label("Name")
        .placeholder(if ed.merge.is_some() {
            "Small docs changes"
        } else {
            "Guide backend changes"
        })
        .width(None)
        .on_edit(|s: &mut State| &mut ui_mut(s).editor.as_mut().expect("the editor is open").name)
        .on_change(|s: &mut State, _: &mut Tx| change(s, |_| {}))
        .build(k)
        .key("automations/editor/name");
    let mut rule = col()
        .key("automations/editor/rule")
        .grow(1.0)
        .min_w(0.0)
        .h(body_h(s))
        .scroll(rune::ScrollSpec::default())
        .pr(4.0)
        .gap(20.0)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(heading("Name", ""))
                .child(name),
        );
    rule = match &ed.merge {
        Some(settings) => rule
            .child(merge::settings(s, ed, settings, k))
            .child(conditions::view(s, ed, k, layer))
            .child(merge::floor()),
        None => rule
            .child(when(s, ed, k, layer))
            .child(conditions::view(s, ed, k, layer))
            .child(actions::view(s, ed, k, layer)),
    };
    let quiet = |words: &str| text(words.to_owned()).font(ty::META).color(m.fg_muted);
    // A condition the merge settings don't allow blocks Save, so it shows for as long as the draft holds it.
    let error = ed.error.clone().or_else(|| ed.merge.as_ref().and_then(|_| merge::misfit(ed)));
    // A personal rule a pull request is sharing can't be saved until it merges or closes.
    let locked = ed.merge.as_ref().and_then(|settings| merge::sharing_lock(s, settings));
    let lead = match (error, &ed.merge) {
        (Some(e), _) => text(e)
            .key("automations/editor/error")
            .font(ty::LABEL)
            .color(m.danger)
            .wrap(),
        (None, Some(_)) if locked.is_some() => quiet(locked.as_deref().unwrap_or_default())
            .key("automations/editor/locked")
            .wrap(),
        (None, Some(settings)) if settings.scope == merge::Scope::Shared => {
            quiet("You see the change to the rules file before it’s sent.")
        }
        (None, Some(_)) => quiet("Saved on this device. It applies to your Merge clicks only."),
        (None, None) if ed.new && ed.draft.enabled => quiet("This automation starts on when you save it."),
        (None, None) if ed.new => quiet("New rules start off. Turn one on in the list to run it."),
        (None, None) => quiet("Changes apply from the next event."),
    };
    let (title, confirm, description) = match &ed.merge {
        Some(settings) => (
            if ed.new { "New merge rule" } else { "Edit merge rule" },
            if settings.scope == merge::Scope::Shared {
                "Review change"
            } else {
                "Save merge rule"
            },
            "A pull request is ready when it passes the floor and every condition. Then Slice shows Merge, or the \
             merge App merges it.",
        ),
        None => (
            if ed.new { "New automation" } else { "Edit automation" },
            "Save automation",
            "When the event happens to a pull request and every condition holds, the actions run in order, once \
             per commit.",
        ),
    };
    crate::ui::confirm_dialog(
        "automations/editor",
        title,
        confirm,
        crate::ui::ConfirmTone::Primary,
    )
    .width(858.0)
    .description(description)
    .child(row().w_full().gap(18.0).child(preview::view(s, ed, k)).child(rule))
    .footer_lead(lead)
    .enabled(locked.is_none())
    .on_confirm(save)
    .build(close, k, layer);
}
