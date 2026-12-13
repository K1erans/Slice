//! Plain-language criteria are display text. The user sets each sample outcome.
use super::*;
use rune::{ScrollSpec, TextEdit};
use rune_kit::TextInput;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Waiting,
    Pass,
    Fail,
}

#[derive(Clone)]
pub(super) struct Criterion {
    pub(super) text: String,
    outcomes: BTreeMap<u32, Outcome>,
}

impl Criterion {
    pub(super) fn outcome(&self, n: u32) -> Outcome {
        self.outcomes.get(&n).copied().unwrap_or(Outcome::Waiting)
    }
}

#[derive(Default)]
pub(super) struct Editor {
    pub open: bool,
    input: TextEdit,
    editing: Option<usize>,
}

impl Editor {
    pub fn unfinished(&self) -> bool {
        self.editing.is_some() || !self.input.text.trim().is_empty()
    }
}

fn add(s: &mut State) {
    let a = &mut s.prs_ui.auto_merge;
    let text = a.editor.input.text.trim();
    if text.is_empty() {
        return;
    }
    let criterion = Criterion {
        text: text.into(),
        outcomes: BTreeMap::new(),
    };
    if let Some(i) = a.editor.editing.take() {
        if criterion.text != a.draft.custom[i].text {
            a.draft.custom[i] = criterion;
        }
    } else {
        a.draft.custom.insert(0, criterion);
    }
    a.editor.input.clear();
}

pub(super) fn tabs(auto: &Automation, k: &Kit) -> El {
    let m = colors();
    let mut tabs = row()
        .center_y()
        .gap(3.0)
        .padding(3.0)
        .radius(size::RADIUS_LG)
        .fill(m.raised)
        .role("tablist")
        .label("Auto-merge criteria");
    let rules = auto.draft.selected.iter().filter(|&&v| v).count();
    for (custom, key, label, count) in [
        (false, "rules", "Built-in rules", rules),
        (true, "custom", "Custom criteria", auto.draft.custom.len()),
    ] {
        let selected = custom == auto.editor.open;
        let mut tab = row()
            .key(format!("prs/auto/{key}"))
            .gap(6.0)
            .px(10.0)
            .h(26.0)
            .center_y()
            .radius(size::RADIUS_MD)
            .role("tab")
            .label(label)
            .focus_selected(selected)
            .child(text(label).font(ty::LABEL_MEDIUM).color(if selected { m.fg } else { m.fg_muted }))
            .children(ui::count_chip(count));
        if selected {
            tab = tab.fill(m.muted).border(1.0, m.border_strong);
        }
        tabs = tabs.child(ui::pressable(tab, k).on_press(move |s: &mut State| s.prs_ui.auto_merge.editor.open = custom));
    }
    tabs
}

fn entry(c: &Criterion, i: usize, n: Option<u32>, editing: bool, k: &Kit) -> El {
    let m = colors();
    let mut choices = row()
        .role("radiogroup")
        .label(c.text.clone())
        .gap(2.0)
        .padding(3.0)
        .radius(size::RADIUS_MD)
        .fill(m.bg)
        .center_y();
    for (outcome, label, color) in [
        (Outcome::Waiting, "Waiting", m.warning),
        (Outcome::Pass, "Pass", m.success),
        (Outcome::Fail, "Fail", m.danger),
    ] {
        let selected = n.is_some_and(|n| outcome == c.outcome(n));
        let button = row()
            .px(8.0)
            .h(24.0)
            .center_y()
            .radius(size::RADIUS_SM)
            .role("radio")
            .label(format!("{label} · {}", c.text))
            .focus_selected(selected)
            .key(format!("prs/auto/custom/{i}/{}", label.to_lowercase()))
            .child(text(label).font(ty::META).color(if selected { color } else { m.fg_muted }));
        choices = choices.child(
            ui::pressable(if selected { button.fill(m.muted) } else { button }, k).on_press(move |s: &mut State| {
                if let Some(number) = n {
                    s.prs_ui.auto_merge.draft.custom[i].outcomes.insert(number, outcome);
                }
            }),
        );
    }
    let edit = IconButton::new(&icons::PENCIL)
        .label("Edit criterion")
        .variant(IconButtonVariant::GhostMuted)
        .disabled(editing)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let a = &mut s.prs_ui.auto_merge;
            a.editor.editing = Some(i);
            a.editor.input.replace_text(&a.draft.custom[i].text);
            tx.focus("prs/auto/input", false);
        })
        .build(k)
        .key(format!("prs/auto/custom/{i}/edit"));
    let remove = IconButton::new(&icons::TRASH_2)
        .label("Remove criterion")
        .variant(IconButtonVariant::GhostMuted)
        .disabled(editing)
        .on_press(move |s: &mut State| {
            s.prs_ui.auto_merge.draft.custom.remove(i);
        })
        .build(k)
        .key(format!("prs/auto/custom/{i}/remove"));
    row()
        .key(format!("prs/auto/custom/{i}"))
        .center_y()
        .px(10.0)
        .py(9.0)
        .w_full()
        .gap(6.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(
            text(c.text.clone())
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(ty::LABEL_MEDIUM)
                .color(m.fg),
        )
        .children(n.map(|_| choices))
        .child(edit)
        .child(remove)
}

pub(super) fn view(a: &Automation, k: &Kit) -> El {
    let m = colors();
    let editing = a.editor.editing.is_some();
    let input = TextInput::new(&a.editor.input)
        .width(None)
        .label("Custom criterion")
        .placeholder("e.g. No database migrations")
        .on_edit(|s: &mut State| &mut s.prs_ui.auto_merge.editor.input)
        .on_submit(|s: &mut State, _: &mut Tx| add(s))
        .build(k)
        .key("prs/auto/input")
        .grow(1.0);
    let mut line = row().center_y().gap(8.0).w_full().child(input).child(
        Button::new(if editing { "Update" } else { "Add rule" })
            .icon(if editing { &icons::CHECK } else { &icons::PLUS })
            .disabled(a.editor.input.text.trim().is_empty())
            .on_press(add)
            .build(k)
            .key("prs/auto/add"),
    );
    if editing {
        line = line.child(
            IconButton::new(&icons::X)
                .label("Cancel edit")
                .on_press(|s: &mut State| {
                    s.prs_ui.auto_merge.editor = Editor {
                        open: true,
                        ..Default::default()
                    };
                })
                .build(k)
                .key("prs/auto/undo"),
        );
    }
    let mut list = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface)
        .scroll(ScrollSpec::default())
        .key(if a.draft.custom.is_empty() {
            "prs/auto/examples"
        } else {
            "prs/auto/custom-list"
        });
    if a.draft.custom.is_empty() {
        list = list.px(12.0).py(12.0).gap(6.0).child(ui::eyebrow("Try a sample rule"));
        for (i, example) in [
            "No files under migrations/ changed",
            "Test coverage is at least 90%",
            "A payments team member approved",
        ]
        .into_iter()
        .enumerate()
        {
            list = list.child(
                ui::pressable(
                    row()
                        .w_full()
                        .gap(9.0)
                        .px(6.0)
                        .h(31.0)
                        .center_y()
                        .radius(size::RADIUS_MD)
                        .child(ui::icon(&icons::PLUS, m.fg_muted))
                        .child(text(example).font(ty::LABEL).color(m.fg))
                        .key(format!("prs/auto/sample/{i}")),
                    k,
                )
                .on_press(move |s: &mut State| {
                    s.prs_ui.auto_merge.draft.custom.push(Criterion {
                        text: example.into(),
                        outcomes: BTreeMap::new(),
                    })
                }),
            );
        }
    }
    for (i, c) in a.draft.custom.iter().enumerate() {
        list = list.child(entry(c, i, a.preview, a.editor.unfinished(), k));
    }
    col()
        .key("prs/auto/editor")
        .w_full()
        .h(248.0)
        .gap(10.0)
        .child(line)
        .child(
            text(a.preview.map_or_else(
                || "New PRs start with each custom rule waiting.".into(),
                |n| format!("Rules apply to all PRs. Set sample results for #{n} only."),
            ))
            .font(ty::LABEL)
            .color(m.fg_muted),
        )
        .child(list)
}
