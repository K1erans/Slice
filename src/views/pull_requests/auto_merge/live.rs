//! The connected repository's merge queue (AM-15, AM-20): every open pull request and draft with its shared verdict,
//! every reason, the rule behind it and the Merge button, independent of the inbox's search and filters.
//!
//! It only draws [`crate::merge_queue::MergeQueue`]; reading GitHub and judging stay there.

use crate::merge_queue::{self, Entry, MergeButton, MergeQueue, MergeState, Status};
use crate::state::{Route, State};
use crate::theme::{colors, ty};
use crate::views::pull_requests as prs;
use crate::views::pull_requests::automations::mode_label;
use crate::{icons, ui};
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, IconButton, IconButtonVariant, Kit,
    Spinner,
};
use slice_core::rules::{Mode, PrState, RulesFile, Severity};

/// The merge App's status line, pause buttons, banner and History panel (AM-33 to AM-35).
#[path = "app.rs"]
pub(crate) mod app;

/// The page's own state: the filter tab and the expanded row.
#[derive(Default)]
pub(crate) struct Ui {
    /// `None`: All.
    filter: Option<Status>,
    expanded: Option<u32>,
    /// The merge App's History panel is open.
    log: bool,
}

impl Ui {
    /// Expands row `n`, as clicking it does.
    pub(crate) fn expand(&mut self, n: u32) {
        self.expanded = Some(n);
    }

    /// Opens or closes the merge App's History panel without reading the log.
    pub(crate) fn show_log(&mut self, open: bool) {
        self.log = open;
    }
}

fn ui_mut(s: &mut State) -> &mut Ui {
    &mut s.prs_ui.auto_merge.live
}

/// Opens the page fresh: All, nothing expanded. Starts a read if none has run.
pub(crate) fn show(s: &mut State) {
    *ui_mut(s) = Ui::default();
    s.navigate(Route::AutoMerge);
    merge_queue::refreshed(s);
}

/// The status column's label, icon and colour. Waiting takes the warning gold, Blocked the error coral.
fn look(status: Status) -> (&'static str, &'static rune::Icon, rune::Color) {
    let m = colors();
    match status {
        Status::Ready => ("Ready", &icons::CIRCLE_CHECK, m.success),
        Status::Waiting => ("Waiting", &icons::HISTORY, m.warning),
        Status::Blocked => ("Blocked", &icons::CIRCLE_X, m.danger),
        Status::NoRule => ("No rule", &icons::CIRCLE_DOT, m.fg_muted),
    }
}

/// "Small refactors · Ask me", or `None` when no rule decided (no rule applies, or the file is broken).
fn rule_line(e: &Entry) -> Option<String> {
    let rule = e.decision.shared.as_ref()?.rule.as_ref()?;
    Some(format!("{}  ·  {}", rule.name, mode_label(rule.mode)))
}

fn automatic(e: &Entry) -> bool {
    let rule = e.decision.shared.as_ref().and_then(|o| o.rule.as_ref());
    rule.is_some_and(|r| r.mode == Mode::Automatic)
}

/// The shared verdict's reasons in its order, each line once: a required check the rule also names comes back from
/// the floor and from the rule.
fn reasons(e: &Entry) -> Vec<&slice_core::rules::Reason> {
    let all = e
        .decision
        .shared
        .as_ref()
        .map_or(&[][..], |o| o.verdict.reasons());
    let mut out: Vec<&slice_core::rules::Reason> = vec![];
    for r in all {
        if !out.iter().any(|seen| seen.text == r.text) {
            out.push(r);
        }
    }
    out
}

fn filters(ui: &Ui, q: &MergeQueue, k: &Kit) -> El {
    let m = colors();
    let c = q.counts();
    let mut tabs = row()
        .role("tablist")
        .label("Merge status")
        .center_y()
        .gap(4.0);
    let mut list = vec![
        (None, "all", "All", q.entries.len()),
        (Some(Status::Ready), "ready", "Ready", c.ready),
        (Some(Status::Waiting), "waiting", "Waiting", c.waiting),
        (Some(Status::Blocked), "blocked", "Blocked", c.blocked),
    ];
    if c.no_rule > 0 || ui.filter == Some(Status::NoRule) {
        list.push((Some(Status::NoRule), "no-rule", "No rule", c.no_rule));
    }
    for (filter, key, title, count) in list {
        let selected = ui.filter == filter;
        let mut tab = row()
            .key(format!("queue/filter/{key}"))
            .role("tab")
            .label(format!("{title} · {count}"))
            .focus_selected(selected)
            .h(36.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .child(text(title).font(ty::LABEL_MEDIUM).color(if selected {
                m.fg
            } else {
                m.fg_muted
            }))
            .child(text(count.to_string()).font(ty::COUNT).color(m.fg_muted));
        if selected {
            tab = tab.border_sides([0., 0., 2., 0.], m.primary);
        }
        tabs = tabs.child(ui::pressable(tab, k).on_press(move |s: &mut State| {
            let ui = ui_mut(s);
            ui.filter = filter;
            ui.expanded = None;
        }));
    }
    tabs
}

/// The Merge button, or what stands in its place while a merge runs. While another pull request merges (`elsewhere`),
/// the button waits: the queue runs one merge at a time.
fn merge_action(e: &Entry, merging: Option<&MergeState>, elsewhere: bool, k: &Kit) -> Option<El> {
    let m = colors();
    let n = e.number;
    let busy = |label: &str| {
        row()
            .key(format!("queue/merging/{n}"))
            .gap(6.0)
            .center_y()
            .child(Spinner::new().size(12.0).color(m.fg_muted).build(k))
            .child(text(label.to_owned()).font(ty::LABEL).color(m.fg_muted))
    };
    match merging {
        Some(MergeState::Checking) => return Some(busy("Checking…")),
        Some(MergeState::Merging) => return Some(busy("Merging…")),
        Some(MergeState::Merged) => {
            return Some(
                row()
                    .key(format!("queue/merged/{n}"))
                    .gap(6.0)
                    .center_y()
                    .child(ui::icon(&icons::CIRCLE_CHECK, m.success))
                    .child(text("Merged").font(ty::LABEL_MEDIUM).color(m.success)),
            );
        }
        Some(MergeState::Failed(_)) | None => {}
    }
    let button = Button::new("Merge")
        .icon(&icons::GIT_MERGE)
        .variant(ButtonVariant::Neutral);
    let button = match e.button() {
        MergeButton::Hidden => return None,
        MergeButton::Ready if elsewhere => button
            .disabled(true)
            .help("Another merge is running. Wait for it to finish."),
        MergeButton::Ready => button.help(format!("Merge #{n} now")),
        MergeButton::Disabled(why) => button.disabled(true).help(why),
    };
    Some(
        button
            .on_press(move |s: &mut State| merge_queue::merge(s, n))
            .build(k)
            .key(format!("queue/merge/{n}")),
    )
}

fn summary(e: &Entry) -> El {
    let m = colors();
    let all = reasons(e);
    let mut lines = col().min_w(0.0).w(0.0).grow(1.0).gap(2.0);
    let mut meta = vec![];
    match e.status() {
        Status::Ready => {
            lines = lines.child(
                text("Every requirement met")
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .wrap(),
            );
            if automatic(e) {
                meta.push("The merge App merges it".to_owned());
            }
        }
        Status::NoRule => {
            lines = lines.child(
                text("No merge rule applies")
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .wrap(),
            );
        }
        // The callout above the list carries the error; each row only says why it's blocked.
        Status::Blocked if e.decision.shared.as_ref().is_some_and(|o| o.rule.is_none()) => {
            lines = lines.child(
                text("Blocked until the rules file is fixed")
                    .font(ty::LABEL)
                    .color(m.fg)
                    .wrap(),
            );
        }
        Status::Waiting | Status::Blocked => {
            if let Some(first) = all.first() {
                lines = lines.child(text(first.text.clone()).font(ty::LABEL).color(m.fg).wrap());
            }
            if all.len() > 1 {
                meta.push(format!("+{} more", all.len() - 1));
            }
        }
    }
    meta.extend(rule_line(e));
    if !meta.is_empty() {
        lines = lines.child(
            text(meta.join("  ·  "))
                .font(ty::META)
                .color(m.fg_muted)
                .wrap(),
        );
    }
    lines
}

/// One line in the expanded panel: an icon in its role colour and wrapping text.
fn line(icon: &'static rune::Icon, color: rune::Color, words: String, tone: rune::Color) -> El {
    row()
        .w_full()
        .gap(8.0)
        .child(ui::icon(icon, color).mt(2.0))
        .child(
            text(words)
                .wrap()
                .shrink()
                .min_w(0.0)
                .font(ty::LABEL)
                .color(tone),
        )
}

fn section(title: &str) -> El {
    ui::eyebrow(title).mt(6.0)
}

fn details(e: &Entry) -> El {
    let m = colors();
    let n = e.number;
    let mut panel = col()
        .key(format!("queue/details/{n}"))
        .w_full()
        .pl(42.0)
        .pr(24.0)
        .pt(8.0)
        .pb(14.0)
        .gap(6.0)
        .fill(m.pane)
        .child(ui::eyebrow("Requirements"));
    let all = reasons(e);
    match e.status() {
        Status::Ready => {
            panel = panel.child(line(
                &icons::CIRCLE_CHECK,
                m.success,
                "Every requirement met".into(),
                m.fg,
            ));
        }
        Status::NoRule => {
            panel = panel.child(line(
                &icons::CIRCLE_DOT,
                m.fg_muted,
                "No shared merge rule applies, so nobody merges it from here.".into(),
                m.fg_muted,
            ));
        }
        Status::Waiting | Status::Blocked => {
            for r in all {
                let (icon, color) = match r.severity {
                    Severity::Blocked => (&icons::CIRCLE_X, m.danger),
                    Severity::Waiting => (&icons::HISTORY, m.warning),
                };
                panel = panel.child(line(icon, color, r.text.clone(), m.fg));
            }
        }
    }
    if let Some(rule) = e.decision.shared.as_ref().and_then(|o| o.rule.as_ref()) {
        panel = panel.child(section("Rule")).child(
            text(format!(
                "{}  ·  {}  ·  {}",
                rule.name,
                mode_label(rule.mode),
                crate::github::Method::from(rule.merge_method).label()
            ))
            .font(ty::LABEL)
            .color(m.fg)
            .wrap(),
        );
    }
    if !e.decision.skipped.is_empty() {
        panel = panel.child(section("Rules that don't apply"));
        for skip in &e.decision.skipped {
            panel = panel.child(
                text(format!("{}  ·  {}", skip.rule, skip.text))
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .wrap(),
            );
        }
    }
    if !e.decision.steps.is_empty() {
        panel = panel.child(section("Your steps"));
        for step in &e.decision.steps {
            let mine = step.verdict.reasons();
            if mine.is_empty() {
                panel = panel.child(line(
                    &icons::CIRCLE_CHECK,
                    m.success,
                    format!("Your rule {}: done", step.rule),
                    m.fg,
                ));
            }
            for r in mine {
                panel = panel.child(line(
                    &icons::USER,
                    m.fg_muted,
                    format!("Your rule {}: {}", step.rule, r.text),
                    m.fg,
                ));
            }
        }
    }
    for warning in &e.decision.warnings {
        panel = panel.child(line(&icons::CIRCLE_ALERT, m.warning, warning.clone(), m.fg));
    }
    panel
}

fn item(
    s: &State,
    e: &Entry,
    expanded: bool,
    merging: Option<&MergeState>,
    elsewhere: bool,
    k: &Kit,
) -> El {
    let m = colors();
    let n = e.number;
    let title = s
        .github
        .live
        .as_ref()
        .and_then(|l| l.prs.iter().find(|p| p.number == n))
        .map_or_else(|| format!("Pull request #{n}"), |p| p.title.clone());
    let (label, icon, color) = look(e.status());
    let mut meta = row().gap(8.0).center_y().min_w(0.0).child(
        text(format!("#{n}  ·  {}  →  {}", e.snap.author, e.snap.base))
            .font(ty::META)
            .color(m.fg_muted)
            .truncate()
            .shrink()
            .min_w(0.0),
    );
    if e.snap.state == PrState::Draft {
        meta = meta.child(Badge::new("Draft").variant(BadgeVariant::Neutral).build(k));
    }
    let pr = col()
        .min_w(0.0)
        .w(0.0)
        .grow(1.0)
        .gap(4.0)
        .child(
            text(title.clone())
                .wrap()
                .font(ty::LABEL_SEMIBOLD)
                .color(m.fg),
        )
        .child(meta);
    let status = row()
        .center_y()
        .gap(6.0)
        .w(92.0)
        .child(ui::icon(icon, color))
        .child(text(label).font(ty::LABEL_MEDIUM).color(color));
    let toggle = row()
        .key(format!("queue/row/{n}"))
        .role("button")
        .label(format!(
            "{} details for #{n} · {title} · {label}",
            if expanded { "Hide" } else { "Show" }
        ))
        .grow(1.0)
        .min_w(0.0)
        .gap(12.0)
        .px(14.0)
        .py(12.0)
        .child(
            ui::icon(
                if expanded {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                m.fg_muted,
            )
            .mt(2.0),
        )
        .child(pr)
        .child(status.mt(1.0))
        .child(summary(e));
    let toggle = ui::pressable(toggle, k).on_press(move |s: &mut State| {
        ui_mut(s).expanded = (!expanded).then_some(n);
    });
    let github = IconButton::new(&icons::EXTERNAL_LINK)
        .variant(IconButtonVariant::GhostMuted)
        .label("Open on GitHub")
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let Some(url) = s.github.live.as_ref().map(|l| l.repo.url(n)) else {
                return;
            };
            if tx.open_url(&url).is_err() {
                s.toast(
                    "Slice couldn’t open the link. Copy it into your browser.",
                    true,
                    tx,
                );
            }
        })
        .build(k)
        .key(format!("queue/github/{n}"));
    let actions = row()
        .w(ACTIONS_W)
        .pt(8.0)
        .gap(4.0)
        .center_y()
        .children(merge_action(e, merging, elsewhere, k))
        .child(spacer())
        .child(github);
    let mut block = col()
        .key(format!("queue/item/{n}"))
        .w_full()
        .border_sides([1., 0., 0., 0.], m.border)
        .child(row().w_full().pr(12.0).child(toggle).child(actions));
    if let Some(MergeState::Failed(why)) = merging {
        block = block.child(
            row()
                .key(format!("queue/failed/{n}"))
                .w_full()
                .pl(42.0)
                .pr(24.0)
                .pb(12.0)
                .gap(8.0)
                .child(ui::icon(&icons::CIRCLE_ALERT, m.danger).mt(2.0))
                .child(
                    text(format!("Not merged: {why}"))
                        .wrap()
                        .shrink()
                        .min_w(0.0)
                        .font(ty::LABEL)
                        .color(m.danger),
                ),
        );
    }
    if expanded {
        block = block.child(details(e));
    }
    block
}

/// The Merge button and the GitHub link.
const ACTIONS_W: f32 = 128.0;

fn rules_button(key: &str, primary: bool, k: &Kit) -> El {
    let b = Button::new("Merge rules")
        .icon(&icons::SETTINGS)
        .help("Add and edit the repository's merge rules on the Automations page")
        .on_press(|s: &mut State| prs::automations::show(s));
    ui::primary_when_actionable(b, primary, k).key(key.to_owned())
}

/// `https://github.com/<repo>/blob/<default branch>/.github/slice-merge.yml`.
fn file_url(s: &State) -> Option<String> {
    let live = s.github.live.as_ref()?;
    let branch = live
        .merge
        .read
        .as_ref()
        .map_or(live.repo.base.as_str(), |r| r.branch.as_str());
    Some(format!(
        "https://github.com/{}/blob/{branch}/{}",
        live.repo.name,
        crate::github::RULES_PATH
    ))
}

fn callouts(q: &MergeQueue, k: &Kit) -> Vec<El> {
    let mut out = vec![];
    if let Some(RulesFile::Broken(error)) = &q.file {
        let open = Button::new("Open the file on GitHub")
            .icon(&icons::EXTERNAL_LINK)
            .on_press(|s: &mut State, tx: &mut Tx| {
                let Some(url) = file_url(s) else { return };
                if tx.open_url(&url).is_err() {
                    s.toast(
                        "Slice couldn’t open the link. Copy it into your browser.",
                        true,
                        tx,
                    );
                }
            })
            .build(k)
            .key("queue/rules-file");
        out.push(
            Callout::danger()
                .title("The merge rules file can't be read, so every pull request is blocked")
                .description(error.to_string())
                .action(open)
                .build(k)
                .key("queue/broken"),
        );
    }
    if let Some(error) = &q.error {
        let again = Button::new("Try again")
            .icon(&icons::REFRESH_CW)
            .on_press(merge_queue::refreshed)
            .build(k)
            .key("queue/again");
        let title = if q.entries.is_empty() {
            "The merge queue couldn't be read"
        } else {
            "The merge queue couldn't be refreshed. It shows the last read."
        };
        out.push(
            Callout::warning()
                .title(title)
                .description(error.clone())
                .action(again)
                .build(k)
                .key("queue/error"),
        );
    }
    out
}

pub(crate) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    prs::controls::dialogs(s, k, layer);
    let m = colors();
    let live = s
        .github
        .live
        .as_ref()
        .expect("the live queue needs a connected repository");
    let q = &live.merge;
    let ui = &s.prs_ui.auto_merge.live;
    let missing = q.file == Some(RulesFile::Missing);
    let mut title = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(text("Merge queue").font(ty::TITLE).color(m.fg));
    if q.loading && q.file.is_some() {
        title = title.child(
            row()
                .key("queue/updating")
                .gap(6.0)
                .center_y()
                .child(Spinner::new().size(12.0).color(m.fg_muted).build(k))
                .child(text("Updating").font(ty::META).color(m.fg_muted)),
        );
    }
    title = title.child(spacer());
    if !missing {
        title = title.child(rules_button("queue/rules", false, k));
    }
    let header = col()
        .w_full()
        .gap(5.0)
        .pt(22.0)
        .pb(12.0)
        .child(title)
        .child(
            text(format!(
                "Every open pull request and draft in {}, judged by its shared merge rules. Inbox search and filters don't apply here.",
                live.repo.name
            ))
            .font(ty::LABEL)
            .color(m.fg_muted)
            .wrap(),
        )
        .child(app::line(s, ui, k).mt(4.0));
    let mut body = col()
        .w(0.0)
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .px(24.0)
        .child(header);
    let mut notes: Vec<El> = app::banner(s, k).into_iter().collect();
    notes.extend(callouts(q, k));
    if !notes.is_empty() {
        body = body.child(col().w_full().gap(8.0).pb(12.0).children(notes));
    }
    let page = col()
        .key("queue")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .fill(m.bg)
        .child(prs::controls::toolbar(s, k))
        .child(crate::views::sidebar::collaboration_tabs(s));
    // The page below the tabs: the queue, and the merge App's History panel beside it when open.
    let page = |body: El| {
        page.child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .min_w(0.0)
                .child(body)
                .children(app::panel(s, k)),
        )
    };
    if missing {
        let hint = format!(
            "{} has no merge rules yet. Add one and every open pull request shows here as Ready, Waiting or Blocked, with what it still needs.",
            live.repo.name
        );
        body = body.child(ui::empty_state(
            "queue/no-rules",
            ui::EmptyKind::Detail,
            &icons::LIST_CHECKS,
            "No merge rules yet",
            &hint,
            Some(rules_button("queue/no-rules/rules", true, k)),
        ));
        return page(body);
    }
    if q.file.is_none() && q.entries.is_empty() {
        if q.error.is_none() {
            body = body.child(
                col()
                    .key("queue/loading")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .gap(10.0)
                    .center()
                    .child(Spinner::new().size(20.0).color(m.fg_muted).build(k))
                    .child(
                        text("Reading the merge rules and open pull requests")
                            .font(ty::LABEL)
                            .color(m.fg_muted),
                    ),
            );
        }
        return page(body);
    }
    body = body.child(row().w_full().center_y().child(filters(ui, q, k)));
    let shown: Vec<&Entry> = q
        .entries
        .iter()
        .filter(|e| ui.filter.is_none_or(|f| f == e.status()))
        .collect();
    if shown.is_empty() {
        let (title, hint) = if q.entries.is_empty() {
            (
                "No open pull requests",
                "New pull requests and drafts show here with what they need to merge.",
            )
        } else {
            ("None here", "Select All to see the whole queue.")
        };
        body = body.child(ui::empty_state(
            "queue/empty",
            ui::EmptyKind::Detail,
            &icons::INBOX,
            title,
            hint,
            None,
        ));
        return page(body);
    }
    let columns = row()
        .w_full()
        .h(36.0)
        .center_y()
        .fill(m.surface)
        .pl(42.0)
        .pr(12.0 + ACTIONS_W + 14.0)
        .gap(12.0)
        .child(row().w(0.0).grow(1.0).child(ui::eyebrow("Pull request")))
        .child(row().w(92.0).child(ui::eyebrow("Status")))
        .child(row().w(0.0).grow(1.0).child(ui::eyebrow("What it needs")));
    let mut list = col()
        .key("queue/list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default());
    let running = q
        .merging
        .as_ref()
        .filter(|g| matches!(g.state, MergeState::Checking | MergeState::Merging))
        .map(|g| g.number);
    for e in shown {
        let merging = q
            .merging
            .as_ref()
            .filter(|g| g.number == e.number)
            .map(|g| &g.state);
        let elsewhere = running.is_some_and(|n| n != e.number);
        list = list.child(item(
            s,
            e,
            ui.expanded == Some(e.number),
            merging,
            elsewhere,
            k,
        ));
    }
    page(body.child(columns).child(list))
}
