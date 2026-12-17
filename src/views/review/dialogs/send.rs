//! "Send feedback": pick a connector, see exactly the Markdown it gets, and send. Then it says
//! whether the feedback was sent, opened in a terminal, or failed, with the reason and output.
//! Feedback already sent to the picked connector is never sent there again without asking.
//!
//! The flow lives in `crate::connectors` (`State::connectors.send`); this draws it.

use rune::{El, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, Dialog, Kit, RadioGroup, RadioItem, RadioSurface, Spinner,
};

use crate::connectors::{self, Outcome, Phase, Send, check, harness_name};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};

thread_local! {
    /// The open review's comments can go to a connector, for the frame being built. Comment
    /// cards are drawn without the state, so the review header sets it first, as
    /// [`super::posted::begin_frame`] does for posted marks.
    static SENDABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Set for this frame whether a chapter's comments can be sent: a real review with a
/// repository to send from.
pub fn begin_frame(s: &State) {
    let real = s.review.as_ref().filter(|r| r.real.is_some());
    SENDABLE.with(|f| f.set(real.is_some_and(|r| connectors::place_of(s, &r.target).is_some())));
}

/// A chapter comment card offers "Send to…" this frame.
pub fn sendable() -> bool {
    SENDABLE.with(|f| f.get())
}

/// "Send to…" on chapter comment `id`: that chapter's comments, all of them.
pub fn send_chapter_of(s: &mut State, id: u64) {
    let section = s
        .review
        .as_ref()
        .and_then(|r| r.section_comments.iter().find(|c| c.id == id))
        .map(|c| c.section);
    if let Some(f) = section.and_then(|section| connectors::chapter_feedback(s, section)) {
        connectors::open_send(s, f);
    }
}

/// Height of the Markdown preview and of an output box.
const PREVIEW_H: f32 = 132.0;

/// A box of mono text that scrolls: the preview, or a command's output.
fn text_box(key: &str, body: &str, h: f32) -> El {
    let m = colors();
    col()
        .key(key.to_owned())
        .w_full()
        .h(h)
        .padding(12.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .scroll(rune::ScrollSpec::default())
        .child(
            text(body.to_owned())
                .font(ty::MONO)
                .color(m.fg)
                .wrap()
                .w_full(),
        )
}

/// "Terminal · resumes your newest Claude Code session" and the like.
fn describe(c: &connectors::Connector) -> String {
    let session = c
        .session
        .map(|h| format!(" · {} session", harness_name(h)))
        .unwrap_or_default();
    format!("{}{session} · {}", c.mode.label(), c.command)
}

fn picker(s: &State, x: &Send, k: &Kit) -> El {
    let c = &s.connectors;
    let mut group = RadioGroup::new()
        .label("Connector")
        .surface(RadioSurface::Layer1);
    for k_ in &c.list {
        let id = k_.id.clone();
        let mut description = describe(k_);
        if let Err(e) = check(k_) {
            description = e;
        }
        group = group.item(
            RadioItem::new(k_.name.clone(), x.connector.as_deref() == Some(&k_.id))
                .description(description)
                .on_select(move |s: &mut State| connectors::pick(s, &id)),
        );
    }
    group.build(k).key("review/send/connectors")
}

/// No connectors yet: say where to add one.
fn none_yet(k: &Kit) -> El {
    col()
        .key("review/send/none")
        .w_full()
        .gap(12.0)
        .child(
            Callout::info()
                .title("No connectors yet")
                .description("A connector is a command of yours, such as resuming a Claude Code session or starting a T3 Code thread. Add one in Settings.")
                .build(k),
        )
        .child(
            row().child(
                Button::new("Add a connector")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut State| {
                        s.connectors.send = None;
                        crate::views::settings::open(s, SettingsTab::Connectors);
                    })
                    .build(k)
                    .key("review/send/add"),
            ),
        )
}

/// What happened, and the output a background command left.
fn done(name: &str, outcome: &Outcome, k: &Kit) -> El {
    let mut out = col().key("review/send/done").w_full().gap(12.0);
    let (callout, output) = match outcome {
        Outcome::Sent { output } => (
            Callout::success().title(format!("Sent to {name}")),
            Some(output),
        ),
        Outcome::Opened => (
            Callout::success()
                .title(format!("Opened {name} in a terminal"))
                .description("Your feedback is in the command it runs."),
            None,
        ),
        Outcome::Failed { reason, output } => (
            Callout::danger()
                .title(format!("Couldn't send to {name}"))
                .description(reason.clone()),
            output.as_ref(),
        ),
    };
    out = out.child(callout.build(k).key("review/send/outcome"));
    if let Some(o) = output.filter(|o| !o.is_empty()) {
        let body = [o.stdout.trim(), o.stderr.trim()]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        out = out
            .child(text("Output").font(ty::LABEL_MEDIUM).color(colors().fg))
            .child(text_box("review/send/output", &clean(&body), PREVIEW_H));
    }
    out
}

/// Tool output is untrusted: no control or invisible characters on screen.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| !(c.is_control() && c != '\n' && c != '\t') && !slice_core::job::invisible(c))
        .collect()
}

pub fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(x) = s.connectors.send.as_ref() else {
        return;
    };
    let m = colors();
    let sending = matches!(x.phase, Phase::Sending { .. });
    let picked = x.connector.as_deref().and_then(|id| s.connectors.get(id));
    let n = x.feedback.items.len();
    let items = if n == 1 {
        "1 item".to_owned()
    } else {
        format!("{n} items")
    };

    let body = match &x.phase {
        Phase::Done { name, outcome } => done(name, outcome, k),
        _ if s.connectors.list.is_empty() => none_yet(k),
        phase => {
            let mut body = col().w_full().gap(16.0).child(picker(s, x, k)).child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(text("What is sent").font(ty::LABEL_MEDIUM).color(m.fg))
                    .child(text_box("review/send/preview", &x.markdown, PREVIEW_H)),
            );
            let note = match (phase, picked) {
                (Phase::Confirm { already }, Some(c)) => {
                    let which = if *already == n {
                        "This feedback".to_owned()
                    } else {
                        format!("{already} of these {n} items")
                    };
                    Some(
                        Callout::warning()
                            .title(format!("Already sent to {}", c.name))
                            .description(format!(
                                "{which} went there before. Send again to send it anyway."
                            )),
                    )
                }
                _ => None,
            };
            if let Some(note) = note {
                body = body.child(note.build(k).key("review/send/note"));
            }
            body
        }
    };

    let mut footer = row().w_full().gap(8.0).items_center();
    if sending {
        footer = footer
            .child(Spinner::new().size(16.0).color(m.fg_muted).build(k))
            .child(text("Sending…").font(ty::LABEL).color(m.fg_muted));
    }
    footer = footer.child(spacer());
    match &x.phase {
        Phase::Done { .. } => {
            footer = footer.child(
                Button::new("Close")
                    .variant(ButtonVariant::Neutral)
                    .on_press(connectors::close)
                    .build(k)
                    .key("review/send/close"),
            );
        }
        phase => {
            footer = footer.child(
                Button::new(if sending { "Stop" } else { "Cancel" })
                    .variant(ButtonVariant::Ghost)
                    .on_press(connectors::cancel)
                    .build(k)
                    .key("review/send/cancel"),
            );
            let ready = picked.is_some_and(|c| check(c).is_ok()) && !sending;
            let (label, press): (String, fn(&mut State)) = match phase {
                Phase::Confirm { .. } => ("Send again".into(), connectors::send_again),
                _ => (
                    picked.map_or_else(|| "Send".into(), |c| format!("Send to {}", c.name)),
                    connectors::send,
                ),
            };
            if !s.connectors.list.is_empty() {
                let button = Button::new(label)
                    .icon(&icons::SEND)
                    .disabled(!ready)
                    .on_press(press);
                footer = footer.child(
                    crate::ui::primary_when_actionable(button, ready, k).key("review/send/send"),
                );
            }
        }
    }

    Dialog::new("review/send", "Send feedback")
        .description(format!("{items} from {}.", x.feedback.target))
        .width(600.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .open(true)
        .close_disabled(sending)
        .click_outside(!sending)
        .on_close(connectors::close)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

// ---------------------------------------------------------------------------
// Scenes (`app::SCENES`, PR tools block)

/// A connected pull request's real guide with three unsent comments, the connectors of
/// Settings → Connectors, and the Send dialog open on T3 Code.
pub fn scene_send(s: &mut State) {
    use crate::guide::{GlobalComment, LineComment, SectionComment, Severity, Side};
    crate::views::review::job::scene_pr_ready(s);
    crate::views::settings::scene_connector_list(s);
    if let Some(r) = s.review.as_mut() {
        let file = r.files.first().map(|f| f.path.clone()).unwrap_or_default();
        r.line_comments.push(LineComment {
            id: 1,
            file,
            side: Side::Additions,
            start: 30,
            end: 32,
            text: "Refunds can take longer than 5 s on big batches; give them their own timeout."
                .into(),
            severity: Severity::ShouldFix,
            from_last_round: false,
        });
        r.section_comments.push(SectionComment {
            id: 2,
            section: 0,
            text: "Say what happens to refunds in flight during the deploy.".into(),
            severity: Severity::Blocking,
        });
        r.global_comments.push(GlobalComment {
            id: 3,
            text: "Nice move overall. The ledger is the right source of truth.".into(),
            severity: Severity::Nit,
        });
    }
    if let Some(f) = connectors::review_feedback(s) {
        connectors::open_send(s, f);
        connectors::pick(s, "t3");
    }
}

/// The same feedback went to T3 Code before: the dialog asks first.
pub fn scene_send_again(s: &mut State) {
    scene_send(s);
    let keys = s
        .connectors
        .send
        .as_ref()
        .map(|x| x.feedback.items.iter().map(|i| i.key.clone()).collect())
        .unwrap_or_default();
    s.connectors.log.record(connectors::Entry {
        command: String::new(),
        connector: "t3".into(),
        scope: String::new(),
        keys,
        at: 0,
        outcome: Outcome::Opened,
    });
    connectors::send(s);
}

/// T3 Code ran and failed: the reason and its output.
pub fn scene_send_failed(s: &mut State) {
    scene_send(s);
    if let Some(x) = s.connectors.send.as_mut() {
        x.phase = Phase::Done {
            name: "T3 Code".into(),
            outcome: Outcome::Failed {
                reason: "wino exited with code 2.".into(),
                output: Some(connectors::Output {
                    code: Some(2),
                    stdout: String::new(),
                    stderr: "error: no T3 Code server is running. Start it with `wino serve`."
                        .into(),
                }),
            },
        };
    }
}
