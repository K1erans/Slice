//! The connected repository's automations (Route::Automations): the merge rules, shared and personal ([`merge`]),
//! the repository's review settings ([`review`]), the rule list with an on / off switch for each rule, the rule
//! editor with its live preview ([`editor`]), the run log ([`log`]) and this device's sensitive paths, which the
//! risk tier reads while the repository has no review settings file. Rules are saved through [`engine::save_rules`]; this
//! page never runs anything itself.

mod actions;
mod bots;
pub(crate) mod condition_scenes;
mod conditions;
mod describe;
mod editor;
mod log;
pub(crate) mod merge;
mod preview;
mod review;
mod scenes;

pub use scenes::{
    scene_editor, scene_empty, scene_list, scene_merge_editor, scene_merge_list, scene_merge_save,
    scene_merge_warning,
};
pub use scenes::{
    scene_merge_bot_template, scene_merge_bot_template_broken, scene_review, scene_review_broken, scene_review_editor,
    scene_review_missing, scene_review_save,
};
pub use scenes::{scene_merge_conflict, scene_review_conflict};
pub use merge::share::{
    scene_merge_share, scene_merge_share_broken, scene_merge_share_personal_only, scene_merge_share_save,
    scene_merge_share_taken, scene_merge_sharing, scene_merge_sharing_editor,
};
#[cfg(test)]
pub use scenes::{scene_merge_draft, scene_merge_github};
pub(crate) use merge::mode_label;

use rune::{El, ScrollSpec, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Switch, TextArea};

use crate::automations::eval::Verdict;
use crate::automations::{engine, risk, store};
use crate::icons;
use crate::state::{PrFilter, Route, State};
use crate::theme::{colors, size, ty};
use crate::ui;

/// The page's own state (`s.automations_ui`).
#[derive(Default)]
pub struct AutomationsUi {
    editor: Option<editor::Editor>,
    /// The rule whose Delete waits for a confirmation.
    deleting: Option<String>,
    /// The sensitive-path globs being edited, one per line.
    sensitive: TextEdit,
    /// The select or menu that is open, by key.
    open: Option<String>,
    /// A fixed run log and preview for scenes and tests, which have no engine runs or job results.
    sample: Option<Sample>,
    /// The page's height at the last layout: the editor grows with the window.
    height: f32,
    /// Recent bot posts for the bot score row's From picker and live test (AM-17).
    bots: bots::Bots,
    /// Merge rules on this page: the shared file's and the personal ones, and the save dialog (AM-16, AM-18).
    merge: merge::MergeUi,
    /// The repository's review settings and their editor.
    review: review::ReviewUi,
}

#[derive(Default)]
struct Sample {
    log: Vec<store::LogEntry>,
    preview: Option<Vec<(u32, Verdict)>>,
}

fn ui(s: &State) -> &AutomationsUi {
    &s.automations_ui
}

fn ui_mut(s: &mut State) -> &mut AutomationsUi {
    &mut s.automations_ui
}

/// Closes any open automation editor after `rules.json` is reloaded from disk so a stale draft
/// cannot silently overwrite the recovered rules on the next Save.
pub(crate) fn close_editor(s: &mut State) {
    s.automations_ui.editor = None;
    s.automations_ui.deleting = None;
    s.automations_ui.sensitive = TextEdit::new(engine::rules(s).sensitive.join("\n"));
}

/// Opens the page with the sensitive paths as saved.
pub fn show(s: &mut State) {
    let text = engine::rules(s).sensitive.join("\n");
    let ui = ui_mut(s);
    ui.sensitive = TextEdit::new(&text);
    ui.open = None;
    // A new visit reads the recent bot posts again.
    ui.bots = Default::default();
    merge::shown(s);
    review::shown(s);
    s.navigate(Route::Automations);
}

/// From `state::poll`: the page's background reads and writes. True when something changed on screen.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let bots = bots::poll(s, tx);
    merge::poll(s, now, tx) | bots
}

/// The run log, newest last.
fn entries(s: &State) -> &[store::LogEntry] {
    match &ui(s).sample {
        Some(sample) => &sample.log,
        None => engine::log(s),
    }
}

/// A connector's name by id, for summaries.
fn connector_name(s: &State) -> impl Fn(&str) -> Option<String> + '_ {
    |id| s.connectors.get(id).map(|c| c.name.clone())
}

/// Saves `rules`, or says why it couldn't. True when saved.
fn save(s: &mut State, rules: store::Rules, tx: &mut Tx) -> bool {
    match engine::save_rules(s, rules) {
        Ok(()) => true,
        Err(e) => {
            s.toast(e, true, tx);
            false
        }
    }
}

fn set_enabled(s: &mut State, id: &str, on: bool, tx: &mut Tx) {
    let mut rules = engine::rules(s).clone();
    let Some(rule) = rules.rules.iter_mut().find(|r| r.id == id) else {
        return;
    };
    rule.enabled = on;
    save(s, rules, tx);
}

fn delete(s: &mut State, tx: &mut Tx) {
    let Some(id) = ui_mut(s).deleting.take() else {
        return;
    };
    let mut rules = engine::rules(s).clone();
    rules.rules.retain(|r| r.id != id);
    if save(s, rules, tx) {
        s.toast("Automation deleted", false, tx);
    }
}

fn sensitive_lines(s: &State) -> Vec<String> {
    ui(s)
        .sensitive
        .text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

fn save_sensitive(s: &mut State, globs: Vec<String>, tx: &mut Tx) {
    let mut rules = engine::rules(s).clone();
    rules.sensitive = globs;
    let text = rules.sensitive.join("\n");
    if save(s, rules, tx) {
        // The queue falls back to these paths while the repository has no review settings file.
        crate::merge_queue::recompute(s);
        ui_mut(s).sensitive = TextEdit::new(&text);
        s.toast("Sensitive paths saved", false, tx);
    }
}

// ---------------------------------------------------------------------------
// View

/// A section: a heading with a short line under it, an optional control on the right, then its content.
fn section(key: &str, title: &str, hint: &str, trailing: Option<El>, content: El) -> El {
    let m = colors();
    let head = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(ty::ROW_TITLE).color(m.fg))
                .child(text(hint).font(ty::LABEL).color(m.fg_muted).wrap().w_full()),
        )
        .children(trailing);
    col()
        .key(key.to_owned())
        .w_full()
        .gap(12.0)
        .child(head)
        .child(content)
}

/// The bordered card rows sit in, a hairline between each.
fn card(rows: Vec<El>) -> El {
    let m = colors();
    let mut body = col()
        .w_full()
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border);
    for (i, r) in rows.into_iter().enumerate() {
        body = body.child(if i == 0 {
            r
        } else {
            r.border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        });
    }
    body
}

/// A muted line standing in for an empty card.
fn empty_row(key: &str, message: &str) -> El {
    row().key(key.to_owned()).w_full().px(16.0).py(14.0).child(
        text(message)
            .font(ty::LABEL)
            .color(colors().fg_muted)
            .wrap()
            .w_full(),
    )
}

fn rule_row(s: &State, rule: &crate::automations::Rule, k: &Kit) -> El {
    let m = colors();
    let key = format!("automations/rule/{}", rule.id);
    let (on, id) = (rule.enabled, rule.id.clone());
    let (edit_id, delete_id) = (rule.id.clone(), rule.id.clone());
    let name = if rule.name.is_empty() {
        "Untitled automation".to_owned()
    } else {
        rule.name.clone()
    };
    let toggle = Switch::new(on)
        .label(format!("Run {name}"))
        .hide_label()
        .on_toggle_tx(move |s: &mut State, tx: &mut Tx| set_enabled(s, &id, !on, tx))
        .build(k)
        .key(format!("{key}/switch"));
    let status = if on {
        ("On", m.fg_muted)
    } else {
        ("Off", m.fg_faint)
    };
    row()
        .key(key.clone())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(14.0)
        .center_y()
        .child(toggle)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .min_w(0.0)
                        .child(
                            text(name)
                                .font(ty::LABEL_MEDIUM)
                                .color(m.fg)
                                .truncate()
                                .shrink()
                                .min_w(0.0),
                        )
                        .child(ui::meta_dot())
                        .child(
                            text(status.0)
                                .font(ty::META)
                                .color(status.1)
                                .key(format!("{key}/status")),
                        ),
                )
                .child(
                    text(describe::summary(rule, connector_name(s)))
                        .key(format!("{key}/summary"))
                        .font(ty::META)
                        .color(m.fg_muted)
                        .truncate(),
                ),
        )
        .child(
            Button::new("Edit")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| editor::open(s, Some(&edit_id), tx))
                .build(k)
                .key(format!("{key}/edit")),
        )
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| ui_mut(s).deleting = Some(delete_id.clone()))
                .build(k)
                .key(format!("{key}/delete")),
        )
}

fn rules(s: &State, repo: &str, k: &Kit) -> El {
    let list = &engine::rules(s).rules;
    let rows = if list.is_empty() {
        vec![empty_row(
            "automations/rules/empty",
            "No automations yet. Make one to start a Guided review or an AI review when a pull request changes.",
        )]
    } else {
        list.iter().map(|r| rule_row(s, r, k)).collect()
    };
    let new = Button::new("New automation")
        .icon(&icons::PLUS)
        .on_press(|s: &mut State, tx: &mut Tx| editor::open(s, None, tx));
    // With no rules yet, making one is the page's next action.
    let new = ui::primary_when_actionable(new, list.is_empty(), k).key("automations/new");
    section(
        "automations/rules",
        "Automations",
        &format!(
            "When something happens to a pull request in {repo} and every condition holds, Slice runs the actions. \
             Rules start off and run only while Slice is open."
        ),
        Some(new),
        card(rows),
    )
}

fn sensitive(s: &State, k: &Kit) -> El {
    let m = colors();
    let saved = &engine::rules(s).sensitive;
    let lines = sensitive_lines(s);
    let dirty = &lines != saved;
    let defaults = risk::defaults();
    let area = TextArea::new(&ui(s).sensitive)
        .label("Sensitive paths")
        .placeholder("**/auth/**")
        .spellcheck(false)
        .width(None)
        .rows(4)
        .on_edit(|s: &mut State| &mut ui_mut(s).sensitive)
        .build(k)
        .key("automations/sensitive/input");
    let reset = Button::new("Reset to defaults")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(saved == &defaults && !dirty)
        .on_press(|s: &mut State, tx: &mut Tx| save_sensitive(s, risk::defaults(), tx))
        .build(k)
        .key("automations/sensitive/reset");
    let apply = Button::new("Save paths")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(!dirty)
        .on_press(|s: &mut State, tx: &mut Tx| {
            let globs = sensitive_lines(s);
            save_sensitive(s, globs, tx)
        })
        .build(k)
        .key("automations/sensitive/save");
    let body = col()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .child(area)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("One glob per line, like **/auth/**.")
                        .font(ty::META)
                        .color(m.fg_muted)
                        .shrink()
                        .min_w(0.0),
                )
                .child(spacer())
                .child(reset)
                .child(apply),
        );
    let path = slice_core::rules::SETTINGS_PATH;
    let hint = match crate::merge_queue::queue(s).and_then(|q| q.settings.as_ref()) {
        Some(slice_core::rules::SettingsFile::Settings(_)) => format!(
            "Not in use: the repository's {path} sets the sensitive paths. Your personal rules, Automations and AI \
             review fall back to these if the file goes."
        ),
        Some(slice_core::rules::SettingsFile::Broken(_)) => format!(
            "Not in use: Slice can’t read the repository's {path}, so everything uses Slice’s built-in sensitive \
             paths until it is fixed."
        ),
        _ => format!(
            "A pull request that changes a matching file is Full risk. Your personal rules, Automations and AI \
             review use these until the repository has {path}; shared rules use Slice’s built-in list, as the merge \
             App does."
        ),
    };
    section(
        "automations/sensitive",
        "Sensitive paths on this device",
        &hint,
        None,
        card(vec![body]),
    )
}

/// Asks before deleting a rule.
fn delete_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(id) = &ui(s).deleting else { return };
    let name = engine::rules(s)
        .rules
        .iter()
        .find(|r| &r.id == id)
        .map_or_else(String::new, |r| r.name.clone());
    ui::confirm_dialog(
        "automations/delete",
        "Delete automation?",
        "Delete",
        ui::ConfirmTone::Danger,
    )
    .description(format!(
        "“{name}” stops running and is removed. Its runs stay in the run log."
    ))
    .on_confirm(delete)
    .build(|s| ui_mut(s).deleting = None, k, layer);
}

/// Without a connected inbox there is nothing to automate yet.
fn disconnected(k: &Kit) -> El {
    col().key("automations").w_full().h_full().min_h(0.0).min_w(0.0).child(ui::empty_state(
        "automations/disconnected",
        ui::EmptyKind::Detail,
        &icons::SPARKLES,
        "Connect the pull request inbox",
        "Automations start Guided reviews and AI reviews on a connected GitHub repository. Open Pull requests and connect GitHub to set them up.",
        Some(
            Button::new("Open pull requests")
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.navigate(Route::PullRequests(PrFilter::All));
                    super::filter(s, PrFilter::All, tx);
                })
                .build(k)
                .key("automations/open-prs"),
        ),
    ))
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let Some(live) = &s.github.live else {
        return disconnected(k);
    };
    editor::dialog(s, k, layer);
    merge::dialogs(s, k, layer);
    delete_dialog(s, k, layer);
    let m = colors();
    let content = col()
        .w_full()
        .max_w(880.0)
        .gap(32.0)
        .child(merge::section_view(s, k))
        .child(review::section_view(s, k))
        .child(rules(s, &live.repo.name, k))
        .child(log::view(s, k))
        .child(sensitive(s, k));
    col()
        .key("automations")
        .on_layout(|s: &mut State, rect: [f32; 4]| ui_mut(s).height = rect[3])
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .fill(m.bg)
        .child(super::controls::toolbar(s, k))
        .child(crate::views::sidebar::collaboration_tabs(s))
        .child(
            col()
                .key("automations/page")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .items_center()
                .px(28.0)
                .py(28.0)
                .child(content),
        )
}
