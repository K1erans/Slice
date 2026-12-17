//! The editor's live preview: the draft's conditions against every open pull request in the inbox, with what
//! matched, why one doesn't, or what it waits for.

use rune::{El, ScrollSpec, col, row, text};
use rune_kit::Kit;

use super::describe::verdict;
use super::editor::body_h;
use super::ui;
use crate::automations::eval::Verdict;
use crate::automations::{Rule, engine};
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};

fn verdicts(s: &State, draft: &Rule) -> Vec<(u32, Verdict)> {
    match ui(s).sample.as_ref().and_then(|x| x.preview.clone()) {
        Some(fixed) => fixed,
        None => engine::preview(s, draft),
    }
}

fn card(s: &State, n: u32, v: &Verdict) -> El {
    let m = colors();
    let title = s
        .github
        .live
        .as_ref()
        .and_then(|l| l.prs.iter().find(|p| p.number == n))
        .map_or_else(String::new, |p| p.title.clone());
    let (icon, color) = match v {
        Verdict::Match(_) => (&icons::CIRCLE_CHECK, m.success),
        Verdict::Miss(_) => (&icons::MINUS, m.fg_faint),
        Verdict::Waiting(_) => (&icons::HISTORY, m.warning),
    };
    let status = text(verdict(v).to_owned())
        .key(format!("automations/preview/{n}/verdict"))
        .font(ty::META)
        .color(if matches!(v, Verdict::Miss(_)) {
            m.fg_muted
        } else {
            color
        })
        .truncate()
        .shrink()
        .min_w(0.0);
    let mut c = col()
        .key(format!("automations/preview/{n}"))
        .w_full()
        .px(10.0)
        .py(9.0)
        .gap(4.0)
        .radius(size::RADIUS_MD)
        .help(title.clone())
        .child(text(title).truncate().font(ty::LABEL_MEDIUM).color(m.fg))
        .child(
            row()
                .w_full()
                .center_y()
                .gap(6.0)
                .child(text(format!("#{n}")).font(ty::META_MONO).color(m.fg_muted))
                .child(rune::icon(icon, 12.0).color(color))
                .child(status),
        );
    if let Verdict::Match(lines) = v {
        c = c
            .fill(m.surface)
            .border(1.0, m.border)
            .children(lines.iter().map(|l| {
                text(l.clone())
                    .font(ty::META)
                    .color(m.fg_muted)
                    .truncate()
                    .pl(2.0)
            }));
    }
    c
}

pub(super) fn view(s: &State, draft: &Rule, _k: &Kit) -> El {
    let m = colors();
    let all = verdicts(s, draft);
    let matched = all
        .iter()
        .filter(|(_, v)| matches!(v, Verdict::Match(_)))
        .count();
    let mut list = col()
        .key("automations/preview")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(5.0)
        .scroll(ScrollSpec::default());
    if all.is_empty() {
        list = list.child(
            text("No open pull requests. The rule applies when one opens.")
                .wrap()
                .w_full()
                .font(ty::LABEL)
                .color(m.fg_muted),
        );
    }
    for (n, v) in &all {
        list = list.child(card(s, *n, v));
    }
    col()
        .w(248.0)
        .h(body_h(s))
        .pr(12.0)
        .gap(10.0)
        .border_sides([0., 1., 0., 0.], m.border)
        .child(crate::ui::eyebrow("Open pull requests"))
        .child(list)
        .child(
            text(format!("{matched} of {} match now", all.len()))
                .key("automations/preview/count")
                .font(ty::LABEL_MEDIUM)
                .color(m.fg_muted),
        )
}
