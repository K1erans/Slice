//! Reuse the inbox column for file navigation while reading the patch.
use super::{PrTab, PullRequestsUi, progress};
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::{icons, ui};
use rune::{El, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Checkbox, Kit, TextInput};

pub(super) fn matches(ui: &PullRequestsUi, n: u32, f: &FileDiff) -> bool {
    (!ui.hide_viewed || !ui.viewed(n, &f.path)) && f.path.to_lowercase().contains(&ui.file_search.text.trim().to_lowercase())
}

pub(super) fn guided_step(ui: &PullRequestsUi, p: &PullRequest) -> Option<usize> {
    if p.files.get(ui.step).is_some_and(|f| matches(ui, p.number, f)) {
        Some(ui.step)
    } else {
        p.files.iter().position(|f| matches(ui, p.number, f))
    }
}

pub(super) fn view(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
    let ui = &s.prs_ui;
    let n = p.number;
    let total = p.files.len();
    let count = ui.count(n);
    let guided = ui.tab == PrTab::Guided;
    let step = guided_step(ui, p);
    let mut files = ui::list_body("prs/file-list", "Changed files").pt(4.0);
    let mut visible = 0;
    let mut directory = None;
    for (i, f) in p.files.iter().enumerate().filter(|(_, f)| matches(ui, n, f)) {
        visible += 1;
        let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
        if directory != Some(dir) {
            directory = Some(dir);
            files = files.child(
                row()
                    .w_full()
                    .px(9.0)
                    .h(32.0)
                    .center_y()
                    .gap(7.0)
                    .child(rune::icon(&icons::FOLDER, 14.0).color(m.fg_faint))
                    .child(
                        text(if dir.is_empty() { "Repository root" } else { dir }.to_owned())
                            .font(ty::META_MONO)
                            .color(m.fg_muted)
                            .truncate()
                            .shrink()
                            .min_w(0.0),
                    ),
            );
        }
        let viewed = ui.viewed(n, &f.path);
        let selected = if guided { step == Some(i) } else { ui.focus_file == Some(i) };
        let row = row()
            .key(format!("prs/path/{i}"))
            .w_full()
            .h(34.0)
            .px(8.0)
            .gap(7.0)
            .center_y()
            .label(f.path.clone())
            .help(f.path.clone())
            .child(
                Checkbox::new(viewed)
                    .label(format!("Mark {} reviewed", f.path))
                    .hide_label()
                    .on_toggle(move |s: &mut State| progress::toggle(s, n, i))
                    .build(k)
                    .key(format!("prs/viewed/{i}")),
            )
            .child(
                text(name.to_owned())
                    .font(ty::LABEL_MEDIUM)
                    .color(if viewed { m.fg_muted } else { m.fg })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .children(
                ui.notes(n)
                    .iter()
                    .any(|note| note.line.path == f.path)
                    .then(|| rune::icon(&icons::MESSAGE_SQUARE, 13.0).color(m.warning)),
            )
            .child(crate::views::diff::stats(f.additions(), f.deletions()));
        files = files.child(
            ui::pages_list_option(row, k, selected)
                .press_on_return()
                .on_press(move |s: &mut State| {
                    if guided {
                        s.prs_ui.step = i;
                    } else {
                        s.prs_ui.focus_file = Some(i);
                        if let Some(f) = super::progress::pr(s, n).and_then(|p| p.files.get(i)) {
                            let path = f.path.clone();
                            crate::views::review::selection::pick_file(s, &crate::guide::ReviewTarget::PullRequest(n), &path);
                        }
                    }
                }),
        );
    }
    if visible == 0 {
        files = files.child(
            text(if count == total && ui.hide_viewed {
                "All files reviewed"
            } else {
                "No matching files"
            })
            .font(ty::LABEL)
            .color(m.fg_muted)
            .padding(12.0),
        );
    }
    let search = TextInput::new(&ui.file_search)
        .placeholder("Find a file…")
        .label("Search file paths")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .clear_button()
        .on_edit(|s: &mut State| &mut s.prs_ui.file_search)
        .on_change(|s: &mut State, _: &mut rune::Tx| s.prs_ui.focus_file = None)
        .build(k)
        .key("prs/file-search");
    let fraction = count as f32 / total.max(1) as f32;
    let progress = col()
        .w_full()
        .gap(10.0)
        .px(14.0)
        .py(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(text("Changed files").font(ty::H2).color(m.fg))
                .child(spacer())
                .child(text(format!("{count} / {total} reviewed")).font(ty::META).color(if count == total {
                    m.success
                } else {
                    m.fg_muted
                })),
        )
        .child(
            row()
                .h(4.0)
                .w_full()
                .radius(2.0)
                .fill(m.muted)
                .children((count > 0).then(|| row().h(4.0).radius(2.0).w_frac(fraction).fill(m.success))),
        )
        .child(search)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    Checkbox::new(ui.hide_viewed)
                        .label("Hide reviewed")
                        .on_toggle(|s: &mut State| {
                            s.prs_ui.hide_viewed = !s.prs_ui.hide_viewed;
                            s.prs_ui.focus_file = None;
                        })
                        .build(k)
                        .key("prs/hide-viewed"),
                )
                .child(spacer())
                .child(
                    Button::new("Show all")
                        .variant(ButtonVariant::Ghost)
                        .disabled(!ui.hide_viewed && ui.file_search.text.is_empty() && ui.focus_file.is_none() && !guided)
                        .on_press(|s: &mut State| {
                            s.prs_ui.file_search.clear();
                            s.prs_ui.hide_viewed = false;
                            s.prs_ui.focus_file = None;
                            s.prs_ui.tab = PrTab::Files;
                        })
                        .build(k)
                        .key("prs/show-all"),
                ),
        );
    col()
        .key("prs/navigation")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(
            ui::list_header("prs/back-row")
                .px(8.0)
                .child(
                    Button::new(if guided {
                        format!("Back to #{n}")
                    } else {
                        super::current_filter(s).unwrap_or(PrFilter::All).label().to_owned()
                    })
                    .icon(&crate::views::review::shell_header::CHEVRON_LEFT)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| {
                        s.prs_ui.tab = if guided {
                            s.prs_ui.guide_origin.take().unwrap_or_default()
                        } else {
                            PrTab::Conversation
                        }
                    })
                    .build(k)
                    .key("prs/back"),
                )
                .child(spacer())
                .children((!guided).then(|| text(format!("#{n}")).font(ty::META_MONO).color(m.fg_muted).mr(8.0))),
        )
        .child(progress)
        .child(files)
}
