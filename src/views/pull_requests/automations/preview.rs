//! The editor's live preview: the draft's conditions against every open pull request in the inbox, with what
//! matched, why one doesn't, or what it waits for. A merge rule is judged against the merge queue's facts instead:
//! Ready, Waiting or Blocked with the first reason, or why it doesn't apply.

use rune::{El, ScrollSpec, col, row, text};
use rune_kit::Kit;

use slice_core::rules::{self, Applies, MergeRule};

use super::describe::verdict;
use super::editor::{Editor, body_h};
use super::{merge, ui};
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

fn title(s: &State, n: u32) -> String {
    s.github
        .live
        .as_ref()
        .and_then(|l| l.prs.iter().find(|p| p.number == n))
        .map_or_else(String::new, |p| p.title.clone())
}

fn card(s: &State, n: u32, v: &Verdict) -> El {
    let m = colors();
    let title = title(s, n);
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

/// A merge rule's answer for one pull request.
enum Judged {
    Ready,
    Waiting(String),
    Blocked(String),
    /// Why it doesn't apply.
    No(String),
}

/// `rule` on `snap`. `broken`: the review settings file can't be read (a personal draft: a shared one is Blocked on
/// the file before it gets here), so a bot score without a template in the built-in defaults is blamed on the file
/// rather than on a missing template.
fn judge(
    rule: &MergeRule,
    snap: &rules::Snapshot,
    trusted: &[String],
    settings: &rules::ReviewSettings,
    broken: bool,
) -> Judged {
    let first = |r: &[rules::Reason]| {
        r.first().map_or_else(String::new, |r| {
            if broken && r.id == rules::Id::BotScore && settings.template(&r.evidence).is_none() {
                format!("Slice can’t read {}.", rules::SETTINGS_PATH)
            } else {
                r.text.clone()
            }
        })
    };
    match rules::evaluate(rule, snap, trusted, settings) {
        Applies::No(why) => Judged::No(why.first().cloned().unwrap_or_default()),
        Applies::Yes(rules::Verdict::Ready) => Judged::Ready,
        Applies::Yes(rules::Verdict::Waiting(r)) => Judged::Waiting(first(&r)),
        Applies::Yes(rules::Verdict::Blocked(r)) => Judged::Blocked(first(&r)),
    }
}

fn merge_card(s: &State, n: u32, j: &Judged) -> El {
    let m = colors();
    let title = title(s, n);
    let (icon, color, label, why) = match j {
        Judged::Ready => (&icons::CIRCLE_CHECK, m.success, "Ready", None),
        Judged::Waiting(why) => (&icons::HISTORY, m.warning, "Waiting", Some(why)),
        Judged::Blocked(why) => (&icons::CIRCLE_X, m.danger, "Blocked", Some(why)),
        Judged::No(why) => (&icons::MINUS, m.fg_faint, "Doesn’t apply", Some(why)),
    };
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
                .child(
                    text(label)
                        .key(format!("automations/preview/{n}/verdict"))
                        .font(ty::META)
                        .color(if matches!(j, Judged::No(_)) { m.fg_muted } else { color }),
                ),
        );
    if let Some(why) = why.filter(|w| !w.is_empty()) {
        c = c.child(
            text(why.clone())
                .key(format!("automations/preview/{n}/why"))
                .font(ty::META)
                .color(m.fg_muted)
                .wrap()
                .w_full(),
        );
    }
    if matches!(j, Judged::Ready) {
        c = c.fill(m.surface).border(1.0, m.border);
    }
    c
}

/// The merge draft against every pull request in the merge queue, under the review settings the queue judges its
/// kind of rule with: a shared rule with the repository's file, or the built-in settings without one, as the merge
/// App does; a personal rule with this device's sensitive paths while there is no file.
fn merge_list(s: &State, rule: &MergeRule, shared: bool) -> (El, String) {
    let m = colors();
    let trusted = merge::trusted(s);
    let queue = crate::merge_queue::queue(s);
    let settings = if shared {
        queue
            .and_then(|q| q.settings.as_ref())
            .map_or_else(rules::ReviewSettings::default, |f| f.in_force().clone())
    } else {
        crate::merge_queue::review_settings(s)
    };
    let broken = queue.is_some_and(|q| matches!(q.settings, Some(rules::SettingsFile::Broken(_))));
    // The queue blocks every shared verdict while the review settings file is broken, whatever the rule says: a
    // shared draft is judged the same, in the queue's own words.
    let file_blocks = queue
        .and_then(|q| q.settings.as_ref())
        .filter(|file| shared && matches!(file, rules::SettingsFile::Broken(_)))
        .and_then(|file| {
            let draft = rules::RulesFile::Rules(rules::MergeRules {
                version: rules::VERSION,
                trusted: trusted.clone(),
                rules: vec![rule.clone()],
            });
            rules::decide(&draft, file, &[], &rules::Snapshot::default()).shared
        })
        .and_then(|o| o.verdict.reasons().first().map(|r| r.text.clone()));
    let entries = queue.map(|q| q.entries.as_slice()).unwrap_or(&[]);
    let judged: Vec<(u32, Judged)> = entries
        .iter()
        .map(|e| match &file_blocks {
            Some(why) => (e.number, Judged::Blocked(why.clone())),
            None => (e.number, judge(rule, &e.snap, &trusted, &settings, broken)),
        })
        .collect();
    let ready = judged.iter().filter(|(_, j)| matches!(j, Judged::Ready)).count();
    let mut list = col()
        .key("automations/preview")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(5.0)
        .scroll(ScrollSpec::default());
    if judged.is_empty() {
        let words = if queue.is_some_and(|q| q.loading || q.file.is_none()) {
            "Reading the open pull requests…"
        } else {
            "No open pull requests. The rule applies when one opens."
        };
        list = list.child(text(words).wrap().w_full().font(ty::LABEL).color(m.fg_muted));
    }
    for (n, j) in &judged {
        list = list.child(merge_card(s, *n, j));
    }
    (list, format!("{ready} of {} ready now", judged.len()))
}

pub(super) fn view(s: &State, ed: &Editor, k: &Kit) -> El {
    let m = colors();
    let (list, count) = match merge::draft_rule(ed) {
        Some(rule) => merge_list(
            s,
            &rule,
            ed.merge.as_ref().is_some_and(|m| m.scope == merge::Scope::Shared),
        ),
        None => automation_list(s, &ed.draft, k),
    };
    col()
        .w(248.0)
        .h(body_h(s))
        .pr(12.0)
        .gap(10.0)
        .border_sides([0., 1., 0., 0.], m.border)
        .child(crate::ui::eyebrow("Open pull requests"))
        .child(list)
        .child(
            text(count)
                .key("automations/preview/count")
                .font(ty::LABEL_MEDIUM)
                .color(m.fg_muted),
        )
}

fn automation_list(s: &State, draft: &Rule, _k: &Kit) -> (El, String) {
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
    (list, format!("{matched} of {} match now", all.len()))
}
