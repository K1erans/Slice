//! The editor's If section: every condition must hold. Each row has the condition's own input and a remove button;
//! a menu below adds one of each kind.

use rune::{El, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit, Menu,
    MenuItem, Placement, SegmentedControl, TextInput,
};

use super::describe::{condition_kinds, kind};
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

fn add(s: &mut State, c: Condition) {
    ui_mut(s).open = None;
    change(s, |ed| {
        ed.texts
            .push(rune::TextEdit::new(super::editor::text_of(&c)));
        ed.draft.conditions.push(c);
    });
}

fn remove(s: &mut State, i: usize) {
    change(s, |ed| {
        if i < ed.draft.conditions.len() {
            ed.draft.conditions.remove(i);
            ed.texts.remove(i);
        }
    });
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

/// The input that edits condition `i`.
fn control(ed: &Editor, i: usize, k: &Kit) -> El {
    let key = format!("automations/editor/condition/{i}");
    match &ed.draft.conditions[i] {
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
        Condition::ChangedPaths(_) => col()
            .w_full()
            .gap(4.0)
            .child(field(
                ed,
                i,
                "Changed paths",
                "src/payments/**, *.sql",
                true,
                k,
            ))
            .child(note("Any changed file matches any of these globs.")),
        Condition::SizeUnder(_) => row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(row().w(96.0).child(field(ed, i, "Lines", "200", false, k)))
            .child(note("lines added and removed, noise files left out")),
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
        // Merge rules' own conditions: the editor can't add them, so there is nothing to edit.
        Condition::LabelAbsent(_)
        | Condition::OnlyTouches(_)
        | Condition::NeverTouches(_)
        | Condition::FilesAtMost(_)
        | Condition::ApprovedBy(_)
        | Condition::NoUnresolvedThreads
        | Condition::ChecksPassed(_)
        | Condition::TwoWayDoorsOnly
        | Condition::DeclaredDoorMatches
        | Condition::BotScore(_)
        | Condition::Jev(_)
        | Condition::AllFilesReviewed
        | Condition::NoUnpublishedComments => col(),
    }
}

fn condition_row(ed: &Editor, i: usize, k: &Kit) -> El {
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
        .child(col().grow(1.0).shrink().min_w(0.0).child(control(ed, i, k)))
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

fn add_menu(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let open = ui(s).open.as_deref() == Some(ADD);
    let trigger = Button::new("Add condition")
        .icon(&icons::PLUS)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| toggle_open(s, ADD))
        .build(k);
    let mut menu = Menu::new(ADD)
        .label("Add condition")
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomStart)
        .min_width(220.0)
        .on_close(|s: &mut State| ui_mut(s).open = None);
    for (slug, label, fresh) in condition_kinds() {
        menu = menu.item(
            MenuItem::new(label)
                .key(format!("{ADD}/{slug}"))
                .on_select(move |s: &mut State| add(s, fresh.clone())),
        );
    }
    menu.build(k, layer)
}

pub(super) fn view(s: &State, ed: &Editor, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let rows: Vec<El> = (0..ed.draft.conditions.len())
        .map(|i| condition_row(ed, i, k))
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
        .child(row().child(add_menu(s, k, layer)))
}
