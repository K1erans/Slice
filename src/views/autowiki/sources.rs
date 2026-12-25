//! What a page rests on: the numbers in its text, the Sources list below it, and whose page it is.
//!
//! A number scrolls to its source and marks it for a moment. A file source opens its lines in place, read from the
//! repository at the commit the page cites, on a thread; the rest opens on GitHub when origin is a github.com
//! repository, which is read once per wiki.

use std::borrow::Cow;
use std::thread::JoinHandle;

use rune::{El, Icon, ScrollSpec, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner, TextInput};
use slice_core::Result;
use slice_core::wiki::files::Excerpt;
use slice_core::wiki::text as wiki_text;
use slice_core::wiki::{Lines, Origin, Page, PageId, Revision, Source};

use super::markup::{self, Cites};
use super::{open_link, progress};
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::diff::syntax;

/// How long a source stays marked after its number was pressed, in seconds.
const MARKED: f64 = 1.8;
/// While something is being read, look this often whether it is there.
const LOOK_AGAIN: f64 = 0.03;
/// Opened lines get at most this much height; the rest scrolls.
const EXCERPT_H: f32 = 360.0;

/// What the reader keeps about sources.
#[derive(Default)]
pub struct Reader {
    /// The file source whose lines are open.
    pub open: Option<Open>,
    /// The source a number just led to, and when the mark goes (interface clock).
    marked: Option<(String, f64)>,
    pub github: GitHub,
    /// Inline answer composer for a gap on a page (`Answer this`).
    pub answering_gap: Option<(PageId, usize, TextEdit)>,
}

pub struct Open {
    pub page: PageId,
    pub source: String,
    pub lines: Reading,
}

pub enum Reading {
    Running(JoinHandle<Result<Excerpt>>),
    Done(Result<Excerpt>),
}

/// The `owner/name` origin has on github.com, if it is there.
#[derive(Default)]
pub enum GitHub {
    #[default]
    Unread,
    /// An error when the repository couldn't be read.
    Running(JoinHandle<Result<Option<String>>>),
    Read(Option<String>),
}

impl GitHub {
    fn name(&self) -> Option<&str> {
        match self {
            GitHub::Read(name) => name.as_deref(),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Words

/// The numbers of page `p`'s current text.
pub fn cites(p: &Page) -> Cites {
    cites_in(p.body(), |id| p.sources.get(id))
}

/// Page `p`'s text without the markers that are drawn as numbers, as a person who reads it would search it.
pub fn unnumbered(p: &Page) -> Cow<'_, str> {
    let body = p.body();
    if p.sources.is_empty() || !body.contains("[^") {
        return body.into();
    }
    let known = |id: &str| p.sources.contains_key(id);
    wiki_text::map_prose(body, |part| markup::without(part, known)).into()
}

/// The numbers of `body`, whose markers name `sources`.
pub fn cites_in<'a>(body: &str, sources: impl Fn(&str) -> Option<&'a Source>) -> Cites {
    Cites::of(body, |id| sources(id).map(describe))
}

/// "src/refunds/worker.ts:12-40", "#123", "9f3c2a1", "Note from kk, 23 Dec 2026".
fn describe(source: &Source) -> String {
    match source {
        Source::Code(l) | Source::Document(l) => format!("{}:{}", l.path, line_range(l)),
        Source::PullRequest { number } => format!("#{number}"),
        Source::Commit { id } => short(id).to_owned(),
        Source::Note(n) => format!("Note from {}, {}", n.by, day(&n.on)),
    }
}

fn line_range(l: &Lines) -> String {
    if l.start == l.end {
        l.start.to_string()
    } else {
        format!("{}-{}", l.start, l.end)
    }
}

/// The first seven characters of a commit id.
pub fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// "2026-12-23" as "23 Dec 2026"; anything else as it is.
fn day(on: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = on.split('-').map(str::parse::<usize>);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(y)), Some(Ok(m @ 1..=12)), Some(Ok(d @ 1..=31)), None) => {
            format!("{d} {} {y}", MONTHS[m - 1])
        }
        _ => on.to_owned(),
    }
}

/// How many statements of `body` cite nothing.
fn unsourced(body: &str) -> usize {
    wiki_text::unsourced(body)
}

/// AutoWiki wrote some of the page's revisions.
pub fn written(p: &Page) -> bool {
    p.revisions
        .iter()
        .any(|r| matches!(r.origin, Origin::AutoWiki(_) | Origin::Accepted(_)))
}

/// Where `source` is on github.com, when origin is there.
pub fn on_github(s: &State, source: &Source) -> Option<String> {
    url(s.autowiki_ui.reader.github.name()?, source)
}

/// Where `source` is on github.com, in the repository `name`. A note is only here.
fn url(name: &str, source: &Source) -> Option<String> {
    let at = match source {
        Source::Code(l) | Source::Document(l) => {
            let lines = if l.start == l.end {
                format!("#L{}", l.start)
            } else {
                format!("#L{}-L{}", l.start, l.end)
            };
            // GitHub renders Markdown, where a line has no place.
            let path = l.path.to_lowercase();
            let plain = if path.ends_with(".md") || path.ends_with(".markdown") {
                "?plain=1"
            } else {
                ""
            };
            format!("blob/{}/{}{plain}{lines}", l.commit, encoded(&l.path))
        }
        Source::PullRequest { number } => format!("pull/{number}"),
        Source::Commit { id } => format!("commit/{id}"),
        Source::Note(_) => return None,
    };
    Some(format!("https://github.com/{name}/{at}"))
}

/// A path as a URL spells it.
fn encoded(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Actions

/// A link or a number in a page's text was pressed.
pub fn follow(s: &mut State, link: &str, tx: &mut Tx) {
    match markup::cited(link) {
        Some(id) => show(s, id, tx),
        None => open_link(s, link, tx),
    }
}

/// Brings source `id` into view and marks it for a moment.
fn show(s: &mut State, id: &str, tx: &mut Tx) {
    let until = tx.clock() + MARKED;
    s.autowiki_ui.reader.marked = Some((id.to_owned(), until));
    tx.wake_at(until);
    tx.scroll_into_view(row_key(id));
}

fn row_key(id: &str) -> String {
    format!("autowiki/source/{id}")
}

/// Opens the lines behind source `id` of `page`, or closes them.
fn toggle(s: &mut State, page: PageId, id: &str, tx: &mut Tx) {
    if shown(s, page, id).is_some() {
        s.autowiki_ui.reader.open = None;
        return;
    }
    let offered = s.autowiki.updates.offers.iter().find(|o| o.id == page);
    let page_shown = s.autowiki.page(page).or(offered.map(|o| &o.page));
    let source = page_shown.and_then(|p| p.sources.get(id));
    let Some(Source::Code(lines) | Source::Document(lines)) = source else {
        return;
    };
    let lines = lines.clone();
    let reading = match s.local.location().cloned() {
        Some(at) => Reading::Running(std::thread::spawn(move || {
            let backend = at.backend();
            backend.connect()?;
            backend.wiki_lines(at.path(), &lines)
        })),
        None => Reading::Done(Err("The repository isn't open.".into())),
    };
    s.autowiki_ui.reader.open = Some(Open {
        page,
        source: id.to_owned(),
        lines: reading,
    });
    tx.wake_after(std::time::Duration::from_millis(20));
}

fn shown<'a>(s: &'a State, page: PageId, id: &str) -> Option<&'a Reading> {
    let open = s.autowiki_ui.reader.open.as_ref()?;
    (open.page == page && open.source == id).then_some(&open.lines)
}

/// Finds out where origin is, the first time a page with sources shows. When the repository can't be read, the next
/// page asks again.
pub fn find_github(s: &mut State, tx: &mut Tx) {
    if !matches!(s.autowiki_ui.reader.github, GitHub::Unread) {
        return;
    }
    let Some(at) = s.local.location().cloned() else {
        return;
    };
    s.autowiki_ui.reader.github = GitHub::Running(std::thread::spawn(move || {
        let backend = at.backend();
        backend.connect()?;
        let checkout = backend.checkout(at.path())?;
        Ok(crate::github::slug(checkout.origin.trim()).ok())
    }));
    tx.wake_after(std::time::Duration::from_millis(20));
}

/// Takes in what the threads read, and lets marks go. True when something on screen changed.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let reader = &mut s.autowiki_ui.reader;
    let mut changed = false;
    if let Some((_, until)) = &reader.marked {
        if now >= *until {
            reader.marked = None;
            changed = true;
        } else {
            tx.wake_at(*until);
        }
    }
    let mut waiting = false;
    if let Some(open) = &mut reader.open
        && let Reading::Running(job) = &open.lines
    {
        if job.is_finished() {
            let failed = Err("Slice couldn't read those lines.".into());
            let Reading::Running(job) = std::mem::replace(&mut open.lines, Reading::Done(failed))
            else {
                unreachable!("matched above");
            };
            if let Ok(read) = job.join() {
                open.lines = Reading::Done(read);
            }
            changed = true;
        } else {
            waiting = true;
        }
    }
    if let GitHub::Running(job) = &reader.github {
        if job.is_finished() {
            let GitHub::Running(job) = std::mem::take(&mut reader.github) else {
                unreachable!("matched above");
            };
            if let Ok(Ok(name)) = job.join() {
                reader.github = GitHub::Read(name);
            }
            changed = true;
        } else {
            waiting = true;
        }
    }
    if waiting {
        tx.wake_at(now + LOOK_AGAIN);
    }
    changed
}

pub fn browse(s: &mut State, url: &str, tx: &mut Tx) {
    if tx.open_url(url).is_err() {
        s.toast(
            "Slice couldn’t open the link. Copy it into your browser.",
            true,
            tx,
        );
    }
}

// ---------------------------------------------------------------------------
// Whose page it is

/// The author's mark: initials for a person, a tile with AutoWiki's icon for what it wrote by itself.
pub fn author_mark(r: &Revision, diameter: f32) -> El {
    let m = colors();
    if !matches!(r.origin, Origin::AutoWiki(_)) {
        return ui::avatar(&r.author_initials, diameter, true);
    }
    row()
        .size(diameter, diameter)
        .radius(size::RADIUS_SM)
        .border(1.0, m.border_strong)
        .center()
        .child(rune::icon(&icons::BOOK_TEXT, diameter * 0.6).color(m.fg_muted))
}

/// After the author of a revision: " with Claude Code" for one AutoWiki wrote, and that the author took its proposal.
pub fn made_with(r: &Revision) -> String {
    match &r.origin {
        Origin::AutoWiki(w) => format!(" with {}", w.tool.name()),
        Origin::Accepted(_) => " accepted AutoWiki's proposal".to_owned(),
        Origin::Person | Origin::Restored { .. } => String::new(),
    }
}

/// The merged pull requests AutoWiki made a revision for.
pub fn made_for(r: &Revision) -> &[u32] {
    match &r.origin {
        Origin::AutoWiki(w) | Origin::Accepted(w) => &w.prs,
        Origin::Person | Origin::Restored { .. } => &[],
    }
}

// ---------------------------------------------------------------------------
// Below the article

/// What the repository doesn't answer, then the Sources list. `None` for a page that has neither.
pub fn view(s: &State, p: &Page, cites: &Cites, k: &Kit) -> Option<El> {
    let sources = sources(s, p, cites, k);
    let gaps = gaps(s, p, k);
    if sources.is_none() && gaps.is_none() {
        return None;
    }
    Some(
        col()
            .key(format!("autowiki/below/{}", p.id))
            .w_full()
            .gap(24.0)
            .pt(10.0)
            .children(gaps)
            .children(sources),
    )
}

fn gaps(s: &State, p: &Page, k: &Kit) -> Option<El> {
    let m = colors();
    if p.gaps.is_empty() {
        return None;
    }
    let page_id = p.id;
    let gap_row = |i: usize, gap: &str, single: bool| {
        let answering = s
            .autowiki_ui
            .reader
            .answering_gap
            .as_ref()
            .filter(|(pid, idx, _)| *pid == page_id && *idx == i);
        let label = if single {
            format!("The repository doesn't answer: {gap}")
        } else {
            gap.to_owned()
        };
        let mut item = col().key(format!("autowiki/gap-item/{i}")).w_full().gap(6.0);
        let head = row()
            .key(format!("autowiki/gap-head/{i}"))
            .w_full()
            .gap(8.0)
            .items_start()
            .children((!single).then(|| text("•").font(ty::BODY).color(m.fg_faint).a11y_hidden()))
            .child(
                text(label)
                    .font(ty::BODY)
                    .color(m.fg_muted)
                    .wrap()
                    .selectable(true)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .children(answering.is_none().then(|| {
                Button::new("Answer this")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.autowiki_ui.reader.answering_gap =
                            Some((page_id, i, TextEdit::default()));
                        tx.focus(&format!("autowiki/gap-input/{i}"), false);
                    })
                    .build(k)
                    .key(format!("autowiki/gap-answer/{i}"))
            }));
        item = item.child(head);
        if let Some((_, _, draft)) = answering {
            let can_save = !draft.text.trim().is_empty();
            let input = TextInput::new(draft)
                .label("Answer as a project note")
                .placeholder("Write a project note that answers this…")
                .width(None)
                .on_edit_opt(|s: &mut State| {
                    s.autowiki_ui
                        .reader
                        .answering_gap
                        .as_mut()
                        .map(|(_, _, edit)| edit)
                })
                .on_submit(submit_gap_answer)
                .build(k)
                .key(format!("autowiki/gap-input/{i}"));
            let save = Button::new("Save as note")
                .control_size(ControlSize::Small)
                .disabled(!can_save)
                .on_press(submit_gap_answer)
                .build(k)
                .key(format!("autowiki/gap-save/{i}"));
            let cancel = Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| s.autowiki_ui.reader.answering_gap = None)
                .build(k)
                .key(format!("autowiki/gap-cancel/{i}"));
            item = item.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .flex_wrap()
                    .items_center()
                    .child(input.grow(1.0).shrink().min_w(0.0))
                    .child(save)
                    .child(cancel),
            );
        }
        item
    };
    let words = match p.gaps.as_slice() {
        [one] => col().w_full().child(gap_row(0, one, true)),
        many => col()
            .w_full()
            .gap(4.0)
            .child(
                text("The repository doesn't answer:")
                    .font(ty::BODY)
                    .color(m.fg_muted),
            )
            .children(many.iter().enumerate().map(|(i, gap)| gap_row(i, gap, false))),
    };
    Some(
        row()
            .key("autowiki/gaps")
            .w_full()
            .gap(10.0)
            .items_start()
            .child(
                rune::icon(&icons::CIRCLE_HELP, 16.0)
                    .color(m.fg_faint)
                    .mt(3.0),
            )
            .child(words.grow(1.0).shrink().min_w(0.0)),
    )
}

fn submit_gap_answer(s: &mut State, tx: &mut Tx) {
    let Some((_, _, edit)) = s.autowiki_ui.reader.answering_gap.as_ref() else {
        return;
    };
    let answer = edit.text.clone();
    let by = super::signed(s).name;
    if crate::autowiki::custom::answer_gap(s, &answer, &by, tx) {
        s.autowiki_ui.reader.answering_gap = None;
    }
}

fn sources(s: &State, p: &Page, cites: &Cites, k: &Kit) -> Option<El> {
    let m = colors();
    let bare = if written(p) { unsourced(p.body()) } else { 0 };
    let listed: Vec<(usize, &str, &Source)> = cites
        .ids()
        .enumerate()
        .filter_map(|(i, id)| Some((i + 1, id, p.sources.get(id)?)))
        .collect();
    if listed.is_empty() && bare == 0 {
        return None;
    }
    let mut head = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text("Sources").font(ty::H2).color(m.fg).role("heading"))
        .children(ui::count_chip(listed.len()))
        .child(spacer());
    if bare > 0 {
        let words = if bare == 1 {
            "1 statement has no source".to_owned()
        } else {
            format!("{bare} statements have no source")
        };
        head = head.child(
            text(words)
                .key("autowiki/sources/bare")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .help("Paragraphs, list items and table rows without a number. Check them before you rely on them."),
        );
    }
    let mut list = col()
        .key("autowiki/sources/list")
        .role("list")
        .w_full()
        .gap(2.0);
    for (n, id, source) in listed {
        list = list.child(source_row(s, p, n, id, source, k));
    }
    Some(
        col()
            .key("autowiki/sources")
            .w_full()
            .gap(10.0)
            .pt(18.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .on_mount(find_github)
            .child(head)
            .child(list),
    )
}

/// One source: its number, what kind it is, where it is, and the commit it was read at.
fn source_row(s: &State, p: &Page, n: usize, id: &str, source: &Source, k: &Kit) -> El {
    let m = colors();
    let key = row_key(id);
    let marked = matches!(&s.autowiki_ui.reader.marked, Some((marked, _)) if marked == id);
    let mono = |t: String| text(t).font(ty::LABEL_MONO).color(m.fg);
    let (icon, what): (&'static Icon, El) = match source {
        Source::Code(l) => (&icons::FILE, path(l)),
        Source::Document(l) => (&icons::FILE_TEXT, path(l)),
        Source::PullRequest { number } => (&icons::GIT_PULL_REQUEST, mono(format!("#{number}"))),
        Source::Commit { id } => (
            &icons::GIT_COMMIT_HORIZONTAL,
            mono(short(id).to_owned()).selectable(true),
        ),
        Source::Note(note) => (
            &icons::MESSAGE_SQUARE,
            col()
                .gap(2.0)
                .child(text(describe(source)).font(ty::LABEL).color(m.fg))
                .child(
                    text(note.text.clone())
                        .font(ty::LABEL)
                        .color(m.fg_muted)
                        .wrap()
                        .selectable(true),
                ),
        ),
    };
    let mut line = row()
        .key(format!("{key}/row"))
        .label(format!("Source {n}: {}", describe(source)))
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .items_start()
        .radius(size::RADIUS_MD)
        .child(
            row()
                .w(20.0)
                .h(20.0)
                .items_center()
                .justify_end()
                .child(text(n.to_string()).font(ty::COUNT).color(m.fg_muted)),
        )
        .child(
            row()
                .w(16.0)
                .h(20.0)
                .center()
                .child(rune::icon(icon, 14.0).color(m.fg_muted)),
        )
        .child(what.grow(1.0).shrink().min_w(0.0));
    let web = on_github(s, source);
    match source {
        Source::Code(l) | Source::Document(l) => {
            let open = shown(s, p.id, id);
            let (page, at) = (p.id, id.to_owned());
            line = line
                .child(tail(
                    text(short(&l.commit).to_owned())
                        .font(ty::META_MONO)
                        .color(m.fg_faint),
                ))
                .child(tail(
                    rune::icon(
                        if open.is_some() {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        14.0,
                    )
                    .color(m.fg_muted),
                ))
                .role("button")
                .on_press(move |s: &mut State, tx: &mut Tx| toggle(s, page, &at, tx));
            line = ui::pressable(line, k);
            let line = if marked { line.fill(m.muted) } else { line };
            let mut c = col().key(key.clone()).role("listitem").w_full().child(line);
            if let Some(reading) = open {
                c = c.child(excerpt(&key, l, reading, web, k));
            }
            return c;
        }
        _ => {
            if let Some(web) = web {
                line = line
                    .child(tail(
                        rune::icon(&icons::EXTERNAL_LINK, 14.0).color(m.fg_muted),
                    ))
                    .role("link")
                    .help("Open on GitHub")
                    .on_press(move |s: &mut State, tx: &mut Tx| browse(s, &web, tx));
                line = ui::pressable(line, k);
            }
        }
    }
    let line = if marked { line.fill(m.muted) } else { line };
    col().key(key).role("listitem").w_full().child(line)
}

/// Something at the end of a row, level with its first line.
fn tail(e: El) -> El {
    row().h(20.0).items_center().child(e)
}

/// A file and its lines. A long path gives way; the lines stay.
fn path(l: &Lines) -> El {
    let m = colors();
    row()
        .child(
            text(l.path.clone())
                .font(ty::LABEL_MONO.lh(20.0))
                .color(m.fg)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(
            text(format!(":{}", line_range(l)))
                .font(ty::LABEL_MONO.lh(20.0))
                .color(m.fg_muted)
                .nowrap(),
        )
        .help(l.path.clone())
}

/// The cited lines with a few around them, or why they can't be read.
fn excerpt(key: &str, l: &Lines, reading: &Reading, web: Option<String>, k: &Kit) -> El {
    let m = colors();
    let card = col()
        .key(format!("{key}/lines"))
        .min_w(0.0)
        .ml(28.0)
        .mt(4.0)
        .mb(10.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface)
        .clip_rounded(size::RADIUS_LG);
    let note = |lead: El, words: String| {
        row()
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(8.0)
            .items_center()
            .child(lead)
            .child(
                text(words)
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
    };
    let body = match reading {
        Reading::Running(_) => note(
            Spinner::new().size(14.0).color(m.fg_muted).build(k),
            "Reading the lines…".into(),
        ),
        Reading::Done(Err(why)) => note(ui::icon(&icons::CIRCLE_ALERT, m.danger), why.clone()),
        Reading::Done(Ok(found)) if found.lines.is_empty() => note(
            ui::icon(&icons::CIRCLE_ALERT, m.danger),
            "Those lines aren't in the file at that commit.".into(),
        ),
        Reading::Done(Ok(found)) => code(key, l, found),
    };
    let path = l.path.clone();
    let mut head = row()
        .w_full()
        .h(36.0)
        .pl(14.0)
        .pr(6.0)
        .gap(4.0)
        .items_center()
        .fill(m.pane)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(
            text(format!("As it was at {}", short(&l.commit)))
                .font(ty::META)
                .color(m.fg_muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            Button::new("Copy path")
                .icon(&icons::COPY)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.copy(path.clone());
                    s.toast("Copied the path", false, tx);
                })
                .build(k)
                .key(format!("{key}/copy")),
        );
    if let Some(web) = web {
        head = head.child(
            Button::new("Open on GitHub")
                .icon(&icons::EXTERNAL_LINK)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| browse(s, &web, tx))
                .build(k)
                .key(format!("{key}/web")),
        );
    }
    card.child(head).child(body)
}

fn code(key: &str, l: &Lines, found: &Excerpt) -> El {
    let m = colors();
    let numbered: Vec<(u32, &str)> = (found.first..)
        .zip(found.lines.iter().map(String::as_str))
        .collect();
    let painted = syntax::lang_for(&l.path)
        .map(|lang| syntax::highlight(lang, &numbered))
        .unwrap_or_default();
    let digits = numbered.last().map_or(1, |(n, _)| n.to_string().len());
    let mut body = col().key("lines").grow(1.0).py(6.0);
    for (n, line) in &numbered {
        let cited = (l.start..=l.end).contains(n);
        let (words, map) = syntax::display(line, false);
        let spans = syntax::spans(
            painted.get(n).map_or(&[][..], Vec::as_slice),
            &[],
            None,
            &map,
        );
        let mut t = text(if words.is_empty() {
            " ".to_owned()
        } else {
            words
        })
        .font(ty::MONO.lh(20.0))
        .color(m.fg)
        .nowrap()
        .selectable(true);
        if !spans.is_empty() {
            t = t.spans(spans);
        }
        let mut line = row()
            .key(format!("{key}/line/{n}"))
            .h(20.0)
            .pr(14.0)
            .items_center()
            .child(
                text(format!("{n:>digits$}"))
                    .font(ty::MONO.lh(20.0))
                    .color(if cited { m.fg_muted } else { m.fg_faint })
                    .nowrap()
                    .px(12.0)
                    .a11y_hidden(),
            )
            .child(t);
        line = line.border_sides(
            [0.0, 0.0, 0.0, 2.0],
            if cited {
                m.fg_muted
            } else {
                rune::Color::TRANSPARENT
            },
        );
        if cited {
            line = line.fill(m.muted);
        }
        body = body.child(line);
    }
    col()
        .key(format!("{key}/scroll"))
        .w_full()
        .min_w(0.0)
        .max_h(EXCERPT_H)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("across")
                .w_full()
                .min_w(0.0)
                .scroll_x()
                .child(body),
        )
}

// ---------------------------------------------------------------------------
// Headless scenes

/// A page AutoWiki wrote.
pub fn scene_page(s: &mut State) {
    progress::scene_finished(s);
    let id = s.autowiki.pages[4].id;
    super::open_page(s, id);
    s.autowiki_ui.reader.github = GitHub::Read(Some("acme/payments-api".into()));
}

/// The same page, short enough that its sources show, with one source's lines open and marked.
pub fn scene_sources(s: &mut State) {
    scene_page(s);
    let page = s.autowiki.pages[4].id;
    if let Some(p) = s.autowiki.pages.iter_mut().find(|p| p.id == page)
        && let Some(r) = p.revisions.last_mut()
    {
        r.body = "A refund is stored as `pending`, and a worker posts it to the ledger with its id as the idempotency key.[^1][^2] Partial refunds came later.[^4]\n\nIt was built in one go,[^3] and the runbook covers what fails.[^5] Finance closes the books on the first working day.[^6]\n\nSupport can see a refund's state in the dashboard.\n".into();
    }
    let reader = &mut s.autowiki_ui.reader;
    reader.marked = Some(("4".into(), f64::INFINITY));
    reader.open = Some(Open {
        page,
        source: "2".into(),
        lines: Reading::Done(Ok(crate::mock_autowiki::excerpt())),
    });
}

/// A generated page a person changed since, in its History.
pub fn scene_history(s: &mut State) {
    scene_page(s);
    let page = s.autowiki.pages[4].id;
    if let Some(p) = s.autowiki.pages.iter_mut().find(|p| p.id == page) {
        let text = slice_core::wiki::Text {
            title: p.title().to_owned(),
            body: p.body().replace(
                "Support can see a refund's state in the dashboard.\n",
                "Support can see a refund's state in the dashboard, and reopen one that failed.\n",
            ),
            summary: "Say who can reopen a refund".into(),
        };
        let by = slice_core::wiki::Signed {
            name: "sam".into(),
            initials: "SM".into(),
            at: crate::autowiki::now() - 90,
        };
        p.edit(text, by);
    }
    s.autowiki_ui.mode = super::Mode::History;
}

#[cfg(test)]
mod tests {
    use super::*;
    use slice_core::wiki::setup::Note;

    fn lines(path: &str, start: u32, end: u32) -> Lines {
        Lines {
            path: path.into(),
            start,
            end,
            hash: String::new(),
            commit: "a1b2c3d4e5".into(),
        }
    }

    #[test]
    fn a_source_has_an_address_on_github() {
        let at = |source: &Source| url("acme/pay", source);
        assert_eq!(
            at(&Source::Code(lines("src/a b/ü#1.rs", 1, 9))).as_deref(),
            Some("https://github.com/acme/pay/blob/a1b2c3d4e5/src/a%20b/%C3%BC%231.rs#L1-L9")
        );
        assert_eq!(
            at(&Source::Document(lines("docs/OPS.md", 4, 4))).as_deref(),
            Some("https://github.com/acme/pay/blob/a1b2c3d4e5/docs/OPS.md?plain=1#L4")
        );
        assert_eq!(
            at(&Source::PullRequest { number: 12 }).as_deref(),
            Some("https://github.com/acme/pay/pull/12")
        );
        let note = Note {
            text: "x".into(),
            by: "kk".into(),
            on: "2026-12-23".into(),
        };
        assert_eq!(at(&Source::Note(note.clone())), None);
        assert_eq!(describe(&Source::Note(note)), "Note from kk, 23 Dec 2026");
    }

    #[test]
    fn a_day_that_isnt_one_is_shown_as_it_is() {
        assert_eq!(day("2026-01-05"), "5 Jan 2026");
        for odd in ["", "2026-13-01", "yesterday", "2026-01-05-1"] {
            assert_eq!(day(odd), odd);
        }
    }
}
