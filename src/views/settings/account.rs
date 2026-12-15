//! Provider connections follow the user across repository switches. Git author
//! details and the opt-in pull request inbox remain separate.

use rune::{El, Tx, col, row};
use rune_kit::{Badge, Button, ButtonVariant, Kit};

use super::{group, page_title, panel, setting_row};
use crate::accounts::{self, Provider, Status};
use crate::state::{PrFilter, Route, State};
use crate::ui;
use crate::views::{add_repo, welcome};

pub(super) fn view(s: &State, k: &Kit) -> El {
    let page = col()
        .w_full()
        .gap(28.0)
        .child(page_title(
            "Account",
            "Slice uses the accounts in your installed tools. Signing in never sends your code.",
        ))
        .children(welcome::warning(s, k));
    if let Some(panel) = welcome::pending(s, k) {
        return page.child(panel);
    }

    let mut workspace = vec![setting_row(
        "settings/account/repos",
        "Local repositories",
        None,
        Some("Added to Slice on this computer."),
        row()
            .gap(12.0)
            .center_y()
            .child(ui::count(s.local.paths.len()))
            .child(
                Button::new("Add repository…")
                    .variant(ButtonVariant::Neutral)
                    .on_press(add_repo::open)
                    .build(k)
                    .key("settings/account/add-repo"),
            ),
    )];
    if s.is_local() {
        workspace.push(setting_row(
            "settings/account/inbox",
            "Pull request inbox",
            None,
            Some("Connect this repository separately to review pull requests."),
            Button::new("Pull requests")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut State| s.route = Route::PullRequests(PrFilter::All))
                .build(k)
                .key("settings/account/prs"),
        ));
    }

    page.child(group(
        "settings/account",
        "Connections",
        Provider::ALL
            .into_iter()
            .map(|p| connection(s, k, p))
            .collect(),
    ))
    .child(group("settings/workspace", "Workspace", workspace))
    .child(panel(vec![setting_row(
        "settings/account/session",
        "Sign out of Slice",
        None,
        Some("Return to Welcome and forget connections. Your tools stay signed in."),
        Button::new("Sign out")
            .variant(ButtonVariant::Neutral)
            .on_press(accounts::sign_out)
            .build(k)
            .key("settings/account/sign-out"),
    )]))
}

fn connection(s: &State, k: &Kit, provider: Provider) -> El {
    let (slug, title, detail) = match provider {
        Provider::GitHub => (
            "github",
            "GitHub",
            "GitHub CLI manages access to github.com.",
        ),
        Provider::Codex => ("codex", "Codex", "Use your ChatGPT account."),
        Provider::Claude => ("claude", "Claude Code", "Use your Claude Code account."),
    };
    let key = format!("settings/account/{slug}");
    let logo = Some(welcome::provider_logo(provider, 18.0));
    // A remote repository's harnesses are its host's; GitHub stays this computer's.
    if let (Some((host, _)), Some(harness)) = (s.local.remote(), provider.harness()) {
        let label = s.accounts.host_status(host, harness).label(host);
        let controls = welcome::host_controls(s, k, &key, provider, harness);
        return super::setting_row_ext(&key, title, None, Some(&label), controls, logo);
    }
    let status = s.accounts.status(provider);
    let mut controls = row().gap(8.0).center_y();
    let helper = match status {
        Status::Checking => "Checking sign-in…",
        Status::Disconnected => detail,
        Status::Unavailable(reason) => reason,
        Status::Connected(label) => {
            if provider != Provider::GitHub {
                controls = if s.accounts.preferred == Some(provider) {
                    controls.child(
                        Badge::new("Preferred")
                            .build(k)
                            .key(format!("{key}/preferred")),
                    )
                } else {
                    controls.child(
                        Button::new("Set as preferred")
                            .variant(ButtonVariant::Ghost)
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                accounts::prefer(s, provider, tx)
                            })
                            .build(k)
                            .key(format!("{key}/prefer")),
                    )
                };
            }
            label
        }
    };
    if matches!(status, Status::Disconnected | Status::Unavailable(_)) {
        controls = controls.child(
            welcome::sign_in_button(provider)
                .build(k)
                .key(format!("{key}/connect")),
        );
    }
    if matches!(status, Status::Connected(_) | Status::Unavailable(_)) {
        controls = controls.child(
            Button::new("Disconnect")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut State, tx: &mut Tx| accounts::disconnect(s, provider, tx))
                .build(k)
                .key(format!("{key}/disconnect")),
        );
    }
    super::setting_row_ext(&key, title, None, Some(helper), controls, logo)
}
