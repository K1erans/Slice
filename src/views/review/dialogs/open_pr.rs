//! "Open a pull request": paste a link, `owner/repo#N` or `#N` (pr.tsx
//! `OpenPullRequestDialog` + `PullRequestInput`), plus the recent PRs.
//!
//! The link form and the recent-PR rows are shared with the review's idle page
//! ([`pr_link_form`], [`recent_prs`]): one parser, one lookup, one look.

use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ControlSize, Dialog, Kit, TextInput};

use super::Open;
use crate::guide::ReviewTarget;
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

const EMPTY: &str = "Paste a pull request link.";
const NOT_A_LINK: &str = "That is not a pull request link. It looks like https://github.com/owner/repo/pull/123";

fn number(t: &str) -> Option<u32> {
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse().ok()
}

/// A name part of `owner/repo`: non-empty, no spaces or slashes.
fn name(t: &str) -> bool {
    !t.is_empty() && !t.contains(char::is_whitespace) && !t.contains('/')
}

/// The PR number in a pasted `https://github.com/owner/repo/pull/N[/…]`,
/// `owner/repo#N`, `#N` or bare `N`; otherwise the error copy from pr.tsx.
pub fn parse_pr_link(input: &str) -> Result<u32, String> {
    let t = input.trim();
    if t.is_empty() {
        return Err(EMPTY.into());
    }
    let parsed = if let Some(rest) = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")) {
        let parts: Vec<&str> = rest.split('/').collect();
        match parts.as_slice() {
            [host, owner, repo, "pull", n, ..] if name(host) && name(owner) && name(repo) => number(n),
            _ => None,
        }
    } else if let Some(n) = t.strip_prefix('#') {
        number(n)
    } else if let Some((repo, n)) = t.split_once('#') {
        match repo.split_once('/') {
            Some((owner, name_)) if name(owner) && name(name_) => number(n),
            _ => None,
        }
    } else {
        number(t)
    };
    parsed.ok_or_else(|| NOT_A_LINK.into())
}

/// Validation only (no lookup).
pub(super) fn check(input: &str) -> Result<u32, String> {
    parse_pr_link(input)
}

/// Whether Slice can open PR `n`: one in the inbox, or a layer of the mock stack.
fn known(s: &State, n: u32) -> bool {
    s.pull_requests.iter().any(|p| p.number == n) || crate::mock_guide::pr_1482_stack().iter().any(|l| l.number == n)
}

/// Which link form: the idle page's, or the Open PR dialog's. Each keeps its own text and error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkForm {
    Page,
    Dialog,
}

impl LinkForm {
    fn prefix(self) -> &'static str {
        match self {
            LinkForm::Page => "review/link",
            LinkForm::Dialog => "review/open-pr",
        }
    }
    fn read(self, s: &State) -> (&TextEdit, Option<&String>) {
        match self {
            LinkForm::Page => (&s.review_ui.shell.link, s.review_ui.shell.link_error.as_ref()),
            LinkForm::Dialog => (&s.review_ui.dialogs.pr_link, s.review_ui.dialogs.pr_error.as_ref()),
        }
    }
    fn edit(self, s: &mut State) -> &mut TextEdit {
        match self {
            LinkForm::Page => &mut s.review_ui.shell.link,
            LinkForm::Dialog => &mut s.review_ui.dialogs.pr_link,
        }
    }
    fn error(self, s: &mut State) -> &mut Option<String> {
        match self {
            LinkForm::Page => &mut s.review_ui.shell.link_error,
            LinkForm::Dialog => &mut s.review_ui.dialogs.pr_error,
        }
    }
}

/// Open PR `n` if Slice knows it (closing the dialog), else say so on `form`.
fn open(s: &mut State, form: LinkForm, n: u32, tx: &mut Tx) {
    if !known(s, n) {
        *form.error(s) = Some(format!("Could not open that pull request: #{n} was not found."));
        return;
    }
    *form.error(s) = None;
    form.edit(s).clear();
    s.review_ui.dialogs.open = Open::None;
    if s.settings.review_layout == ReviewLayout::Shortcut && s.pull_requests.iter().any(|p| p.number == n) {
        crate::views::pull_requests::select(s, n);
        s.prs_ui.tab = crate::views::pull_requests::PrTab::Conversation;
    }
    crate::views::review::start(s, ReviewTarget::PullRequest(n), tx);
}

fn submit(s: &mut State, form: LinkForm, tx: &mut Tx) {
    match parse_pr_link(&form.edit(s).text) {
        Ok(n) => open(s, form, n, tx),
        Err(e) => *form.error(s) = Some(e),
    }
}

/// The link field, its "Review PR" button (same height) and a reserved error line, so
/// nothing moves when an error appears. The page uses 36pt controls, the dialog 32pt.
pub fn pr_link_form(s: &State, k: &Kit, form: LinkForm) -> El {
    let m = colors();
    let (link, error) = form.read(s);
    let p = form.prefix();
    let (h, control) = match form {
        LinkForm::Page => (36.0, ControlSize::ExtraLarge),
        LinkForm::Dialog => (size::BUTTON_H, ControlSize::Large),
    };
    let has_text = !link.text.trim().is_empty();

    let mut input = TextInput::new(link)
        .label("Pull request link")
        .placeholder("https://github.com/owner/repo/pull/123")
        .leading_icon(&icons::GIT_PULL_REQUEST)
        .text_style(ty::LABEL_MONO)
        .height(h)
        .width(None)
        .invalid(error.is_some())
        .on_edit(move |s: &mut State| form.edit(s))
        .on_change(move |s: &mut State, _: &mut Tx| *form.error(s) = None)
        .on_submit(move |s: &mut State, tx: &mut Tx| submit(s, form, tx));
    if form == LinkForm::Dialog {
        input = input.autofocus();
    }
    let input = input.build(k).key(if form == LinkForm::Page { p.to_owned() } else { format!("{p}/input") });

    let go = ui::primary_when_actionable(
        Button::new("Review PR")
            .control_size(control)
            .trailing(rune::icon(&crate::views::review::ARROW_RIGHT, 16.0).color(if has_text { m.primary_fg } else { m.fg_muted }))
            .disabled(!has_text)
            .help(if has_text { "Open this pull request's guide" } else { "Paste a link first" })
            .on_press(move |s: &mut State, tx: &mut Tx| submit(s, form, tx)),
        has_text,
        k,
    )
    .key(if form == LinkForm::Page { format!("{p}-open") } else { format!("{p}/go") });

    let err_key = if form == LinkForm::Page { format!("{p}-error") } else { format!("{p}/error") };
    let err_line = match error {
        Some(e) => text(e.clone()).key(err_key).role("alert").font(ty::LABEL).color(m.danger).wrap(),
        None => el(),
    };
    col()
        .w_full()
        .gap(8.0)
        .child(row().w_full().gap(8.0).center_y().child(col().grow(1.0).min_w(0.0).child(input)).child(go))
        .child(col().w_full().min_h(20.0).child(err_line))
}

/// One recent pull request: state icon, title, "#n · author · age", unread dot.
fn recent_pr_row(p: &PullRequest, form: LinkForm, k: &Kit) -> El {
    let m = colors();
    let n = p.number;
    let state_color = match p.state {
        PrState::Open => m.success,
        PrState::Draft => m.fg_faint,
        PrState::Merged | PrState::Closed => m.fg_muted,
    };
    let key = match form {
        LinkForm::Page => format!("review/recent/{n}"),
        LinkForm::Dialog => format!("review/open-pr/recent/{n}"),
    };
    let r = row()
        .key(key)
        .role("button")
        .label(format!("Review #{n} {}", p.title))
        .w_full()
        .h(size::BUTTON_H + 8.0)
        .px(8.0)
        .gap(12.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .hover_fill(m.hover)
        .press_fill(m.muted)
        .focusable(true)
        .on_press(move |s: &mut State, tx: &mut Tx| open(s, form, n, tx))
        .child(ui::icon(&icons::GIT_PULL_REQUEST, state_color))
        .child(text(p.title.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(format!("#{n} · {} · {}", p.author, p.age)).font(ty::META).color(m.fg_muted))
        .child(if p.review_requested && !p.mine {
            el().size(8.0, 8.0).radius(4.0).fill(m.primary).help("Waiting on you")
        } else {
            el().size(8.0, 8.0)
        });
    k.focus_ring(r, 2.0, 0.0)
}

/// "Recent pull requests": up to five open or draft PRs (not the one under review),
/// or a quiet empty line.
pub fn recent_prs(s: &State, k: &Kit, form: LinkForm) -> El {
    let m = colors();
    let current = s.review.as_ref().and_then(crate::views::review::pr_number);
    let key = match form {
        LinkForm::Page => "review/recent",
        LinkForm::Dialog => "review/open-pr/recent",
    };
    let mut list = col().key(key).w_full().gap(0.0).focus_group().child(row().px(8.0).pb(8.0).child(ui::eyebrow("Recent pull requests")));
    let mut any = false;
    for p in s
        .pull_requests
        .iter()
        .filter(|p| matches!(p.state, PrState::Open | PrState::Draft) && Some(p.number) != current)
        .take(5)
    {
        any = true;
        list = list.child(recent_pr_row(p, form, k));
    }
    if !any {
        list = list.child(
            text(format!("No open pull requests in {}.", s.repo().full_name()))
                .key(format!("{key}/empty"))
                .font(ty::LABEL)
                .color(m.fg_muted)
                .px(8.0),
        );
    }
    list
}

pub(super) fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let body = col()
        .w_full()
        .gap(8.0)
        .child(pr_link_form(s, k, LinkForm::Dialog))
        .child(recent_prs(s, k, LinkForm::Dialog));

    let description = if s.review.is_some() {
        "Paste its link. The review you are on keeps its comments, so you can come back to it."
    } else {
        "Paste its link, or pick one below."
    };
    Dialog::new("review/open-pr", "Open a pull request")
        .description(description)
        .width(560.0)
        .fit()
        .body_padded(true)
        .open(true)
        .on_close(super::close)
        .child(body)
        .build(k, layer);
}
