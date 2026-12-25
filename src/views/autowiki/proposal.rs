//! What AutoWiki suggests and a person settles: a change to a page, a page to archive, a page to add. A banner over the
//! page says what and why, shows the change, and holds **Accept**, **Edit** and **Reject**.
//!
//! Every button names the proposal that was on screen. When another window or an update changed it meanwhile, nothing
//! happens and the screen says so.

use rune::{El, Key, KeyEvent, ScrollSpec, Shadow, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Divider, Kit, TextInput};
use slice_core::wiki::proposal::apply;
use slice_core::wiki::{Change, Declined, NewPage, Offered, Page, PageId, Proposal, age};

use super::history::page_diff;
use super::saving::settle;
use super::sources::{self, follow};
use super::{
    Mode, Next, change, current, find, freshness, is_narrow, markup, on_offer, open_next, signed,
    updates,
};
use crate::app::keys;
use crate::autowiki::{now, update};
use crate::icons;
use crate::state::{FileDiff, State};
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::diff;

/// What the banner keeps between frames.
#[derive(Default)]
pub struct Asking {
    /// The page whose change was folded away.
    hidden: Option<PageId>,
    /// **Reject** was pressed on this page: the reason being typed, which may stay empty.
    rejecting: Option<(PageId, TextEdit)>,
    /// Save the reject reason as a standing instruction in the setup.
    save_instruction: bool,
}

impl Asking {
    /// **Reject** pressed on page `id`, with `why` typed.
    pub fn rejecting(id: PageId, why: TextEdit) -> Asking {
        Asking {
            hidden: None,
            rejecting: Some((id, why)),
            save_instruction: false,
        }
    }
}

const WHY_KEY: &str = "autowiki/proposal/why";

/// Esc while a reason is asked for on the page on show: the buttons come back. False: none was.
pub fn call_off(s: &mut State) -> bool {
    let asked = s.autowiki_ui.asking.rejecting.as_ref().map(|(id, _)| *id);
    let here = asked.is_some() && s.autowiki_ui.mode == Mode::Read && asked == on_show(s);
    if here {
        s.autowiki_ui.asking.rejecting = None;
    }
    here
}

/// The page on show, or the one AutoWiki offers to add.
fn on_show(s: &State) -> Option<PageId> {
    let offer = on_offer(s).map(|offer| offer.id);
    offer.or_else(|| current(s).map(|p| p.id))
}

/// The change to its text that `p` waits to have settled, which the editor can open with.
pub fn to_edit(p: &Page) -> Option<&Proposal> {
    freshness::pending(p).filter(|one| matches!(one.what, Offered::Edit(_)))
}

fn rejecting(s: &State, id: PageId) -> Option<&TextEdit> {
    let (page, why) = s.autowiki_ui.asking.rejecting.as_ref()?;
    (*page == id).then_some(why)
}

// ---------------------------------------------------------------------------
// Actions

/// What **Accept** and **Reject** act on: the thing as it was drawn.
#[derive(Clone)]
enum Seen {
    Change {
        base: u32,
        title: String,
        proposal: Box<Proposal>,
    },
    /// A page to add. The engine keeps those.
    Page,
}

fn accept(s: &mut State, id: PageId, seen: &Seen, tx: &mut Tx) {
    s.autowiki_ui.asking.rejecting = None;
    let Seen::Change {
        base,
        title,
        proposal,
    } = seen
    else {
        return update::accept_page(s, id, tx);
    };
    let done = match proposal.what {
        Offered::Edit(_) => format!("Updated {title}"),
        Offered::Archive => {
            s.autowiki_ui.archived_open = true;
            format!("Archived {title}")
        }
    };
    let (by, seen) = (signed(s), proposal.clone());
    let change = move |p: &mut Page| p.accept(&seen, by);
    settle(s, id, *base, done, change, tx);
}

fn reject(s: &mut State, id: PageId, seen: &Seen, tx: &mut Tx) {
    let save_as_instruction = std::mem::take(&mut s.autowiki_ui.asking.save_instruction);
    let why = s.autowiki_ui.asking.rejecting.take().map(|(_, why)| why);
    let why = why.map(|w| w.text.split_whitespace().collect::<Vec<_>>().join(" "));
    let why = why.filter(|w| !w.is_empty());
    if save_as_instruction
        && let Some(reason) = &why
    {
        crate::autowiki::custom::add_instruction(s, reason, tx);
    }
    let Seen::Change {
        base,
        title,
        proposal,
    } = seen
    else {
        return update::decline_page(s, id, why, tx);
    };
    let done = match proposal.what {
        Offered::Edit(_) => format!("Rejected the change to {title}"),
        Offered::Archive => format!("{title} stays in the wiki"),
    };
    let (by, seen) = (signed(s), proposal.clone());
    let change = move |p: &mut Page| p.reject(&seen, why, &by.name, by.at);
    settle(s, id, *base, done, change, tx);
}

fn ask_why(s: &mut State, id: PageId, tx: &mut Tx) {
    s.autowiki_ui.asking.rejecting = Some((id, TextEdit::default()));
    s.autowiki_ui.asking.save_instruction = false;
    tx.focus(WHY_KEY, false);
}

/// Opens the editor on the text as `seen` would leave it.
fn edit(s: &mut State, id: PageId, seen: Box<Proposal>, tx: &mut Tx) {
    s.autowiki.work.next = Some(Next::Proposal(id, seen));
    open_next(s, tx);
}

fn restore(s: &mut State, id: PageId, base: u32, title: &str, tx: &mut Tx) {
    settle(
        s,
        id,
        base,
        format!("Restored {title}"),
        Page::unarchive,
        tx,
    );
}

// ---------------------------------------------------------------------------
// The banner

/// Over a page with something to settle. `None`: nothing waits, or its text has moved on.
pub fn banner(s: &State, p: &Page, k: &Kit) -> Option<El> {
    if let Some(archived) = &p.archived {
        let title = format!("Archived by {} · {}", archived.by, age(archived.at, now()));
        let (id, base, name) = (p.id, p.current().id, p.title().to_owned());
        let button = Button::new("Restore")
            .icon(&icons::ARCHIVE_RESTORE)
            .help("Put the page back in the list. The next update catches it up.")
            .on_press(move |s: &mut State, tx: &mut Tx| restore(s, id, base, &name, tx));
        let button = ui::primary_when_actionable(button, true, k).key("autowiki/unarchive");
        let words = words(&title, &archived.reason);
        let icon = ui::icon(&icons::ARCHIVE, colors().fg_muted);
        return Some(freshness::boxed(
            "autowiki/archived",
            icon,
            words,
            Some(button),
            is_narrow(s),
        ));
    }
    let proposal = freshness::pending(p)?;
    let seen = Seen::Change {
        base: p.current().id,
        title: p.title().to_owned(),
        proposal: Box::new(proposal.clone()),
    };
    let (title, body) = match &proposal.what {
        Offered::Edit(edits) => (
            "AutoWiki suggests a change",
            changes(s, p, &edits.changes, k),
        ),
        Offered::Archive => (
            "AutoWiki suggests archiving this page",
            Some(says(
                "The page leaves the list, and updates skip it. Its text and history stay, and you can restore it at any time.",
            )),
        ),
    };
    let what = What {
        id: p.id,
        icon: match proposal.what {
            Offered::Edit(_) => &icons::FILE_PEN,
            Offered::Archive => &icons::ARCHIVE,
        },
        title,
        reason: &proposal.reason,
        prs: &proposal.written.prs,
        commit: &proposal.written.commit,
        folds: matches!(proposal.what, Offered::Edit(_)),
    };
    Some(card(s, what, body, seen, k))
}

struct What<'a> {
    id: PageId,
    icon: &'static rune::Icon,
    title: &'a str,
    reason: &'a str,
    prs: &'a [u32],
    commit: &'a str,
    /// Its change can be folded away. Then there is nothing to accept either.
    folds: bool,
}

fn words(title: &str, reason: &str) -> El {
    let m = colors();
    col()
        .gap(2.0)
        .child(
            text(title.to_owned())
                .font(ty::LABEL_SEMIBOLD)
                .color(m.fg)
                .wrap(),
        )
        .child(
            text(reason.to_owned())
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap()
                .selectable(true),
        )
}

fn says(words: &str) -> El {
    text(words.to_owned())
        .font(ty::LABEL)
        .color(colors().fg)
        .wrap()
        .px(16.0)
        .py(12.0)
}

fn card(s: &State, what: What, body: Option<El>, seen: Seen, k: &Kit) -> El {
    let m = colors();
    let id = what.id;
    let open = !(what.folds && s.autowiki_ui.asking.hidden == Some(id));
    let mut from = row().gap(6.0).items_center().pt(2.0);
    if what.prs.len() > 1 {
        from = from.flex_wrap();
    }
    if what.prs.is_empty() {
        from = from.child(freshness::read_from(s, what.commit));
    } else {
        from = from
            .child(rune::icon(&icons::GIT_PULL_REQUEST, 12.0).color(m.fg_muted))
            .children(freshness::prs(s, what.prs, "autowiki/proposal", k));
        if let [one] = what.prs
            && let Some(title) = updates::pr_title(s, *one)
        {
            let title = text(title.to_owned()).font(ty::LABEL).color(m.fg_muted);
            from = from.child(title.truncate().shrink().min_w(0.0));
        }
    }
    let fold = what.folds.then(|| {
        let words = match (open, is_narrow(s)) {
            (true, false) => "Hide change",
            (true, true) => "Hide",
            (false, false) => "Show change",
            (false, true) => "Show",
        };
        Button::new(words)
            .icon(if open {
                &icons::CHEVRON_UP
            } else {
                &icons::CHEVRON_DOWN
            })
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .expanded(open)
            .on_press(move |s: &mut State| s.autowiki_ui.asking.hidden = open.then_some(id))
            .build(k)
            .key("autowiki/proposal/fold")
    });
    let head = row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .items_start()
        .child(
            row()
                .h(20.0)
                .items_center()
                .child(ui::icon(what.icon, m.fg)),
        )
        .child(
            words(what.title, what.reason)
                .child(from)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(fold);
    let mut c = col()
        .key("autowiki/proposal")
        .w_full()
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border_strong)
        .fill(m.surface)
        .clip_rounded(size::RADIUS_LG)
        .on_mount(sources::find_github)
        .child(head);
    if !open {
        return c;
    }
    let ruled = |e: El| e.w_full().border_sides([1.0, 0.0, 0.0, 0.0], m.border);
    if let Some(body) = body {
        // Inside the card's own border, which its fill would cover.
        c = c.child(ruled(col().px(1.0).child(body)));
    }
    let settle = match rejecting(s, id) {
        Some(why) => rejecting_row(s, id, why, seen, k),
        None => actions(s, id, seen, k),
    };
    // On screen for as long as the change is, however long that is.
    let lift = Shadow {
        y: -2.0,
        blur: 10.0,
        color: rune::Color::BLACK.alpha(0.18),
        ..Shadow::default()
    };
    let r = size::RADIUS_LG;
    c.child(
        settle
            .w_full()
            .fill(m.surface)
            .corners([0.0, 0.0, r, r])
            .border(1.0, m.border_strong)
            .sticky_bottom(0.0)
            .stuck_shadow(lift),
    )
}

fn actions(s: &State, id: PageId, seen: Seen, k: &Kit) -> El {
    let editable = match &seen {
        Seen::Change { proposal, .. } => {
            matches!(proposal.what, Offered::Edit(_)).then(|| proposal.clone())
        }
        Seen::Page => None,
    };
    let yes = Button::new("Accept")
        .icon(&icons::CHECK)
        .on_press(move |s: &mut State, tx: &mut Tx| accept(s, id, &seen, tx));
    let edit = editable.map(|proposal| {
        let button = Button::new("Edit suggestion")
            .icon(&icons::PENCIL)
            .shortcut(keys::AUTOWIKI_EDIT)
            .help("Open the page with this change made, and save it your way");
        let button = if is_narrow(s) {
            button
        } else {
            button.show_shortcut()
        };
        button
            .on_press(move |s: &mut State, tx: &mut Tx| edit(s, id, proposal.clone(), tx))
            .build(k)
            .key("autowiki/proposal/edit")
    });
    // An open editor has the screen's accent.
    let first = s.autowiki_ui.editor.is_none();
    row()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .items_center()
        .child(ui::primary_when_actionable(yes, first, k).key("autowiki/proposal/accept"))
        .children(edit)
        .child(
            Button::new("Reject")
                .variant(ButtonVariant::Ghost)
                .help("Don't make this change. It isn't offered again until its sources change.")
                .on_press(move |s: &mut State, tx: &mut Tx| ask_why(s, id, tx))
                .build(k)
                .key("autowiki/proposal/reject"),
        )
}

/// A reason nobody has to give, in the buttons' place.
fn rejecting_row(s: &State, id: PageId, why: &TextEdit, seen: Seen, k: &Kit) -> El {
    fn typed(s: &mut State) -> Option<&mut TextEdit> {
        s.autowiki_ui.asking.rejecting.as_mut().map(|(_, why)| why)
    }
    fn cancel(s: &mut State) {
        s.autowiki_ui.asking.rejecting = None;
    }
    let submit = seen.clone();
    let field = TextInput::new(why)
        .label("Why not?")
        .placeholder("Why not? (optional)")
        .width(None)
        .on_edit_opt(typed)
        .on_submit(move |s: &mut State, tx: &mut Tx| reject(s, id, &submit, tx))
        .on_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            let esc = ev.key == Key::Escape;
            if esc {
                cancel(s);
            }
            esc
        })
        .build(k)
        .key(WHY_KEY);
    let buttons = [
        Button::new("Cancel")
            .variant(ButtonVariant::Ghost)
            .on_press(cancel)
            .build(k)
            .key("autowiki/proposal/why/cancel"),
        Button::new("Reject")
            .on_press(move |s: &mut State, tx: &mut Tx| reject(s, id, &seen, tx))
            .build(k)
            .key("autowiki/proposal/why/reject"),
    ];
    let line = if is_narrow(s) {
        col()
            .items_end()
            .child(field.w_full())
            .child(row().gap(8.0).children(buttons))
    } else {
        row()
            .items_center()
            .child(field.grow(1.0).shrink().min_w(0.0))
            .children(buttons)
    };
    let has_why = !why.text.trim().is_empty();
    let keep_instr = Checkbox::new(s.autowiki_ui.asking.save_instruction)
        .label("Save as a standing instruction")
        .disabled(!has_why)
        .on_toggle(|s: &mut State| {
            s.autowiki_ui.asking.save_instruction = !s.autowiki_ui.asking.save_instruction;
        })
        .build(k)
        .key("autowiki/proposal/why/instruction");
    col()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .child(line.w_full().gap(8.0))
        .child(keep_instr)
}

// ---------------------------------------------------------------------------
// The change

/// Unchanged lines around a change: enough to see where it is, with the buttons near.
const CONTEXT: usize = 1;

/// What `changes` do to the page, as a diff. With several pull requests behind them, each one's under its own heading.
fn changes(s: &State, p: &Page, changes: &[Change], k: &Kit) -> Option<El> {
    let mut by_pr: Vec<(Option<u32>, Vec<Change>)> = Vec::new();
    for change in changes {
        match by_pr.iter_mut().find(|(pr, _)| *pr == change.pr) {
            Some((_, own)) => own.push(change.clone()),
            None => by_pr.push((change.pr, vec![change.clone()])),
        }
    }
    let several = by_pr.len() > 1;
    let mut c = col().w_full().min_w(0.0);
    for (i, (pr, own)) in by_pr.iter().enumerate() {
        let after = apply(p.body(), own)?;
        let f = page_diff(p.title(), p.body(), &after, CONTEXT);
        if several {
            c = c.child(change_head(s, i, *pr, &f, k));
        }
        c = c.child(change::view(&format!("autowiki/proposal/diff/{i}"), &f));
    }
    Some(c)
}

fn change_head(s: &State, i: usize, pr: Option<u32>, f: &FileDiff, k: &Kit) -> El {
    let m = colors();
    let mut line = row()
        .key(format!("autowiki/proposal/change/{i}"))
        .w_full()
        .h(36.0)
        .px(16.0)
        .gap(6.0)
        .items_center()
        .border_sides([if i == 0 { 0.0 } else { 1.0 }, 0.0, 1.0, 0.0], m.border);
    let words = match pr {
        Some(n) => {
            line = line.child(freshness::pr(
                s,
                n,
                &format!("autowiki/proposal/change/{i}/pr"),
                k,
            ));
            updates::pr_title(s, n).unwrap_or_default().to_owned()
        }
        None => "Pushed without a pull request".to_owned(),
    };
    line.child(
        text(words)
            .font(ty::LABEL)
            .color(m.fg_muted)
            .truncate()
            .shrink()
            .min_w(0.0),
    )
    .child(spacer())
    .child(diff::stats(f.additions(), f.deletions()))
}

// ---------------------------------------------------------------------------
// A page to add

/// In the card's place once somebody rejected the page.
fn turned_down(declined: &Declined, k: &Kit) -> El {
    let title = format!("Rejected by {} · {}", declined.by, age(declined.at, now()));
    let why = declined.why.as_deref();
    let words = words(&title, why.unwrap_or("This page isn't added to the wiki."));
    let icon = ui::icon(&icons::X, colors().fg_muted);
    let back = Button::new("Back to the wiki")
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| s.autowiki_ui.current = None)
        .build(k)
        .key("autowiki/proposal/rejected/back");
    freshness::boxed("autowiki/proposal/rejected", icon, words, Some(back), false)
}

/// An offered page, as it would read.
pub fn offered(s: &State, offer: &NewPage, k: &Kit) -> El {
    let m = colors();
    let p = &offer.page;
    let id = offer.id;
    let (prs, commit) = match &p.current().origin {
        slice_core::wiki::Origin::AutoWiki(w) | slice_core::wiki::Origin::Accepted(w) => {
            (w.prs.as_slice(), w.commit.as_str())
        }
        _ => (&[][..], ""),
    };
    let what = What {
        id,
        icon: &icons::FILE_PLUS,
        title: "AutoWiki suggests a new page",
        reason: &offer.reason,
        prs,
        commit,
        folds: false,
    };
    let exists = |name: &str| find(s, name).is_some();
    let cites = sources::cites(p);
    let links = markup::Links {
        exists: &exists,
        cites: &cites,
        on_link: follow,
    };
    let article = col()
        .key(format!("autowiki/article/{id}"))
        .w_full()
        .max_w(size::READING_W)
        .min_w(0.0)
        .gap(18.0)
        .child(
            col().w_full().gap(8.0).child(ui::eyebrow(&p.group)).child(
                text(p.title().to_owned())
                    .font(ty::H1)
                    .color(m.fg)
                    .wrap()
                    .selectable(true)
                    .role("heading"),
            ),
        )
        .child(match &offer.declined {
            Some(declined) => turned_down(declined, k),
            None => card(s, what, None, Seen::Page, k),
        })
        .child(Divider::horizontal().build(k))
        .child(markup::render_cited("autowiki/body", p.body(), links, k))
        .children(sources::view(s, p, &cites, k));
    col()
        .key(format!("autowiki/page/{id}/scroll"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .px(size::DETAIL_PX)
                .pt(size::DETAIL_PT)
                .pb(48.0)
                .child(article),
        )
}
