//! Read-only overview. Only the separate rules dialog can enable the demo policy.
use super::*;
use crate::state::{PrFilter, Route};
use crate::theme::tint;
use crate::views::pull_requests as prs;

#[derive(Default)]
pub(super) struct Queue {
    filter: Filter,
    pub(super) expanded: Option<u32>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Ready,
    Blocked,
    Draft,
}

pub(crate) fn show(s: &mut State) {
    if s.github.live.is_some() {
        return;
    }
    if s.route == Route::Review {
        prs::guided::back(s);
    }
    s.prs_ui.auto_merge.queue = Queue::default();
    s.navigate(Route::AutoMerge);
}

struct Entry<'a> {
    pr: &'a PullRequest,
    status: Filter,
    results: Vec<Check>,
}

fn entry<'a>(s: &State, pr: &'a PullRequest, rules: &Rules) -> Entry<'a> {
    let report = evaluate(s, pr, rules);
    let status = if pr.state == PrState::Draft {
        Filter::Draft
    } else if report.blockers(pr.number, rules) == 0 {
        Filter::Ready
    } else {
        Filter::Blocked
    };
    let mut results = report.required_blockers;
    if results.is_empty() {
        results.push(check(true, "Required checks passed"));
    }
    for (rule, mut c) in RULES.into_iter().zip(report.checks) {
        if !rules.selected[rule as usize] {
            continue;
        }
        c.detail = match rule {
            Rule::Greptile => format!("Greptile · {} (min {}/5)", c.detail, rules.greptile),
            Rule::Rabbit => format!("CodeRabbit · {} (min {}/5)", c.detail, rules.rabbit),
            Rule::Size => format!("{} changed  ·  limit {}", c.detail, rules.lines),
            Rule::Viewed => format!("{} reviewed", c.detail),
            Rule::Doors if c.pass => "Two-way change".into(),
            _ => c.detail,
        };
        results.push(c);
    }
    for rule in &rules.custom {
        let outcome = rule.outcome(pr.number);
        let label = match outcome {
            custom::Outcome::Pass => "Passed",
            custom::Outcome::Fail => "Failed",
            custom::Outcome::Waiting => "Waiting",
        };
        results.push(check(outcome == custom::Outcome::Pass, format!("{label} · {}", rule.text)));
    }
    Entry { pr, status, results }
}

fn filters(queue: &Queue, entries: &[Entry], k: &Kit) -> El {
    let m = colors();
    let mut tabs = row().role("tablist").label("Merge status").center_y().gap(4.0);
    for (filter, key, title) in [
        (Filter::All, "all", "All"),
        (Filter::Ready, "ready", "Ready"),
        (Filter::Blocked, "blocked", "Blocked"),
        (Filter::Draft, "draft", "Drafts"),
    ] {
        let selected = queue.filter == filter;
        let count = entries.iter().filter(|e| filter == Filter::All || e.status == filter).count();
        let mut tab = row()
            .key(format!("queue/filter/{key}"))
            .role("tab")
            .label(format!("{title} · {count}"))
            .focus_selected(selected)
            .h(36.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .child(text(title).font(ty::LABEL_MEDIUM).color(if selected { m.fg } else { m.fg_muted }))
            .child(text(count.to_string()).font(ty::LABEL_MONO).color(m.fg_muted));
        if selected {
            tab = tab.border_sides([0., 0., 2., 0.], m.primary);
        }
        tabs = tabs.child(ui::pressable(tab, k).on_press(move |s: &mut State| {
            s.prs_ui.auto_merge.queue = Queue { filter, expanded: None };
        }));
    }
    tabs
}

fn item(e: &Entry, expanded: bool, preview: bool, k: &Kit) -> El {
    let m = colors();
    let p = e.pr;
    let n = p.number;
    let (label, icon, color) = match e.status {
        Filter::Ready => ("Ready", &icons::CIRCLE_CHECK, m.success),
        Filter::Blocked => ("Blocked", &icons::CIRCLE_ALERT, m.warning),
        Filter::Draft => ("Draft", &icons::CIRCLE_DOT, m.fg_muted),
        Filter::All => unreachable!(),
    };
    let pr = col()
        .min_w(0.0)
        .w(0.0)
        .grow(1.0)
        .gap(4.0)
        .child(text(p.title.clone()).wrap().font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(
            text(format!("#{n}  ·  {}  →  {}", p.author, p.base))
                .font(ty::META)
                .color(m.fg_muted)
                .truncate(),
        );
    let status = row()
        .center_y()
        .gap(6.0)
        .w(92.0)
        .child(ui::icon(icon, color))
        .child(text(label).font(ty::LABEL_MEDIUM).color(color));
    let mut reasons = col().min_w(0.0).w(0.0).grow(1.0).gap(3.0);
    if expanded {
        let passed = e.results.iter().filter(|c| c.pass).count();
        reasons = reasons.child(
            text(format!("{passed} of {} checks passed", e.results.len()))
                .font(ty::LABEL)
                .color(m.fg_muted),
        );
    } else if e.status == Filter::Ready {
        reasons = reasons.child(text("All requirements passed").font(ty::LABEL).color(m.fg_muted));
    } else if e.status == Filter::Draft {
        reasons = reasons.child(text("Waiting for author to publish").font(ty::LABEL).wrap().color(m.fg_muted));
    } else {
        for c in e.results.iter().filter(|c| !c.pass) {
            reasons = reasons.child(text(c.detail.clone()).wrap().font(ty::LABEL).color(m.fg));
        }
    }
    let toggle = row()
        .key(format!("queue/row/{n}"))
        .role("button")
        .label(format!(
            "{} checks for #{n} · {} · {label}",
            if expanded { "Hide" } else { "Show" },
            p.title
        ))
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .gap(12.0)
        .px(14.0)
        .py(12.0)
        .child(ui::icon(
            if expanded { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT },
            m.fg_muted,
        ))
        .child(pr)
        .child(status)
        .child(reasons);
    let toggle = ui::pressable(toggle, k).on_press(move |s: &mut State| {
        s.prs_ui.auto_merge.queue.expanded = (!expanded).then_some(n);
    });
    let open = Button::new(if preview { "Demo PR" } else { "Open PR" })
        .variant(ButtonVariant::Ghost)
        .help(if preview { "Switch to the demo and open this PR" } else { "Open this PR" })
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.is_local() {
                prs::open_demo_inbox(s, Some(n), tx);
            } else {
                prs::filter(s, PrFilter::All, tx);
                prs::select(s, n);
            }
        })
        .build(k)
        .key(format!("queue/open/{n}"));
    let mut block = col()
        .key(format!("queue/item/{n}"))
        .w_full()
        .border_sides([1., 0., 0., 0.], m.border)
        .child(
            row()
                .w_full()
                .center_y()
                .pr(12.0)
                .child(toggle)
                .child(row().w(80.0).center().child(open)),
        );
    if expanded {
        let mut details = col()
            .key(format!("queue/details/{n}"))
            .w_full()
            .pl(42.0)
            .pr(24.0)
            .py(12.0)
            .gap(6.0)
            .fill(m.pane)
            .child(ui::eyebrow("Rule results"));
        for c in &e.results {
            let (icon, color) = if c.pass {
                (&icons::CIRCLE_CHECK, m.success)
            } else {
                (&icons::CIRCLE_ALERT, m.warning)
            };
            details = details.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(ui::icon(icon, color).mt(2.0))
                    .child(text(c.detail.clone()).wrap().shrink().min_w(0.0).font(ty::LABEL).color(m.fg)),
            );
        }
        block = block.child(details);
    }
    block
}

pub(crate) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    prs::controls::dialogs(s, k, layer);
    let m = colors();
    let queue = &s.prs_ui.auto_merge.queue;
    let default = Rules::default();
    let rules = policy(s).map_or(&default, |p| &p.rules);
    let enabled = active_rules(s).is_some();
    let entries: Vec<_> = candidates(s).map(|p| entry(s, p, rules)).collect();
    let (mode, color, hint) = if s.is_local() {
        ("Preview", m.fg_muted, "Sample pull requests only. Rules here never merge changes. Demo PR opens the demo workspace.")
    } else if enabled {
        ("On", m.success, "Eligible pull requests merge automatically in this demo.")
    } else {
        (
            "Off",
            m.fg_muted,
            "Preview the repository rules. Expand a pull request to see every check.",
        )
    };
    let header = col()
        .w_full()
        .gap(5.0)
        .pt(22.0)
        .pb(15.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(text("Merge queue").font(ty::H1).color(m.fg))
                .child(
                    row()
                        .px(8.0)
                        .py(2.0)
                        .radius(10.0)
                        .fill(tint(m.bg, color, 0.12))
                        .child(text(mode).font(ty::LABEL_MEDIUM).color(color)),
                ),
        )
        .child(text(hint).font(ty::LABEL).color(m.fg_muted).wrap());
    let nav = row()
        .w_full()
        .center_y()
        .child(filters(queue, &entries, k))
        .child(spacer())
        .child(ui::icon(&icons::GIT_MERGE, m.fg_muted))
        .child(text(rules.method.label()).ml(7.0).font(ty::LABEL).color(m.fg_muted));
    let mut page = col().key("queue").w_full().h_full().min_h(0.0);
    if !s.sidebar_visible {
        page = page.child(crate::views::sidebar::collaboration_tabs(s));
    }
    let mut body = col().w_full().grow(1.0).min_h(0.0).px(24.0).child(header).child(nav);
    let mut list = col()
        .key("queue/list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default());
    let mut empty = true;
    for entry in &entries {
        if queue.filter == Filter::All || queue.filter == entry.status {
            empty = false;
            list = list.child(item(entry, queue.expanded == Some(entry.pr.number), s.is_local(), k));
        }
    }
    if empty {
        let (title, hint) = if entries.is_empty() {
            ("No open pull requests", "New pull requests and drafts will appear here.")
        } else {
            ("No matching pull requests", "Select All to see the full queue.")
        };
        body = body.child(ui::empty_state(
            "queue/empty",
            ui::EmptyKind::Detail,
            &icons::INBOX,
            title,
            hint,
            None,
        ));
    } else {
        let columns = row()
            .w_full()
            .h(36.0)
            .center_y()
            .fill(m.surface)
            .pl(42.0)
            .pr(106.0)
            .gap(12.0)
            .child(row().w(0.0).grow(1.0).child(ui::eyebrow("Pull request")))
            .child(row().w(92.0).child(ui::eyebrow("Status")))
            .child(row().w(0.0).grow(1.0).child(ui::eyebrow("Merge requirements")));
        body = body.child(columns).child(list);
    }
    page.child(body)
}
