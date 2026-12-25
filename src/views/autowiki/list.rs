//! The middle list: a filter and "New page" over the pages by group, each with a mark when something about it is worth a
//! look, the pages AutoWiki offers to add among them, and the archived ones in a group that opens at the end.

use rune::{El, Key, KeyEvent, Span, Tx, col, row, spacer, text};
use rune_kit::{Button, ControlSize, Kit, TextInput};
use slice_core::wiki::{NewPage, Page, age};

use super::freshness::{self, Mark};
use super::{
    archived, current, group_rank, markup, offers, on_offer, on_screen, open_page, progress,
    sources, start_new, updates, visible,
};
use crate::autowiki::now;
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui;

/// The first line of `body` holding `q` (lower-case), trimmed of Markdown marks.
pub(super) fn snippet(body: &str, q: &str) -> Option<String> {
    let line = body.lines().find(|l| l.to_lowercase().contains(q))?;
    let t = line
        .trim()
        .trim_start_matches(['#', '>', '-', '*', '|', ' ']);
    Some(markup::inline(t).text)
}

pub fn view(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut input = TextInput::new(&s.autowiki_ui.search)
        .placeholder("Find a page")
        .label("Find a page")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.search)
        .on_key(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape && !s.autowiki_ui.search.text.is_empty() {
                s.autowiki_ui.search.clear();
                return true;
            }
            false
        });
    if !s.autowiki_ui.search.text.is_empty() {
        input = input.clear_button();
    }
    let new = Button::new("New page")
        .icon(&icons::PLUS)
        .control_size(ControlSize::Small)
        .help("Start a new AutoWiki page")
        .on_press(|s: &mut State, tx: &mut Tx| start_new(s, None, tx))
        .build(k)
        .key("autowiki/new");
    let header = ui::list_header("autowiki/list-header")
        .px(8.0)
        .child(
            input
                .build(k)
                .key("autowiki/search")
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(new);
    col()
        .key("autowiki/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(header)
        .children(progress::strip(s, k))
        .children(notes(s).into_iter().enumerate().map(|(i, note)| {
            text(note)
                .key(format!("autowiki/note/{i}"))
                .px(14.0)
                .py(10.0)
                .font(ty::META)
                .color(m.fg_muted)
                .wrap()
        }))
        .child(page_list(s, k))
        .children(updates::foot(s, k))
        .children(progress::list_foot(s, k))
}

/// What the page list says above the pages: that they won't last, and what isn't among them.
fn notes(s: &State) -> Vec<String> {
    let mut out = Vec::new();
    if s.is_local() && s.autowiki.store().is_none() {
        out.push("Session only · Pages are cleared when Slice closes.".to_owned());
    }
    let trouble = s.autowiki.trouble();
    match trouble.newer.len() {
        0 => {}
        1 => out.push("1 page was made by a newer Slice. Update Slice to open it.".to_owned()),
        n => out.push(format!(
            "{n} pages were made by a newer Slice. Update Slice to open them."
        )),
    }
    if trouble.newer_drafts > 0 {
        out.push(
            "An unfinished edit was made by a newer Slice. Update Slice to open it.".to_owned(),
        );
    }
    match trouble.set_aside.as_slice() {
        [] => {}
        [name] => out.push(format!(
            "A damaged wiki file was set aside. Slice kept it as {name}."
        )),
        [first, ..] => out.push(format!(
            "{} damaged wiki files were set aside. Slice kept them, the first as {first}.",
            trouble.set_aside.len()
        )),
    }
    if let Some(why) = trouble.unread.first() {
        out.push(format!("Slice can't read all of this wiki: {why}."));
    }
    out
}

fn page_list(s: &State, k: &Kit) -> El {
    if s.autowiki.pages.is_empty() {
        // The detail pane carries the empty state and its call to action.
        return col().key("autowiki/list-empty").grow(1.0);
    }
    let q = s.autowiki_ui.query();
    let vis = visible(s);
    if vis.is_empty() {
        let typed = s.autowiki_ui.search.text.trim().to_owned();
        let create = Button::new(format!("Create “{typed}”"))
            .icon(&icons::PLUS)
            .on_press(move |s: &mut State, tx: &mut Tx| start_new(s, Some(&typed), tx))
            .build(k)
            .key("autowiki/search-create");
        return ui::empty_state(
            "autowiki/no-results",
            ui::EmptyKind::List,
            &icons::SEARCH,
            &format!("No pages match “{}”", s.autowiki_ui.search.text.trim()),
            "Try another word, or start the page.",
            Some(create),
        );
    }
    // Composing a new page: nothing in the list is the page on screen.
    let open = match &s.autowiki_ui.editor {
        Some(ed) if ed.page.is_none() => None,
        Some(_) => current(s).map(|p| p.id),
        None => on_screen(s).map(|p| p.id),
    };
    let list = ui::list_body("autowiki/pages", "AutoWiki pages");
    if !q.is_empty() {
        return list.children(vis.into_iter().map(|p| {
            let snip = if p.title().to_lowercase().contains(&q) {
                None
            } else {
                snippet(&sources::unnumbered(p), &q)
            };
            page_row(s, p, Some(p.id) == open, snip.map(|t| (t, q.clone())), k)
        }));
    }
    let mut rows: Vec<Row> = vis
        .into_iter()
        .map(Row::Page)
        .chain(offers(s).map(Row::Offer))
        .collect();
    // Steady: the pages are in their order, and an offer goes after those in its place.
    rows.sort_by(|a, b| a.place().cmp(&b.place()));
    let mut list = list;
    let mut last: Option<&str> = None;
    for r in rows {
        let group = r.place().1;
        if last != Some(group) {
            let label = ui::eyebrow(group);
            let above = if last.is_none() { 4.0 } else { 14.0 };
            list = list.child(
                row()
                    .key(format!("autowiki/group/{group}"))
                    .w_full()
                    .px(8.0)
                    .pt(above)
                    .pb(4.0)
                    .child(label),
            );
            last = Some(group);
        }
        list = list.child(match r {
            Row::Page(p) => page_row(s, p, Some(p.id) == open, None, k),
            Row::Offer(o) => offer_row(o, on_offer(s).is_some_and(|shown| shown.id == o.id), k),
        });
    }
    let archived = archived(s);
    if !archived.is_empty() {
        list = list.child(archived_head(s, archived.len(), k));
        if s.autowiki_ui.archived_open {
            list = list.children(
                archived
                    .into_iter()
                    .map(|p| page_row(s, p, Some(p.id) == open, None, k)),
            );
        }
    }
    list
}

/// Something the list names under a group.
enum Row<'a> {
    Page(&'a Page),
    /// A page AutoWiki would add.
    Offer(&'a NewPage),
}

impl<'a> Row<'a> {
    /// Its group's rank and name, and its place in it.
    fn place(&self) -> (usize, &'a str, u32) {
        let p: &'a Page = match *self {
            Row::Page(p) => p,
            Row::Offer(o) => &o.page,
        };
        (group_rank(&p.group), &p.group, p.order)
    }
}

/// The last group's label, which opens it.
fn archived_head(s: &State, n: usize, k: &Kit) -> El {
    let m = colors();
    let open = s.autowiki_ui.archived_open;
    let icon = if open {
        &icons::CHEVRON_DOWN
    } else {
        &icons::CHEVRON_RIGHT
    };
    let line = row()
        .key("autowiki/archived-group")
        .role("button")
        .label(format!("Archived pages: {n}"))
        .expanded(open)
        .w_full()
        .h(28.0)
        .mt(10.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(size::RADIUS_MD)
        .on_press(|s: &mut State| s.autowiki_ui.archived_open = !s.autowiki_ui.archived_open)
        .child(ui::eyebrow("Archived"))
        .child(ui::count(n))
        .child(spacer())
        .child(rune::icon(icon, 12.0).color(m.fg_muted));
    ui::pressable(line, k)
}

/// A page AutoWiki offers to add, in the place it would get.
fn offer_row(offer: &NewPage, selected: bool, k: &Kit) -> El {
    let m = colors();
    let (id, title) = (offer.id, offer.page.title().to_owned());
    let line = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(rune::icon(&icons::FILE_TEXT, 14.0).color(if selected { m.fg } else { m.fg_muted }))
        .child(
            text(title.clone())
                .font(if selected {
                    ty::LABEL_MEDIUM
                } else {
                    ty::LABEL
                })
                .color(m.fg_muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(Mark::NewPage.view(k));
    let e = col()
        .key(format!("autowiki/page/{id}"))
        .label(format!("{title}, {}", Mark::NewPage.words().to_lowercase()))
        .w_full()
        .px(8.0)
        .py(6.0)
        .child(line);
    ui::pages_list_option(e, k, selected)
        .press_on_return()
        .on_press(move |s: &mut State| open_page(s, id))
}

/// A page row: icon, title, its mark or else its age; while filtering, the line that matched below.
fn page_row(s: &State, p: &Page, selected: bool, snippet: Option<(String, String)>, k: &Kit) -> El {
    let m = colors();
    let id = p.id;
    let mark = freshness::mark(s, p);
    let top = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            rune::icon(
                if p.archived.is_some() {
                    &icons::ARCHIVE
                } else {
                    &icons::FILE_TEXT
                },
                14.0,
            )
            .color(if selected { m.fg } else { m.fg_muted }),
        )
        .child(
            text(p.title().to_owned())
                .font(if selected {
                    ty::LABEL_MEDIUM
                } else {
                    ty::LABEL
                })
                .color(m.fg)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(match mark {
            Some(mark) => mark.view(k),
            None => text(age(p.current().at, now()))
                .font(ty::META)
                .color(m.fg_faint)
                .nowrap(),
        });
    let label = match mark {
        Some(mark) => format!("{}, {}", p.title(), mark.words().to_lowercase()),
        None => p.title().to_owned(),
    };
    let mut e = col()
        .key(format!("autowiki/page/{id}"))
        .label(label)
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(2.0)
        .child(top);
    if let Some((line, q)) = snippet {
        let mut t = text(line.clone())
            .font(ty::META)
            .color(m.fg_muted)
            .truncate();
        // Lowercasing can shift byte offsets outside ASCII; only mark a clean hit.
        let lower = line.to_lowercase();
        if let Some(at) = lower.find(&q).filter(|_| lower.len() == line.len())
            && line.is_char_boundary(at)
            && line.is_char_boundary(at + q.len())
        {
            t = t.spans(vec![Span::new(at, at + q.len()).color(m.fg).weight(600.0)]);
        }
        e = e.child(
            row()
                .w_full()
                .pl(22.0)
                .child(t.grow(1.0).shrink().min_w(0.0)),
        );
    }
    ui::pages_list_option(e, k, selected)
        .press_on_return()
        .on_press(move |s: &mut State| open_page(s, id))
}
