//! The editor's If section: every condition must hold. Each row has the condition's own input and a remove button;
//! a menu below adds one of each kind.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit, Menu,
    MenuEntry, MenuItem, Placement, SegmentedControl, TextArea, TextInput,
};
use slice_core::rules::{self, MergeRule, MergeRules, Mode, Score};

use super::bots::{self, Field, Slot};
use super::describe::{Target, kind, kinds_for, target};
use super::editor::{Editor, change, heading, text_mut, toggle_open, typed};
use super::{ui, ui_mut};
use crate::automations::risk::Tier;
use crate::automations::{Authors, Condition};
use crate::guide::DoorKind;
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};

const ADD: &str = "automations/editor/add-condition";
const TIERS: [Tier; 3] = [Tier::Trivial, Tier::Lite, Tier::Full];
const DOORS: [Option<DoorKind>; 3] = [Some(DoorKind::OneWay), Some(DoorKind::TwoWay), None];

fn set(s: &mut State, i: usize, f: impl FnOnce(&mut Condition)) {
    change(s, |ed| {
        if let Some(c) = ed.draft.conditions.get_mut(i) {
            f(c);
        }
    });
}

fn add(s: &mut State, c: Condition, tx: &mut Tx) {
    ui_mut(s).open = None;
    let bot = matches!(c, Condition::BotScore(_));
    let ui = ui_mut(s);
    if let Some(ed) = &ui.editor {
        let (rule, at) = (ed.draft.id.clone(), ed.draft.conditions.len());
        ui.bots.fields.retain(|f| f.rule != rule || f.index != at);
    }
    change(s, |ed| {
        ed.texts
            .push(rune::TextEdit::new(super::editor::text_of(&c)));
        ed.draft.conditions.push(c);
    });
    if bot {
        bots::want(s, tx);
    }
}

fn remove(s: &mut State, i: usize) {
    let ui = ui_mut(s);
    if let Some(ed) = &ui.editor {
        let rule = ed.draft.id.clone();
        ui.bots
            .fields
            .retain(|f| f.rule != rule || f.index != i);
        for f in ui.bots.fields.iter_mut().filter(|f| f.rule == rule && f.index > i) {
            f.index -= 1;
        }
    }
    change(s, |ed| {
        if i < ed.draft.conditions.len() {
            ed.draft.conditions.remove(i);
            ed.texts.remove(i);
        }
    });
}

/// A number as a field shows it: `4`, `0.75`.
fn number(v: f64) -> String {
    format!("{v}")
}

/// What condition `c` holds in its extra field `slot`.
fn value_of(c: &Condition, slot: Slot) -> String {
    match (c, slot) {
        (Condition::BotScore(bot), Slot::From) => bot.from.clone(),
        (Condition::BotScore(bot), Slot::Minimum) => number(bot.at_least.0),
        (Condition::Jev(statements), Slot::Minimum) => {
            number(statements.first().map_or(0.8, |s| s.at_least.0))
        }
        _ => String::new(),
    }
}

/// The typed text of condition `i`'s extra field, when it is still that condition's.
fn extra<'a>(s: &'a State, ed: &Editor, i: usize, slot: Slot) -> Option<&'a Field> {
    let c = ed.draft.conditions.get(i)?;
    let empty_jev = matches!(c, Condition::Jev(list) if list.is_empty());
    ui(s).bots.fields.iter().find(|f| {
        f.rule == ed.draft.id
            && f.index == i
            && f.slot == slot
            && (empty_jev || f.applied == value_of(c, slot))
    })
}

/// The text condition `i`'s extra field shows.
fn extra_text(s: &State, ed: &Editor, i: usize, slot: Slot) -> String {
    match extra(s, ed, i, slot) {
        Some(f) => f.edit.text.clone(),
        None => ed
            .draft
            .conditions
            .get(i)
            .map_or_else(String::new, |c| value_of(c, slot)),
    }
}

/// Condition `i`'s extra field for editing, made from the condition's value when it has none yet.
fn extra_mut(s: &mut State, i: usize, slot: Slot) -> &mut TextEdit {
    let fresh = ui(s).editor.as_ref().and_then(|ed| {
        let c = ed.draft.conditions.get(i)?;
        let current = extra(s, ed, i, slot).is_some();
        Some((ed.draft.id.clone(), value_of(c, slot), current))
    });
    let bots = &mut ui_mut(s).bots;
    let Some((rule, value, current)) = fresh else {
        return &mut bots.spare;
    };
    if !current {
        bots.fields
            .retain(|f| f.rule != rule || f.index != i || f.slot != slot);
        bots.fields.push(Field {
            rule: rule.clone(),
            index: i,
            slot,
            edit: TextEdit::new(&value),
            applied: value,
        });
    }
    let at = bots
        .fields
        .iter()
        .position(|f| f.rule == rule && f.index == i && f.slot == slot)
        .expect("just made");
    &mut bots.fields[at].edit
}

/// Condition `i` follows its extra field's text: a Jev minimum sets every statement's. A minimum that isn't a number
/// leaves the condition as it was.
fn extra_typed(s: &mut State, i: usize, slot: Slot) {
    let Some(ed) = ui(s).editor.as_ref() else {
        return;
    };
    let text = extra_text(s, ed, i, slot);
    let mut applied = None;
    set(s, i, |c| {
        let minimum = text.trim().parse::<f64>().ok().filter(|v| v.is_finite());
        match (c, slot) {
            (Condition::BotScore(bot), Slot::From) => bot.from = text.trim().to_owned(),
            (Condition::BotScore(bot), Slot::Minimum) => {
                if let Some(v) = minimum {
                    bot.at_least = Score(v);
                }
            }
            (Condition::Jev(statements), Slot::Minimum) => {
                if let Some(v) = minimum {
                    for st in statements {
                        st.at_least = Score(v);
                    }
                }
            }
            _ => return,
        }
        applied = Some(());
    });
    if applied.is_none() {
        return;
    }
    let ui = ui_mut(s);
    let Some(ed) = ui.editor.as_ref() else { return };
    let (rule, value) = match ed.draft.conditions.get(i) {
        Some(c) => (ed.draft.id.clone(), value_of(c, slot)),
        None => return,
    };
    if let Some(f) = ui
        .bots
        .fields
        .iter_mut()
        .find(|f| f.rule == rule && f.index == i && f.slot == slot)
    {
        f.applied = value;
    }
}

/// A Jev condition's statements follow their text, each keeping its own minimum (see `editor::apply_text`). The
/// first statements typed take the minimum field's value, which may be typed before them.
fn jev_typed(s: &mut State, i: usize) {
    let was_empty = ui(s).editor.as_ref().is_some_and(|ed| {
        matches!(ed.draft.conditions.get(i), Some(Condition::Jev(list)) if list.is_empty())
    });
    typed(s, i);
    if was_empty {
        extra_typed(s, i, Slot::Minimum);
    }
}

/// The Jev row's note: how statements are scored, or, when their minimums differ, each statement's minimum (the
/// field shows the first's, and typing one there sets them all).
fn jev_note(ed: &Editor, i: usize, key: &str) -> El {
    let statements = match ed.draft.conditions.get(i) {
        Some(Condition::Jev(list)) => list.as_slice(),
        _ => &[],
    };
    let mixed = statements.iter().any(|st| st.at_least != statements[0].at_least);
    if !mixed {
        return note("One statement per line. Jev scores the changed code against each, from 0 to 1.");
    }
    statements.iter().enumerate().fold(
        col()
            .w_full()
            .gap(2.0)
            .child(note("Minimums differ. A minimum typed here sets every statement’s.")),
        |list, (j, st)| {
            list.child(
                note(&format!("At least {}: {}", number(st.at_least.0), st.statement))
                    .key(format!("{key}/minimum/{j}")),
            )
        },
    )
}

/// Why condition `i`'s extra fields can't be saved, if they can't.
pub(super) fn field_problem(s: &State, ed: &Editor, i: usize) -> Option<String> {
    let minimum = |slot| {
        extra_text(s, ed, i, slot)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
    };
    match ed.draft.conditions.get(i)? {
        Condition::BotScore(bot) => {
            if bot.from.trim().is_empty() {
                return Some("Choose the bot for Bot score.".into());
            }
            if !matches!(minimum(Slot::Minimum), Some(v) if v >= 0.0) {
                return Some("Bot score's minimum takes a number, 0 or more.".into());
            }
            None
        }
        Condition::Jev(_) if !matches!(minimum(Slot::Minimum), Some(v) if (0.0..=1.0).contains(&v)) => {
            Some("Jev's minimum takes a number from 0 to 1.".into())
        }
        _ => None,
    }
}

/// Why the shared rules file would refuse `c` (a bad glob, a template without one `{n}`, a minimum out of range),
/// in slice-core's words. `None` for conditions the file can't spell: they are checked elsewhere.
pub(super) fn refused(c: &Condition) -> Option<String> {
    let spelled = matches!(
        c,
        Condition::LabelAbsent(_)
            | Condition::OnlyTouches(_)
            | Condition::NeverTouches(_)
            | Condition::FilesAtMost(_)
            | Condition::ApprovedBy(_)
            | Condition::ChecksPassed(_)
            | Condition::BotScore(_)
            | Condition::Jev(_)
    );
    if !spelled {
        return None;
    }
    let file = MergeRules {
        version: rules::VERSION,
        trusted: Vec::new(),
        rules: vec![MergeRule {
            name: "draft".into(),
            mode: Mode::Ask,
            merge_method: rules::Method::default(),
            approvals: 0,
            conditions: vec![c.clone()],
        }],
    };
    let why = rules::to_yaml(&file).err()?;
    // "rule `draft`: the rules file would be refused at line 7: <message>"
    let message = why
        .split_once("refused at line ")
        .and_then(|(_, rest)| rest.split_once(": "))
        .map_or(why.as_str(), |(_, message)| message);
    Some(message.to_owned())
}

fn field(ed: &Editor, i: usize, label: &str, placeholder: &str, mono: bool, k: &Kit) -> El {
    let input = TextInput::new(&ed.texts[i])
        .label(label.to_owned())
        .placeholder(placeholder.to_owned())
        .spellcheck(false)
        .width(None)
        .on_edit(move |s: &mut State| text_mut(s, i))
        .on_change(move |s: &mut State, _: &mut Tx| typed(s, i));
    let input = if mono {
        input.text_style(ty::LABEL_MONO)
    } else {
        input
    };
    input
        .build(k)
        .key(format!("automations/editor/condition/{i}/input"))
}

fn segmented(
    key: String,
    label: &str,
    options: &[&str],
    current: Option<usize>,
    on: impl Fn(&mut State, usize) + Clone + 'static,
    k: &Kit,
) -> El {
    SegmentedControl::new(options, current)
        .label(label.to_owned())
        .fit()
        .on_pick(move |s: &mut State, i: usize, _: &mut Tx| on(s, i))
        .build(k)
        .key(key)
}

fn note(message: &str) -> El {
    text(message)
        .font(ty::META)
        .color(colors().fg_muted)
        .wrap()
        .w_full()
}

/// What sits inside a field before the text, naming it: "From", "At least".
fn prefix(label: &str) -> El {
    text(label).font(ty::LABEL).color(colors().fg_muted)
}

/// A text field for condition `i`'s extra field `slot`, named inside, with an optional control at its end.
fn extra_field(
    s: &State,
    ed: &Editor,
    i: usize,
    slot: Slot,
    trailing: Option<El>,
    k: &Kit,
) -> El {
    let jev = matches!(ed.draft.conditions.get(i), Some(Condition::Jev(_)));
    let (label, placeholder) = match slot {
        Slot::From => ("From", "greptile-apps[bot]"),
        Slot::Minimum if jev => ("At least", "0.8"),
        Slot::Minimum => ("At least", "4"),
    };
    let edit = extra(s, ed, i, slot).map_or_else(
        || TextEdit::new(extra_text(s, ed, i, slot)),
        |f| f.edit.clone(),
    );
    let part = match slot {
        Slot::From => "from",
        Slot::Minimum => "at-least",
    };
    let mut input = TextInput::new(&edit)
        .label(label.to_owned())
        .placeholder(placeholder.to_owned())
        .spellcheck(false)
        .width(None)
        .leading(prefix(label))
        .on_edit(move |s: &mut State| extra_mut(s, i, slot))
        .on_change(move |s: &mut State, _: &mut Tx| extra_typed(s, i, slot));
    if let Some(end) = trailing {
        input = input.trailing(end);
    }
    input
        .build(k)
        .key(format!("automations/editor/condition/{i}/{part}"))
}

/// A glob list's first bare name (`migrations`): no `*`, no `/` and no `.`, so it reads like a folder but matches
/// only a file of that name.
pub(super) fn bare_glob(text: &str) -> Option<String> {
    text.split([',', '\n']).map(str::trim).find_map(|g| {
        let folder_like = !g.is_empty()
            && g.chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_');
        folder_like.then(|| g.to_owned())
    })
}

/// Replaces the bare name `name` in condition `i`'s globs with `name/**`.
fn fix_glob(s: &mut State, i: usize, name: &str) {
    change(s, |ed| {
        let Some(t) = ed.texts.get_mut(i) else { return };
        let fixed: Vec<String> = t
            .text
            .split([',', '\n'])
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .map(|g| if g == name { format!("{g}/**") } else { g.to_owned() })
            .collect();
        *t = TextEdit::new(fixed.join(", "));
    });
    typed(s, i);
}

/// A glob list's field, what it means, and the bare-name hint with its fix.
fn globs(ed: &Editor, i: usize, label: &str, means: &str, k: &Kit) -> El {
    let mut c = col()
        .w_full()
        .gap(4.0)
        .child(field(ed, i, label, "src/payments/**, *.sql", true, k))
        .child(note(means));
    if let Some(name) = bare_glob(&ed.texts[i].text) {
        let fix = name.clone();
        c = c.child(
            row()
                .key(format!("automations/editor/condition/{i}/glob-hint"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    col().grow(1.0).shrink().min_w(0.0).child(note(&format!(
                        "Matches only a file named {name}. Use {name}/** for the whole folder."
                    ))),
                )
                .child(
                    Button::new(format!("Use {name}/**"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| fix_glob(s, i, &fix))
                        .build(k)
                        .key(format!("automations/editor/condition/{i}/glob-fix")),
                ),
        );
    }
    c
}

/// The bot score's template, condition `i`'s own text.
fn find_field(ed: &Editor, i: usize, k: &Kit) -> El {
    TextInput::new(&ed.texts[i])
        .label("Find")
        .placeholder("Confidence score: {n}/5")
        .spellcheck(false)
        .width(None)
        .leading(prefix("Find"))
        .on_edit(move |s: &mut State| text_mut(s, i))
        .on_change(move |s: &mut State, _: &mut Tx| typed(s, i))
        .build(k)
        .key(format!("automations/editor/condition/{i}/input"))
}

/// A short field and what it counts, on one line.
fn number_row(ed: &Editor, i: usize, label: &str, placeholder: &str, means: &str, k: &Kit) -> El {
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(row().w(96.0).child(field(ed, i, label, placeholder, false, k)))
        .child(col().grow(1.0).shrink().min_w(0.0).child(note(means)))
}

/// The bot score row: who (picked from bots that posted lately, or typed), the template, the minimum, and the
/// template tried on that bot's newest post on each recent pull request.
fn bot_score(s: &State, ed: &Editor, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let key = format!("automations/editor/condition/{i}");
    let Condition::BotScore(score) = &ed.draft.conditions[i] else {
        return col();
    };
    let bots = &ui(s).bots;
    let logins = bots.logins();
    let menu_key = format!("{key}/bots");
    let open = ui(s).open.as_deref() == Some(menu_key.as_str());
    let toggle = menu_key.clone();
    let trigger = IconButton::new(&icons::CHEVRON_DOWN)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Bots on recent pull requests")
        .on_press(move |s: &mut State| toggle_open(s, &toggle))
        .build(k);
    let mut menu = Menu::new(menu_key.clone())
        .label("Bots on recent pull requests")
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomEnd)
        .min_width(260.0)
        .on_close(|s: &mut State| ui_mut(s).open = None);
    for (n, (login, prs)) in logins.iter().enumerate() {
        let pick = login.clone();
        menu = menu.item(
            MenuItem::new(login.clone())
                .key(format!("{menu_key}/{n}"))
                .checked(login.eq_ignore_ascii_case(score.from.trim()))
                .description(if *prs == 1 {
                    "Posted on 1 recent pull request".to_owned()
                } else {
                    format!("Posted on {prs} recent pull requests")
                })
                .on_select(move |s: &mut State| {
                    ui_mut(s).open = None;
                    set(s, i, |c| {
                        if let Condition::BotScore(bot) = c {
                            bot.from = pick.clone();
                        }
                    });
                }),
        );
    }
    let picker = (!logins.is_empty()).then(|| menu.build(k, layer));
    let who = row()
        .w_full()
        .gap(8.0)
        .child(col().grow(1.0).shrink().min_w(0.0).child(extra_field(
            s,
            ed,
            i,
            Slot::From,
            picker,
            k,
        )))
        .child(row().w(128.0).child(extra_field(
            s,
            ed,
            i,
            Slot::Minimum,
            None,
            k,
        )));
    let status = if bots.loading() {
        Some((
            format!(
                "Reading bot posts on the last {} pull requests…",
                bots::RECENT
            ),
            m.fg_muted,
        ))
    } else if let Some(e) = &bots.error {
        Some((format!("Couldn't read recent bot posts: {e}"), m.danger))
    } else if bots.posts.is_some() && logins.is_empty() {
        Some((
            format!("No bot posted on the last {} pull requests.", bots::RECENT),
            m.fg_muted,
        ))
    } else {
        None
    };
    let mut c = col().w_full().gap(8.0).child(who);
    if let Some((message, color)) = status {
        c = c.child(
            text(message)
                .key(format!("{key}/bots-status"))
                .font(ty::META)
                .color(color)
                .wrap()
                .w_full(),
        );
    }
    c.child(find_field(ed, i, k))
        .child(note(
            "Put {n} where the score goes. Markdown, spacing and case don't matter.",
        ))
        .child(live_test(s, ed, i))
        .on_mount(|s: &mut State, tx: &mut Tx| {
            bots::want(s, tx);
            bots::poll(s, tx);
        })
}

/// The template tried on the bot's newest post on each recent pull request: "#142: 4" or "#137: no match".
fn live_test(s: &State, ed: &Editor, i: usize) -> El {
    let m = colors();
    let key = format!("automations/editor/condition/{i}/test");
    let Condition::BotScore(score) = &ed.draft.conditions[i] else {
        return col();
    };
    let bots = &ui(s).bots;
    let from = score.from.trim();
    let mut c = col()
        .key(key.clone())
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .radius(size::RADIUS_MD)
        .border(1.0, m.border);
    let says = |message: String| {
        text(message)
            .key(format!("{key}/note"))
            .font(ty::META)
            .color(m.fg_muted)
            .wrap()
            .w_full()
    };
    if bots.posts.is_none() {
        return c.child(says(
            "The template is tried on recent posts once they're read.".into(),
        ));
    }
    if from.is_empty() {
        return c.child(says(
            "Choose a bot to try the template on its recent posts.".into(),
        ));
    }
    let posts = bots.newest_by(from);
    if posts.is_empty() {
        return c.child(says(format!(
            "{from} hasn't posted on the last {} pull requests. The rule still works once it does.",
            bots::RECENT
        )));
    }
    if score.find.trim().is_empty() {
        return c.child(says(
            "Type the text around the score to try it on these posts.".into(),
        ));
    }
    if let Some(why) = refused(&Condition::BotScore(score.clone())) {
        return c.child(says(format!("{}{}.", why[..1].to_uppercase(), &why[1..])));
    }
    c = c.child(
        text(format!("{from}'s newest post on each pull request"))
            .font(ty::META)
            .color(m.fg_muted),
    );
    for post in posts {
        let found = rules::bot::find(&rules::bot::clean(&post.text), &score.find);
        let (icon, color, line) = match found {
            Some(n) => (
                &icons::CIRCLE_CHECK,
                m.success,
                format!("#{}: {}", post.pr, number(n)),
            ),
            None => (&icons::MINUS, m.fg_faint, format!("#{}: no match", post.pr)),
        };
        let mut line = row()
            .gap(6.0)
            .center_y()
            .child(rune::icon(icon, 14.0).color(color))
            .child(
                text(line)
                    .key(format!("{key}/{}", post.pr))
                    .font(ty::LABEL)
                    .color(if found.is_some() { m.fg } else { m.fg_muted }),
            );
        if found.is_some_and(|n| n < score.at_least.0) {
            line = line.child(
                text(format!("under {}", number(score.at_least.0)))
                    .key(format!("{key}/{}/under", post.pr))
                    .font(ty::META)
                    .color(m.fg_muted),
            );
        }
        c = c.child(line);
    }
    c
}

/// The input that edits condition `i`.
fn control(s: &State, ed: &Editor, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let key = format!("automations/editor/condition/{i}");
    let merge = target(ed) != Target::Automation;
    match &ed.draft.conditions[i] {
        Condition::Author(Authors::List(_)) if merge => {
            field(ed, i, "GitHub logins", "sam, kim", false, k)
        }
        Condition::Author(who) => {
            let current = match who {
                Authors::Me => 0,
                Authors::Anyone => 1,
                Authors::List(_) => 2,
            };
            let pick = segmented(
                format!("{key}/who"),
                "Author",
                &["You", "Anyone", "These people"],
                Some(current),
                move |s, choice| {
                    let names = ui(s)
                        .editor
                        .as_ref()
                        .and_then(|ed| ed.texts.get(i))
                        .map(|t| t.text.clone());
                    set(s, i, |c| {
                        *c = Condition::Author(match choice {
                            0 => Authors::Me,
                            1 => Authors::Anyone,
                            _ => Authors::List(Vec::new()),
                        });
                        if let Some(names) = names {
                            super::editor::apply_text(c, &names);
                        }
                    })
                },
                k,
            );
            let mut c = col().w_full().gap(6.0).child(pick);
            if current == 2 {
                c = c.child(field(ed, i, "GitHub logins", "sam, kim", false, k));
            }
            c
        }
        Condition::BaseBranch(_) => field(ed, i, "Base branch", "main or release/*", true, k),
        Condition::BranchPattern(_) => field(ed, i, "Head branch", "feature/*", true, k),
        Condition::Label(_) => field(ed, i, "Label", "backend", false, k),
        Condition::LabelAbsent(_) => col()
            .w_full()
            .gap(4.0)
            .child(field(ed, i, "Label", "wip", false, k))
            .child(note("The pull request doesn't carry this label.")),
        Condition::ChangedPaths(_) => globs(
            ed,
            i,
            "Changed paths",
            "Any changed file matches any of these globs.",
            k,
        ),
        Condition::OnlyTouches(_) => globs(
            ed,
            i,
            "Globs",
            "Every changed file, and the old path of a moved one, matches one of these globs.",
            k,
        ),
        Condition::NeverTouches(_) => globs(
            ed,
            i,
            "Globs",
            "No changed file, and no old path of a moved one, matches any of these globs.",
            k,
        ),
        Condition::SizeUnder(_) => number_row(
            ed,
            i,
            "Lines",
            "200",
            "lines added and removed, noise files left out",
            k,
        ),
        Condition::FilesAtMost(_) => number_row(
            ed,
            i,
            "Files",
            "10",
            "changed files at most, noise files left out",
            k,
        ),
        Condition::Draft(draft) => segmented(
            format!("{key}/draft"),
            "Draft",
            &["Ready for review", "Drafts only"],
            Some(usize::from(*draft)),
            move |s, choice| set(s, i, |c| *c = Condition::Draft(choice == 1)),
            k,
        ),
        Condition::RiskTier(tiers) => row().gap(14.0).center_y().children(TIERS.map(|t| {
            let on = tiers.contains(&t);
            Checkbox::new(on)
                .label(t.label())
                .on_toggle(move |s: &mut State| {
                    set(s, i, |c| {
                        if let Condition::RiskTier(tiers) = c {
                            if on {
                                tiers.retain(|x| *x != t);
                            } else {
                                tiers.push(t);
                                tiers.sort();
                            }
                        }
                    })
                })
                .build(k)
                .key(format!("{key}/tier/{}", t.label().to_lowercase()))
        })),
        Condition::DeclaredDoor(door) => segmented(
            format!("{key}/door"),
            "Declared door",
            &["One-way", "Two-way", "None"],
            DOORS.iter().position(|d| d == door),
            move |s, choice| set(s, i, |c| *c = Condition::DeclaredDoor(DOORS[choice])),
            k,
        ),
        Condition::AnyOneWay => note(
            "At least one chapter of the guide on this commit is a one-way door. Waits for that guide.",
        ),
        Condition::DoorsDisagree => note(
            "The door the description declares differs from the one the guide assessed. Waits for that guide.",
        ),
        Condition::ApprovedBy(_) => col()
            .w_full()
            .gap(4.0)
            .child(field(ed, i, "GitHub logins", "sam, kim", false, k))
            .child(note("At least one of these people approved.")),
        Condition::NoUnresolvedThreads => {
            note("Every review thread on the pull request is resolved.")
        }
        Condition::ChecksPassed(_) => col()
            .w_full()
            .gap(4.0)
            .child(field(ed, i, "Checks", "test, lint", false, k))
            .child(note(
                "Each named check run or status passed on the latest commit.",
            )),
        Condition::TwoWayDoorsOnly => note(
            "A trusted Slice / door status on the latest commit says two-way.",
        ),
        Condition::DeclaredDoorMatches => note(
            "The door the description declares matches the trusted Slice / door status on the latest commit.",
        ),
        Condition::BotScore(_) => bot_score(s, ed, i, k, layer),
        Condition::Jev(_) => col()
            .w_full()
            .gap(8.0)
            .child(
                TextArea::new(&ed.texts[i])
                    .label("Statements")
                    .placeholder("Makes no network calls")
                    .spellcheck(true)
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(move |s: &mut State| text_mut(s, i))
                    .on_change(move |s: &mut State, _: &mut Tx| jev_typed(s, i))
                    .build(k)
                    .key(format!("{key}/input")),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        row().w(128.0).child(extra_field(
                            s,
                            ed,
                            i,
                            Slot::Minimum,
                            None,
                            k,
                        )),
                    )
                    .child(col().grow(1.0).shrink().min_w(0.0).child(jev_note(ed, i, &key))),
            ),
        Condition::AllFilesReviewed => note("You marked every changed file viewed."),
        Condition::NoUnpublishedComments => {
            note("You have no drafted review comments waiting to be published.")
        }
    }
}

fn condition_row(s: &State, ed: &Editor, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let key = format!("automations/editor/condition/{i}");
    let c = &ed.draft.conditions[i];
    row()
        .key(key.clone())
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(10.0)
        .center_y()
        .child(text(kind(c)).font(ty::LABEL_MEDIUM).color(m.fg).w(112.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(control(s, ed, i, k, layer)),
        )
        .child(
            IconButton::new(&icons::X)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(format!("Remove {}", kind(c)))
                .on_press(move |s: &mut State| remove(s, i))
                .build(k)
                .key(format!("{key}/remove")),
        )
}

/// The add menu's groups, in order: a key part, the label, and the kinds in it.
const GROUPS: [(&str, &str, &[&str]); 4] = [
    (
        "who",
        "Who and where",
        &["author", "base", "branch", "draft", "label", "label-absent"],
    ),
    (
        "changes",
        "What changed",
        &["paths", "only-touches", "never-touches", "size", "files", "risk"],
    ),
    (
        "doors",
        "Doors",
        &["declared", "one-way", "disagree", "two-way", "door-matches"],
    ),
    (
        "review",
        "Review and checks",
        &[
            "approved-by",
            "threads",
            "checks",
            "bot-score",
            "jev",
            "reviewed",
            "unpublished",
        ],
    ),
];

/// The add menu: who-and-where kinds first, then a submenu per other group, each with only the kinds the draft's
/// rule may hold. `ui.open` is the menu's key while it is
/// open, and `{key}/{group}` while a group is.
fn add_menu(s: &State, ed: &Editor, k: &Kit, layer: &mut Vec<El>) -> El {
    let open = ui(s).open.as_deref();
    let trigger = Button::new("Add condition")
        .icon(&icons::PLUS)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| toggle_open(s, ADD))
        .build(k);
    let mut menu = Menu::new(ADD)
        .label("Add condition")
        .trigger(trigger)
        .open(open.is_some_and(|o| o == ADD || o.starts_with(&format!("{ADD}/"))))
        .placement(Placement::BottomStart)
        .min_width(200.0)
        .on_close(|s: &mut State| ui_mut(s).open = None);
    let kinds = kinds_for(target(ed));
    for (group, label, slugs) in GROUPS {
        let entries: Vec<MenuEntry> = kinds
            .iter()
            .filter(|(slug, _, _)| slugs.contains(slug))
            .map(|(slug, label, fresh)| {
                let fresh = fresh.clone();
                MenuEntry::item(
                    MenuItem::new(*label)
                        .key(format!("{ADD}/{slug}"))
                        .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                            add(s, fresh.clone(), tx)
                        }),
                )
            })
            .collect();
        if entries.is_empty() {
            continue;
        }
        // Who and where, the most used, sit on the menu itself; the rest open from their group.
        if group == "who" {
            for entry in entries {
                if let MenuEntry::Item(item) = entry {
                    menu = menu.item(*item);
                }
            }
            menu = menu.separator();
            continue;
        }
        let key = format!("{ADD}/group/{group}");
        let shown = open == Some(key.as_str());
        menu = menu.item(
            MenuItem::new(label)
                .key(key.clone())
                .submenu(entries, shown)
                .submenu_min_width(200.0)
                .on_submenu(move |s: &mut State, on: bool| {
                    let ui = ui_mut(s);
                    if on {
                        ui.open = Some(key.clone());
                    } else if ui.open.as_deref() == Some(key.as_str()) {
                        ui.open = Some(ADD.to_owned());
                    }
                }),
        );
    }
    menu.build(k, layer)
}

pub(super) fn view(s: &State, ed: &Editor, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let rows: Vec<El> = (0..ed.draft.conditions.len())
        .map(|i| condition_row(s, ed, i, k, layer))
        .collect();
    let list = if rows.is_empty() {
        text("No conditions: the rule runs on every pull request the event happens to.")
            .key("automations/editor/conditions/empty")
            .font(ty::LABEL)
            .color(m.fg_muted)
            .wrap()
            .w_full()
    } else {
        let mut card = col()
            .key("automations/editor/conditions")
            .w_full()
            .radius(size::RADIUS_LG)
            .fill(m.surface)
            .border(1.0, m.border);
        for (i, r) in rows.into_iter().enumerate() {
            card = card.child(if i == 0 {
                r
            } else {
                r.border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            });
        }
        card
    };
    col()
        .w_full()
        .gap(8.0)
        .child(heading("If", "All of these hold"))
        .child(list)
        .child(row().child(add_menu(s, ed, k, layer)))
}
