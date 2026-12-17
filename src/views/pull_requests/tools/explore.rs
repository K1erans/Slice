use super::*;
use crate::views::diff::model::parsed;
use rune_kit::TextArea;

pub(super) fn excerpt(file: &FileDiff, d: &LineDraft) -> String {
    let mut lines = vec![];
    let patch = parsed(file);
    for l in patch.hunks.iter().flat_map(|h| &h.lines) {
        let n = if d.side == crate::guide::Side::Deletions { l.old } else { l.new };
        if n.is_some_and(|n| (d.start..=d.end).contains(&n)) {
            lines.push(l.text.as_str());
        }
    }
    lines.join("\n")
}

/// The new-side lines `start..=end` of `file` highlighted, with three lines either side.
pub(super) fn snippet(file: &FileDiff, start: u32, end: u32) -> El {
    let m = colors();
    let mut code = col().w_full().py(8.0).fill(m.bg).radius(size::RADIUS_MD);
    for l in parsed(file).hunks.iter().flat_map(|h| &h.lines) {
        let Some(n) = l.new else { continue };
        if n + 3 < start || n > end + 3 {
            continue;
        }
        let at = (start..=end).contains(&n);
        code = code.child(
            row()
                .w_full()
                .gap(12.0)
                .px(10.0)
                .fill(if at { m.muted } else { m.bg })
                .child(text(format!("{n:>3}")).font(ty::MONO).color(m.fg_muted))
                .child(
                    text(l.text.clone())
                        .font(ty::MONO)
                        .color(if l.old.is_none() { m.success } else { m.fg })
                        .wrap()
                        .shrink()
                        .min_w(0.0)
                        .selectable(true),
                ),
        );
    }
    code
}

fn snippet_at(file: &FileDiff, at: u32) -> El {
    snippet(file, at, at)
}

pub(super) fn tour(p: &PullRequest, t: &Tools, k: &Kit) -> El {
    let n = p.number;
    let m = colors();
    let steps = sample::steps(p);
    let total = steps.len();
    let Some(step) = steps.get(t.tour) else {
        return hint("No changes to walk through.");
    };
    let file = step.file;
    let i = t.tour;
    let mut track = actions().gap(4.0);
    for j in 0..total {
        let selected = j == i;
        let ink = if selected {
            m.primary
        } else if t.visited.contains(&j) {
            m.success
        } else {
            m.muted
        };
        let segment = col()
            .h(16.0)
            .grow(1.0)
            .center()
            .key(format!("prs/tools/step/{j}"))
            .label(format!("Stop {}", j + 1))
            .child(row().h(4.0).w_full().radius(3.0).fill(ink));
        track = track.child(ui::pressable(segment, k).on_press(move |s: &mut State| {
            let t = get(s, n);
            t.tour = j;
            t.revealed = false;
        }));
    }
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(
            actions()
                .child(title("Code tour"))
                .child(spacer())
                .child(hint(format!("Stop {} of {total}", i + 1))),
        )
        .child(track)
        .child(title(step.title))
        .child(note(step.narration))
        .child(
            actions()
                .child(
                    text(p.files[file].path.clone())
                        .font(ty::LABEL_MONO)
                        .color(m.fg_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(spacer())
                .child(
                    Button::new("Open file")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| show_file(s, file))
                        .build(k)
                        .key("prs/tools/open"),
                ),
        )
        .child(snippet_at(
            &p.files[file],
            if n == 1482 {
                [18, 30, 10, 7][i]
            } else {
                parsed(&p.files[file])
                    .hunks
                    .iter()
                    .flat_map(|h| &h.lines)
                    .find_map(|l| l.new)
                    .unwrap_or(1)
            },
        ));
    let check = card()
        .child(ui::eyebrow("Checkpoint"))
        .child(note(step.question))
        .children(t.revealed.then(|| hint(step.answer)))
        .child(
            actions()
                .child(
                    Button::new(if t.revealed { "Hide answer" } else { "Reveal answer" })
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| get(s, n).revealed ^= true)
                        .build(k)
                        .key("prs/tools/reveal"),
                )
                .child(spacer())
                .child(
                    Button::new("Previous")
                        .disabled(i == 0)
                        .on_press(move |s: &mut State| {
                            let t = get(s, n);
                            t.tour = i.saturating_sub(1);
                            t.revealed = false;
                        })
                        .build(k)
                        .key("prs/tools/previous"),
                )
                .child(
                    Button::new(if i + 1 == total { "Finish tour" } else { "Next stop" })
                        .on_press(move |s: &mut State| {
                            let t = get(s, n);
                            if !t.visited.contains(&i) {
                                t.visited.push(i);
                            }
                            t.revealed = false;
                            if i + 1 < total {
                                t.tour += 1;
                            } else {
                                t.tour = 0;
                            }
                        })
                        .build(k)
                        .key("prs/tools/next"),
                ),
        );
    body = body.child(check);
    if t.visited.len() == total {
        body = body.child(text("Tour complete · All stops visited").font(ty::LABEL_MEDIUM).color(m.success));
    }
    body
}

fn answer(s: &mut State, n: u32, question: Option<&str>) {
    let t = get(s, n);
    let q = question.unwrap_or(&t.question.text).trim();
    if q.is_empty() {
        return;
    }
    let d = t.selection.as_ref();
    let reply = sample::answer(n, q, d.map(|d| d.file.as_str()));
    let label = if let Some(d) = d {
        format!("{}:{}–{} · {q}", d.file, d.start, d.end)
    } else {
        q.into()
    };
    t.answers.insert(0, (label, reply.into()));
    if question.is_none() {
        t.question.clear();
    }
}

pub(super) fn ask(p: &PullRequest, t: &Tools, k: &Kit) -> El {
    let n = p.number;
    let mut body = col().w_full().gap(12.0).child(title("Ask AI"));
    if let Some(d) = &t.selection
        && let Some(file) = p.files.iter().find(|f| f.path == d.file)
    {
        body = body.child(
            card()
                .child(
                    actions()
                        .child(hint(format!("{} · Lines {}–{}", d.file, d.start, d.end)))
                        .child(spacer())
                        .child(
                            Button::new("Clear selection")
                                .variant(ButtonVariant::Ghost)
                                .on_press(move |s: &mut State| get(s, n).selection = None)
                                .build(k)
                                .key("prs/tools/clear"),
                        ),
                )
                .child(text(excerpt(file, d)).font(ty::MONO).color(colors().fg).wrap().selectable(true)),
        );
    } else {
        body = body.child(hint(
            "Ask about this PR, or select lines in Files changed to ask about specific code.",
        ));
    }
    let mut prompts = actions();
    for (i, q) in ["What changed?", "Where is the risk?", "What should I test?"]
        .into_iter()
        .enumerate()
    {
        prompts = prompts.child(
            Button::new(q)
                .on_press(move |s: &mut State| answer(s, n, Some(q)))
                .build(k)
                .key(format!("prs/tools/prompt/{i}")),
        );
    }
    body = body
        .child(prompts)
        .child(
            TextArea::new(&t.question)
                .width(None)
                .rows(2)
                .return_inserts_newline(true)
                .placeholder("Ask a question about this change…")
                .label("Your question")
                .on_edit(move |s: &mut State| &mut get(s, n).question)
                .on_submit(move |s: &mut State, _: &mut Tx| answer(s, n, None))
                .build(k)
                .key("prs/tools/question"),
        )
        .child(
            actions().child(hint("Sample answers")).child(spacer()).child(
                Button::new("Ask")
                    .icon(&icons::SEND)
                    .disabled(t.question.text.trim().is_empty())
                    .on_press(move |s: &mut State| answer(s, n, None))
                    .build(k)
                    .key("prs/tools/send"),
            ),
        );
    for (i, (q, a)) in t.answers.iter().enumerate() {
        body = body.child(
            card()
                .key(format!("prs/tools/answer/{i}"))
                .child(text(q.clone()).font(ty::LABEL_SEMIBOLD).color(colors().fg).wrap())
                .child(note(a.clone())),
        );
    }
    body
}

pub(super) fn semantic(s: &State, p: &PullRequest, t: &Tools, k: &Kit) -> El {
    let n = p.number;
    let mut list = col()
        .w_full()
        .gap(12.0)
        .child(title("Semantic changes"))
        .child(hint("Review the behaviour that changed across files."));
    let items = if n == 1482 {
        vec![
            (
                0,
                "Changed return type",
                "RefundService.refund",
                "Promise<void>",
                "Promise<RefundReceipt>",
            ),
            (
                1,
                "Moved responsibility",
                "Refund storage",
                "Local database insert",
                "LedgerClient.refund",
            ),
            (4, "Added event", "EventMap", "No refund event", "refund.created → RefundReceipt"),
            (
                2,
                "Removed table",
                "Database schema",
                "refunds table",
                "Ledger is the source of truth",
            ),
        ]
    } else {
        vec![(0, "Changed behaviour", p.title.as_str(), "Previous implementation", p.body.as_str())]
    };
    for (i, (idx, kind, name, before, after)) in items.into_iter().enumerate() {
        let Some(f) = p.files.get(idx) else { continue };
        let expanded = t.symbol == Some(i);
        list = list.child(
            card()
                .child(ui::eyebrow(kind))
                .child(text(name.to_owned()).font(ty::ROW_TITLE).color(colors().fg).wrap())
                .child(text(format!("−  {before}")).font(ty::LABEL_MONO).color(colors().danger).wrap())
                .child(text(format!("+  {after}")).font(ty::LABEL_MONO).color(colors().success).wrap())
                .child(
                    actions().child(hint(f.path.clone())).child(spacer()).child(
                        Button::new(if expanded { "Hide patch" } else { "Show patch" })
                            .on_press(move |s: &mut State| get(s, n).symbol = (!expanded).then_some(i))
                            .build(k)
                            .key(format!("prs/tools/change/{i}")),
                    ),
                )
                .children(expanded.then(|| super::super::file_diff(s, n, idx, f, k))),
        );
    }
    list
}

pub(super) fn history(s: &State, p: &PullRequest, t: &Tools, k: &Kit) -> El {
    let n = p.number;
    let stack = t.method == Method::Stack;
    let mut body = col().w_full().gap(8.0).child(title(t.method.label()));
    if stack && ![1479, 1482].contains(&n) {
        return body.child(hint("This sample PR has no linked layers."));
    }
    let layers = crate::mock_guide::pr_1482_stack();
    let groups: Vec<(&str, Vec<usize>)> = if n == 1482 {
        vec![
            ("Send refunds through the ledger", vec![0, 1, 4]),
            ("Backfill refunds before dropping the local table", vec![3, 2]),
            ("Test the new receipt and bump the version", vec![6, 5]),
        ]
    } else {
        vec![(p.title.as_str(), (0..p.files.len()).collect())]
    };
    let total = if stack { layers.len() } else { groups.len() };
    if stack {
        body = body.child(
            actions()
                .child(hint("Inspect one layer or the full sequence."))
                .child(spacer())
                .child(
                    Button::new("All layers")
                        .disabled(t.layer.is_none())
                        .on_press(move |s: &mut State| get(s, n).layer = None)
                        .build(k)
                        .key("prs/tools/all-layers"),
                ),
        );
    }
    for i in 0..total {
        let (label, title, selected) = if stack {
            (format!("#{}", layers[i].number), layers[i].title.as_str(), t.layer == Some(i))
        } else {
            (
                crate::mock::fake_sha((n as u64) * 10 + i as u64)[..7].to_string(),
                groups[i].0,
                i == t.commit,
            )
        };
        let item = row()
            .w_full()
            .px(10.0)
            .py(9.0)
            .gap(12.0)
            .center_y()
            .label(title.to_owned())
            .key(format!("prs/tools/revision/{i}"))
            .child(text(label).font(ty::LABEL_MONO).color(colors().fg_muted))
            .child(
                text(title.to_owned())
                    .font(ty::LABEL_MEDIUM)
                    .color(colors().fg)
                    .wrap()
                    .shrink()
                    .min_w(0.0),
            );
        body = body.child(
            ui::pages_list_option(item, k, selected)
                .press_on_return()
                .on_press(move |s: &mut State| {
                    let t = get(s, n);
                    if stack {
                        t.layer = Some(i);
                    } else {
                        t.commit = i;
                    }
                }),
        );
    }
    if !stack {
        let i = t.commit;
        body = body.child(
            actions()
                .child(hint(format!("Commit {} of {total}", i + 1)))
                .child(spacer())
                .child(
                    Button::new("Previous")
                        .disabled(i == 0)
                        .on_press(move |s: &mut State| get(s, n).commit = i.saturating_sub(1))
                        .build(k)
                        .key("prs/tools/previous"),
                )
                .child(
                    Button::new("Next")
                        .disabled(i + 1 == total)
                        .on_press(move |s: &mut State| get(s, n).commit = i + 1)
                        .build(k)
                        .key("prs/tools/next"),
                ),
        );
        for &idx in &groups[i].1 {
            body = body.child(super::super::file_diff(s, n, idx, &p.files[idx], k));
        }
    } else {
        for (i, l) in layers.iter().enumerate() {
            if t.layer.is_some_and(|j| i != j) {
                continue;
            }
            body = body
                .child(
                    text(format!("#{}  ·  {}", l.number, l.title))
                        .font(ty::ROW_TITLE)
                        .color(colors().fg)
                        .wrap()
                        .mt(10.0),
                )
                .child(hint(format!("{}  ←  {}", l.base, l.head)));
            let extra;
            let files = if let Some(item) = s.pull_requests.iter().find(|pr| pr.number == l.number) {
                &item.files
            } else {
                extra = crate::views::review::shell_guide::pr_1485_files();
                &extra
            };
            for (j, f) in files.iter().enumerate() {
                body = body.child(if l.number == n {
                    super::super::file_diff(s, n, j, f, k)
                } else {
                    crate::views::diff::file_diff(s, &format!("prs/stack/{i}/{j}"), f, s.diff_mode, k)
                });
            }
        }
    }
    body
}
