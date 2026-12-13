//! Only registered checkout paths appear in the local list. The demo stays
//! separate even when the underlying workspace also holds sample repositories.

use rune::{Color, El, Icon, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use super::{card, connection_label, hint, waiting};
use crate::accounts::{self, Provider, Repositories, Status};
use crate::icons;
use crate::state::State;
use crate::theme::{mila, size, ty};
use crate::ui;
use crate::views::add_repo::{self, AddTab};

pub(super) fn view(s: &State, k: &Kit) -> El {
    let mut chooser = card("welcome/choose-repo").padding(16.0).gap(12.0);
    let mut tools = col().w_full().gap(2.0);
    for (key, icon, label, tab) in [
        (
            "welcome/add-local",
            &icons::FOLDER_OPEN,
            "Open a local repository",
            AddTab::Local,
        ),
        (
            "welcome/clone",
            &icons::CLOUD_DOWNLOAD,
            "Clone a repository",
            AddTab::Clone,
        ),
        (
            "welcome/create",
            &icons::FOLDER_PLUS,
            "Create a repository",
            AddTab::Create,
        ),
    ] {
        tools = tools.child(
            pick_row(k, key, icon, label, None)
                .on_press(move |s: &mut State, tx: &mut Tx| add_repo::open_tab(s, tab, true, tx)),
        );
    }

    if s.local.opening {
        return chooser.child(waiting(k, "Opening repository…".into()));
    }
    if let Some(error) = &s.local.error
        && !s.add_repo_ui.open
    {
        chooser = chooser.child(
            hint(error.clone())
                .color(mila().danger)
                .key("welcome/local-error"),
        );
    }
    for provider in Provider::ALL {
        let message = match s.accounts.status(provider) {
            Status::Checking => format!("Checking {}…", provider.name()),
            Status::Connected(label) => connection_label(provider, label),
            Status::Unavailable(reason) => format!("{} · {reason}", provider.name()),
            Status::Disconnected => continue,
        };
        chooser = chooser.child(hint(message));
    }
    chooser = chooser.child(tools);
    if !s.local.paths.is_empty() {
        let mut list = col().key("welcome/repos").w_full().role("list");
        for (i, repo) in s.repos.iter().enumerate() {
            if let Some(path) = s.local.paths.get(&i) {
                list = list.child(
                    pick_row(
                        k,
                        &format!("welcome/repo/{i}"),
                        &icons::FOLDER_GIT_2,
                        &repo.name,
                        Some(&path.to_string_lossy()),
                    )
                    .on_press(move |s: &mut State, tx: &mut Tx| crate::local::select(s, i, tx)),
                );
            }
        }
        chooser = chooser.child(section(
            "Local repositories",
            list,
            s.local.paths.len(),
            44.0,
        ));
    }
    if s.accounts.connected(Provider::GitHub).is_some() {
        chooser = chooser.child(github(s, k));
    }

    col().w_full().gap(12.0).child(chooser).child(
        row()
            .w_full()
            .justify_between()
            .child(
                Button::new("Back")
                    .variant(ButtonVariant::Ghost)
                    .on_press(accounts::back)
                    .build(k)
                    .key("welcome/back"),
            )
            .child(
                Button::new("Try the demo workspace")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut State, tx: &mut Tx| crate::local::select(s, 0, tx))
                    .build(k)
                    .key("welcome/demo"),
            ),
    )
}

fn section(label: &str, list: El, count: usize, height: f32) -> El {
    let body = if count > 3 {
        col()
            .w_full()
            .h(3.0 * height)
            .scroll(ScrollSpec::default())
            .child(list)
    } else {
        list
    };
    col()
        .w_full()
        .gap(6.0)
        .pt(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], mila().border)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .px(10.0)
                .child(ui::eyebrow(label))
                .child(ui::count(count)),
        )
        .child(body)
}

pub(crate) fn github(s: &State, k: &Kit) -> El {
    match &s.accounts.repos {
        Repositories::Ready(repos) if repos.is_empty() => hint("No GitHub repositories found."),
        Repositories::Ready(repos) => {
            let mut list = col().key("welcome/github").w_full().role("list");
            for (i, full) in repos.iter().enumerate() {
                let name = full.clone();
                list = list.child(
                    pick_row(
                        k,
                        &format!("welcome/github/{i}"),
                        &icons::CLOUD_DOWNLOAD,
                        full,
                        None,
                    )
                    .on_press(move |s: &mut State, tx: &mut Tx| accounts::clone_repo(s, &name, tx)),
                );
            }
            section("Clone from GitHub", list, repos.len(), 36.0)
        }
        Repositories::Loading => waiting(k, "Loading GitHub repositories…".into()),
        status @ (Repositories::Idle | Repositories::Failed(_)) => {
            let mut panel = col().w_full().gap(8.0);
            if let Repositories::Failed(message) = status {
                panel = panel.child(hint(message.clone()).color(mila().danger));
            }
            panel.child(
                Button::new("Load GitHub repositories")
                    .icon(&icons::REFRESH_CW)
                    .variant(ButtonVariant::Neutral)
                    .on_press(accounts::load_repos)
                    .build(k)
                    .key("welcome/load-repos"),
            )
        }
    }
}

fn pick_row(k: &Kit, key: &str, icon: &'static Icon, title: &str, meta: Option<&str>) -> El {
    let m = mila();
    row()
        .key(key.to_owned())
        .label(title.to_owned())
        .role("button")
        .w_full()
        .h(if meta.is_some() { 44.0 } else { 36.0 })
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .fill(Color::TRANSPARENT)
        .hover_fill(m.hover)
        .press_fill(m.muted)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 0.0, k.c.border_focus)
        .child(ui::icon(icon, m.fg_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(title.to_owned())
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .truncate(),
                )
                .children(meta.map(|t| {
                    text(t.to_owned())
                        .font(ty::META)
                        .color(m.fg_muted)
                        .truncate()
                })),
        )
        .child(ui::icon(&icons::CHEVRON_RIGHT, m.fg_faint))
}
