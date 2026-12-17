//! The Review tools panel. In the demo workspace it is an interactive prototype (`reviewers`,
//! `explore`, `sample`: no providers, processes, network requests or file writes); on a connected
//! pull request, local changes and a branch the tools are real AI jobs (`real`, `real_view`).
mod explore;
pub(super) mod real;
pub(super) mod real_view;
mod results;
mod reviewers;
mod sample;
pub(super) mod scenes;

/// Commits and PR stack on a real target. Lane commits replaces this placeholder with
/// `mod history;` (tools/history.rs), which also has `poll`.
mod history {
    use crate::guide::ReviewTarget;
    use crate::state::State;
    use rune::{El, Tx};
    use rune_kit::Kit;

    pub(crate) fn ensure(_s: &mut State, _target: &ReviewTarget, _tx: &mut Tx) {}

    pub(crate) fn view(_s: &State, _target: &ReviewTarget, stack: bool, _k: &Kit) -> El {
        super::title(if stack { "PR stack" } else { "Commits" })
    }
}

use super::{LineDraft, PrTab};
use crate::{
    icons,
    state::*,
    theme::{colors, size, ty},
    ui,
};
use rune::{El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Kit};

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Method {
    #[default]
    Ai,
    Custom,
    Tour,
    Ask,
    Semantic,
    Commits,
    Stack,
}
impl Method {
    fn id(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::Custom => "custom",
            Self::Tour => "tour",
            Self::Semantic => "semantic",
            Self::Commits => "commits",
            Self::Stack => "stack",
            Self::Ask => "ask",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Ai => "AI review",
            Self::Custom => "Custom review",
            Self::Tour => "Code tour",
            Self::Semantic => "Semantic changes",
            Self::Commits => "Commits",
            Self::Stack => "PR stack",
            Self::Ask => "Ask AI",
        }
    }
}

#[derive(Default)]
pub(super) struct Tools {
    method: Method,
    claude: bool,
    codex: bool,
    specialists: [bool; 6],
    rules: TextEdit,
    ai: reviewers::Report,
    custom: reviewers::Report,
    running: Option<(Method, f64)>,
    completed: Option<Method>,
    tour: usize,
    revealed: bool,
    visited: Vec<usize>,
    commit: usize,
    layer: Option<usize>,
    symbol: Option<usize>,
    question: TextEdit,
    selection: Option<LineDraft>,
    answers: Vec<(String, String)>,
}

fn get(s: &mut State, n: u32) -> &mut Tools {
    s.prs_ui.methods.entry(n).or_default()
}

pub(super) fn open(s: &mut State, n: u32) {
    s.prs_ui.tab = PrTab::Tools;
    if s.github.live.is_some() {
        return real::open(s, crate::guide::ReviewTarget::PullRequest(n));
    }
    s.prs_ui.methods.entry(n).or_insert_with(|| {
        let mut t = Tools {
            codex: true,
            claude: true,
            specialists: [false, true, false, true, false, false],
            ..Default::default()
        };
        reviewers::finish(&mut t, n, Method::Ai);
        t
    });
}

pub(super) fn ask(s: &mut State, tx: &mut Tx) {
    let Some(d) = s.prs_ui.line_draft.clone() else { return };
    if s.github.live.is_some() {
        return real::ask_about(s, &d, tx);
    }
    let n = d.number;
    open(s, n);
    let t = get(s, n);
    t.selection = Some(d);
    t.method = Method::Ask;
    tx.focus("prs/tools/question", false);
}

pub(super) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = real::poll(s, now, tx);
    if s.github.live.is_some() {
        return changed;
    }
    for (&n, t) in &mut s.prs_ui.methods {
        let Some((method, until)) = t.running else { continue };
        if now < until {
            tx.wake_at(until);
            continue;
        }
        reviewers::finish(t, n, method);
        t.running = None;
        t.completed = Some(method);
        changed = true;
    }
    changed
}

fn show_file(s: &mut State, i: usize) {
    s.prs_ui.focus_file = Some(i);
    s.prs_ui.step = i;
    s.prs_ui.hide_viewed = false;
    s.prs_ui.file_search.clear();
    s.prs_ui.tab = PrTab::Files;
}

pub(super) fn shows_diff(s: &State, n: u32) -> bool {
    if s.github.live.is_some() {
        return real::panel(s, &crate::guide::ReviewTarget::PullRequest(n)).is_some_and(|p| {
            matches!(p.method, Method::Commits | Method::Stack)
                || p.method == Method::Semantic && p.slot(crate::ai::Tool::Semantic).open_change.is_some()
        });
    }
    s.prs_ui
        .methods
        .get(&n)
        .is_some_and(|t| matches!(t.method, Method::Commits | Method::Stack) || t.method == Method::Semantic && t.symbol.is_some())
}

pub(super) fn unchanged_suggestion(s: &State, d: &LineDraft) -> bool {
    s.prs_ui.suggestion.as_ref().is_some_and(|edit| {
        super::progress::pr(s, d.number)
            .and_then(|p| p.files.iter().find(|f| f.path == d.file))
            .is_some_and(|file| edit.text == explore::excerpt(file, d))
    })
}

pub(super) fn body_key(s: &State, n: u32) -> String {
    if s.github.live.is_some() {
        return real::panel(s, &crate::guide::ReviewTarget::PullRequest(n)).map(real_view::body_key).unwrap_or_default();
    }
    let Some(t) = s.prs_ui.methods.get(&n) else { return String::new() };
    format!("{}-{}-{}-{:?}", t.method.id(), t.tour, t.commit, t.layer)
}

pub(super) fn navigation(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
    let n = p.number;
    if s.github.live.is_some() {
        return real_view::navigation(s, &crate::guide::ReviewTarget::PullRequest(n), back(s, n, k), k);
    }
    let Some(t) = s.prs_ui.methods.get(&n) else {
        return super::file_list::view(s, p, k);
    };
    let mut list = ui::list_body("prs/methods", "Review tools").pt(6.0);
    for (method, icon) in [
        (Method::Ai, &icons::SPARKLES),
        (Method::Custom, &icons::LIST_CHECKS),
        (Method::Tour, &icons::BOOK_OPEN),
        (Method::Ask, &icons::MESSAGE_SQUARE),
        (Method::Semantic, &icons::FILE_DIFF),
        (Method::Commits, &icons::HISTORY),
        (Method::Stack, &icons::GIT_BRANCH),
    ] {
        if matches!(method, Method::Ai | Method::Semantic) {
            list = list.child(row().px(10.0).h(34.0).center_y().child(ui::eyebrow(if method == Method::Ai {
                "Review methods"
            } else {
                "Explore changes"
            })));
        }
        let selected = t.method == method;
        let count = match method {
            Method::Ai => t.ai.visible_count(),
            Method::Custom => t.custom.visible_count(),
            Method::Ask => t.answers.len(),
            _ => 0,
        };
        let button = row()
            .w_full()
            .px(10.0)
            .h(40.0)
            .center_y()
            .gap(10.0)
            .key(format!("prs/method/{}", method.id()))
            .label(method.label())
            .child(ui::icon(icon, if selected { m.fg } else { m.fg_muted }))
            .child(
                text(method.label())
                    .font(if selected { ty::LABEL_SEMIBOLD } else { ty::LABEL_MEDIUM })
                    .color(m.fg),
            )
            .child(spacer())
            .children(ui::count_chip(count));
        list = list.child(
            ui::pages_list_option(button, k, selected)
                .press_on_return()
                .on_press(move |s: &mut State| get(s, n).method = method),
        );
    }
    col()
        .w(260.0)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(back(s, n, k))
        .child(list)
        .child(
            col()
                .w_full()
                .px(18.0)
                .py(14.0)
                .gap(4.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .child(text("Interactive prototype").font(ty::LABEL_MEDIUM).color(m.fg))
                .child(hint("Sample results only. Nothing is sent to AI providers or GitHub.")),
        )
}

/// The method list's header: back to the conversation, and the PR's number.
fn back(s: &State, n: u32, k: &Kit) -> El {
    ui::list_header("prs/tools/header")
        .px(8.0)
        .child(
            Button::new(super::current_filter(s).unwrap_or(PrFilter::All).label())
                .variant(ButtonVariant::Ghost)
                .icon(&crate::views::review::shell_header::CHEVRON_LEFT)
                .on_press(|s: &mut State| s.prs_ui.tab = PrTab::Conversation)
                .build(k)
                .key("prs/back"),
        )
        .child(spacer())
        .child(text(format!("#{n}")).font(ty::META_MONO).color(colors().fg_muted).mr(8.0))
}

fn hint(label: impl Into<String>) -> El {
    text(label.into()).font(ty::LABEL).color(colors().fg_muted).wrap()
}
fn note(label: impl Into<String>) -> El {
    text(label.into()).font(ty::LABEL).color(colors().fg).wrap().selectable(true)
}
fn card() -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(9.0)
        .padding(14.0)
        .radius(size::RADIUS_LG)
        .border(1.0, colors().border)
        .fill(colors().surface)
}
fn actions() -> El {
    row().w_full().center_y().gap(8.0).flex_wrap()
}
fn title(label: impl Into<String>) -> El {
    text(label.into()).font(ty::H2).color(colors().fg).wrap()
}

pub(super) fn view(s: &State, p: &PullRequest, k: &Kit) -> El {
    let live = s.github.live.is_some();
    let demo = s.prs_ui.methods.get(&p.number).filter(|_| !live);
    let body = if live {
        real_view::body(s, &crate::guide::ReviewTarget::PullRequest(p.number), k)
    } else if let Some(t) = demo {
        demo_body(s, p, t, k)
    } else {
        return super::files(s, p, k);
    };
    col()
        .key("prs/tools")
        .w_full()
        .min_w(0.0)
        .px(if s.prs_ui.detail_width < 550.0 { 14.0 } else { size::DETAIL_PX })
        .py(18.0)
        .child(body)
}

fn demo_body(s: &State, p: &PullRequest, t: &Tools, k: &Kit) -> El {
    match t.method {
        Method::Ai | Method::Custom => reviewers::view(s, p, t, k),
        Method::Tour => explore::tour(p, t, k),
        Method::Ask => explore::ask(p, t, k),
        Method::Semantic => explore::semantic(s, p, t, k),
        Method::Commits | Method::Stack => explore::history(s, p, t, k),
    }
}

pub(super) fn scene(s: &mut State, method: Method) {
    super::scene_files(s);
    open(s, 1482);
    let t = get(s, 1482);
    t.method = method;
    if method == Method::Ask {
        t.answers
            .push(("Where is the risk?".into(), sample::answer(1482, "risk", None).into()));
    }
}

/// The patch lines `d` covers on its side.
pub(super) fn excerpt(file: &FileDiff, d: &LineDraft) -> String {
    explore::excerpt(file, d)
}

/// Whether every line of `d` is on the new side of the patch (added or context lines).
fn on_new_side(file: &FileDiff, d: &LineDraft) -> bool {
    let lines: std::collections::BTreeSet<u32> = crate::views::diff::model::parsed(file)
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter_map(|l| l.new)
        .collect();
    d.side == crate::guide::Side::Additions && (d.start..=d.end).all(|n| lines.contains(&n))
}

/// Ask AI and Suggest edit under picked lines. A connected PR offers Suggest edit only on
/// new-side lines of a PR you can write to.
pub(super) fn inline_tools(s: &State, d: &LineDraft, k: &Kit) -> Option<El> {
    let live = s.github.live.is_some();
    let p = super::progress::pr(s, d.number);
    let file = p.and_then(|p| p.files.iter().find(|f| f.path == d.file));
    let suggests = if live {
        p.is_some_and(|p| super::writable(s, p)) && file.is_some_and(|f| on_new_side(f, d))
    } else {
        d.side == crate::guide::Side::Additions
    };

    let original = file.map(|file| explore::excerpt(file, d)).unwrap_or_default();
    let edit = s.prs_ui.suggestion.as_ref();
    let initial = original.clone();
    let mut group = col().w_full().gap(6.0).child(
        actions()
            .child({
                Button::new("Ask AI")
                    .icon(&icons::SPARKLES)
                    .variant(ButtonVariant::Ghost)
                    .on_press(ask)
                    .build(k)
                    .key("prs/line-composer/ask")
            })
            .children(suggests.then(|| {
                Button::new(if edit.is_some() { "Remove suggestion" } else { "Suggest edit" })
                    .icon(&icons::PENCIL)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| {
                        s.prs_ui.suggestion = if s.prs_ui.suggestion.is_some() {
                            None
                        } else {
                            Some(TextEdit::new(&initial))
                        };
                    })
                    .build(k)
                    .key("prs/line-composer/suggest")
            })),
    );
    if let Some(edit) = edit {
        group = group
            .child(ui::eyebrow("Original"))
            .child(text(original).font(ty::MONO).color(colors().danger).wrap())
            .child(ui::eyebrow("Proposed replacement"))
            .child(
                rune_kit::TextArea::new(edit)
                    .label("Suggested code")
                    .width(None)
                    .auto_grow(2, 6)
                    .return_inserts_newline(true)
                    .on_edit(|s: &mut State| s.prs_ui.suggestion.as_mut().unwrap())
                    .build(k)
                    .key("prs/line-composer/replacement"),
            )
            .children(edit.text.is_empty().then(|| hint("This suggestion deletes the selected lines.")));
    }
    Some(group)
}

/// What a suggested edit will post, as the pending review shows it.
pub(super) fn preview(s: &State) -> Option<El> {
    s.prs_ui.suggestion.as_ref()?;
    let line = super::read_line(s)?;
    Some(
        col()
            .key("prs/line-composer/preview")
            .w_full()
            .gap(6.0)
            .padding(10.0)
            .radius(size::RADIUS_MD)
            .fill(colors().muted)
            .child(ui::eyebrow("Preview"))
            .child(super::pending::body(&line.body)),
    )
}
