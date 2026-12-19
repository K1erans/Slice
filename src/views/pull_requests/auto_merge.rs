//! The Auto-merge page. A connected repository gets the live queue (`live`); the demo and local checkouts keep the
//! sample queue and its rules dialog, which never dispatch a GitHub action.
mod custom;
pub(crate) mod live;
pub(crate) mod live_scenes;
pub(crate) mod queue;
use super::workspace::Dialog;
use crate::github::Method;
use crate::guide::{DoorKind, Guide, ReviewAction};
use crate::state::{ChecksState, PrState, PullRequest, State};
use crate::theme::{colors, size, ty};
use crate::{icons, ui};
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit, SegmentedControl};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Automation {
    queue: queue::Queue,
    /// The connected repository's queue page.
    live: live::Ui,
    draft: Rules,
    editor: custom::Editor,
    preview: Option<u32>,
    // Repository indices stay stable as new demo repositories are appended.
    policies: BTreeMap<usize, Policy>,
    decisions: BTreeMap<(usize, u32), ReviewAction>,
}

#[derive(Default)]
struct Policy {
    enabled: bool,
    rules: Rules,
}

fn policy(s: &State) -> Option<&Policy> {
    s.prs_ui.auto_merge.policies.get(&s.active_repo)
}

fn active_rules(s: &State) -> Option<&Rules> {
    policy(s).filter(|p| p.enabled).map(|p| &p.rules)
}

#[derive(Clone)]
struct Rules {
    custom: Vec<custom::Criterion>,
    method: Method,
    selected: [bool; 6],
    greptile: usize,
    rabbit: usize,
    lines: usize,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            custom: Vec::new(),
            method: Method::Squash,
            selected: [true, true, true, true, false, false],
            greptile: 4,
            rabbit: 4,
            lines: 250,
        }
    }
}

#[derive(Clone, Copy)]
enum Rule {
    Doors,
    Greptile,
    Rabbit,
    Approval,
    Size,
    Viewed,
}
const RULES: [Rule; 6] = [Rule::Doors, Rule::Greptile, Rule::Rabbit, Rule::Approval, Rule::Size, Rule::Viewed];

impl Rule {
    fn key(self) -> &'static str {
        match self {
            Self::Doors => "doors",
            Self::Greptile => "greptile",
            Self::Rabbit => "rabbit",
            Self::Approval => "approval",
            Self::Size => "lines",
            Self::Viewed => "viewed",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Doors => "Two-way doors only",
            Self::Greptile => "Greptile minimum",
            Self::Rabbit => "CodeRabbit minimum",
            Self::Approval => "Human approval",
            Self::Size => "Maximum changed lines",
            Self::Viewed => "All files reviewed",
        }
    }
}

// Both ratings are illustrative Slice demo values, on a common five-point scale.
// Tie evidence to the sample patch. A different patch needs fresh evidence.
struct Evidence {
    files: Vec<crate::state::FileDiff>,
    doors: Option<DoorKind>,
    greptile: Option<usize>,
    rabbit: Option<usize>,
    approved: bool,
}

fn doors(g: &Guide) -> Option<DoorKind> {
    if g.sections
        .iter()
        .any(|s| s.door.as_ref().is_some_and(|d| d.kind == DoorKind::OneWay))
    {
        return Some(DoorKind::OneWay);
    }
    (!g.sections.is_empty() && g.sections.iter().all(|s| s.door.is_some())).then_some(DoorKind::TwoWay)
}

fn sample(p: &PullRequest) -> Option<&'static Evidence> {
    static SAMPLES: std::sync::LazyLock<BTreeMap<u32, Evidence>> = std::sync::LazyLock::new(|| {
        crate::mock::pull_requests()
            .into_iter()
            .map(|p| {
                let (greptile, rabbit, approved) = match p.number {
                    1482 => (Some(5), Some(4), false),
                    1479 => (Some(3), None, false),
                    1471 => (Some(5), Some(5), true),
                    _ => (None, None, false),
                };
                let guide = if p.number == 1482 {
                    crate::mock_guide::pr_1482_guide()
                } else {
                    crate::views::review::shell_guide::small_guide(&p.title, "", &p.files)
                };
                (
                    p.number,
                    Evidence {
                        files: p.files,
                        doors: doors(&guide),
                        greptile,
                        rabbit,
                        approved,
                    },
                )
            })
            .collect()
    });
    SAMPLES.get(&p.number).filter(|e| {
        e.files.len() == p.files.len()
            && e.files
                .iter()
                .zip(&p.files)
                .all(|(a, b)| a.path == b.path && a.blob == b.blob && a.unified == b.unified)
    })
}

pub(crate) fn decision(s: &mut State, n: u32, action: ReviewAction) {
    if s.github.live.is_none() && action != ReviewAction::Comment {
        s.prs_ui.auto_merge.decisions.insert((s.active_repo, n), action);
    }
}

struct Check {
    pass: bool,
    detail: String,
}
fn check(pass: bool, detail: impl Into<String>) -> Check {
    Check {
        pass,
        detail: detail.into(),
    }
}
fn score(value: Option<usize>, limit: usize) -> Check {
    match value {
        Some(v) => check(v >= limit, format!("{v}/5")),
        None => check(false, "No score"),
    }
}

struct Evaluation {
    required_blockers: Vec<Check>,
    checks: [Check; 6],
}
impl Evaluation {
    fn blockers(&self, n: u32, r: &Rules) -> usize {
        r.custom.iter().filter(|x| x.outcome(n) != custom::Outcome::Pass).count()
            + self.required_blockers.len()
            + self.checks.iter().zip(r.selected).filter(|(c, on)| *on && !c.pass).count()
    }
}

fn evaluate(s: &State, p: &PullRequest, r: &Rules) -> Evaluation {
    let n = p.number;
    let s = s.local.demo().unwrap_or(s);
    let evidence = sample(p);
    let verdict = s.prs_ui.auto_merge.decisions.get(&(s.active_repo, n)).copied();
    let approved = verdict == Some(ReviewAction::Approve) || evidence.is_some_and(|e| e.approved);
    let mut required = Vec::new();
    if p.state != PrState::Open {
        required.push(check(false, "Draft · Waiting for ready status"));
    }
    if p.checks == ChecksState::Failing {
        required.push(check(false, "Checks failed"));
    } else if p.checks == ChecksState::Pending {
        required.push(check(false, "Checks pending"));
    }
    if verdict == Some(ReviewAction::RequestChanges) {
        required.push(check(false, "Changes requested"));
    }
    if !s.prs_ui.notes(n).is_empty() || crate::views::review::pr_guide(s, n).is_some_and(|g| !g.unsent().is_empty()) {
        required.push(check(false, "Unpublished comments"));
    }
    let lines = p.additions + p.deletions;
    let viewed = s.prs_ui.count(n);
    let risk = match evidence.and_then(|e| e.doors) {
        Some(DoorKind::TwoWay) => check(true, "Two-way"),
        Some(DoorKind::OneWay) => check(false, "One-way change"),
        None => check(false, "Risk unclassified"),
    };
    Evaluation {
        required_blockers: required,
        checks: [
            risk,
            score(evidence.and_then(|e| e.greptile), r.greptile),
            score(evidence.and_then(|e| e.rabbit), r.rabbit),
            check(approved, if approved { "Approved" } else { "Awaiting approval" }),
            check(lines <= r.lines, format!("{lines} lines")),
            check(viewed == p.files.len() && viewed > 0, format!("{viewed} / {} files", p.files.len())),
        ],
    }
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.is_local() || s.github.live.is_some() || s.github.dialog.is_some() {
        return false;
    }
    let Some(rules) = active_rules(s) else { return false };
    let method = rules.method;
    let ready: Vec<_> = s
        .pull_requests
        .iter()
        .filter(|p| p.state == PrState::Open && evaluate(s, p, rules).blockers(p.number, rules) == 0)
        .map(|p| p.number)
        .collect();
    for &n in &ready {
        super::controls::finish_demo(s, n, Some(method), true, tx);
    }
    !ready.is_empty()
}

fn candidates(s: &State) -> impl Iterator<Item = &PullRequest> {
    // Preview the parked demo by reference. Its PRs never enter the local inbox.
    s.local.demo().unwrap_or(s).pull_requests.iter().filter(|p| matches!(p.state, PrState::Open | PrState::Draft))
}

fn open(s: &mut State) {
    if s.github.live.is_some() {
        return;
    }
    let current = if s.route == crate::state::Route::AutoMerge {
        s.prs_ui.auto_merge.queue.expanded
    } else {
        super::current_filter(s)
            .and_then(|filter| super::shown_for(s, filter))
            .map(|p| p.number)
    };
    let preview = candidates(s)
        .find(|p| Some(p.number) == current)
        .or_else(|| candidates(s).next())
        .map(|p| p.number);
    let rules = policy(s).map(|policy| policy.rules.clone()).unwrap_or_default();
    let auto = &mut s.prs_ui.auto_merge;
    auto.preview = preview;
    auto.draft = rules;
    auto.editor = Default::default();
    s.github.dialog = Some(Dialog::AutoMerge);
}

pub(crate) fn button(s: &State, k: &Kit) -> El {
    let setup = s.route == crate::state::Route::AutoMerge && active_rules(s).is_none();
    let label = if s.is_local() { "Preview rules" } else if setup { "Set up auto-merge" } else { "Merge rules" };
    Button::new(label)
        .icon(&icons::SETTINGS)
        .help(if s.is_local() { "Try merge rules on sample pull requests" } else { "Manage auto-merge for all pull requests in this repository" })
        .on_press(open)
        .build(k)
        .key("prs/auto-merge")
}

pub(super) fn indicator(s: &State, p: &PullRequest) -> Option<El> {
    let rules = active_rules(s)?;
    if p.state != PrState::Open || s.github.live.is_some() {
        return None;
    }
    let count = evaluate(s, p, rules).blockers(p.number, rules);
    let hint = match count {
        0 => "Ready to auto-merge".to_owned(),
        1 => "Auto-merge · 1 requirement unmet".to_owned(),
        _ => format!("Auto-merge · {count} requirements unmet"),
    };
    Some(
        rune::icon(&icons::LIST_CHECKS, 14.0)
            .color(colors().warning)
            .label(hint.clone())
            .help(hint)
            .key(format!("prs/auto/indicator/{}", p.number)),
    )
}

fn stepper(rule: Rule, rules: &Rules, on: bool, k: &Kit) -> El {
    let (current, step, max) = match rule {
        Rule::Size => (rules.lines, 50, 2000),
        Rule::Greptile => (rules.greptile, 1, 5),
        Rule::Rabbit => (rules.rabbit, 1, 5),
        _ => return rune::el(),
    };
    let control = move |up: bool| {
        let (action, icon) = if up {
            ("Increase", &icons::PLUS)
        } else {
            ("Decrease", &icons::MINUS)
        };
        IconButton::new(icon)
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .label(format!("{action} {}", rule.label()))
            .disabled(!on || if up { current >= max } else { current <= step })
            .on_press(move |s: &mut State| {
                let draft = &mut s.prs_ui.auto_merge.draft;
                let value = match rule {
                    Rule::Greptile => &mut draft.greptile,
                    Rule::Rabbit => &mut draft.rabbit,
                    Rule::Size => &mut draft.lines,
                    _ => return,
                };
                *value = if up {
                    (*value + step).min(max)
                } else {
                    value.saturating_sub(step).max(step)
                };
            })
            .build(k)
            .key(format!("prs/auto/{}/{}", rule.key(), if up { "plus" } else { "minus" }))
    };
    let label = if step == 1 { format!("{current} / 5") } else { current.to_string() };
    row()
        .center_y()
        .gap(3.0)
        .radius(size::RADIUS_MD)
        .fill(colors().bg)
        .child(control(false))
        .child(
            row()
                .w(45.0)
                .center()
                .child(text(label).font(ty::LABEL_MONO).color(if on { colors().fg } else { colors().fg_faint })),
        )
        .child(control(true))
}

fn result(c: &Check, on: bool) -> El {
    let m = colors();
    let (icon, color) = if !on {
        (&icons::MINUS, m.fg_faint)
    } else if c.pass {
        (&icons::CIRCLE_CHECK, m.success)
    } else {
        (&icons::CIRCLE_ALERT, m.warning)
    };
    row()
        .gap(6.0)
        .center_y()
        .child(rune::icon(icon, 14.0).color(color))
        .child(text(c.detail.clone()).font(ty::LABEL).color(if on { m.fg } else { m.fg_faint }))
}

/// The preview always covers the whole repository, even from a filtered inbox.
fn previews(s: &State, k: &Kit) -> El {
    let m = colors();
    let auto = &s.prs_ui.auto_merge;
    let r = &auto.draft;
    let mut list = col()
        .key("prs/auto/previews")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(5.0)
        .scroll(rune::ScrollSpec::default());
    let mut ready = 0;
    let mut total = 0;
    for p in candidates(s) {
        total += 1;
        let n = p.number;
        let report = evaluate(s, p, r);
        let blockers = report.blockers(n, r);
        let (status, color) = if p.state == PrState::Draft {
            ("Draft".into(), m.fg_faint)
        } else if blockers == 0 {
            ready += 1;
            ("Ready to merge".into(), m.success)
        } else if let Some(reason) = report.required_blockers.first() {
            (reason.detail.clone(), m.warning)
        } else if blockers == 1 {
            ("1 requirement unmet".into(), m.warning)
        } else {
            (format!("{blockers} requirements unmet"), m.warning)
        };
        let selected = auto.preview == Some(n);
        let row = col()
            .key(format!("prs/auto/preview/{n}"))
            .w_full()
            .px(10.0)
            .py(9.0)
            .gap(5.0)
            .radius(size::RADIUS_MD)
            .role("button")
            .label(format!("Preview #{n} · {}", p.title))
            .help(p.title.clone())
            .child(text(p.title.clone()).truncate().font(ty::LABEL_MEDIUM).color(m.fg))
            .child(
                row()
                    .center_y()
                    .gap(8.0)
                    .child(text(format!("#{n}")).font(ty::META_MONO).color(m.fg_muted))
                    .child(text(status).font(ty::META).color(color).truncate().shrink().min_w(0.0)),
            );
        let row = if selected {
            row.fill(m.muted).border(1.0, m.border_strong)
        } else {
            row
        };
        list = list.child(ui::pressable(row, k).on_press(move |s: &mut State| s.prs_ui.auto_merge.preview = Some(n)));
    }
    if total == 0 {
        list = list.child(
            text("No open pull requests. Rules will apply when a PR opens.")
                .wrap()
                .font(ty::LABEL)
                .color(m.fg_muted),
        );
    }
    col()
        .w(248.0)
        .h(376.0)
        .pr(12.0)
        .gap(10.0)
        .border_sides([0., 1., 0., 0.], m.border)
        .child(ui::eyebrow("Preview all PRs"))
        .child(list)
        .child(
            text(format!("{ready} of {total} ready to merge"))
                .font(ty::LABEL_MEDIUM)
                .color(m.fg_muted),
        )
}

pub(super) fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let auto = &s.prs_ui.auto_merge;
    let active = active_rules(s).is_some();
    let r = &auto.draft;
    let report = auto
        .preview
        .and_then(|n| candidates(s).find(|p| p.number == n))
        .map(|p| evaluate(s, p, r));
    let m = colors();
    let mut summary = row().w_full().center_y().gap(10.0);
    if let (Some(n), Some(report)) = (auto.preview, &report) {
        let required = match report.required_blockers.as_slice() {
            [] => check(true, "Required checks passed"),
            [one] => check(false, one.detail.clone()),
            reasons => check(false, format!("{} required checks unmet", reasons.len())),
        };
        summary = summary
            .child(text(format!("Preview #{n}")).font(ty::LABEL_SEMIBOLD).color(m.fg))
            .child(spacer())
            .child(result(&required, true));
    } else {
        summary = summary.child(text("Repository rules").font(ty::LABEL_SEMIBOLD).color(m.fg));
    }
    let mut list = col()
        .key("prs/auto/rule-list")
        .w_full()
        .px(12.0)
        .py(4.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface);
    for rule in RULES {
        let i = rule as usize;
        let on = r.selected[i];
        list = list.child(
            row()
                .w_full()
                .center_y()
                .gap(12.0)
                .h(40.0)
                .border_sides([if i == 0 { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0], m.border)
                .child(
                    Checkbox::new(on)
                        .label(rule.label())
                        .on_toggle(move |s: &mut State| s.prs_ui.auto_merge.draft.selected[i] ^= true)
                        .build(k)
                        .key(format!("prs/auto/{}", rule.key())),
                )
                .child(spacer())
                .child(stepper(rule, r, on, k))
                .children(
                    report
                        .as_ref()
                        .map(|report| row().w(152.0).center_y().child(result(&report.checks[i], on))),
                ),
        );
    }
    let methods = SegmentedControl::new(&Method::ALL.map(Method::label), Method::ALL.iter().position(|&x| x == r.method))
        .label("Merge method")
        .fit()
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.prs_ui.auto_merge.draft.method = Method::ALL[i])
        .build(k)
        .key("prs/auto/method");
    let editor = col()
        .min_w(0.0)
        .grow(1.0)
        .gap(10.0)
        .child(summary)
        .child(custom::tabs(auto, k))
        .child(if auto.editor.open { custom::view(auto, k) } else { list })
        .child(
            row()
                .w_full()
                .center_y()
                .child(text("Merge method").font(ty::LABEL_MEDIUM).color(m.fg))
                .child(spacer())
                .child(methods),
        )
        .child(
            text(if auto.editor.unfinished() {
                "Finish your custom rule to save changes."
            } else {
                "Demo only · Sample scores out of 5. All selected rules must pass."
            })
            .font(ty::META)
            .color(m.fg_muted),
        );
    let mut d = ui::confirm_dialog(
        "prs/auto",
        format!("Auto-merge · {}", s.local.demo().unwrap_or(s).repo().full_name()),
        if s.is_local() { "Update preview" } else if active { "Save rules" } else { "Enable auto-merge" },
        ui::ConfirmTone::Primary,
    )
    .width(858.0)
    .description(if s.is_local() {
        "Preview these rules on sample pull requests. No pull requests will be merged."
    } else {
        "One set of rules for all current and future pull requests. Drafts wait until ready for review."
    })
    .child(row().w_full().gap(18.0).child(previews(s, k)).child(editor))
    .enabled(!auto.editor.unfinished());
    if active {
        d = d.footer_lead(
            Button::new("Disable auto-merge")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    if let Some(policy) = s.prs_ui.auto_merge.policies.get_mut(&s.active_repo) {
                        policy.enabled = false;
                    }
                    s.github.dialog = None;
                    s.toast("Auto-merge disabled for all PRs", false, tx);
                })
                .build(k)
                .key("prs/auto/disable"),
        );
    }
    d.on_confirm(|s: &mut State, tx: &mut Tx| {
        if s.github.live.is_some() || s.github.dialog != Some(Dialog::AutoMerge) || s.prs_ui.auto_merge.editor.unfinished() {
            return;
        }
        let rules = std::mem::take(&mut s.prs_ui.auto_merge.draft);
        let enabled = !s.is_local();
        s.prs_ui.auto_merge.policies.insert(s.active_repo, Policy { enabled, rules });
        s.github.dialog = None;
        if !enabled {
            queue::show(s);
            return;
        }
        s.toast("Auto-merge enabled for all PRs", false, tx);
        poll(s, tx);
    })
    .build(|s| s.github.dialog = None, k, layer);
}
