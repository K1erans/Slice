//! Settings → Connectors: the reviewer's own commands that review feedback can be sent to.
//! Add one from a template or from scratch, edit its name, command, mode and session, and see
//! what was last sent to it. A command that can't be sent says why under it. Every change is
//! saved at once in `<config>/connectors.json` ([`crate::connectors`]).

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Field, Kit, SegmentedControl,
    TextInput,
};
use slice_core::harness::Harness;

use super::{group, page_title, setting_block, setting_row};
use crate::connectors::{self, Connector, Mode, Outcome, TEMPLATES, check, harness_name};
use crate::state::*;
use crate::theme::{colors, size, ty};

/// The connector being edited and its text fields (applied as you type).
#[derive(Default)]
pub struct ConnectorsUi {
    pub editing: Option<String>,
    pub name: TextEdit,
    pub command: TextEdit,
    /// Saving the connectors failed: why.
    pub error: Option<String>,
}

const MODES: [Mode; 2] = [Mode::Terminal, Mode::Background];
const SESSIONS: [Option<Harness>; 3] = [None, Some(Harness::Claude), Some(Harness::Codex)];

// ---------------------------------------------------------------------------
// Actions

fn saved(s: &mut State, result: Result<(), String>) {
    s.settings_ui.connectors.error = result.err();
}

/// Opens connector `id` in the editor.
pub fn edit(s: &mut State, id: &str) {
    let Some(c) = s.connectors.get(id) else {
        return;
    };
    let ui = &mut s.settings_ui.connectors;
    ui.name = TextEdit::new(&c.name);
    ui.command = TextEdit::new(&c.command);
    ui.editing = Some(id.to_owned());
}

/// Adds template `i` (past the templates: an empty custom connector) and opens it.
pub fn add(s: &mut State, i: usize) {
    let c = Connector::from_template(i);
    let id = c.id.clone();
    let result = s.connectors.add(c);
    saved(s, result);
    edit(s, &id);
}

pub fn delete(s: &mut State, id: &str) {
    let result = s.connectors.remove(id);
    saved(s, result);
    if s.settings_ui.connectors.editing.as_deref() == Some(id) {
        s.settings_ui.connectors.editing = None;
    }
}

fn change(s: &mut State, f: impl FnOnce(&mut Connector)) {
    let Some(id) = s.settings_ui.connectors.editing.clone() else {
        return;
    };
    let result = s.connectors.edit(&id, f);
    saved(s, result);
}

fn apply_name(s: &mut State, _: &mut Tx) {
    let name = s.settings_ui.connectors.name.text.trim().to_owned();
    change(s, |c| c.name = name);
}

fn apply_command(s: &mut State, _: &mut Tx) {
    let command = s.settings_ui.connectors.command.text.clone();
    change(s, |c| c.command = command);
}

// ---------------------------------------------------------------------------
// View

/// "Claude Code session" for a connector's line.
fn summary(c: &Connector) -> String {
    let session = c
        .session
        .map(|h| format!(" · {} session", harness_name(h)))
        .unwrap_or_default();
    format!("{}{session}", c.mode.label())
}

/// One connector: name and mode, its command in mono, and why it can't send when it can't.
fn connector_row(c: &Connector, editing: bool, k: &Kit) -> El {
    let m = colors();
    let key = format!("settings/connectors/{}", c.id);
    let (id, id2) = (c.id.clone(), c.id.clone());
    let mut info = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text(if c.name.is_empty() {
                        "Untitled".to_owned()
                    } else {
                        c.name.clone()
                    })
                    .font(ty::LABEL_MEDIUM)
                    .color(m.fg),
                )
                .child(
                    Badge::new(summary(c))
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        )
        .child(
            text(c.command.clone())
                .font(ty::META_MONO)
                .color(m.fg_muted)
                .truncate(),
        );
    if let Err(e) = check(c) {
        info = info.child(
            text(e)
                .key(format!("{key}/error"))
                .font(ty::LABEL)
                .color(m.danger)
                .wrap()
                .w_full(),
        );
    }
    let buttons = row()
        .gap(4.0)
        .child(
            Button::new(if editing { "Editing" } else { "Edit" })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(editing)
                .on_press(move |s: &mut State| edit(s, &id))
                .build(k)
                .key(format!("{key}/edit")),
        )
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| delete(s, &id2))
                .build(k)
                .key(format!("{key}/delete")),
        );
    row()
        .key(key)
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(info)
        .child(buttons)
}

fn list(s: &State, k: &Kit) -> El {
    let m = colors();
    let editing = s.settings_ui.connectors.editing.as_deref();
    let rows: Vec<El> = if s.connectors.list.is_empty() {
        vec![
            row()
                .key("settings/connectors/empty")
                .w_full()
                .px(16.0)
                .py(14.0)
                .child(
                    text("No connectors yet. Add one from a template below.")
                        .font(ty::LABEL)
                        .color(m.fg_muted),
                ),
        ]
    } else {
        let mut rows = Vec::new();
        for c in &s.connectors.list {
            let open = editing == Some(c.id.as_str());
            rows.push(connector_row(c, open, k));
            if open {
                rows.extend(editor(s, c, k));
            }
        }
        rows
    };
    group("settings/connectors/list", "Your connectors", rows)
}

fn templates(k: &Kit) -> El {
    let m = colors();
    let mut rows: Vec<El> = TEMPLATES
        .iter()
        .enumerate()
        .map(|(i, (name, command, mode, _))| {
            let add_button = Button::new("Add")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| add(s, i))
                .build(k)
                .key(format!("settings/connectors/template/{i}"));
            row()
                .key(format!("settings/connectors/template-row/{i}"))
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(16.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(*name).font(ty::LABEL_MEDIUM).color(m.fg))
                        .child(
                            text(format!("{} · {command}", mode.label()))
                                .font(ty::META_MONO)
                                .color(m.fg_muted)
                                .truncate(),
                        ),
                )
                .child(add_button)
        })
        .collect();
    rows.push(setting_row(
        "settings/connectors/template-row/custom",
        "Your own command",
        None,
        Some("Any program, with placeholders for the feedback and where it's from."),
        Button::new("Add")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| add(s, TEMPLATES.len()))
            .build(k)
            .key("settings/connectors/template/custom"),
    ));
    group("settings/connectors/templates", "Add a connector", rows)
}

const PLACEHOLDERS: &str = "{prompt} the feedback as Markdown · {repo} the repository folder · {branch} · {pr} the pull request number · {session} the newest session of the tool you choose. Without {prompt} the feedback goes on stdin.";

/// The rows that edit `c`, under its row in the list.
fn editor(s: &State, c: &Connector, k: &Kit) -> Vec<El> {
    let ui = &s.settings_ui.connectors;
    let name = TextInput::new(&ui.name)
        .label("Name")
        .placeholder("T3 Code")
        .width(Some(260.0))
        .on_edit(|s: &mut State| &mut s.settings_ui.connectors.name)
        .on_change(apply_name)
        .build(k)
        .key("settings/connectors/name");
    let problem = check(c).err();
    let command = Field::new()
        .control(
            TextInput::new(&ui.command)
                .label("Command")
                .placeholder("tool --flag {prompt}")
                .text_style(ty::MONO)
                .spellcheck(false)
                .width(None)
                .invalid(problem.is_some())
                .on_edit(|s: &mut State| &mut s.settings_ui.connectors.command)
                .on_change(apply_command)
                .build(k)
                .key("settings/connectors/command"),
        )
        .error_opt(problem)
        .build(k)
        .key("settings/connectors/command-field");
    let mode = SegmentedControl::new(
        &["Terminal", "Background"],
        MODES.iter().position(|&m| m == c.mode),
    )
    .label("Mode")
    .fit()
    .on_pick(|s: &mut State, i: usize, _: &mut Tx| change(s, |c| c.mode = MODES[i]))
    .build(k)
    .key("settings/connectors/mode");
    let session = SegmentedControl::new(
        &["None", "Claude Code", "Codex"],
        SESSIONS.iter().position(|&h| h == c.session),
    )
    .label("Session")
    .fit()
    .on_pick(|s: &mut State, i: usize, _: &mut Tx| change(s, |c| c.session = SESSIONS[i]))
    .build(k)
    .key("settings/connectors/session");
    let mode_help = match c.mode {
        Mode::Terminal => "Opens your terminal on the command, on the repository's computer.",
        Mode::Background => "Runs the command out of sight and keeps its output in the send log.",
    };
    let done = row().w_full().justify_end().child(
        Button::new("Done")
            .variant(ButtonVariant::Neutral)
            .on_press(|s: &mut State| s.settings_ui.connectors.editing = None)
            .build(k)
            .key("settings/connectors/done"),
    );
    let mut rows = vec![
        setting_row("settings/connectors/name-row", "Name", None, None, name)
            .key("settings/connectors/editor"),
        setting_block(
            "settings/connectors/command-row",
            "Command",
            None,
            Some(PLACEHOLDERS),
            command,
        ),
        setting_row(
            "settings/connectors/mode-row",
            "Mode",
            None,
            Some(mode_help),
            mode,
        ),
        setting_row(
            "settings/connectors/session-row",
            "Session",
            None,
            Some("Whose newest session in the repository {session} names."),
            session,
        ),
    ];
    rows.extend(log(s, c));
    rows.push(col().w_full().px(16.0).py(12.0).child(done));
    rows
}

/// What was last sent to `c`, newest first.
fn log(s: &State, c: &Connector) -> Option<El> {
    let m = colors();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let rows: Vec<El> = s
        .connectors
        .log
        .of(&c.id)
        .take(5)
        .enumerate()
        .map(|(i, e)| {
            let n = e.keys.len();
            let items = if n == 1 {
                "1 item".to_owned()
            } else {
                format!("{n} items")
            };
            let ago = crate::views::review::dialogs::posted::ago(now.saturating_sub(e.at) as f64);
            let (what, color, detail) = match &e.outcome {
                Outcome::Sent { output } => (
                    "Sent",
                    m.fg,
                    Some(output.stdout.trim().to_owned()).filter(|o| !o.is_empty()),
                ),
                Outcome::Opened => ("Opened in a terminal", m.fg, None),
                Outcome::Failed { reason, .. } => ("Failed", m.danger, Some(reason.clone())),
            };
            col()
                .key(format!("settings/connectors/log/{i}"))
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(text(what).font(ty::LABEL_MEDIUM).color(color))
                        .child(crate::ui::meta_dot())
                        .child(
                            text(format!("{items} · {ago}"))
                                .font(ty::META)
                                .color(m.fg_muted),
                        ),
                )
                .children(detail.map(|d| {
                    let shown: String = d.lines().take(3).collect::<Vec<_>>().join("\n");
                    text(clean(&shown))
                        .font(ty::META_MONO)
                        .color(m.fg_muted)
                        .wrap()
                        .w_full()
                }))
        })
        .collect();
    (!rows.is_empty()).then(|| {
        col()
            .key("settings/connectors/log")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(8.0)
            .child(text("Send log").font(ty::LABEL_MEDIUM).color(m.fg))
            .child(
                col()
                    .w_full()
                    .radius(size::RADIUS_MD)
                    .border(1.0, m.border)
                    .children(rows),
            )
    })
}

/// Tool output is untrusted: no control or invisible characters on screen.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| !(c.is_control() && c != '\n' && c != '\t') && !slice_core::job::invisible(c))
        .collect()
}

pub fn view(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut page = col()
        .w_full()
        .gap(28.0)
        .child(page_title("Connectors", "Send review feedback to your own tools. A connector runs your command with the feedback in it, on the computer that has the repository."));
    if let Some(e) = &s.settings_ui.connectors.error {
        page = page.child(
            text(e.clone())
                .key("settings/connectors/save-error")
                .font(ty::LABEL)
                .color(m.danger)
                .wrap()
                .w_full(),
        );
    }
    page.child(list(s, k)).child(templates(k)).child(
        row()
            .w_full()
            .child(text("Sent feedback is kept in a log for each connector, so the same comment isn't sent to the same place twice without asking.").font(ty::LABEL).color(m.fg_muted).wrap().w_full()),
    )
}

// ---------------------------------------------------------------------------
// Scenes

/// Claude Code and T3 Code from the templates, and a custom command with an unclosed quote.
/// `editing`: Claude Code open in the editor, with two sends in its log.
pub fn scene(s: &mut State, editing: bool) {
    let mut claude = Connector::from_template(0);
    claude.id = "claude".into();
    let mut t3 = Connector::from_template(2);
    t3.id = "t3".into();
    let broken = Connector {
        id: "notes".into(),
        name: "Notes".into(),
        command: "notes add 'review {prompt}".into(),
        mode: Mode::Background,
        session: None,
    };
    s.connectors.list = vec![claude, t3, broken];
    if editing {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let entry = |at: u64, outcome: Outcome| connectors::Entry {
            connector: "claude".into(),
            command: String::new(),
            keys: vec!["a".into(), "b".into()],
            scope: String::new(),
            at,
            outcome,
        };
        s.connectors.log.record(entry(
            now - 3 * 3600,
            Outcome::Failed {
                reason: "No Claude Code session was found in this repository.".into(),
                output: None,
            },
        ));
        s.connectors.log.record(entry(now - 240, Outcome::Opened));
        edit(s, "claude");
    }
}
