//! Optional coding tools. A connection never advances past this step on its own.
use super::{back_button, hint, host_controls, provider_logo, sign_in_button};
use crate::accounts::{self, Provider, Status, Step};
use crate::state::State;
use crate::theme::{self, colors, size, ty};
use crate::{icons, ui};
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Kit, Select, SelectAppearance, SelectOption, glyphs};

pub(super) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let codex = s.accounts.connected(Provider::Codex).is_some();
    let claude = s.accounts.connected(Provider::Claude).is_some();
    let mut card = col()
        .w_full()
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(connection(s, k, Provider::Codex))
        .child(connection(s, k, Provider::Claude));
    if let Some(preferred) = s.accounts.preferred {
        let mut preference = row()
            .w_full()
            .px(18.0)
            .py(14.0)
            .center_y()
            .gap(8.0)
            .border_sides([1., 0., 0., 0.], m.border)
            .child(
                text("Preferred provider")
                    .font(ty::LABEL_MEDIUM)
                    .color(m.fg),
            )
            .child(spacer())
            .child(provider_logo(preferred, 18.0));
        if codex && claude {
            preference = preference.child(
                Select::options(
                    "welcome/preferred",
                    &[
                        SelectOption::new("codex", "Codex"),
                        SelectOption::new("claude", "Claude Code"),
                    ],
                )
                .current(Some(if preferred == Provider::Codex {
                    "codex"
                } else {
                    "claude"
                }))
                .label("Preferred provider")
                .width(144.0)
                .appearance(SelectAppearance::Field)
                .open_state(&s.accounts.provider_picker, |s: &mut State| {
                    &mut s.accounts.provider_picker
                })
                .on_choose(|s: &mut State, id: &str, tx: &mut Tx| {
                    let provider = if id == "claude" {
                        Provider::Claude
                    } else {
                        Provider::Codex
                    };
                    accounts::prefer(s, provider, tx)
                })
                .build(k, layer),
            );
        } else {
            preference = preference.child(
                text(preferred.tool_name())
                    .font(ty::LABEL_MEDIUM)
                    .color(m.fg),
            );
            if s.accounts.connected(preferred).is_none() && (codex || claude) {
                let other = if codex {
                    Provider::Codex
                } else {
                    Provider::Claude
                };
                preference = preference.child(
                    Button::new(format!("Use {}", other.tool_name()))
                        .variant(ButtonVariant::Neutral)
                        .on_press(move |s: &mut State, tx: &mut Tx| accounts::prefer(s, other, tx))
                        .build(k)
                        .key("welcome/prefer-available"),
                );
            }
        }
        card = card.child(preference);
    }
    let next = if codex || claude {
        Button::new("Continue")
            .variant(ButtonVariant::Contrast)
            .trailing(ui::icon(&glyphs::ARROW_RIGHT, m.primary_fg))
    } else {
        Button::new("Skip for now")
            .variant(ButtonVariant::Neutral)
            .trailing(ui::icon(&glyphs::ARROW_RIGHT, m.fg))
    };
    let action_kit = theme::primary_kit(k);
    let controls = row()
        .w_full()
        .center_y()
        .child(back_button(k))
        .child(spacer())
        .child(
            next.on_press(|s: &mut State| accounts::navigate(s, Step::Repository))
                .build(if codex || claude { &action_kit } else { k })
                .key("welcome/continue"),
        );
    let description =
        "Connect one or both coding tools for reviews, or finish setup later in Settings.";
    col()
        .key("welcome/providers")
        .w_full()
        .gap(16.0)
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("Connect your providers").font(ty::DISPLAY).color(m.fg))
                .child(hint(description)),
        )
        .child(card)
        .child(controls)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(rune::icon(&glyphs::LOCK, 13.0).color(m.fg_muted))
                .child(
                    text("Connecting a provider won’t send your code.")
                        .font(ty::META)
                        .color(m.fg_muted),
                ),
        )
}

fn connection(s: &State, k: &Kit, p: Provider) -> El {
    let m = colors();
    let title = p.tool_name();
    let (key, icon_size) = if p == Provider::Codex {
        ("welcome/chatgpt", 36.0)
    } else {
        ("welcome/claude", 30.0)
    };
    let mut detail = row().w_full().gap(6.0).center_y();
    // A remote repository's harnesses are its host's.
    let host = s.local.remote().map(|(host, _)| host).zip(p.harness());
    let status = s.accounts.status(p);
    let message = if let Some((host, harness)) = host {
        s.accounts.host_status(host, harness).label(host)
    } else {
        match status {
            Status::Disconnected if s.accounts.installed(p) => format!("{title} CLI detected"),
            Status::Disconnected => format!("Install the {title} CLI to sign in."),
            Status::Checking => "Checking sign-in…".into(),
            Status::Unavailable(reason) => reason.clone(),
            Status::Connected(label) => {
                detail = detail.child(rune::icon(&icons::CIRCLE_CHECK, 14.0).color(m.success));
                match p {
                    Provider::Codex => "Connected via ChatGPT".into(),
                    _ if label.starts_with("Claude Code") => format!("Connected via {label}"),
                    _ => format!("Connected as {label}"),
                }
            }
        }
    };
    let mut line = row()
        .w_full()
        .px(18.0)
        .py(20.0)
        .gap(13.0)
        .center_y()
        .child(
            row()
                .size(40.0, 40.0)
                .center()
                .child(provider_logo(p, icon_size)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text(title).font(ty::ROW_TITLE).color(m.fg))
                .child(
                    detail.child(
                        text(message)
                            .font(ty::COUNT)
                            .color(m.fg_muted)
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap(),
                    ),
                ),
        );
    if p == Provider::Claude {
        line = line.border_sides([1., 0., 0., 0.], m.border);
    }
    if let Some((_, harness)) = host {
        return line.child(host_controls(s, k, key, p, harness));
    }
    if matches!(status, Status::Disconnected | Status::Unavailable(_)) {
        line = line.child(sign_in_button(p).build(k).key(key));
    }
    if matches!(status, Status::Connected(_) | Status::Unavailable(_)) {
        line = line.child(
            Button::new("Disconnect")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut State, tx: &mut Tx| accounts::disconnect(s, p, tx))
                .build(k)
                .key(format!("{key}/disconnect")),
        );
    }
    line
}
