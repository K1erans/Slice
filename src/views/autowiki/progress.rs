//! The first wiki while it is written, when it stopped, and once it is done: a strip in the page list, and a view of
//! every page's state, of the sentences the checks took out and of what the AI jobs used.
//!
//! The run is the one in [`First`], else the newest on disk ([`AutoWikiUi::last_run`](super::AutoWikiUi)).

use rune::{El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Progress, Spinner};
use slice_core::wiki::age;
use slice_core::wiki::plan::{JobKind, JobUse};
use slice_core::wiki::text as wiki_text;
use slice_core::wiki::write::{Removed, RemovedWhy};

use super::markup::{self, Links};
use super::setup::{counted, tool};
use super::sources::{self, follow, short};
use super::{Mode, find, open_page};
use crate::autowiki::first::{self, First};
use crate::autowiki::now;
use crate::autowiki::record::{PageRun, PageState, Record};
use crate::icons;
use crate::state::{Route, State};
use crate::theme::{colors, size, ty};
use crate::ui;

/// The widest the view gets.
const RUN_W: f32 = 760.0;

/// How a run stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    Writing { stopping: bool },
    Paused,
    Elsewhere,
    Finished,
}

/// The run on show, and how it stands.
fn run(s: &State) -> Option<(&Record, Standing)> {
    match &s.autowiki.first {
        First::Writing(w) => Some((
            &w.record,
            Standing::Writing {
                stopping: w.stopping,
            },
        )),
        First::Paused(r) => Some((r, Standing::Paused)),
        First::Elsewhere(r) => Some((r, Standing::Elsewhere)),
        First::None => Some((
            s.autowiki_ui.last_run.as_ref()?.as_deref()?,
            Standing::Finished,
        )),
        First::Planning(_) | First::NoPlan(_) | First::Planned(_) => None,
    }
}

/// There is a run to show.
pub fn has_run(s: &State) -> bool {
    run(s).is_some()
}

/// The branch `commit` was read from, when the run on show read it.
pub fn branch_of<'a>(s: &'a State, commit: &str) -> Option<&'a str> {
    let (record, _) = run(s)?;
    (record.commit == commit).then_some(record.branch.as_str())
}

/// What a page's job is doing now, while one runs.
fn step<'a>(s: &'a State, page: &PageRun) -> Option<&'a str> {
    let First::Writing(w) = &s.autowiki.first else {
        return None;
    };
    let running = w.running.iter().find(|(id, _)| *id == page.id);
    running.map(|(_, step)| step.as_str())
}

/// Reads the newest run once a wiki AutoWiki wrote is on screen, and forgets it when another starts or none of its
/// pages is left. True when something on screen changed.
pub fn poll(s: &mut State) -> bool {
    let over = matches!(s.autowiki.first, First::None);
    if !over || !s.autowiki.pages.iter().any(sources::written) {
        return s.autowiki_ui.last_run.take().is_some();
    }
    if s.route != Route::AutoWiki || s.autowiki_ui.last_run.is_some() {
        return false;
    }
    let last = s.autowiki.store().and_then(|store| store.last_run());
    s.autowiki_ui.last_run = Some(last.map(|l| Box::new(l.record)));
    true
}

fn show(s: &mut State) {
    s.autowiki_ui.mode = Mode::Run;
}

fn close(s: &mut State) {
    s.autowiki_ui.mode = Mode::Read;
}

fn dismiss(s: &mut State) {
    close(s);
    first::dismiss(s);
}

fn stop_button(stopping: bool, small: bool, key: &str, k: &Kit) -> El {
    let mut b = Button::new(if stopping { "Stopping…" } else { "Stop" })
        .disabled(stopping)
        .help("Stop writing. Finished pages stay, and you can go on later.")
        .on_press(first::stop);
    if small {
        b = b.control_size(ControlSize::Small);
    }
    b.build(k).key(key.to_owned())
}

/// Why a paused run isn't going on.
fn why_paused(r: &Record) -> String {
    let failed = r
        .pages
        .iter()
        .filter(|p| matches!(p.state, PageState::Failed { .. }))
        .count();
    match (&r.stopped, failed) {
        (Some(why), _) => why.clone(),
        (None, 0) => "Writing stopped before every page was done.".to_owned(),
        (None, n) => format!("{} couldn't be written.", counted(n, "page")),
    }
}

// ---------------------------------------------------------------------------
// The page list's part

/// Above the pages: how far the first wiki is. Pressing it opens its view.
pub fn strip(s: &State, k: &Kit) -> Option<El> {
    let m = colors();
    let spinner = || Spinner::new().size(14.0).color(m.fg_muted).build(k);
    let alert = |color| rune::icon(&icons::CIRCLE_ALERT, 14.0).color(color);
    let mut bar = None;
    let (lead, words, action): (El, String, Option<El>) = match &s.autowiki.first {
        First::None => return None,
        // The detail says it, and there are no pages to look at meanwhile.
        First::Planning(_) | First::NoPlan(_) | First::Planned(_)
            if s.autowiki.pages.is_empty() =>
        {
            return None;
        }
        First::Planning(_) => (spinner(), "Planning the wiki".into(), None),
        First::NoPlan(_) => (alert(m.danger), "The outline couldn't be made".into(), None),
        First::Planned(_) => (
            rune::icon(&icons::LIST_CHECKS, 14.0).color(m.fg_muted),
            "Check the proposed pages".into(),
            None,
        ),
        First::Writing(w) => {
            let (done, all) = (w.record.done(), w.record.pages.len());
            bar = Some(done as f32 / all.max(1) as f32);
            (
                spinner(),
                format!("Writing {} of {all}", (done + 1).min(all)),
                Some(stop_button(w.stopping, true, "autowiki/strip/stop", k)),
            )
        }
        First::Paused(r) => {
            bar = Some(r.done() as f32 / r.pages.len().max(1) as f32);
            (
                alert(m.warning),
                format!("Paused at {} of {}", r.done(), r.pages.len()),
                Some(
                    Button::new("Resume")
                        .control_size(ControlSize::Small)
                        .help(why_paused(r))
                        .on_press(first::resume)
                        .build(k)
                        .key("autowiki/strip/resume"),
                ),
            )
        }
        First::Elsewhere(_) => (
            rune::icon(&icons::PENCIL, 14.0).color(m.fg_muted),
            "Being written in another window".into(),
            None,
        ),
    };
    let open = row()
        .key("autowiki/strip/open")
        .role("button")
        .label(format!("{words}: show progress"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(size::RADIUS_MD)
        .fill(if s.autowiki_ui.mode == Mode::Run {
            m.muted
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(show)
        .child(lead)
        .child(
            text(words)
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    let line = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(ui::pressable(open, k))
        .children(action);
    let bar = bar.map(|v| {
        row()
            .w_full()
            .px(8.0)
            .child(Progress::new(Some(v)).build(k))
    });
    Some(
        col()
            .key("autowiki/strip")
            .w_full()
            .px(8.0)
            .py(8.0)
            .gap(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
            .child(line)
            .children(bar),
    )
}

/// Below the pages: a way to the last run, or to a first one in a wiki that never had any.
pub fn list_foot(s: &State, k: &Kit) -> Option<El> {
    if !s.is_local() || !matches!(s.autowiki.first, First::None) || s.autowiki.pages.is_empty() {
        return None;
    }
    let words = if matches!(&s.autowiki_ui.last_run, Some(Some(_))) {
        "How this wiki was written"
    } else if s.autowiki.pages.iter().any(sources::written) {
        return None;
    } else {
        "Generate a wiki…"
    };
    let m = colors();
    let open = row()
        .key("autowiki/list-foot/open")
        .role("button")
        .label(words)
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(size::RADIUS_MD)
        .fill(if s.autowiki_ui.mode == Mode::Run {
            m.muted
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(show)
        .child(rune::icon(&icons::SPARKLES, 14.0).color(m.fg_muted))
        .child(
            text(words)
                .font(ty::LABEL)
                .color(m.fg_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    Some(
        col()
            .key("autowiki/list-foot")
            .w_full()
            .px(8.0)
            .py(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .child(ui::pressable(open, k)),
    )
}

// ---------------------------------------------------------------------------
// The view

/// The run on show, or `None` when there is none.
pub fn view(s: &State, k: &Kit) -> Option<El> {
    let (record, standing) = run(s)?;
    let content =
        col()
            .w_full()
            .max_w(RUN_W)
            .gap(28.0)
            .child(head(record, standing, super::is_narrow(s), k));
    let pages = pages(s, record, k);
    let removed = removed(s, record, k);
    // Once it is done, what was taken out is what is left to look at.
    let content = if standing == Standing::Finished {
        content.children(removed).child(pages)
    } else {
        content.child(pages).children(removed)
    }
    .children(used(&record.jobs));
    Some(
        col()
            .key("autowiki/run")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .px(size::DETAIL_PX)
                    .pt(size::DETAIL_PT)
                    .pb(48.0)
                    .child(content),
            ),
    )
}

fn head(r: &Record, standing: Standing, narrow: bool, k: &Kit) -> El {
    let m = colors();
    let (done, all) = (r.done(), r.pages.len());
    let (title, says) = match standing {
        Standing::Writing { stopping: false } => (
            "Writing the wiki".to_owned(),
            "Pages show in the list as they finish. You can read them, or work elsewhere in Slice, meanwhile.".to_owned(),
        ),
        Standing::Writing { stopping: true } => (
            "Stopping".to_owned(),
            "Finished pages stay.".to_owned(),
        ),
        Standing::Paused => (format!("Paused at {done} of {all} pages"), why_paused(r)),
        Standing::Elsewhere => (
            "Being written in another window".to_owned(),
            "Another Slice window is writing this wiki.".to_owned(),
        ),
        Standing::Finished => (
            "How this wiki was written".to_owned(),
            "What the checks took out, how each page went and what the AI jobs used.".to_owned(),
        ),
    };
    let mut buttons: Vec<El> = Vec::new();
    match standing {
        Standing::Writing { stopping } => {
            buttons.push(stop_button(stopping, false, "autowiki/run/stop", k));
        }
        Standing::Paused => {
            let resume = Button::new("Resume")
                .help("Write the pages that are missing")
                .on_press(first::resume);
            buttons.push(ui::primary_when_actionable(resume, true, k).key("autowiki/run/resume"));
            buttons.push(
                Button::new("Dismiss")
                    .variant(ButtonVariant::Ghost)
                    .help("Leave the missing pages out. The wiki stays as it is.")
                    .on_press(dismiss)
                    .build(k)
                    .key("autowiki/run/dismiss"),
            );
        }
        Standing::Elsewhere => {}
        Standing::Finished => buttons.push(
            Button::new("Back to the wiki")
                .icon(&icons::BOOK_TEXT)
                .on_press(close)
                .build(k)
                .key("autowiki/run/close"),
        ),
    }
    let mut facts = vec![
        format!("{done} of {}", counted(all, "page")),
        tool(&r.runner),
    ];
    if let Some(finished) = r.finished.filter(|_| standing == Standing::Finished) {
        facts.push(format!("Finished {}", age(finished, now())));
    }
    let mut meta = row()
        .key("autowiki/run/facts")
        .w_full()
        .gap(8.0)
        .items_center()
        .flex_wrap();
    for fact in facts {
        meta = meta
            .child(text(fact).font(ty::LABEL).color(m.fg_muted))
            .child(ui::meta_dot());
    }
    meta = meta.child(
        row()
            .gap(5.0)
            .items_center()
            .child(
                text(format!("From {} at", r.branch))
                    .font(ty::LABEL)
                    .color(m.fg_muted),
            )
            .child(
                text(short(&r.commit).to_owned())
                    .font(ty::LABEL_MONO)
                    .color(m.fg_muted)
                    .selectable(true),
            ),
    );
    let bar = matches!(
        standing,
        Standing::Writing { .. } | Standing::Paused | Standing::Elsewhere
    )
    .then(|| {
        Progress::new(Some(done as f32 / all.max(1) as f32))
            .build(k)
            .label(format!("{done} of {all} pages written"))
    });
    let lead = matches!(standing, Standing::Writing { .. })
        .then(|| Spinner::new().size(16.0).color(m.fg_muted).build(k));
    let color = if standing == Standing::Paused && r.stopped.is_some() {
        m.fg
    } else {
        m.fg_muted
    };
    let buttons = (!buttons.is_empty()).then(|| row().gap(8.0).pt(1.0).children(buttons));
    // A narrow pane has no room for them beside the title.
    let (beside, below) = if narrow {
        (None, buttons)
    } else {
        (buttons, None)
    };
    col()
        .w_full()
        .gap(14.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(6.0)
                        .child(
                            row().gap(12.0).items_center().children(lead).child(
                                text(title)
                                    .font(ty::H1)
                                    .color(m.fg)
                                    .wrap()
                                    .role("heading")
                                    .shrink()
                                    .min_w(0.0),
                            ),
                        )
                        .child(
                            text(says)
                                .key("autowiki/run/says")
                                .font(ty::BODY)
                                .color(color)
                                .wrap()
                                .selectable(true),
                        ),
                )
                .children(beside),
        )
        .children(below)
        .child(meta)
        .children(bar)
}

/// The bordered card rows sit in, a hairline between each.
fn card(key: &str, rows: impl IntoIterator<Item = El>) -> El {
    let m = colors();
    let mut c = col()
        .key(key.to_owned())
        .w_full()
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_LG);
    for (i, r) in rows.into_iter().enumerate() {
        c = c.child(if i == 0 {
            r
        } else {
            r.border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        });
    }
    c
}

fn pages(s: &State, r: &Record, k: &Kit) -> El {
    card(
        "autowiki/run/pages",
        r.pages.iter().map(|p| page_row(s, p, k)),
    )
}

/// A page and how far it is. A finished one opens.
fn page_row(s: &State, p: &PageRun, k: &Kit) -> El {
    let m = colors();
    let icon = |i, color| rune::icon(i, 16.0).color(color);
    let step = step(s, p);
    // Under the title, and at the row's end.
    let (lead, below, end) = match (step, &p.state) {
        (Some(step), _) => (
            Spinner::new().size(14.0).color(m.fg_muted).build(k),
            Some((step.to_owned(), m.fg_muted)),
            "Writing".to_owned(),
        ),
        (None, PageState::Waiting) => (
            icon(&icons::CIRCLE_DOT, m.fg_faint),
            None,
            "Waiting".to_owned(),
        ),
        (None, PageState::Done { removed }) => (
            icon(&icons::CIRCLE_CHECK, m.success),
            None,
            if removed.is_empty() {
                String::new()
            } else {
                format!("{} removed", counted(removed.len(), "sentence"))
            },
        ),
        (None, PageState::Failed { why }) => (
            icon(&icons::CIRCLE_ALERT, m.danger),
            Some((why.clone(), m.danger)),
            "Failed".to_owned(),
        ),
    };
    let waiting = step.is_none() && matches!(p.state, PageState::Waiting);
    let mut words = col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(
        text(p.plan.title.clone())
            .font(ty::LABEL_MEDIUM)
            .color(if waiting { m.fg_muted } else { m.fg })
            .truncate(),
    );
    if let Some((below, color)) = below {
        let below = text(below).font(ty::META).color(color);
        words = words.child(if step.is_some() {
            below.truncate()
        } else {
            below.wrap().selectable(true)
        });
    }
    let mut line = row()
        .key(format!("autowiki/run/page/{}", p.id))
        .w_full()
        .min_h(40.0)
        .px(14.0)
        .py(8.0)
        .gap(12.0)
        .items_center()
        .child(row().size(16.0, 16.0).center().child(lead))
        .child(words)
        .child(text(end).font(ty::META).color(m.fg_muted).nowrap());
    if s.autowiki.page(p.id).is_some() {
        let id = p.id;
        line = line
            .role("link")
            .label(format!("Open {}", p.plan.title))
            .on_press(move |s: &mut State| open_page(s, id))
            .child(rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(m.fg_faint));
        line = ui::pressable(line, k);
    }
    line
}

/// What the checks took out, page by page, each sentence in full.
fn removed(s: &State, r: &Record, k: &Kit) -> Option<El> {
    let m = colors();
    let taken: Vec<(&PageRun, &[Removed])> = r
        .pages
        .iter()
        .filter_map(|p| match &p.state {
            PageState::Done { removed } if !removed.is_empty() => Some((p, removed.as_slice())),
            _ => None,
        })
        .collect();
    if taken.is_empty() {
        return None;
    }
    let mut c = col().key("autowiki/run/removed").w_full().gap(12.0).child(section_head(
        "Removed by the checks",
        "AutoWiki leaves out what it can't back up. If a sentence is right, copy it and add it to the page yourself.",
    ));
    for (p, removed) in taken {
        c = c.child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(p.plan.title.clone())
                        .font(ty::LABEL_SEMIBOLD)
                        .color(m.fg)
                        .truncate(),
                )
                .child(card(
                    &format!("autowiki/run/removed/{}", p.id),
                    removed
                        .iter()
                        .enumerate()
                        .map(|(i, one)| removed_row(s, p, i, one, k)),
                )),
        );
    }
    Some(c)
}

fn section_head(title: &str, hint: &str) -> El {
    let m = colors();
    col()
        .w_full()
        .gap(2.0)
        .child(
            text(title.to_owned())
                .font(ty::H2)
                .color(m.fg)
                .role("heading"),
        )
        .child(
            text(hint.to_owned())
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        )
}

fn removed_row(s: &State, p: &PageRun, i: usize, r: &Removed, k: &Kit) -> El {
    let m = colors();
    let why = match r.why {
        RemovedWhy::ReasonNotStated => "It gives a reason that nothing in the repository states.",
        RemovedWhy::QuoteNotFound => "Slice couldn't find the words its source was said to have.",
        RemovedWhy::SourceGone => "The lines it cited don't exist.",
    };
    let exists = |name: &str| find(s, name).is_some();
    let page = s.autowiki.page(p.id);
    // A person gets the markers whose sources the page still has.
    let sentence = wiki_text::map_markers(&r.sentence, |id| {
        page.is_some_and(|p| p.sources.contains_key(id))
            .then(|| id.to_owned())
    });
    let links = Links {
        exists: &exists,
        cites: &markup::Cites::default(),
        on_link: follow,
    };
    let mut words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(markup::rich(
            &markup::inline(&wiki_text::plain(&r.sentence)),
            ty::LABEL,
            m.fg,
            links,
        ));
    if !r.instead.is_empty() {
        let instead = markup::inline(&wiki_text::plain(&r.instead)).text;
        words = words.child(
            text(format!("Now reads: {instead}"))
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap()
                .selectable(true),
        );
    }
    words = words.child(text(why).font(ty::META).color(m.fg_muted).wrap());
    row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(12.0)
        .items_start()
        .child(words)
        .child(
            Button::new("Copy")
                .icon(&icons::COPY)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.copy(sentence.clone());
                    s.toast("Copied the sentence", false, tx);
                })
                .build(k)
                .key(format!("autowiki/run/removed/{}/{i}/copy", p.id)),
        )
}

// ---------------------------------------------------------------------------
// What it used

/// "840", "12k", "1.4M".
fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..999_500 => format!("{}k", (n + 500) / 1_000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// "42 s", "3 min", "1 h 5 min".
fn duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3_570 => format!("{} min", (secs + 30) / 60),
        _ => {
            let min = (secs + 30) / 60;
            format!("{} h {} min", min / 60, min % 60)
        }
    }
}

/// A table of the jobs by kind: how many, their tokens where the tool said, and their time.
fn used(jobs: &[JobUse]) -> Option<El> {
    if jobs.is_empty() {
        return None;
    }
    let m = colors();
    let cells = |jobs: &[&JobUse]| -> [String; 5] {
        let sum = |f: fn(&slice_core::job::Usage) -> u64| {
            let said: Vec<u64> = jobs
                .iter()
                .filter_map(|j| j.usage.as_ref())
                .map(f)
                .collect();
            if said.is_empty() {
                "–".to_owned()
            } else {
                tokens(said.iter().sum())
            }
        };
        [
            jobs.len().to_string(),
            sum(|u| u.input),
            sum(|u| u.cached),
            sum(|u| u.output),
            duration(jobs.iter().map(|j| j.secs).sum()),
        ]
    };
    let line = |name: &str, cells: [String; 5], head: bool, total: bool| {
        let font = if head { ty::META } else { ty::COUNT };
        let mut r = row()
            .w_full()
            .h(if head { 30.0 } else { 34.0 })
            .px(14.0)
            .items_center()
            .role("row")
            .child(
                text(name.to_owned())
                    .font(if head {
                        ty::META
                    } else if total {
                        ty::LABEL_MEDIUM
                    } else {
                        ty::LABEL
                    })
                    .color(if head { m.fg_muted } else { m.fg })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        for (cell, w) in cells.into_iter().zip([44.0, 60.0, 64.0, 60.0, 78.0]) {
            r = r.child(
                row().w(w).justify_end().child(
                    text(cell)
                        .font(font)
                        .color(if total { m.fg } else { m.fg_muted })
                        .nowrap(),
                ),
            );
        }
        r
    };
    let mut rows = vec![line(
        "",
        ["Jobs", "Read", "Cached", "Written", "Time"].map(str::to_owned),
        true,
        false,
    )];
    for (kind, name) in [
        (JobKind::Outline, "Outline"),
        (JobKind::Page, "Pages"),
        (JobKind::ReasonCheck, "Reason checks"),
    ] {
        let of: Vec<&JobUse> = jobs.iter().filter(|j| j.kind == kind).collect();
        if !of.is_empty() {
            rows.push(line(name, cells(&of), false, false));
        }
    }
    let all: Vec<&JobUse> = jobs.iter().collect();
    rows.push(line("Total", cells(&all), false, true));
    let failed = jobs.iter().filter(|j| !j.ok).count();
    let silent = jobs.iter().filter(|j| j.usage.is_none()).count();
    let mut hint = "Tokens, as the coding tool counts them. Jobs run side by side, so the time adds up to more than you waited.".to_owned();
    if silent > 0 {
        hint.push_str(&format!(
            " The tool gave no count for {}.",
            counted(silent, "job")
        ));
    }
    if failed > 0 {
        hint.push_str(&format!(" {} failed.", counted(failed, "job")));
    }
    Some(
        col()
            .key("autowiki/run/used")
            .w_full()
            .gap(12.0)
            .child(section_head("What it used", &hint))
            .child(card("autowiki/run/used/table", rows).role("table")),
    )
}

// ---------------------------------------------------------------------------
// Headless scenes

/// `done` pages written, by a run that stands as `first` says.
fn scene(s: &mut State, done: usize, first: impl FnOnce(Record) -> First) {
    super::setup::scene_start(s);
    s.autowiki.pages = crate::mock_autowiki::written(now(), done);
    s.autowiki.first = first(crate::mock_autowiki::record(now(), done));
    s.autowiki_ui.mode = Mode::Run;
}

fn writing(record: Record) -> First {
    let done = record
        .pages
        .iter()
        .filter(|p| matches!(p.state, PageState::Done { .. }))
        .count();
    let reading = if done == 0 {
        "Read: README.md"
    } else {
        "Read: src/idempotency/store.ts"
    };
    let step = |i: usize, step: &str| (record.pages[done + i].id, step.to_owned());
    First::Writing(Box::new(first::Writing {
        running: vec![step(0, reading), step(1, "Grep: ledger")],
        stopping: false,
        record,
    }))
}

pub fn scene_writing(s: &mut State) {
    scene(s, 5, writing);
}

/// A finished page read while the rest are written.
pub fn scene_writing_read(s: &mut State) {
    scene_writing(s);
    let id = s.autowiki.pages[4].id;
    open_page(s, id);
}

/// Before the first page is done.
pub fn scene_writing_first(s: &mut State) {
    scene(s, 0, writing);
}

/// Stopped by a usage limit, one page failed.
pub fn scene_paused(s: &mut State) {
    scene(s, 5, |mut record| {
        record.pages[5].state = PageState::Failed {
            why: "Claude Code did not return a usable answer.".into(),
        };
        record.stopped = Some(super::setup::OVER_LIMIT.into());
        First::Paused(Box::new(record))
    });
}

pub fn scene_elsewhere(s: &mut State) {
    scene(s, 5, |record| First::Elsewhere(Box::new(record)));
}

pub fn scene_finished(s: &mut State) {
    let record = crate::mock_autowiki::record(now(), 13);
    scene(s, 13, |_| First::None);
    s.autowiki_ui.last_run = Some(Some(Box::new(record)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_read_short() {
        assert_eq!(
            [0, 999, 1_499, 84_500, 999_499, 999_500, 1_440_000].map(tokens),
            ["0", "999", "1k", "85k", "999k", "1.0M", "1.4M"]
        );
        assert_eq!(
            [0, 59, 60, 89, 3_569, 3_570, 3_900].map(duration),
            [
                "0 s",
                "59 s",
                "1 min",
                "1 min",
                "59 min",
                "1 h 0 min",
                "1 h 5 min"
            ]
        );
    }
}
