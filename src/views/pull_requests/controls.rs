//! Repository-level actions and confirmation dialogs for the inbox.
use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Field, Kit, RadioGroup, RadioItem, TextArea, TextInput};

use super::PrTab;
use super::workspace::{self, Dialog};
use crate::github::{Action, Method};
use crate::state::{PrState, PullRequest, State};
use crate::theme::{colors, ty};
use crate::{icons, ui};

fn open(s: &mut State, dialog: Dialog) {
    if s.github.busy() {
        return;
    }
    s.github.error = None;
    s.github.dialog = Some(dialog);
}

fn cancel(s: &mut State) {
    s.github.dialog = None;
    s.github.error = None;
}

pub fn connect_for_create(s: &mut State) {
    let Some(target) = &s.local.target else { return };
    if s.local.busy() || s.github.busy() || s.github.live.is_some() {
        return;
    }
    // A remote repository connects itself; only a local one fills the folder field.
    if s.local.remote().is_none() {
        s.github.path = TextEdit::new(target.root.to_string_lossy());
    }
    s.navigate(crate::state::Route::PullRequests(crate::state::PrFilter::All));
    open(s, Dialog::ConnectForCreate);
}

pub(super) fn create(s: &mut State) {
    if let Some(l) = &s.github.live {
        s.github.base = TextEdit::new(&l.repo.base);
        s.github.title = TextEdit::new(l.repo.branch.rsplit('/').next().unwrap_or("").replace(['-', '_'], " "));
        s.github.body = TextEdit::default();
        open(s, Dialog::Create);
    } else if s.is_local() {
        connect_for_create(s);
    } else {
        crate::views::branch::open_create_pr(s, s.current_branch);
    }
}

pub fn connect_button(s: &State, k: &Kit) -> El {
    Button::new("Connect GitHub")
        .icon(&icons::LINK)
        .disabled(s.op.is_some() || s.local.busy())
        .on_press(|s: &mut State| {
            if s.github.path.text.is_empty() && s.local.remote().is_none() {
                s.github.path = TextEdit::new(std::env::current_dir().unwrap_or_default().to_string_lossy().as_ref());
            }
            open(s, Dialog::Connect);
        })
        .build(k)
        .key("prs/connect")
}

pub(super) fn toolbar(s: &State, k: &Kit) -> El {
    let live = s.github.live.as_ref().unwrap();
    let repo = &live.repo;
    let m = colors();
    let title = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(format!("GitHub  /  {}", repo.name)).font(ty::H2).color(m.fg).truncate())
        .child(
            text(format!("@{}  ·  {}", repo.login, super::place(&repo.location)))
                .font(ty::META)
                .color(m.fg_muted)
                .truncate(),
        );
    let mut bar = row()
        .key("prs/live")
        .w_full()
        .h(62.0)
        .pl(ui::leading(16.0))
        .pr(16.0)
        .center_y()
        .gap(12.0)
        .fill(m.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .window_drag()
        .child(ui::logo(26.0))
        .child(title);
    let diff = match super::shows_wiki(s) {
        true => crate::views::autowiki::shows_diff(s),
        false => super::shows_diff(s, live.filter),
    };
    if diff {
        bar = bar.child(crate::views::toolbar::diff_toggle(s, k));
    }
    if let Some(stale) = &s.github.stale {
        bar = bar.child(text(stale.clone()).font(ty::META).color(m.fg_muted).key("prs/stale"));
    }
    bar.child(
        Button::new("Refresh")
            .icon(&icons::REFRESH_CW)
            .disabled(s.github.busy())
            .on_press(workspace::connect)
            .build(k)
            .key("prs/refresh"),
    )
    .child(
        Button::new(if s.is_local() { "Back to repository" } else { "Back to demo" })
            .variant(ButtonVariant::Ghost)
            .disabled(s.github.busy())
            .on_press(workspace::disconnect)
            .build(k)
            .key("prs/disconnect"),
    )
}

pub fn ask_push(s: &mut State) {
    if let Some(l) = &s.github.live
        && (l.repo.branch.is_empty() || l.repo.commit.is_empty())
    {
        return;
    }
    open(s, Dialog::Push);
}

pub(super) fn branch_actions(s: &State, k: &Kit) -> El {
    let live = s.github.live.as_ref();
    let branch = live.map_or_else(|| s.branch().name.as_str(), |l| l.repo.branch.as_str());
    let local = s.local.target.as_ref().filter(|_| live.is_none());
    let disabled = s.github.busy() || branch.is_empty() || live.is_some_and(|l| l.repo.commit.is_empty())
        || local.is_some_and(|t| t.detached || t.head.is_empty() || s.local.busy());
    let label = if branch.is_empty() { "Detached HEAD" } else { branch };
    col()
        .key("prs/branch")
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], colors().border)
        .child(
            row()
                .w_full()
                .gap(7.0)
                .center_y()
                .child(ui::icon(&icons::GIT_BRANCH, colors().fg_muted))
                .child(
                    text(label.to_owned())
                        .font(ty::LABEL_MONO)
                        .color(colors().fg_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    Button::new("Push changes")
                        .icon(&icons::CLOUD_UPLOAD)
                        .disabled(disabled || s.op.is_some() || local.is_some_and(|t| t.remote.is_none()))
                        .help(format!("Push committed changes on {label}"))
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            if s.is_local() && s.github.live.is_none() {
                                crate::views::toolbar::push(s, tx);
                            } else {
                                ask_push(s);
                            }
                        })
                        .build(k)
                        .key("prs/push")
                        .grow(1.0),
                )
                .child(
                    Button::new("Create PR")
                        .icon(&icons::PLUS)
                        .disabled(disabled)
                        .on_press(create)
                        .build(k)
                        .key("prs/create")
                        .grow(1.0),
                ),
        )
}

pub(super) fn pr_actions(s: &State, p: &PullRequest, k: &Kit) -> El {
    let n = p.number;
    let methods = s.github.live.as_ref().map_or(Method::ALL.as_slice(), |l| l.repo.methods.as_slice());
    let method = methods.first().copied();
    row()
        .gap(5.0)
        .center_y()
        .key("prs/manage")
        .child(
            Button::new("Close PR")
                .variant(ButtonVariant::Ghost)
                .disabled(s.github.busy())
                .on_press(move |s: &mut State| open(s, Dialog::Close(n)))
                .build(k)
                .key("prs/close"),
        )
        .child(merge_button(s, p, method, k))
}

/// Merge follows GitHub's verdict for live PRs: teal only when ready and no review control is
/// the next action, otherwise disabled with the reason as its tooltip (an unstable PR stays
/// enabled).
fn merge_button(s: &State, p: &PullRequest, method: Option<Method>, k: &Kit) -> El {
    use super::readiness::Merge;
    let n = p.number;
    let gate = super::readiness::gate(p);
    let blocked = gate.as_ref().is_some_and(|g| g.merge == Merge::Disabled);
    let disabled = p.state != PrState::Open || method.is_none() || s.github.busy() || blocked;
    let mut button = Button::new("Merge PR")
        .icon(&icons::GIT_MERGE)
        .disabled(disabled)
        .on_press(move |s: &mut State| {
            if let Some(m) = method {
                open(s, Dialog::Merge(n, m))
            }
        });
    if let Some(g) = gate.as_ref().filter(|_| blocked) {
        button = button.help(g.text.clone());
    }
    let primary = !disabled && gate.is_some_and(|g| g.merge == Merge::Primary) && !review_next(s, p);
    ui::primary_when_actionable(button, primary, k).key("prs/merge")
}

/// Whether the guided review, "Submit review" or the pending footer's button is teal for `p`,
/// so Merge stays neutral and the window shows one teal button.
fn review_next(s: &State, p: &PullRequest) -> bool {
    if super::guided::primary(s, p) {
        return true;
    }
    if !super::can_review(s, p) {
        return false;
    }
    let ui = &s.prs_ui;
    match ui.tab {
        // The review bar: "Submit review" is teal once it can be sent.
        PrTab::Conversation if ui.notes(p.number).is_empty() => super::can_submit(s, p),
        PrTab::Tools if ui.notes(p.number).is_empty() => false,
        // The pending footer's button is teal whenever the guide isn't.
        _ => true,
    }
}

pub(super) fn error(message: &str) -> El {
    text(message.to_owned())
        .font(ty::LABEL)
        .color(colors().danger)
        .w_full()
        .wrap()
        .selectable(true)
}

pub(crate) fn dialogs(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let g = &s.github;
    if g.live.is_none() && !matches!(s.route, crate::state::Route::Branch(_)) {
        crate::views::branch::pr_dialog(s, s.current_branch, k, layer);
    }
    if let Some(progress) = g.progress
        && (g.dialog.is_some() || progress == workspace::SENDING)
    {
        rune_kit::Dialog::new("prs/progress", progress)
            .open(true)
            .fit()
            .close_button(false)
            .click_outside(false)
            .description("Waiting for GitHub to respond.")
            .on_close(|_: &mut State| {})
            .build(k, layer);
        return;
    }
    let Some(dialog) = g.dialog else { return };
    let live = g.live.as_ref();
    let repo = live.map_or_else(
        || format!("Demo · {}", s.repo().full_name()),
        |l| format!("{} · @{}", l.repo.name, l.repo.login),
    );
    let mut d = match dialog {
        Dialog::AutoMerge => return super::auto_merge::dialog(s, k, layer),
        Dialog::Review(n) => return super::pending::dialog(s, n, k, layer),
        Dialog::Connect | Dialog::ConnectForCreate if let Some((host, path)) = s.local.remote() => {
            let place = text(super::host_place(host, path))
                .font(ty::LABEL_MONO)
                .color(colors().fg)
                .w_full()
                .wrap()
                .selectable(true)
                .key("prs/checkout");
            ui::confirm_dialog("prs/confirm", connect_title(dialog), "Connect", ui::ConfirmTone::Primary)
                .description(format!(
                    "Git runs on {} with its Git credentials. GitHub uses your GitHub CLI login on this computer. Reviews, comments and changes here are live.",
                    host.as_str()
                ))
                .width(510.0)
                .child(place)
        }
        Dialog::Connect | Dialog::ConnectForCreate => {
            let path = TextInput::new(&g.path)
                .label("Local repository folder")
                .width(None)
                .autofocus()
                .on_edit(|s: &mut State| &mut s.github.path)
                .on_submit(|s: &mut State, tx: &mut Tx| {
                    if !s.github.path.text.trim().is_empty() {
                        workspace::connect(s, tx)
                    }
                })
                .build(k)
                .key("prs/folder");
            ui::confirm_dialog("prs/confirm", connect_title(dialog), "Connect", ui::ConfirmTone::Primary)
                .description("Choose a trusted local checkout with a github.com origin. Slice uses Git and your GitHub CLI login (gh auth login). Reviews, comments and changes here are live.")
                .width(510.0).enabled(!g.path.text.trim().is_empty()).child(Field::new().label("Local repository folder").control(path).build(k))
        }
        Dialog::Create => {
            let Some(l) = live else { return };
            let title = TextInput::new(&g.title)
                .label("Title")
                .width(None)
                .autofocus()
                .on_edit(|s: &mut State| &mut s.github.title)
                .build(k)
                .key("prs/title");
            let body = TextArea::new(&g.body)
                .label("Description")
                .width(None)
                .rows(4)
                .on_edit(|s: &mut State| &mut s.github.body)
                .build(k)
                .key("prs/body");
            let base = TextInput::new(&g.base)
                .label("Base branch")
                .width(None)
                .on_edit(|s: &mut State| &mut s.github.base)
                .build(k)
                .key("prs/base");
            ui::confirm_dialog("prs/confirm", "Create pull request", "Create PR", ui::ConfirmTone::Primary)
                .description(format!("{repo}\nOpen a PR from the pushed branch {}.", l.repo.branch))
                .width(520.0)
                .enabled(!g.title.text.trim().is_empty() && !g.base.text.trim().is_empty() && g.base.text.trim() != l.repo.branch)
                .child(Field::new().label("Title").control(title).build(k))
                .child(Field::new().label("Description").control(body).build(k))
                .child(Field::new().label("Base branch").control(base).build(k))
        }
        Dialog::Push => {
            let branch = live.map_or_else(|| s.branch().name.clone(), |l| l.repo.branch.clone());
            let commit = live.map_or(String::new(), |l| {
                format!(" through {}", l.repo.commit.chars().take(8).collect::<String>())
            });
            ui::confirm_dialog("prs/confirm", "Push changes", "Push changes", ui::ConfirmTone::Primary).description(format!(
                "{repo}\nPush commits{commit} on {branch} to origin/{branch}? Uncommitted edits stay local."
            ))
        }
        Dialog::Close(n) | Dialog::Merge(n, _) => {
            let prs = live.map_or(&s.pull_requests, |l| &l.prs);
            let Some(p) = prs.iter().find(|p| p.number == n) else { return };
            let context = format!("{repo}\n#{} · {}", n, p.title);
            if let Dialog::Merge(_, selected) = dialog {
                let methods = live.map_or(Method::ALL.as_slice(), |l| l.repo.methods.as_slice());
                let mut choices = RadioGroup::new();
                for &method in methods {
                    choices = choices.item(
                        RadioItem::new(method.label(), method == selected)
                            .on_select(move |s: &mut State| s.github.dialog = Some(Dialog::Merge(n, method))),
                    );
                }
                ui::confirm_dialog(
                    "prs/confirm",
                    format!("Merge #{} into {}?", n, p.base),
                    "Merge PR",
                    ui::ConfirmTone::Primary,
                )
                .description(format!("{context}\n{} → {}", p.head, p.base))
                .child(choices.build(k))
            } else {
                ui::confirm_dialog(
                    "prs/confirm",
                    format!("Close #{n} without merging?"),
                    "Close PR",
                    ui::ConfirmTone::Danger,
                )
                .description(format!("{context}\nThe branch will be kept."))
            }
        }
        Dialog::CheckOut(n, files) => {
            let Some(d) = super::open::dialog(s, n, files) else { return };
            d
        }
    };
    if let Some(message) = &g.error {
        d = d.child(error(message));
    }
    d.on_confirm(move |s: &mut State, tx: &mut Tx| confirm(s, dialog, tx))
        .build(cancel, k, layer);
}

fn connect_title(dialog: Dialog) -> &'static str {
    if dialog == Dialog::ConnectForCreate { "Connect GitHub to create a PR" } else { "Connect GitHub" }
}

fn confirm(s: &mut State, dialog: Dialog, tx: &mut Tx) {
    if s.github.busy() || s.github.dialog != Some(dialog) {
        return;
    }
    if matches!(dialog, Dialog::Connect | Dialog::ConnectForCreate) {
        workspace::connect(s, tx);
        return;
    }
    if let Dialog::CheckOut(n, _) = dialog {
        return workspace::check_out(s, n, true, tx);
    }
    let (number, action) = match dialog {
        Dialog::Push => (0, Action::Push),
        Dialog::Create => (
            0,
            Action::Create {
                title: s.github.title.text.trim().into(),
                body: s.github.body.text.clone(),
                base: s.github.base.text.trim().into(),
            },
        ),
        Dialog::Close(n) => (n, Action::Close),
        Dialog::Merge(n, m) => (n, Action::Merge(m)),
        Dialog::AutoMerge | Dialog::Review(_) | Dialog::Connect | Dialog::ConnectForCreate | Dialog::CheckOut(..) => unreachable!(),
    };
    if s.github.live.is_some() {
        workspace::send(s, number, action, tx);
        return;
    }
    cancel(s);
    if matches!(action, Action::Push) {
        crate::views::toolbar::push(s, tx);
        return;
    }
    let method = match action {
        Action::Merge(m) => Some(m),
        Action::Close => None,
        _ => return,
    };
    finish_demo(s, number, method, false, tx);
}

pub(super) fn finish_demo(s: &mut State, number: u32, method: Option<Method>, automatic: bool, tx: &mut Tx) {
    if s.github.live.is_some() {
        return;
    }
    let Some(p) = super::pr_mut(s, number) else { return };
    if !matches!(p.state, PrState::Open | PrState::Draft) {
        return;
    }
    let message = match method {
        Some(m) if p.state == PrState::Open => {
            p.state = PrState::Merged;
            let verb = if automatic { "Auto-merged" } else { "Merged" };
            format!("{verb} #{number} · {}", m.label())
        }
        None => {
            p.state = PrState::Closed;
            format!("Closed #{number}")
        }
        _ => return,
    };
    p.review_requested = false;
    for branch in &mut s.branches {
        if branch.pull_request == Some(number) {
            branch.pull_request = None;
        }
    }
    if !automatic {
        s.selected_pr = Some(number);
    }
    s.toast(message, false, tx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::pull_requests::readiness;

    fn review_next_on(s: &State) -> bool {
        review_next(s, super::super::progress::pr(s, 1482).unwrap())
    }

    #[test]
    fn merge_is_neutral_while_the_review_is_the_next_action() {
        let mut s = State::new();
        readiness::scene_ready(&mut s);
        assert!(review_next_on(&s), "Start guided review is the teal button");

        readiness::scene_reviewed(&mut s);
        s.prs_ui.review = TextEdit::new("Looks good");
        assert!(review_next_on(&s), "a sendable Submit review is the teal button");
    }

    #[test]
    fn a_merged_pr_has_no_teal_guide() {
        let mut s = State::new();
        readiness::scene_ready(&mut s);
        let p = &mut s.github.live.as_mut().unwrap().prs[0];
        p.state = PrState::Merged;
        let p = super::super::progress::pr(&s, 1482).unwrap();
        assert!(!super::super::guided::primary(&s, p));
    }

    #[test]
    fn merge_is_teal_once_the_review_is_done_and_github_says_ready() {
        let mut s = State::new();
        readiness::scene_reviewed(&mut s);
        assert!(!review_next_on(&s));
        let p = super::super::progress::pr(&s, 1482).unwrap();
        assert_eq!(readiness::gate(p).unwrap().merge, readiness::Merge::Primary);
    }
}
