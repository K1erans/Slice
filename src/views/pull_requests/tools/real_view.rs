//! The review tools panel of a real target: the method list, each AI tool's summary card,
//! running page, error and results, Ask AI, and the review page that holds the panel for local
//! changes and a branch.
use rune_kit::{Callout, Spinner, TextArea};

use super::real::{self, Change, Panel, Phase};
use super::*;
use crate::ai::{Outcome, Tool};
use crate::guide::ReviewTarget;
use crate::theme::primary_kit;
use crate::views::review::job;
use crate::views::review::shell_pages::{self, Aim, approx_size, fact, minutes};

const TOOLS: Aim = Aim {
    key: "tools",
    to: "run the review tools",
    there: "run the review tools there",
    diff: false,
};

/// File rows a summary card lists before "and n more"; progress lines on the running page.
const FILE_ROWS: usize = 8;

fn methods(target: &ReviewTarget) -> Vec<(Method, &'static rune::Icon)> {
    let mut out = vec![
        (Method::Ai, &icons::SPARKLES),
        (Method::Custom, &icons::LIST_CHECKS),
        (Method::Tour, &icons::BOOK_OPEN),
        (Method::Ask, &icons::MESSAGE_SQUARE),
        (Method::Semantic, &icons::FILE_DIFF),
        (Method::Commits, &icons::HISTORY),
    ];
    // A stack is made of pull requests.
    if matches!(target, ReviewTarget::PullRequest(_)) {
        out.push((Method::Stack, &icons::GIT_BRANCH));
    }
    out
}

/// The method list, under `header`.
pub(super) fn navigation(s: &State, target: &ReviewTarget, header: El, k: &Kit) -> El {
    let m = colors();
    let Some(p) = real::panel(s, target) else {
        return col().w(260.0).h_full().fill(m.pane);
    };
    let mut list = ui::list_body("tools/methods", "Review tools").pt(6.0);
    for (method, icon) in methods(target) {
        if matches!(method, Method::Ai | Method::Semantic) {
            list = list.child(row().px(10.0).h(34.0).center_y().child(ui::eyebrow(
                if method == Method::Ai {
                    "Review methods"
                } else {
                    "Explore changes"
                },
            )));
        }
        let selected = p.method == method;
        let button = row()
            .w_full()
            .px(10.0)
            .h(40.0)
            .center_y()
            .gap(10.0)
            .key(format!("tools/method/{}", method.id()))
            .label(method.label())
            .child(ui::icon(icon, if selected { m.fg } else { m.fg_muted }))
            .child(
                text(method.label())
                    .font(if selected {
                        ty::LABEL_SEMIBOLD
                    } else {
                        ty::LABEL_MEDIUM
                    })
                    .color(m.fg),
            )
            .child(spacer())
            .children(ui::count_chip(p.count(method)));
        let t = target.clone();
        list = list.child(
            ui::pages_list_option(button, k, selected)
                .press_on_return()
                .on_press(move |s: &mut State, tx: &mut Tx| real::choose(s, &t, method, tx)),
        );
    }
    col()
        .w(260.0)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(header)
        .child(list)
}

/// What the scrolling body shows, for its scroll key.
pub(super) fn body_key(p: &Panel) -> String {
    let slot = real::tool_of(p.method)
        .filter(|t| *t != Tool::Ask)
        .map(|t| p.slot(t));
    format!("real-{}-{}", p.method.id(), slot.map_or(0, |s| s.stop))
}

/// The body of the chosen method.
pub(super) fn body(s: &State, target: &ReviewTarget, k: &Kit) -> El {
    let Some(p) = real::panel(s, target) else {
        return hint("Reading the change…");
    };
    match p.method {
        Method::Commits | Method::Stack => {
            super::history::view(s, target, p.method == Method::Stack, k)
        }
        Method::Ask => ask(s, p, k),
        method => {
            let tool = real::tool_of(method).expect("an AI tool");
            match &p.change {
                Change::Unread | Change::Reading(_) => reading(tool, k),
                // Try again only reads the change: Run on the summary card still starts the tool.
                Change::Failed(e) => {
                    failure(p, tool, "The change could not be read", e.clone(), false, k)
                }
                Change::Ready(_) => tool_page(s, p, tool, k),
            }
        }
    }
}

fn reading(tool: Tool, k: &Kit) -> El {
    col()
        .key("tools/reading")
        .w_full()
        .gap(12.0)
        .child(title(tool.name()))
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(16.0).color(colors().fg_muted).build(k))
                .child(hint("Reading the change…")),
        )
}

fn tool_page(s: &State, p: &Panel, tool: Tool, k: &Kit) -> El {
    let slot = p.slot(tool);
    match &slot.phase {
        Phase::Running(r) => running(p, tool, r, k),
        Phase::Failed(message) => failure(
            p,
            tool,
            &format!("{} could not finish", tool.name()),
            message.clone(),
            true,
            k,
        ),
        Phase::Idle => match p.result(tool) {
            Some((outcome, old)) if !slot.summary => match outcome {
                Outcome::Report(r) => results::findings(s, p, tool, r, old, k),
                Outcome::Tour(stops) => results::tour(p, stops, old, k),
                Outcome::Semantic(changes) => results::semantic(s, p, changes, old, k),
            },
            _ => summary(s, p, tool, k),
        },
    }
}

// ---------------------------------------------------------------------------
// Summary card

/// "this computer", "devbox".
fn place_name(place: &str) -> String {
    if place == job::HERE {
        "this computer".into()
    } else {
        place.to_owned()
    }
}

fn what_it_does(tool: Tool) -> &'static str {
    match tool {
        Tool::Review => {
            "reviews it in specialist passes, then a judge keeps the findings that hold up"
        }
        Tool::Custom => "checks it against your rules",
        Tool::Tour => "writes a tour of it, stop by stop",
        Tool::Semantic => "lists the behaviour that changed",
        Tool::Ask => "answers your questions",
    }
}

/// Exactly what Run will send, where it runs, and Run.
fn summary(s: &State, p: &Panel, tool: Tool, k: &Kit) -> El {
    let m = colors();
    let slot = p.slot(tool);
    let Some(plan) = &slot.plan else {
        return reading(tool, k);
    };
    let o = &plan.outgoing;
    let target = p.target.clone();
    let rules_missing = tool == Tool::Custom && plan.rules.is_empty();
    let detail = format!(
        "{} reads the change on {}, read-only, and {}. Nothing is sent until you start.",
        o.harness.name(),
        place_name(&o.place),
        what_it_does(tool)
    );
    let blocked = real::blocked(s, p);
    let busy = busy(p);
    let t = target.clone();
    let mut run = Button::new(if plan.previous.is_some() {
        "Run again"
    } else {
        "Run"
    })
    .icon(&icons::SPARKLES)
    .variant(ButtonVariant::Contrast)
    .disabled(rules_missing || busy.is_some())
    .on_press(move |s: &mut State, tx: &mut Tx| real::run(s, &t, tool, tx));
    if let Some(why) = &busy {
        run = run.help(why.clone());
    }
    let run = run.build(&primary_kit(k)).key("tools/run");
    let t = target.clone();
    let mut head = actions().child(title(tool.name())).child(spacer());
    if p.result(tool).is_some() {
        head = head.child(
            Button::new("Show results")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| real::show_results(s, &t, tool))
                .build(k)
                .key("tools/results"),
        );
    }
    let mut content = col()
        .key("tools/summary")
        .w_full()
        .gap(14.0)
        .child(head)
        .child(text("What will be sent").font(ty::ROW_TITLE).color(m.fg))
        .child(hint(detail));
    if tool == Tool::Custom {
        content = content.child(rules(p, k));
    }
    content = match &blocked {
        None => content.child(
            actions()
                .child(run)
                .children(busy.map(|why| hint(why).key("tools/busy")))
                .children(rules_missing.then(|| hint("Add a rule to run Custom review."))),
        ),
        Some(b) => content.child(shell_pages::blocked(s, b, &TOOLS, k)),
    };
    let effort = o
        .effort
        .as_deref()
        .map_or("default effort".to_owned(), |e| format!("{e} effort"));
    let mut also: Vec<String> = Vec::new();
    if o.pr_text {
        also.push("Pull request title and description".into());
    }
    if o.glossary {
        also.push("Glossary".into());
    }
    if o.instructions {
        also.push(if tool == Tool::Custom {
            "Your rules".into()
        } else {
            "Standing instructions".into()
        });
    }
    if let Some(plan) = &o.plan {
        also.push(format!(
            "Your plan ({} session, {} messages)",
            plan.harness.name(),
            plan.messages
        ));
    }
    if let Some(previous) = &plan.previous {
        also.push(format!(
            "Round {} findings and your decisions on them",
            previous.round
        ));
    }
    let mut facts = col()
        .key("tools/facts")
        .w_full()
        .gap(6.0)
        .child(fact(
            "tools/tool",
            "Coding tool",
            format!(
                "{} · {effort}",
                job::engine_label(o.harness, o.model.as_deref())
            ),
            false,
        ))
        .child(fact("tools/place", "Runs on", o.place.clone(), false))
        .child(fact("tools/size", "Prompt", approx_size(o.bytes()), false));
    if tool == Tool::Review {
        facts = facts.child(fact("tools/passes", "Passes", plan.passes.join(" · "), false));
    }
    facts = facts.child(fact(
        "tools/also",
        "Also sent",
        if also.is_empty() {
            "Nothing else".into()
        } else {
            also.join(" · ")
        },
        false,
    ));
    let mut files = col()
        .key("tools/files")
        .w_full()
        .gap(4.0)
        .child(ui::eyebrow(&format!("Files · {}", o.files.len())));
    for (i, f) in o.files.iter().take(FILE_ROWS).enumerate() {
        files = files.child(
            row()
                .key(format!("tools/file/{i}"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(f.path.clone())
                        .font(ty::LABEL_MONO)
                        .color(m.fg)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(crate::views::diff::stats(f.added, f.removed)),
        );
    }
    if o.files.len() > FILE_ROWS {
        files = files.child(hint(format!("and {} more", o.files.len() - FILE_ROWS)));
    }
    let mut out = content.child(card().child(facts)).child(files);
    if !o.skipped.is_empty() {
        let mut skipped = col()
            .key("tools/skipped")
            .w_full()
            .gap(4.0)
            .child(ui::eyebrow(&format!("Left out · {}", o.skipped.len())))
            .child(hint("Lock files, bundles and generated files aren’t sent."));
        for path in o.skipped.iter().take(FILE_ROWS) {
            skipped = skipped.child(
                text(path.clone())
                    .font(ty::LABEL_MONO)
                    .color(m.fg_muted)
                    .truncate(),
            );
        }
        out = out.child(skipped);
    }
    out
}

/// Custom review's rules, one a line, saved for this repository.
fn rules(p: &Panel, k: &Kit) -> El {
    let t = p.target.clone();
    let saved = p
        .rules
        .as_ref()
        .map(|r| r.list().join("\n"))
        .unwrap_or_default();
    let changed = p.rules_edit.text.trim() != saved.trim();
    let t2 = t.clone();
    card()
        .key("tools/rules-card")
        .child(text("Your rules").font(ty::LABEL_MEDIUM).color(colors().fg))
        .child(hint(
            "One rule a line. Slice keeps them for this repository.",
        ))
        .child(
            TextArea::new(&p.rules_edit)
                .label("Your rules")
                .placeholder("e.g. Every ledger call has a retry limit")
                .width(None)
                .auto_grow(2, 8)
                .return_inserts_newline(true)
                .on_edit(move |s: &mut State| {
                    &mut real::panel_mut(s, &t).expect("an open panel").rules_edit
                })
                .build(k)
                .key("tools/rules"),
        )
        .children(
            p.rules_error
                .clone()
                .map(|e| text(e).font(ty::LABEL).color(colors().danger).wrap()),
        )
        .child(
            actions().child(spacer()).child(
                Button::new("Save rules")
                    .disabled(!changed)
                    .on_press(move |s: &mut State| real::save_rules(s, &t2))
                    .build(k)
                    .key("tools/save-rules"),
            ),
        )
}

// ---------------------------------------------------------------------------
// Running and errors

fn running(p: &Panel, tool: Tool, r: &real::Running, k: &Kit) -> El {
    let m = colors();
    let detail = format!(
        "{} is reading {} changed file{} on {}, read-only.",
        job::engine_label(r.runner.harness, r.runner.model.as_deref()),
        r.files,
        if r.files == 1 { "" } else { "s" },
        place_name(&r.runner.place),
    );
    let log_font = ty::META_MONO.lh(20.0);
    let mut content = col()
        .key("tools/running")
        .w_full()
        .gap(12.0)
        .child(
            actions()
                .child(Spinner::new().size(16.0).color(m.fg_muted).build(k))
                .child(title(format!("Running {}", tool.name()))),
        )
        .child(hint(detail));
    if !r.progress.is_empty() {
        let shown = &r.progress[r.progress.len().saturating_sub(job::SHOWN)..];
        let mut log = col()
            .key("tools/progress")
            .role("log")
            .label("Progress")
            .w_full()
            .px(12.0)
            .py(8.0)
            .radius(size::RADIUS_LG)
            .border(1.0, m.border)
            .fill(m.surface);
        for (i, line) in shown.iter().enumerate() {
            let ink = if i + 1 == shown.len() {
                m.fg
            } else {
                m.fg_muted
            };
            log = log.child(
                row()
                    .gap(8.0)
                    .w_full()
                    .child(
                        text(if i + 1 == shown.len() { "›" } else { "·" })
                            .font(log_font)
                            .color(ink),
                    )
                    .child(text(line.clone()).font(log_font).color(ink).truncate()),
            );
        }
        content = content.child(log);
    }
    let quiet = p.now - r.last_step;
    let beat = if quiet >= job::QUIET_SECS {
        format!("Still thinking… {} since the last step", minutes(quiet))
    } else {
        "Working".to_owned()
    };
    let t = p.target.clone();
    content
        .child(
            row()
                .key("tools/heartbeat")
                .gap(8.0)
                .child(text(beat).font(log_font).color(m.fg_muted))
                .child(
                    text(format!("· {} so far", minutes(p.now - r.started)))
                        .font(log_font)
                        .color(m.fg_muted),
                ),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| real::cancel(s, &t, tool))
                .build(k)
                .key("tools/cancel")
                .self_start(),
        )
}

/// Why no tool can start now: another is running ("Code tour is running…").
fn busy(p: &Panel) -> Option<String> {
    p.running_tool()
        .map(|t| format!("{} is running. One tool runs at a time.", t.name()))
}

/// An error with Try again, which reads the change again first, then runs `tool` (`run_now`)
/// or shows its summary card.
fn failure(p: &Panel, tool: Tool, heading: &str, message: String, run_now: bool, k: &Kit) -> El {
    let m = colors();
    let t = p.target.clone();
    let busy = busy(p);
    let mut again = Button::new("Try again")
        .icon(&icons::REFRESH_CW)
        .variant(ButtonVariant::Contrast)
        .disabled(busy.is_some())
        .on_press(move |s: &mut State| real::again(s, &t, tool, run_now));
    if let Some(why) = busy {
        again = again.help(why);
    }
    col()
        .key("tools/error")
        .w_full()
        .gap(12.0)
        .child(
            actions()
                .child(
                    row()
                        .size(16.0, 16.0)
                        .center()
                        .child(rune::el().size(8.0, 8.0).radius(4.0).fill(m.danger)),
                )
                .child(title(heading.to_owned())),
        )
        .child(note(message))
        .child(
            again
                .build(&primary_kit(k))
                .key("tools/try-again")
                .self_start(),
        )
}

/// The results header: the tool, Run again, and a note when the change has moved on.
pub(super) fn results_head(p: &Panel, tool: Tool, old: bool, k: &Kit) -> El {
    let busy = busy(p);
    let again = |b: Button| match &busy {
        Some(why) => b.disabled(true).help(why.clone()),
        None => b,
    };
    let t = p.target.clone();
    let again_top = again(
        Button::new("Run again")
            .icon(&icons::REFRESH_CW)
            .on_press(move |s: &mut State| real::again(s, &t, tool, false)),
    );
    let mut head = col().w_full().gap(10.0).child(
        actions()
            .child(title(tool.name()))
            .child(spacer())
            .children((!old).then(|| again_top.build(k).key("tools/again"))),
    );
    if let Some(by) = p.slot(tool).by.clone() {
        head = head.child(hint(by).key("tools/started-by"));
    }
    if old {
        let t = p.target.clone();
        head = head.child(
            card().key("tools/out-of-date").child(
                actions()
                    .child(ui::icon(&icons::CIRCLE_ALERT, colors().warning))
                    .child(
                        text("Out of date")
                            .font(ty::LABEL_MEDIUM)
                            .color(colors().fg),
                    )
                    .child(hint("The change has moved on since this ran."))
                    .child(spacer())
                    .child(
                        again(
                            Button::new("Run again")
                                .variant(ButtonVariant::Contrast)
                                .on_press(move |s: &mut State| real::again(s, &t, tool, false)),
                        )
                        .build(&primary_kit(k))
                        .key("tools/again"),
                    ),
            ),
        );
    }
    head
}

// ---------------------------------------------------------------------------
// Ask AI

const PROMPTS: [&str; 3] = ["What changed?", "Where is the risk?", "What should I test?"];

fn ask(s: &State, p: &Panel, k: &Kit) -> El {
    let m = colors();
    let target = p.target.clone();
    let mut body = col()
        .key("tools/ask")
        .w_full()
        .gap(12.0)
        .child(title("Ask AI"));
    if let Some(sel) = &p.selection {
        let t = target.clone();
        body = body.child(
            card()
                .key("tools/selection")
                .child(
                    actions()
                        .child(hint(format!(
                            "{} · Lines {}–{}",
                            sel.file, sel.start, sel.end
                        )))
                        .child(spacer())
                        .child(
                            Button::new("Clear selection")
                                .variant(ButtonVariant::Ghost)
                                .on_press(move |s: &mut State| {
                                    if let Some(p) = real::panel_mut(s, &t) {
                                        p.selection = None;
                                    }
                                })
                                .build(k)
                                .key("tools/clear"),
                        ),
                )
                .child(
                    text(sel.excerpt.clone())
                        .font(ty::MONO)
                        .color(m.fg)
                        .wrap()
                        .selectable(true),
                ),
        );
    } else {
        body = body.child(hint(match target {
            ReviewTarget::PullRequest(_) => "Ask about this pull request, or select lines in Files changed to ask about specific code.",
            _ => "Ask about these changes. Follow-up questions keep the conversation going.",
        }));
    }
    let ready = p.setup().is_some();
    let unread = match &p.change {
        Change::Failed(e) => Some(e.clone()),
        _ => None,
    };
    let busy = p.asking.is_some();
    let blocked = real::blocked(s, p);
    let mut prompts = actions();
    for (i, q) in PROMPTS.into_iter().enumerate() {
        let t = target.clone();
        prompts = prompts.child(
            Button::new(q)
                .disabled(!ready || busy || blocked.is_some())
                .on_press(move |s: &mut State, tx: &mut Tx| real::ask(s, &t, Some(q), tx))
                .build(k)
                .key(format!("tools/prompt/{i}")),
        );
    }
    let (t1, t2, t3) = (target.clone(), target.clone(), target.clone());
    body = body.child(prompts).child(
        TextArea::new(&p.question)
            .width(None)
            .rows(2)
            .return_inserts_newline(true)
            .placeholder(if p.turns.is_empty() {
                "Ask a question about this change…"
            } else {
                "Ask a follow-up…"
            })
            .label("Your question")
            .on_edit(move |s: &mut State| {
                &mut real::panel_mut(s, &t1).expect("an open panel").question
            })
            .on_submit(move |s: &mut State, tx: &mut Tx| real::ask(s, &t2, None, tx))
            .build(k)
            .key("tools/question"),
    );
    let can_ask = ready && !busy && blocked.is_none() && !p.question.text.trim().is_empty();
    let send = Button::new("Ask")
        .icon(&icons::SEND)
        .disabled(!can_ask)
        .on_press(move |s: &mut State, tx: &mut Tx| real::ask(s, &t3, None, tx));
    let status = match (&p.asking, ready) {
        (Some(_), _) => "Answering…".to_owned(),
        (None, false) if unread.is_some() => String::new(),
        (None, false) => "Reading the change…".to_owned(),
        (None, true) => p.setup().map_or(String::new(), |x| {
            job::engine_label(x.runner.harness, x.runner.model.as_deref())
        }),
    };
    body = body.child(
        actions()
            .child(hint(status))
            .child(spacer())
            .child(ui::primary_when_actionable(send, can_ask, k).key("tools/send")),
    );
    if let Some(b) = &blocked {
        body = body.child(shell_pages::blocked(s, b, &TOOLS, k));
    }
    if let Some(e) = unread {
        let t = target.clone();
        body = body.child(
            Callout::danger()
                .title("The change could not be read")
                .description(e)
                .action(
                    Button::new("Try again")
                        .icon(&icons::REFRESH_CW)
                        .on_press(move |s: &mut State| real::again(s, &t, Tool::Ask, false))
                        .build(k)
                        .key("tools/try-again"),
                )
                .build(k)
                .key("tools/read-error"),
        );
    }
    if let Some((started, line)) = &p.asking {
        let t = target.clone();
        body = body.child(
            actions()
                .key("tools/answering")
                .child(Spinner::new().size(16.0).color(m.fg_muted).build(k))
                .child(
                    text(if line.is_empty() {
                        "Thinking".to_owned()
                    } else {
                        line.clone()
                    })
                    .font(ty::META_MONO)
                    .color(m.fg_muted)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
                )
                .child(
                    text(format!("· {}", minutes(p.now - started)))
                        .font(ty::META_MONO)
                        .color(m.fg_muted),
                )
                .child(spacer())
                .child(
                    Button::new("Stop")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| real::stop_asking(s, &t))
                        .build(k)
                        .key("tools/stop"),
                ),
        );
    }
    if let Some(e) = &p.ask_error {
        body = body.child(
            Callout::danger()
                .title("No answer")
                .description(e.clone())
                .build(k)
                .key("tools/ask-error"),
        );
    }
    // Newest first, as the conversation grows downwards from the question box.
    let last = p.turns.len().saturating_sub(1);
    for (i, turn) in p.turns.iter().enumerate().rev() {
        let answer = match &turn.answer {
            Some(a) => note(a.clone()),
            None if i == last && busy => hint("Answering…"),
            None => hint("No answer."),
        };
        body = body.child(
            card()
                .key(format!("tools/answer/{i}"))
                .child(
                    text(turn.question.clone())
                        .font(ty::LABEL_SEMIBOLD)
                        .color(m.fg)
                        .wrap()
                        .selectable(true),
                )
                .children(turn.selection.as_ref().map(|sel| {
                    text(format!("{}:{}–{}", sel.file, sel.start, sel.end))
                        .font(ty::META_MONO)
                        .color(m.fg_muted)
                        .truncate()
                }))
                .child(answer),
        );
    }
    body
}

// ---------------------------------------------------------------------------
// The review page of local changes and a branch

/// "Review tools" on the review page: the header (with the Guided review | Review tools tabs),
/// the method list and the body.
pub(crate) fn page(s: &State, target: &ReviewTarget, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    crate::views::review::dialogs::send::dialog(s, k, layer);
    let header = ui::list_header("tools/header")
        .child(text("Review tools").font(ty::LABEL_SEMIBOLD).color(m.fg));
    let key = real::panel(s, target).map(body_key).unwrap_or_default();
    col()
        .key("review")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .child(crate::views::review::shell_header::header(s, k, false))
        .child(
            row()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(navigation(s, target, header, k))
                .child(
                    col()
                        .key(format!("tools/body/{key}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .min_h(0.0)
                        .scroll(rune::ScrollSpec::default())
                        .child(
                            col()
                                .key("prs/tools")
                                .w_full()
                                .min_w(0.0)
                                .px(size::DETAIL_PX)
                                .py(18.0)
                                .child(body(s, target, k)),
                        ),
                ),
        )
}
