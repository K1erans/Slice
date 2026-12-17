//! The editor's Then section: actions in the order they run, each with its own settings (which engine runs a job,
//! which connector gets the findings) and buttons to move it up, down or out.

use rune::{El, col, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Menu, MenuItem,
    Placement,
};
use slice_core::harness::Harness;

use super::describe::{action, action_kinds};
use super::editor::{Editor, Pick, change, heading, pick, toggle_open};
use super::{ui, ui_mut};
use crate::automations::{Action, Engine};
use crate::guide::prefs::{CLAUDE_EFFORTS, CODEX_EFFORTS};
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};

const ADD: &str = "automations/editor/add-action";
/// The Claude Code models Settings → Guided review offers.
const CLAUDE_MODELS: [&str; 3] = ["sonnet", "opus", "haiku"];
/// The option that leaves a model or effort to the saved Guided review choice (`None`).
const SAVED: &str = "saved";

fn set(s: &mut State, i: usize, f: impl FnOnce(&mut Action)) {
    change(s, |ed| {
        if let Some(a) = ed.draft.actions.get_mut(i) {
            f(a);
        }
    });
}

fn set_engine(s: &mut State, i: usize, f: impl FnOnce(&mut Option<Engine>)) {
    set(s, i, |a| {
        if let Action::Run { engine, .. } = a {
            f(engine);
        }
    });
}

fn add(s: &mut State, a: Action) {
    ui_mut(s).open = None;
    change(s, |ed| ed.draft.actions.push(a));
}

/// Moves action `i` by `by` places, or removes it when `by` is 0.
fn shift(s: &mut State, i: usize, by: isize) {
    change(s, |ed| {
        let list = &mut ed.draft.actions;
        if i >= list.len() {
            return;
        }
        if by == 0 {
            list.remove(i);
        } else if let Some(j) = i.checked_add_signed(by).filter(|&j| j < list.len()) {
            list.swap(i, j);
        }
    });
}

fn options(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(id, l)| ((*id).to_owned(), (*l).to_owned()))
        .collect()
}

/// Engine, model and effort pickers for a job action.
fn engine(s: &State, i: usize, current: &Option<Engine>, k: &Kit, layer: &mut Vec<El>) -> El {
    let key = format!("automations/editor/action/{i}");
    let harness = current.as_ref().map(|e| e.harness);
    let id = match harness {
        None => "preferred",
        Some(Harness::Claude) => "claude",
        Some(Harness::Codex) => "codex",
    };
    let engines = options(&[
        ("preferred", "Preferred engine"),
        ("claude", "Claude Code"),
        ("codex", "Codex"),
    ]);
    let mut pickers = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(row().w(170.0).child(pick(
            s,
            k,
            layer,
            Pick {
                key: format!("{key}/engine"),
                label: "Engine",
                options: &engines,
                current: Some(id),
            },
            move |s, v| {
                let harness = match v {
                    "claude" => Some(Harness::Claude),
                    "codex" => Some(Harness::Codex),
                    _ => None,
                };
                set_engine(s, i, |e| {
                    *e = harness.map(|harness| Engine {
                        harness,
                        model: None,
                        effort: None,
                    });
                });
            },
        )));
    let Some(e) = current else {
        return pickers;
    };
    if e.harness == Harness::Claude {
        let mut models = vec![(SAVED.to_owned(), "Saved model".to_owned())];
        models.extend(
            CLAUDE_MODELS
                .iter()
                .map(|m| ((*m).to_owned(), (*m).to_owned())),
        );
        pickers = pickers.child(row().w(130.0).child(pick(
            s,
            k,
            layer,
            Pick {
                key: format!("{key}/model"),
                label: "Model",
                options: &models,
                current: Some(e.model.as_deref().unwrap_or(SAVED)),
            },
            move |s, v| {
                let v = (v != SAVED).then(|| v.to_owned());
                set_engine(s, i, |e| {
                    if let Some(e) = e {
                        e.model = v;
                    }
                });
            },
        )));
    }
    let levels = if e.harness == Harness::Claude {
        CLAUDE_EFFORTS
    } else {
        CODEX_EFFORTS
    };
    let mut efforts = vec![(SAVED.to_owned(), "Saved effort".to_owned())];
    efforts.extend(
        levels
            .iter()
            .map(|l| ((*l).to_owned(), format!("Effort {l}"))),
    );
    pickers.child(row().w(130.0).child(pick(
        s,
        k,
        layer,
        Pick {
            key: format!("{key}/effort"),
            label: "Effort",
            options: &efforts,
            current: Some(e.effort.as_deref().unwrap_or(SAVED)),
        },
        move |s, v| {
            let v = (v != SAVED).then(|| v.to_owned());
            set_engine(s, i, |e| {
                if let Some(e) = e {
                    e.effort = v;
                }
            });
        },
    )))
}

fn note(message: &str, warn: bool) -> El {
    let m = colors();
    row()
        .w_full()
        .gap(6.0)
        .center_y()
        .children(warn.then(|| rune::icon(&icons::CIRCLE_ALERT, 14.0).color(m.warning)))
        .child(
            text(message)
                .font(ty::META)
                .color(m.fg_muted)
                .wrap()
                .shrink()
                .min_w(0.0),
        )
}

/// What action `i` asks for beyond its name.
fn settings(s: &State, i: usize, a: &Action, k: &Kit, layer: &mut Vec<El>) -> El {
    match a {
        Action::Run { engine: e, .. } => engine(s, i, e, k, layer),
        Action::SendFindings { connector } => {
            if s.connectors.list.is_empty() {
                return note("No connectors yet. Add one in Settings → Connectors.", true);
            }
            let list: Vec<(String, String)> = s
                .connectors
                .list
                .iter()
                .map(|c| (c.id.clone(), c.name.clone()))
                .collect();
            col()
                .w_full()
                .gap(4.0)
                .child(row().w(240.0).child(pick(
                    s,
                    k,
                    layer,
                    Pick {
                        key: format!("automations/editor/action/{i}/connector"),
                        label: "Choose a connector",
                        options: &list,
                        current: Some(connector.as_str()).filter(|c| !c.is_empty()),
                    },
                    move |s, v| {
                        let v = v.to_owned();
                        set(s, i, |a| *a = Action::SendFindings { connector: v });
                    },
                )))
                .child(note(
                    "Sends the findings of the last AI review or Custom review above.",
                    false,
                ))
        }
        Action::PublishDoor => note(
            "Writes a commit status, “Slice / door”, to GitHub on the pull request's commit.",
            true,
        ),
    }
}

fn action_row(s: &State, ed: &Editor, i: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let key = format!("automations/editor/action/{i}");
    let a = &ed.draft.actions[i];
    let last = ed.draft.actions.len() - 1;
    let title = action(a, |id| s.connectors.get(id).map(|c| c.name.clone()));
    let button = |icon, label: &str, disabled: bool, by: isize, part: &str| {
        IconButton::new(icon)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label(label.to_owned())
            .disabled(disabled)
            .on_press(move |s: &mut State| shift(s, i, by))
            .build(k)
            .key(format!("{key}/{part}"))
    };
    row()
        .key(key.clone())
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .child(
            row()
                .w(20.0)
                .h(20.0)
                .mt(1.0)
                .center()
                .radius(10.0)
                .fill(m.muted)
                .child(text((i + 1).to_string()).font(ty::COUNT).color(m.fg_muted)),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .child(text(title).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                .child(settings(s, i, a, k, layer)),
        )
        .child(
            row()
                .gap(2.0)
                .child(button(&icons::ARROW_UP, "Move up", i == 0, -1, "up"))
                .child(button(
                    &icons::ARROW_DOWN,
                    "Move down",
                    i == last,
                    1,
                    "down",
                ))
                .child(button(&icons::X, "Remove action", false, 0, "remove")),
        )
}

fn add_menu(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let open = ui(s).open.as_deref() == Some(ADD);
    let trigger = Button::new("Add action")
        .icon(&icons::PLUS)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| toggle_open(s, ADD))
        .build(k);
    let mut menu = Menu::new(ADD)
        .label("Add action")
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomStart)
        .min_width(240.0)
        .on_close(|s: &mut State| ui_mut(s).open = None);
    for (slug, label, fresh) in action_kinds() {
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
    let list = if ed.draft.actions.is_empty() {
        text("No actions yet. Add a Guided review, an AI review or another action.")
            .key("automations/editor/actions/empty")
            .font(ty::LABEL)
            .color(m.fg_muted)
            .wrap()
            .w_full()
    } else {
        let mut card = col()
            .key("automations/editor/actions")
            .w_full()
            .radius(size::RADIUS_LG)
            .fill(m.surface)
            .border(1.0, m.border);
        for i in 0..ed.draft.actions.len() {
            let r = action_row(s, ed, i, k, layer);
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
        .child(heading(
            "Then",
            "In this order. A failed job stops the rest.",
        ))
        .child(list)
        .child(row().child(add_menu(s, k, layer)))
}
