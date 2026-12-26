//! Org tab for API Bot: org-wide blast radius across every repository subscribed to each API.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};
use slice_core::api_bot::ImpactVerdict;
use std::collections::BTreeMap;

use super::{verdict_badge, verdict_icon};
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui::{self, EmptyKind};

pub fn list(s: &State, k: &Kit) -> El {
    let m = colors();
    let q = s.api_bot_ui.search.text.trim().to_ascii_lowercase();
    let mut by_api: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for r in &s.api_bot.org_blast_radius {
        let entry = by_api.entry(r.api_id.clone()).or_insert((0, 0));
        entry.0 += 1;
        if r.verdict != ImpactVerdict::NotUsedHere {
            entry.1 += 1;
        }
    }
    let items: Vec<(String, usize, usize)> = by_api
        .into_iter()
        .filter(|(id, _)| q.is_empty() || id.to_ascii_lowercase().contains(&q))
        .map(|(id, (total, affected))| (id, total, affected))
        .collect();

    if items.is_empty() {
        return ui::empty_state(
            "api-bot/org-empty",
            EmptyKind::List,
            &icons::FOLDER_GIT_2,
            "No org blast radius yet",
            "Define APIs in `<org>/.github` and connect the API Bot App to see every affected repository.",
            None,
        );
    }

    let selected = active_org_api(s);
    let mut body = ui::list_body("api-bot/org-list", "Org APIs");
    for (api_id, total, affected) in items {
        let is_sel = selected.as_deref() == Some(&api_id);
        let id = api_id.clone();
        body = body.child(
            ui::list_row(format!("api-bot/org/{api_id}"), &api_id, is_sel, k)
                .on_press(move |s: &mut State| s.api_bot_ui.selected_org_api = Some(id.clone()))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text(&api_id)
                                        .font(if is_sel { ty::LABEL_MEDIUM } else { ty::LABEL })
                                        .color(m.fg),
                                )
                                .child(
                                    text(format!("{affected} of {total} repo(s) affected"))
                                        .font(ty::META)
                                        .color(m.fg_muted),
                                ),
                        )
                        .child(
                            Badge::new(if affected > 0 {
                                format!("{affected} affected")
                            } else {
                                "Clean".into()
                            })
                            .variant(if affected > 0 {
                                BadgeVariant::Danger
                            } else {
                                BadgeVariant::Success
                            })
                            .build(k),
                        ),
                ),
        );
    }
    body
}

fn active_org_api(s: &State) -> Option<String> {
    if let Some(id) = &s.api_bot_ui.selected_org_api
        && s.api_bot.org_blast_radius.iter().any(|r| &r.api_id == id)
    {
        return Some(id.clone());
    }
    s.api_bot.org_blast_radius.first().map(|r| r.api_id.clone())
}

pub fn detail(s: &State, k: &Kit) -> El {
    let m = colors();
    let Some(api_id) = active_org_api(s) else {
        return ui::empty_state(
            "api-bot/org-detail-empty",
            EmptyKind::Detail,
            &icons::FOLDER_GIT_2,
            "Org-wide blast radius",
            "Define shared external APIs once in `<org>/.github/.github/slice-apis.yml` and see every repository impacted by a vendor change here.",
            None,
        );
    };

    let rows: Vec<_> = s
        .api_bot
        .org_blast_radius
        .iter()
        .filter(|r| r.api_id == api_id)
        .collect();
    let affected = rows
        .iter()
        .filter(|r| r.verdict != ImpactVerdict::NotUsedHere)
        .count();

    let mut table = col()
        .key("api-bot/org-table")
        .w_full()
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border);

    for (i, r) in rows.iter().enumerate() {
        let (ic, tone) = verdict_icon(r.verdict);
        let url = r.issue_url.clone();
        let mut row_el = row()
            .key(format!("api-bot/org-row/{i}"))
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(10.0)
            .flex_wrap()
            .center_y()
            .child(ui::icon(ic, tone))
            .child(text(&r.repo).font(ty::MONO).color(m.fg))
            .children(r.is_current_repo.then(|| {
                Badge::new("Current repo")
                    .variant(BadgeVariant::Subtle)
                    .build(k)
            }))
            .child(spacer())
            .child(verdict_badge(r.verdict, k))
            .children((r.call_sites > 0).then(|| {
                text(format!("{} site(s)", r.call_sites))
                    .font(ty::META)
                    .color(m.fg_muted)
            }))
            .children(r.issue_number.map(|n| {
                Button::new(format!("#{n}"))
                    .icon(&icons::EXTERNAL_LINK)
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |_: &mut State, tx: &mut Tx| {
                        if let Some(u) = &url {
                            let _ = tx.open_url(u);
                        }
                    })
                    .build(k)
            }));
        if i > 0 {
            row_el = row_el.border_sides([1.0, 0.0, 0.0, 0.0], m.border);
        }
        table = table.child(row_el);
    }

    col()
        .key("api-bot/org-detail")
        .w_full()
        .gap(16.0)
        .child(
            col()
                .gap(4.0)
                .child(
                    text(format!("Org blast radius — {api_id}"))
                        .font(ty::TITLE)
                        .color(m.fg),
                )
                .child(
                    text(format!(
                        "{affected} of {} repository(ies) affected across the organization.",
                        rows.len()
                    ))
                    .font(ty::BODY)
                    .color(m.fg_muted),
                ),
        )
        .child(table)
}
