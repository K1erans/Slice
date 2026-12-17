use super::sample::{Finding, finding};
use super::*;
use rune_kit::{Checkbox, TextArea};

const CHECKS: [(&str, usize); 6] = [
    ("Security", 5),
    ("Performance", 2),
    ("Architecture", 4),
    ("Testing", 3),
    ("Accessibility", 7),
    ("Code quality", 6),
];

#[derive(Default)]
pub(super) struct Report {
    items: Vec<Finding>,
    ran: bool,
    sources: Vec<String>,
    expanded: Option<usize>,
    show_dismissed: bool,
    filter: Option<String>,
}
impl Report {
    pub fn visible_count(&self) -> usize {
        self.items.iter().filter(|f| !f.dismissed).count()
    }
}
fn report(t: &mut Tools, method: Method) -> &mut Report {
    if method == Method::Ai { &mut t.ai } else { &mut t.custom }
}
pub(super) fn finish(t: &mut Tools, n: u32, method: Method) {
    let mut r = Report {
        ran: true,
        ..Default::default()
    };
    let mut sources = vec![];
    let mut add = |i: usize, name: &str| {
        if !sources.iter().any(|s| s == name) {
            sources.push(name.to_owned());
        }
        let f = finding(n, i, name.into());
        if let Some(existing) = r.items.iter_mut().find(|a| a.title == f.title) {
            if !existing.source.split(" + ").any(|s| s == name) {
                existing.source.push_str(" + ");
                existing.source.push_str(name);
            }
        } else {
            r.items.push(f);
        }
    };
    if method == Method::Ai {
        if t.codex {
            add(0, "Codex");
            add(2, "Codex");
        }
        if t.claude {
            add(0, "Claude");
            add(4, "Claude");
        }
    } else {
        for (i, (label, id)) in CHECKS.iter().enumerate() {
            if t.specialists[i] {
                if *id == 7 {
                    continue;
                }
                add(*id, label);
            }
        }
        if !t.rules.text.trim().is_empty() {
            add(6, "My rules");
        }
        if t.specialists[4] {
            sources.push("Accessibility · no UI changes".into());
        }
    }
    r.sources = sources;
    r.items.sort_by_key(|f| match f.level {
        "High" => 0,
        "Medium" => 1,
        _ => 2,
    });
    *report(t, method) = r;
}

fn queue(s: &mut State, n: u32, i: usize, method: Method, tx: &mut Tx) {
    if s.github.live.is_some() {
        return;
    }
    let f = &report(get(s, n), method).items[i];
    let (file, line, body) = (f.file, f.line, format!("{} — {}", f.title, f.body));
    let Some(p) = super::super::progress::pr(s, n) else { return };
    if !super::super::can_review(s, p) || s.prs_ui.notes(n).iter().any(|note| note.line.body == body) {
        return;
    }
    let Some(file) = p.files.get(file) else { return };
    let line = crate::github::Inline {
        path: file.path.clone(),
        start: line,
        end: line,
        left: false,
        body,
    };
    let note = super::super::progress::Note::new(line, file);
    super::super::pending::append(s, n, note, tx);
}

pub(super) fn view(s: &State, p: &PullRequest, t: &Tools, k: &Kit) -> El {
    let n = p.number;
    let method = t.method;
    let custom = method == Method::Custom;
    let r = if custom { &t.custom } else { &t.ai };
    let m = colors();
    let count = if custom {
        t.specialists.iter().filter(|v| **v).count() + usize::from(!t.rules.text.trim().is_empty())
    } else {
        usize::from(t.codex) + usize::from(t.claude)
    };
    let running = t.running.is_some();
    let label = if count > 1 {
        format!("Run {count} reviewers")
    } else {
        "Run review".into()
    };
    let run = Button::new(label)
        .icon(&icons::SPARKLES)
        .disabled(count == 0 || running)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let until = tx.clock() + 1.6;
            let t = get(s, n);
            t.completed = None;
            t.running = Some((method, until));
            tx.wake_at(until);
        });
    let mut content = col().w_full().gap(14.0).child(
        actions()
            .child(title(method.label()))
            .child(spacer())
            .child(ui::primary_when_actionable(run, !running && count > 0 && s.prs_ui.notes(n).is_empty(), k).key("prs/tools/run")),
    );
    if custom {
        let mut checks = actions().gap(16.0);
        for (i, (label, _)) in CHECKS.iter().enumerate() {
            checks = checks.child(
                Checkbox::new(t.specialists[i])
                    .label(*label)
                    .disabled(running)
                    .on_toggle(move |s: &mut State| get(s, n).specialists[i] ^= true)
                    .build(k)
                    .key(format!("prs/tools/check/{i}")),
            );
        }
        content = content.child(
            card()
                .child(ui::eyebrow("Specialist reviewers"))
                .child(checks)
                .child(text("Your review rules").font(ty::LABEL_MEDIUM).color(m.fg).mt(6.0))
                .child(
                    TextArea::new(&t.rules)
                        .label("Your review rules")
                        .placeholder("e.g. Check every ledger call has a retry limit")
                        .width(None)
                        .rows(2)
                        .return_inserts_newline(true)
                        .on_edit(move |s: &mut State| &mut get(s, n).rules)
                        .build(k)
                        .key("prs/tools/rules"),
                )
                .child(hint("Try a custom rule to see how its sample finding joins the review.")),
        );
    } else {
        content = content.child(
            actions()
                .gap(16.0)
                .child(
                    Checkbox::new(t.codex)
                        .label("Codex")
                        .disabled(running)
                        .on_toggle(move |s: &mut State| get(s, n).codex ^= true)
                        .build(k)
                        .key("prs/tools/codex"),
                )
                .child(
                    Checkbox::new(t.claude)
                        .label("Claude")
                        .disabled(running)
                        .on_toggle(move |s: &mut State| get(s, n).claude ^= true)
                        .build(k)
                        .key("prs/tools/claude"),
                )
                .child(spacer())
                .child(hint(format!("{} changed files", p.files.len()))),
        );
    }
    if let Some((which, _)) = t.running {
        content = content.child(
            actions()
                .child(ui::icon(&icons::REFRESH_CW, m.fg_muted))
                .child(note(format!("{} in progress…", which.label())))
                .child(spacer())
                .child(
                    Button::new("Stop")
                        .on_press(move |s: &mut State| get(s, n).running = None)
                        .build(k)
                        .key("prs/tools/stop"),
                ),
        );
    }
    if t.completed == Some(method) {
        content = content.child(
            actions()
                .child(ui::icon(&icons::CIRCLE_CHECK, m.success))
                .child(hint("Sample review complete"))
                .key("prs/tools/complete"),
        );
    }
    if !r.ran {
        return content;
    }
    let dismissed = r.items.len() - r.visible_count();
    let mut summary = actions()
        .child(text(format!("Findings  {}", r.visible_count())).font(ty::ROW_TITLE).color(m.fg))
        .child(spacer());
    if dismissed > 0 {
        summary = summary.child(
            Button::new(if r.show_dismissed {
                "Hide dismissed".to_string()
            } else {
                format!("Show dismissed ({dismissed})")
            })
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State| report(get(s, n), method).show_dismissed ^= true)
            .build(k)
            .key("prs/tools/dismissed"),
        );
    }
    if !custom && r.sources.len() > 1 {
        for (i, label) in ["All findings", "Codex", "Claude"].iter().enumerate() {
            let label = *label;
            let chosen = (i != 0).then(|| label.to_owned());
            let selected = r.filter == chosen;
            summary = summary.child(
                Button::new(label)
                    .variant(if selected { ButtonVariant::Neutral } else { ButtonVariant::Ghost })
                    .on_press(move |s: &mut State| get(s, n).ai.filter = chosen.clone())
                    .build(k)
                    .key(format!("prs/tools/filter/{i}")),
            );
        }
    }
    content = content.child(summary.mt(4.0));
    if custom {
        content = content.child(hint(format!("Reviewed by {}", r.sources.join("  ·  "))));
    }
    if r.items.is_empty() {
        content = content.child(hint("No issues found in this sample."));
    }
    for (i, f) in r.items.iter().enumerate() {
        if (f.dismissed && !r.show_dismissed) || r.filter.as_ref().is_some_and(|filter| !f.source.contains(filter)) {
            continue;
        }
        let Some(file) = p.files.get(f.file) else {
            continue;
        };
        let idx = f.file;
        let queued = s
            .prs_ui
            .notes(n)
            .iter()
            .any(|note| note.line.body == format!("{} — {}", f.title, f.body));
        let (level, ink) = if f.dismissed {
            ("Dismissed", m.fg_muted)
        } else if queued {
            ("Queued", m.success)
        } else {
            (
                f.level,
                match f.level {
                    "High" => m.danger,
                    "Medium" => m.warning,
                    _ => m.fg_muted,
                },
            )
        };
        let mut item = card()
            .child(
                actions()
                    .child(rune::el().size(7.0, 7.0).radius(4.0).fill(ink))
                    .child(text(level).font(ty::LABEL_MEDIUM).color(ink))
                    .child(
                        text(format!("{}:{}", file.path, f.line))
                            .font(ty::META_MONO)
                            .color(m.fg_muted)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    )
                    .child(spacer())
                    .child(hint(f.source.clone())),
            )
            .child(text(f.title).font(ty::ROW_TITLE).color(m.fg).wrap())
            .child(note(f.body));
        let expanded = r.expanded == Some(i);
        if expanded {
            item = item.child(explore::snippet(file, f.line, f.line));
        }
        let mut bar = actions()
            .child(
                Button::new(if expanded { "Hide code" } else { "View code" })
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| report(get(s, n), method).expanded = (!expanded).then_some(i))
                    .build(k)
                    .key(format!("prs/tools/code/{i}")),
            )
            .children(expanded.then(|| {
                Button::new("Open file")
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| show_file(s, idx))
                    .build(k)
                    .key(format!("prs/tools/file/{i}"))
            }))
            .child(spacer());
        if !queued {
            bar = bar.child(
                Button::new(if f.dismissed { "Restore" } else { "Dismiss" })
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| report(get(s, n), method).items[i].dismissed ^= true)
                    .build(k)
                    .key(format!("prs/tools/dismiss/{i}")),
            );
            if !f.dismissed && super::super::can_review(s, p) {
                bar = bar.child(
                    Button::new("Add to review")
                        .icon(&icons::PLUS)
                        .on_press(move |s: &mut State, tx: &mut Tx| queue(s, n, i, method, tx))
                        .build(k)
                        .key(format!("prs/tools/queue/{i}")),
                );
            }
        }
        content = content.child(item.child(bar));
    }
    content
}
