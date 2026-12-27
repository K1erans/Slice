//! First launch and repository selection. Account settings share the same
//! pending flow so the user can finish a sign-in without leaving Settings.

mod chooser;
mod providers;
pub(crate) use chooser::github as github_repositories;
#[cfg(test)]
mod tests;

use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Badge, Button, ButtonVariant, Callout, ControlSize, CopyButton, Kit, Spinner};
use slice_core::harness::{Harness, HarnessStatus};

use crate::accounts::{self, Flow, HostStatus, Provider, Status, Step};
use crate::icons;
use crate::state::{Route, State};
use crate::theme::{self, colors, size, ty};
use crate::ui;

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    if let Some(slow) = s.local.launching() {
        return col()
            .key("launch")
            .w_full()
            .h_full()
            .center()
            .fill(m.bg)
            .window_drag()
            .children(slow.then(|| waiting(k, "Opening repository…".into())));
    }
    let body = if let Some(panel) = pending(s, k) {
        col()
            .w_full()
            .items_center()
            .child(col().w(460.0).child(panel))
    } else {
        match s.accounts.step {
            Step::GitHub => start(s, k),
            Step::Providers => providers::view(s, k, layer),
            Step::Repository => chooser::view(s, k),
        }
    };
    let column = col()
        .key("welcome/column")
        .w(640.0)
        .gap(22.0)
        .child(header(s, k))
        .children(warning(s, k))
        .child(body);

    col()
        .key("welcome")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        // No header band here: the page's empty space moves the window on macOS.
        .window_drag()
        .scroll(ScrollSpec::default())
        .child(col().w_full().grow(1.0).pt(72.0).pb(28.0).items_center().child(column))
}

fn header(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut bar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .pb(14.0)
        .border_sides([0., 0., 1., 0.], m.border)
        .child(ui::logo(30.0).key("welcome/mark"))
        .child(text("Slice").font(ty::ROW_TITLE).color(m.fg))
        .child(spacer());
    for (i, (step, label)) in [
        (Step::GitHub, "GitHub"),
        (Step::Providers, "Providers"),
        (Step::Repository, "Repository"),
    ]
    .into_iter()
    .enumerate()
    {
        let current = s.accounts.step == step;
        let complete = match step {
            Step::GitHub => s.accounts.connected(Provider::GitHub).is_some(),
            Step::Providers => {
                s.accounts.step == Step::Repository
                    && s.accounts
                        .preferred
                        .is_some_and(|p| s.accounts.connected(p).is_some())
            }
            Step::Repository => false,
        };
        if i != 0 {
            bar = bar.child(row().w(18.0).h(1.0).fill(m.border));
        }
        let circle = row().size(20.0, 20.0).radius(10.0).center();
        let number = text((i + 1).to_string()).font(ty::META);
        let marker = if current {
            circle.fill(m.primary).child(number.color(m.primary_fg))
        } else if complete {
            circle
                .fill(m.success.alpha(0.12))
                .child(rune::icon(&icons::CHECK, 13.0).color(m.success))
        } else {
            circle
                .border(1.0, m.border_strong)
                .child(number.color(m.fg_muted))
        };
        let mut item = row()
            .key(format!("welcome/step/{i}"))
            .gap(6.0)
            .center_y()
            .padding(5.0)
            .radius(size::RADIUS_MD)
            .child(marker)
            .child(
                text(label)
                    .font(if current {
                        ty::LABEL_SEMIBOLD
                    } else {
                        ty::LABEL
                    })
                    .color(if current { m.fg } else { m.fg_muted }),
            );
        if !current && s.accounts.flow == Flow::Idle && !s.local.opening {
            item = item
                .role("button")
                .label(label)
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 0.0, k.c.border_focus)
                .hover_fill(m.hover)
                .press_fill(m.muted)
                .on_press(move |s: &mut State| accounts::navigate(s, step));
        }
        bar = bar.child(item);
    }
    bar
}

fn card(key: &str) -> El {
    let m = colors();
    col()
        .key(key.to_owned())
        .w_full()
        .padding(22.0)
        .gap(14.0)
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border)
}

fn hint(message: impl Into<String>) -> El {
    text(message.into())
        .font(ty::LABEL)
        .color(colors().fg_muted)
        .wrap()
        .w_full()
}

fn start(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut body = col()
        .key("welcome/start")
        .w_full()
        .items_center()
        .gap(14.0)
        .py(38.0)
        .child(ui::logo(56.0))
        .child(text("Welcome to Slice").font(ty::DISPLAY).color(m.fg))
        .child(
            col().w(314.0).child(
                hint("Connect GitHub to find your repositories and review pull requests.")
                    .align(rune::Align::Center),
            ),
        );
    let github = Provider::GitHub;
    let status = s.accounts.status(github);
    if let Status::Unavailable(message) = status {
        body = body.child(col().w(420.0).child(hint(message).color(m.danger)));
    }
    let primary = match status {
        Status::Connected(login) => Button::new(format!("Continue as @{login}"))
            .on_press(|s: &mut State| accounts::navigate(s, Step::Providers)),
        Status::Checking => Button::new("Checking GitHub…").disabled(true),
        _ => Button::new(github.button())
            .on_press(move |s: &mut State, tx: &mut Tx| accounts::connect(s, github, tx)),
    };
    let secondary = if matches!(status, Status::Connected(_)) {
        Button::new("Disconnect GitHub")
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State, tx: &mut Tx| accounts::disconnect(s, github, tx))
            .build(k)
            .key("welcome/disconnect-github")
    } else {
        Button::new(if matches!(status, Status::Disconnected) {
            "Continue without signing in"
        } else {
            "Continue to providers"
        })
        .variant(ButtonVariant::Ghost)
        .on_press(|s: &mut State| accounts::navigate(s, Step::Providers))
        .build(k)
        .key("welcome/local-only")
    };
    body.child(
        primary
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Large)
            .icon(&icons::GITHUB)
            .build(&theme::primary_kit(k))
            .w(315.0)
            .key("welcome/sign-in"),
    )
    .child(secondary)
}

pub(super) fn provider_logo(p: Provider, size: f32) -> El {
    let icon = match p {
        Provider::GitHub => &icons::GITHUB,
        Provider::Codex => &icons::CODEX,
        Provider::Claude => &icons::CLAUDE,
    };
    rune::icon(icon, size).color(colors().fg).a11y_hidden()
}

pub(super) fn sign_in_button(provider: Provider) -> Button {
    provider_button(provider)
        .on_press(move |s: &mut State, tx: &mut Tx| accounts::connect(s, provider, tx))
}

fn provider_button(provider: Provider) -> Button {
    let button = Button::new(provider.button()).variant(ButtonVariant::Neutral);
    if provider == Provider::Codex {
        button.leading(rune::icon(&icons::CHATGPT, 20.0).color(colors().fg))
    } else {
        button
    }
}

/// A host row's controls: the Preferred badge for the preferred harness, and Sign in when the
/// harness is signed out on the host. Disconnect and Set as preferred act on this computer's
/// connections, so host rows don't offer them.
pub(super) fn host_controls(
    s: &State,
    k: &Kit,
    key: &str,
    provider: Provider,
    harness: Harness,
) -> El {
    let mut controls = row().gap(8.0).center_y();
    if s.accounts.preferred == Some(provider) {
        controls = controls.child(
            Badge::new("Preferred")
                .build(k)
                .key(format!("{key}/preferred")),
        );
    }
    let host = s.local.remote().map(|(host, _)| host);
    let status = host.map(|host| s.accounts.host_status(host, harness));
    if status == Some(&HostStatus::Checked(Ok(HarnessStatus::SignedOut))) {
        controls = controls.child(
            provider_button(provider)
                .on_press(move |s: &mut State, tx: &mut Tx| accounts::sign_in_host(s, harness, tx))
                .build(k)
                .key(format!("{key}/host-sign-in")),
        );
    }
    controls
}

/// A one-time code, large enough to read across a room.
fn code_box(code: &str) -> El {
    let m = colors();
    row()
        .key("welcome/code")
        .w_full()
        .h(60.0)
        .radius(size::RADIUS_MD)
        .fill(m.bg)
        .border(1.0, m.border_strong)
        .center()
        .child(
            text(code.to_owned())
                .font(
                    rune::tok::TextStyle::new(26.0, 500.0)
                        .lh(34.0)
                        .family(rune::tok::Family::Mono)
                        .tracking(3.0),
                )
                .color(m.fg)
                .selectable(true),
        )
}

fn copy_code(s: &State, k: &Kit, code: &str) -> El {
    CopyButton::new(code.to_owned())
        .show_label(true)
        .label("Copy code")
        .copied_label("Copied")
        .bind(&s.accounts.copy, |s: &mut State| &mut s.accounts.copy)
        .build(k)
        .key("welcome/copy-code")
}

fn back_button(k: &Kit) -> El {
    Button::new("Back")
        .variant(ButtonVariant::Ghost)
        .icon(&rune_kit::glyphs::CHEVRON_LEFT)
        .on_press(accounts::back)
        .build(k)
        .key("welcome/back")
}

pub(super) fn warning(s: &State, k: &Kit) -> Option<El> {
    s.accounts.warning.as_ref().map(|message| {
        Callout::warning()
            .description(message.clone())
            .build(k)
            .key("welcome/warning")
    })
}

fn waiting(k: &Kit, message: String) -> El {
    row()
        .key("welcome/waiting-row")
        .gap(8.0)
        .center_y()
        .child(Spinner::new().size(16.0).color(colors().fg_muted).build(k))
        .child(text(message).font(ty::LABEL_MEDIUM).color(colors().fg))
}

// Some tools report the authentication method without an account name.
fn connection_label(provider: Provider, label: &str) -> String {
    match provider {
        Provider::GitHub => format!("GitHub · @{label}"),
        Provider::Codex => format!("Codex · {label}"),
        Provider::Claude if label.starts_with("Claude Code") => label.to_owned(),
        Provider::Claude => format!("Claude Code · {label}"),
    }
}

pub(super) fn pending(s: &State, k: &Kit) -> Option<El> {
    let m = colors();
    let action_kit = theme::primary_kit(k);
    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(accounts::cancel)
                .build(k)
                .key("welcome/cancel"),
        )
        .child(spacer());

    let panel = match &s.accounts.flow {
        Flow::Idle => return None,
        Flow::Waiting(provider) => card("welcome/waiting")
            .child(waiting(k, format!("Waiting for {}…", provider.name())))
            .child(hint(match provider {
                Provider::GitHub => "GitHub CLI is checking your sign-in.",
                Provider::Codex => "Sign in with ChatGPT in your browser. If it doesn’t open, cancel, run codex login in a terminal and try again.",
                Provider::Claude => "Sign in to Claude Code in your browser. If it doesn’t open, cancel, run claude auth login in a terminal and try again.",
            }))
            .child(actions),
        Flow::Confirm(provider, label) => card("welcome/confirmation")
            .child(text(format!("Connect {}?", provider.name())).font(ty::ROW_TITLE).color(m.fg))
            .child(row().w_full().gap(8.0).center_y()
                .child(provider_logo(*provider,20.0))
                .child(text(connection_label(*provider, label)).font(ty::BODY).color(m.fg).grow(1.0).min_w(0.0).wrap()))
            .child(hint(match provider {
                Provider::GitHub => "GitHub CLI manages this account. Use it to browse repositories in Slice.",
                Provider::Codex => "Slice will use your current ChatGPT sign-in. Codex does not show the account name.",
                Provider::Claude => "Slice will use your existing Claude Code sign-in.",
            }))
            .child(actions.child(Button::new("Connect").variant(ButtonVariant::Contrast)
                .on_press(accounts::confirm).build(&action_kit).key("welcome/confirm"))),
        Flow::Device(code) => card("welcome/device-code")
            .child(waiting(k, "Waiting for GitHub…".into()))
            .child(hint("Enter this code at github.com/login/device and approve GitHub CLI. Slice will continue automatically."))
            .child(code_box(code))
            .child(actions
                .child(copy_code(s, k, code))
                .child(Button::new("Open GitHub").variant(ButtonVariant::Contrast)
                    .icon(&icons::EXTERNAL_LINK).on_press(accounts::open_device)
                    .build(&action_kit).key("welcome/open-device"))),
        Flow::Failed(provider, message) => {
            let provider = *provider;
            card("welcome/failed")
                .child(Callout::warning().title(format!("{} sign-in didn't finish", provider.name()))
                    .description(message.clone()).build(k).key("welcome/failed-callout"))
                .child(actions.child(Button::new("Try again")
                    .variant(ButtonVariant::Contrast).icon(&icons::REFRESH_CW)
                    .on_press(move |s: &mut State, tx: &mut Tx| accounts::connect(s, provider, tx))
                    .build(&action_kit).key("welcome/retry")))
        }
        Flow::HostSignIn { host, harness, url, code } => {
            let (host, name) = (host.as_str(), harness.name());
            let url = url.as_deref();
            let mut card = card("welcome/host-sign-in")
                .child(waiting(k, format!("Waiting for {name} on {host}…")))
                .child(hint(format!(
                    "Open the link on this computer and enter the code to sign in to {name} on {host}. Slice will continue automatically."
                )));
            if let Some(url) = url {
                card = card.child(text(url.to_owned()).font(ty::MONO).color(m.fg).wrap().w_full()
                    .selectable(true).key("welcome/host-url"));
            }
            let mut actions = actions;
            if let Some(code) = code {
                card = card.child(code_box(code));
                actions = actions.child(copy_code(s, k, code));
            }
            if url.is_some() {
                actions = actions.child(Button::new("Open link").variant(ButtonVariant::Contrast)
                    .icon(&icons::EXTERNAL_LINK).on_press(accounts::open_host_link)
                    .build(&action_kit).key("welcome/host-open"));
            }
            card.child(actions)
        }
        Flow::HostTerminal { host, harness, reason } => {
            let (host, name) = (host.as_str(), harness.name());
            card("welcome/host-terminal")
                .children(reason.as_ref().map(|reason| {
                    Callout::warning().title(format!("{name} sign-in on {host} didn't finish"))
                        .description(reason.clone()).build(k).key("welcome/failed-callout")
                }))
                .child(text(format!("Run `{}` on {host} in a terminal, then refresh.", harness.terminal_command()))
                    .font(ty::LABEL).color(m.fg).wrap().w_full().selectable(true).key("welcome/host-command"))
                .child(actions.child(Button::new("Refresh").variant(ButtonVariant::Contrast)
                    .icon(&icons::REFRESH_CW)
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        accounts::cancel(s, tx);
                        accounts::recheck_host(s, tx);
                    })
                    .build(&action_kit).key("welcome/host-recheck")))
        }
    };
    Some(panel)
}

// Headless scenes set display state only. They never run an external tool.
pub fn scene_base(s: &mut State) {
    s.route = Route::Welcome;
    s.accounts.step = Step::GitHub;
    s.accounts.flow = Flow::Idle;
}

pub fn scene_providers(s: &mut State) {
    scene_base(s);
    s.accounts.show(Step::Providers);
}

pub fn scene_device_code(s: &mut State) {
    scene_base(s);
    s.accounts.flow = Flow::Device("DEMO-CODE".into());
}

pub fn scene_waiting(s: &mut State) {
    scene_base(s);
    s.accounts.flow = Flow::Waiting(Provider::GitHub);
}

pub fn scene_choose_repo(s: &mut State) {
    scene_base(s);
    s.accounts.step = Step::Repository;
}

pub fn scene_failed(s: &mut State) {
    scene_base(s);
    s.accounts.flow = Flow::Failed(
        Provider::GitHub,
        "The code expired. Try again to get a new code.".into(),
    );
}
