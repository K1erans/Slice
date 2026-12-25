//! The updates there were, newest first: what each covered, and for every page it looked at what came of it, why, and
//! why it was looked at.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Spinner};
use slice_core::wiki::judge::{Check, Why};
use slice_core::wiki::plan::JobUse;
use slice_core::wiki::write::Removed;
use slice_core::wiki::{PageId, age};

use super::super::freshness;
use super::super::markup::{self, Links};
use super::super::report::{card, doing, duration, removed_row, section_head, tokens};
use super::super::setup::{counted, tool};
use super::super::sources::{follow, short};
use super::super::{Mode, open_page};
use super::{automatic, sentence};
use crate::autowiki::now;
use crate::autowiki::record::{Outcome, PageUpdate, UpdateRecord};
use crate::autowiki::update::Running;
use crate::icons;
use crate::state::{Route, State};
use crate::theme::{colors, ty};
use crate::ui;

/// How many updates show before **Show older**, and how many more it adds.
const STEP: usize = 20;

/// Which of the updates is open, and how far back they show.
#[derive(Default)]
pub struct List {
    open: Open,
    older: usize,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Open {
    #[default]
    Newest,
    Update(u32),
    None,
}

/// Goes to update `n` in the list.
pub fn open_update(s: &mut State, n: u32, tx: &mut Tx) {
    s.route = Route::AutoWiki;
    s.autowiki_ui.mode = Mode::Updates;
    let place = s.autowiki.updates.past.iter().position(|(m, _)| *m == n);
    s.autowiki_ui.updates.list = List {
        open: Open::Update(n),
        older: place.unwrap_or(0) / STEP * STEP,
    };
    tx.scroll_into_view(key(n));
}

fn key(n: u32) -> String {
    format!("autowiki/updates/{n}")
}

/// "2 pages updated, 1 proposal": what came of an update.
pub fn outcome_words(r: &UpdateRecord) -> String {
    if r.waits.is_some() {
        return "Waits for you".to_owned();
    }
    let saved = r.count(|o| matches!(o, Outcome::Saved { .. }));
    let proposed = r.count(|o| matches!(o, Outcome::Proposed { .. }));
    let failed = r.count(|o| matches!(o, Outcome::Failed { .. }));
    let mut parts = Vec::new();
    if saved > 0 {
        parts.push(format!("{} updated", counted(saved, "page")));
    }
    if proposed > 0 {
        parts.push(counted(proposed, "proposal"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if parts.is_empty() && r.finished.is_some() {
        return "No page needed a change".to_owned();
    }
    if r.finished.is_none() {
        parts.push("stopped early".to_owned());
    }
    let mut words = parts.join(", ");
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    words
}

/// The pages a record says need a change.
pub fn changing(r: &UpdateRecord) -> impl Iterator<Item = &PageUpdate> {
    let changes = |p: &&PageUpdate| p.check != Check::NoChange;
    r.pages.iter().filter(changes)
}

// ---------------------------------------------------------------------------
// The list

pub fn view(s: &State, k: &Kit) -> El {
    let m = colors();
    let past = &s.autowiki.updates.past;
    let mut c = col()
        .key("autowiki/updates/past")
        .w_full()
        .gap(12.0)
        .child(section_head(
            "Past updates",
            "Every page an update looked at, what it decided and why.",
        ));
    if past.is_empty() {
        let none = text(if automatic(&s.autowiki.updates) {
            "No updates yet. The first one starts after a pull request merges."
        } else {
            "No updates yet. Press Update now after something merges."
        })
        .key("autowiki/updates/none")
        .font(ty::LABEL)
        .color(m.fg_muted)
        .wrap()
        .px(16.0)
        .py(14.0);
        c = c.child(card("autowiki/updates/empty", [none]));
    }
    let list = &s.autowiki_ui.updates.list;
    let shown = STEP + list.older;
    for (i, (n, r)) in past.iter().take(shown).enumerate() {
        let open = match list.open {
            Open::Newest => i == 0,
            Open::Update(open) => open == *n,
            Open::None => false,
        };
        c = c.child(update(s, *n, r, open, k));
    }
    if past.len() > shown {
        c = c.child(
            Button::new("Show older")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.autowiki_ui.updates.list.older += STEP)
                .build(k)
                .key("autowiki/updates/older")
                .self_start(),
        );
    } else if let Some(Some(first)) = &s.autowiki_ui.last_run {
        c = c.child(first_wiki(first.pages.len(), first.started, k));
    }
    c
}

/// The run that wrote the wiki, which has a view of its own.
fn first_wiki(pages: usize, at: u64, k: &Kit) -> El {
    let m = colors();
    let line = row()
        .key("autowiki/updates/first")
        .role("button")
        .label("How this wiki was written")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .items_center()
        .on_press(|s: &mut State| s.autowiki_ui.mode = Mode::Run)
        .child(ui::icon(&icons::SPARKLES, m.fg_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text("The first wiki")
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .truncate(),
                )
                .child(
                    text(format!("{} · {}", age(at, now()), counted(pages, "page")))
                        .font(ty::META)
                        .color(m.fg_muted)
                        .truncate(),
                ),
        )
        .child(rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(m.fg_muted));
    card("autowiki/updates/first/card", [ui::pressable(line, k)])
}

/// What an update was about: its pull request, or how many.
fn about(r: &UpdateRecord) -> El {
    let m = colors();
    let title = |words: String| {
        text(words)
            .font(ty::LABEL_MEDIUM)
            .color(m.fg)
            .truncate()
            .shrink()
            .min_w(0.0)
    };
    let line = row().gap(6.0).items_center().min_w(0.0);
    match r.prs.as_slice() {
        _ if r.rebuild && r.finished.is_none() => {
            line.child(title("Rebuild of the wiki".to_owned()))
        }
        _ if r.rebuild => line.child(title("Rebuilt the wiki".to_owned())),
        [(n, words)] => line
            .child(text(format!("#{n}")).font(ty::LABEL_MONO).color(m.fg_muted))
            .child(title(words.clone())),
        [] if r.direct > 0 => line.child(title(format!(
            "{} pushed without a pull request",
            counted(r.direct, "commit")
        ))),
        [] => line.child(title("Checked the wiki".to_owned())),
        prs => line.child(title(counted(prs.len(), "merged pull request"))),
    }
}

/// One update: a line that opens to everything it did.
fn update(s: &State, n: u32, r: &UpdateRecord, open: bool, k: &Kit) -> El {
    let m = colors();
    let key = key(n);
    let failed = r.count(|o| matches!(o, Outcome::Failed { .. })) > 0;
    let (icon, color) = match () {
        _ if failed => (&icons::CIRCLE_ALERT, m.danger),
        _ if r.finished.is_none() => (&icons::CIRCLE_ALERT, m.warning),
        _ => (&icons::CIRCLE_CHECK, m.success),
    };
    let words = outcome_words(r);
    let ago = age(r.finished.unwrap_or(r.started), now());
    let line = row()
        .key(format!("{key}/open"))
        .role("button")
        .label(format!("{words}, {ago}"))
        .expanded(open)
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .items_center()
        .on_press(move |s: &mut State| {
            s.autowiki_ui.updates.list.open = if open { Open::None } else { Open::Update(n) };
        })
        .child(ui::icon(icon, color))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(about(r))
                .child(
                    text(format!("{ago} · {words}"))
                        .font(ty::META)
                        .color(m.fg_muted)
                        .truncate(),
                ),
        )
        .child(
            rune::icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                14.0,
            )
            .color(m.fg_muted),
        );
    let mut rows = vec![ui::pressable(line, k)];
    if open {
        rows.extend(details(s, &key, r, k));
    }
    card(&key, rows)
}

/// What an open update shows under its line.
fn details(s: &State, key: &str, r: &UpdateRecord, k: &Kit) -> Vec<El> {
    let m = colors();
    let mut out = Vec::new();
    if let Some(why) = &r.stopped {
        let words = text(format!("Stopped: {}", sentence(why)))
            .font(ty::LABEL)
            .color(m.fg)
            .wrap()
            .selectable(true);
        out.push(words.px(16.0).py(10.0));
    }
    if r.prs.len() > 1 || (r.direct > 0 && !r.prs.is_empty()) {
        let prs = r.prs.iter().map(|(n, title)| (*n, title.as_str()));
        let rows = pr_rows(s, key, prs.collect(), r.direct, k);
        out.push(rows.px(16.0).py(10.0));
    }
    let shown: Vec<Shown> = everything(r);
    out.extend(shown.iter().map(|page| page_row(s, key, page, None, k)));
    if shown.is_empty() && r.finished.is_some() {
        let words = "Nothing that merged is in any page's sources.";
        let words = text(words).font(ty::LABEL).color(m.fg_muted).wrap();
        out.push(words.px(16.0).py(10.0));
    }
    let taken: Vec<(&Shown, usize, &Removed)> = shown
        .iter()
        .flat_map(|p| {
            let removed = removed(p.outcome).iter().enumerate();
            removed.map(move |(i, one)| (p, i, one))
        })
        .collect();
    if !taken.is_empty() {
        let hint = "AutoWiki leaves out what it can't back up. If a sentence is right, copy it and add it yourself.";
        let head = col()
            .key(format!("{key}/removed"))
            .w_full()
            .px(16.0)
            .pt(14.0)
            .pb(8.0)
            .gap(2.0)
            .child(
                text("Removed by the checks")
                    .font(ty::LABEL_SEMIBOLD)
                    .color(m.fg),
            )
            .child(text(hint).font(ty::META).color(m.fg_muted).wrap());
        out.push(head);
        let several = taken.iter().any(|(p, ..)| p.id != taken[0].0.id);
        for (page, i, one) in taken {
            let line = removed_row(
                s,
                &format!("{key}/removed/{}/{i}", page.id),
                page.id,
                one,
                k,
            );
            out.push(if several && i == 0 {
                let of = text(page.title.to_owned()).font(ty::META).color(m.fg_muted);
                col()
                    .w_full()
                    .child(of.truncate().px(14.0).pt(10.0))
                    .child(line)
            } else {
                line
            });
        }
    }
    out.push(facts(r));
    out
}

/// Who ran it, on what, and what that used.
fn facts(r: &UpdateRecord) -> El {
    let m = colors();
    let mut words = vec![
        if r.asked {
            "You started it".to_owned()
        } else {
            "Automatic".to_owned()
        },
        tool(&r.runner),
    ];
    words.extend(used(&r.jobs));
    let words = text(words.join(" · ")).font(ty::META).color(m.fg_muted);
    let commits = format!("{} → {}", short(&r.from), short(&r.commit));
    row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .child(words.wrap().shrink().min_w(0.0))
        .child(
            text(commits)
                .font(ty::META_MONO)
                .color(m.fg_muted)
                .help(format!(
                    "What merged into {} between these commits",
                    r.branch
                ))
                .selectable(true),
        )
}

/// "5 AI jobs, 3 min, 98k tokens read and 9k written".
fn used(jobs: &[JobUse]) -> Option<String> {
    if jobs.is_empty() {
        return None;
    }
    let time = duration(jobs.iter().map(|j| j.secs).sum());
    let mut words = format!("{}, {time}", counted(jobs.len(), "AI job"));
    let said: Vec<_> = jobs.iter().filter_map(|j| j.usage.as_ref()).collect();
    if !said.is_empty() {
        let read = said.iter().map(|u| u.input + u.cached).sum();
        let written = said.iter().map(|u| u.output).sum();
        words.push_str(&format!(
            ", {} tokens read and {} written",
            tokens(read),
            tokens(written)
        ));
    }
    Some(words)
}

/// Pull requests with their titles, then the commits that came without one.
pub fn pr_rows(s: &State, key: &str, prs: Vec<(u32, &str)>, direct: usize, k: &Kit) -> El {
    const NAMED: usize = 8;
    let m = colors();
    let words = |t: String| {
        text(t)
            .font(ty::LABEL)
            .color(m.fg_muted)
            .truncate()
            .shrink()
            .min_w(0.0)
    };
    let mut c = col().key(format!("{key}/prs")).w_full().gap(4.0);
    for (n, title) in prs.iter().take(NAMED) {
        c = c.child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(rune::icon(&icons::GIT_PULL_REQUEST, 12.0).color(m.fg_muted))
                .child(freshness::pr(s, *n, &format!("{key}/pr/{n}"), k))
                .child(words((*title).to_owned())),
        );
    }
    let mut rest = Vec::new();
    if prs.len() > NAMED {
        rest.push(counted(prs.len() - NAMED, "more pull request"));
    }
    if direct > 0 {
        rest.push(format!(
            "{} without a pull request",
            counted(direct, "commit")
        ));
    }
    c.children((!rest.is_empty()).then(|| words(rest.join(", "))))
}

// ---------------------------------------------------------------------------
// A page in an update

/// A page an update looked at, or one it offers to add.
struct Shown<'a> {
    /// Part of a rebuild, which writes every page.
    rebuild: bool,
    id: PageId,
    title: &'a str,
    listed: &'a [Why],
    /// `None`: a page to add.
    check: Option<Check>,
    reason: &'a str,
    outcome: &'a Outcome,
}

fn everything(r: &UpdateRecord) -> Vec<Shown<'_>> {
    let looked = r.pages.iter().map(|p| shown(r, p));
    let created = r.created.iter().map(|c| Shown {
        rebuild: r.rebuild,
        id: c.id,
        title: &c.title,
        listed: &[],
        check: None,
        reason: &c.reason,
        outcome: &c.outcome,
    });
    looked.chain(created).collect()
}

fn shown<'a>(r: &UpdateRecord, p: &'a PageUpdate) -> Shown<'a> {
    Shown {
        rebuild: r.rebuild,
        id: p.id,
        title: &p.title,
        listed: &p.listed,
        check: Some(p.check),
        reason: &p.reason,
        outcome: &p.outcome,
    }
}

fn removed(outcome: &Outcome) -> &[Removed] {
    match outcome {
        Outcome::Saved { removed, .. } | Outcome::Proposed { removed } => removed,
        _ => &[],
    }
}

/// The page check and what came of it, in a word or two.
fn result(p: &Shown) -> &'static str {
    match (p.outcome, p.check) {
        (Outcome::Saved { .. }, _) => "Updated",
        (Outcome::Proposed { .. }, None) => "Page proposed",
        (Outcome::Proposed { .. }, Some(Check::Archive)) => "Archive proposed",
        (Outcome::Proposed { .. }, _) => "Change proposed",
        (Outcome::Unchanged, _) => "No change",
        (Outcome::TurnedDown, _) => "Rejected before",
        (Outcome::Failed { .. }, _) => "Failed",
        (Outcome::Waiting, None) => "Page to add",
        (Outcome::Waiting, Some(Check::Archive)) => "Suggest archiving",
        (Outcome::Waiting, Some(Check::NoChange)) => "No change",
        (Outcome::Waiting, _) if p.rebuild => "Not rebuilt yet",
        (Outcome::Waiting, Some(Check::Change | Check::Lost)) => "Needs a change",
    }
}

/// "Listed because it cites changed lines of `src/a.ts`, and names `x`, which is gone."
fn why_listed(listed: &[Why]) -> Option<String> {
    const NAMED: usize = 2;
    let mut why: Vec<String> = listed.iter().take(NAMED).map(Why::to_string).collect();
    if listed.len() > NAMED {
        why.push(format!(
            "for {}",
            counted(listed.len() - NAMED, "more reason")
        ));
    }
    (!why.is_empty()).then(|| format!("Checked because it {}.", why.join(", and ")))
}

/// A page: what came of it, why, and why it was looked at. `step`: what its job does now. A page that is there opens.
fn page_row(s: &State, key: &str, p: &Shown, step: Option<&str>, k: &Kit) -> El {
    let m = colors();
    let icon = |i, color| rune::icon(i, 14.0).color(color);
    let lead = match p.outcome {
        _ if step.is_some() => Spinner::new().size(13.0).color(m.fg_muted).build(k),
        Outcome::Saved { .. } => icon(&icons::CIRCLE_CHECK, m.success),
        Outcome::Proposed { .. } if p.check.is_none() => icon(&icons::FILE_PLUS, m.fg),
        Outcome::Proposed { .. } if p.check == Some(Check::Archive) => icon(&icons::ARCHIVE, m.fg),
        Outcome::Proposed { .. } => icon(&icons::FILE_PEN, m.fg),
        Outcome::Unchanged | Outcome::TurnedDown => icon(&icons::MINUS, m.fg_faint),
        Outcome::Failed { .. } => icon(&icons::CIRCLE_ALERT, m.danger),
        Outcome::Waiting => icon(&icons::CIRCLE_DOT, m.fg_faint),
    };
    let quiet = matches!(p.outcome, Outcome::Unchanged | Outcome::TurnedDown);
    let result = if step.is_some() {
        "Updating"
    } else {
        result(p)
    };
    let color = match p.outcome {
        Outcome::Failed { .. } => m.danger,
        _ if quiet => m.fg_muted,
        _ => m.fg,
    };
    let top = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            text(p.title.to_owned())
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(text(result).font(ty::META).color(color).nowrap());
    let mut words = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(top);
    let line = |t: String, font, color| {
        let links = Links {
            exists: &|_: &str| true,
            cites: &markup::Cites::default(),
            on_link: follow,
        };
        markup::rich(&markup::inline(&t), font, color, links)
    };
    if let Some(step) = step {
        let step = text(doing(step)).font(ty::META).color(m.fg_muted);
        words = words.child(step.truncate());
    } else {
        if !p.reason.is_empty() {
            words = words.child(line(p.reason.to_owned(), ty::LABEL, m.fg_muted));
        }
        if let Outcome::Failed { why } = p.outcome {
            words = words.child(line(sentence(why), ty::LABEL, m.danger));
        }
        if let Some(why) = why_listed(p.listed) {
            words = words.child(line(why, ty::META, m.fg_faint));
        }
    }
    let row_key = format!("{key}/page/{}", p.id);
    let mut e = row()
        .key(row_key)
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .items_start()
        .child(row().w(16.0).h(20.0).center().child(lead))
        .child(words);
    let offered = s.autowiki.updates.offers.iter();
    let there = s.autowiki.page(p.id).is_some()
        || offered
            .filter(|o| o.declined.is_none())
            .any(|o| o.id == p.id);
    let chevron = rune::icon(&icons::CHEVRON_RIGHT, 14.0);
    if there {
        let id = p.id;
        e = e
            .role("link")
            .label(format!("Open {}: {result}", p.title))
            .on_press(move |s: &mut State| open_page(s, id))
            .child(
                row()
                    .h(20.0)
                    .items_center()
                    .child(chevron.color(m.fg_faint)),
            );
        e = ui::pressable(e, k);
    } else {
        e = e.child(row().w(14.0));
    }
    e
}

/// The pages the running update changes, each with what its job does.
pub fn at_work(s: &State, running: &Running, k: &Kit) -> Option<El> {
    let r = &running.record;
    let at = |id: PageId| {
        let at = running.doing.iter().find(|(page, _)| *page == id);
        at.map(|(_, step)| step.as_str())
    };
    let looked = everything(r);
    let pages = looked
        .iter()
        .filter(|p| p.check != Some(Check::NoChange) || at(p.id).is_some());
    let m = colors();
    let mut c = col();
    let mut any = false;
    for page in pages {
        let line = page_row(s, "autowiki/updates/running", page, at(page.id), k);
        c = c.child(if any {
            line.border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        } else {
            line
        });
        any = true;
    }
    if !any && r.prs.is_empty() {
        return None;
    }
    if !any {
        let prs = r.prs.iter().map(|(n, title)| (*n, title.as_str()));
        let prs = pr_rows(s, "autowiki/updates/running", prs.collect(), r.direct, k);
        return Some(prs.px(16.0).py(10.0));
    }
    Some(c)
}
