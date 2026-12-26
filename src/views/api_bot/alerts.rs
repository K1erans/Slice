//! Alerts tab for API Bot: grouped middle list (Breaking, Deprecations, Needs AI review, collapsible Not used
//! here, collapsible Resolved/Dismissed) and alert / prose detail pane with verified `file:line` call sites,
//! org blast radius summary, one primary action button, Copy migration brief, and Dismiss + optional close #N.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Kit};
use slice_core::api_bot::{AlertRecord, Evidence, ImpactVerdict, TriageStatus};

use super::{AlertSelection, build_ai_runner, primary_btn, verdict_badge, verdict_icon};
use crate::icons;
use crate::remote::api_app::PendingFeedEntry;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui::{self, EmptyKind};

pub fn list(s: &State, k: &Kit) -> El {
    let m = colors();
    let q = s.api_bot_ui.search.text.trim().to_ascii_lowercase();
    let matches_q = |api: &str, title: &str| {
        q.is_empty()
            || api.to_ascii_lowercase().contains(&q)
            || title.to_ascii_lowercase().contains(&q)
    };

    let open_alerts: Vec<&AlertRecord> = s
        .api_bot
        .alerts
        .iter()
        .filter(|a| matches!(a.triage, TriageStatus::Open))
        .filter(|a| matches_q(&a.change.api_id, &a.change.summary))
        .collect();

    let breaking: Vec<&AlertRecord> = open_alerts
        .iter()
        .copied()
        .filter(|a| a.impact.verdict == ImpactVerdict::AffectsBreaking)
        .collect();
    let deprecations: Vec<&AlertRecord> = open_alerts
        .iter()
        .copied()
        .filter(|a| {
            matches!(
                a.impact.verdict,
                ImpactVerdict::AffectsDeprecation | ImpactVerdict::NeedsCheck | ImpactVerdict::Relevant
            )
        })
        .collect();
    let unused: Vec<&AlertRecord> = open_alerts
        .iter()
        .copied()
        .filter(|a| a.impact.verdict == ImpactVerdict::NotUsedHere)
        .collect();
    let resolved: Vec<&AlertRecord> = s
        .api_bot
        .alerts
        .iter()
        .filter(|a| !matches!(a.triage, TriageStatus::Open))
        .filter(|a| matches_q(&a.change.api_id, &a.change.summary))
        .collect();
    let feeds: Vec<&PendingFeedEntry> = s
        .api_bot
        .pending_feeds
        .iter()
        .filter(|f| matches_q(&f.api_id, &f.entry.title))
        .collect();

    let selected = active_selection(s);

    if breaking.is_empty()
        && deprecations.is_empty()
        && feeds.is_empty()
        && unused.is_empty()
        && resolved.is_empty()
    {
        return ui::empty_state(
            "api-bot/alerts-empty",
            EmptyKind::List,
            &icons::CIRCLE_CHECK,
            "No alerts",
            if s.api_bot.resolved.apis.is_empty() {
                "Scan this repository or add an API to start tracking upstream changes."
            } else {
                "Every registered API is clean for this repository."
            },
            None,
        );
    }

    let mut body = ui::list_body("api-bot/alerts-list", "API Bot alerts");

    if !breaking.is_empty() {
        body = body.child(group_header("Breaking", breaking.len()));
        for a in breaking {
            body = body.child(alert_row(s, a, selected.as_ref(), k));
        }
    }

    if !deprecations.is_empty() {
        body = body.child(group_header("Deprecations & checks", deprecations.len()));
        for a in deprecations {
            body = body.child(alert_row(s, a, selected.as_ref(), k));
        }
    }

    if !feeds.is_empty() {
        body = body.child(group_header("Needs AI review", feeds.len()));
        for pf in feeds {
            body = body.child(feed_row(pf, selected.as_ref(), k));
        }
    }

    if !unused.is_empty() {
        let open = s.api_bot_ui.show_unused;
        body = body.child(collapsible_header(
            "api-bot/toggle-unused",
            "Not used here",
            unused.len(),
            open,
            |s: &mut State| s.api_bot_ui.show_unused = !s.api_bot_ui.show_unused,
        ));
        if open {
            for a in unused {
                body = body.child(alert_row(s, a, selected.as_ref(), k));
            }
        }
    }

    if !resolved.is_empty() {
        let open = s.api_bot_ui.show_resolved;
        body = body.child(collapsible_header(
            "api-bot/toggle-resolved",
            "Resolved & dismissed",
            resolved.len(),
            open,
            |s: &mut State| s.api_bot_ui.show_resolved = !s.api_bot_ui.show_resolved,
        ));
        if open {
            for a in resolved {
                body = body.child(alert_row(s, a, selected.as_ref(), k));
            }
        }
    }

    let _ = m;
    body
}

fn group_header(label: &str, count: usize) -> El {
    row()
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(4.0)
        .gap(6.0)
        .center_y()
        .child(ui::eyebrow(label))
        .child(ui::count(count))
}

fn collapsible_header(
    key: &str,
    label: &str,
    count: usize,
    open: bool,
    on_press: fn(&mut State),
) -> El {
    let m = colors();
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .on_press(on_press)
        .child(ui::icon(
            if open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            m.fg_muted,
        ))
        .child(ui::eyebrow(label))
        .child(ui::count(count))
}

fn alert_row(
    s: &State,
    alert: &AlertRecord,
    selected: Option<&AlertSelection>,
    k: &Kit,
) -> El {
    let m = colors();
    let is_sel = matches!(selected, Some(AlertSelection::Alert(id)) if id == &alert.change.id);
    let (icon, tone) = verdict_icon(alert.impact.verdict);
    let api_name = s
        .api_bot
        .resolved
        .apis
        .iter()
        .find(|a| a.id == alert.change.api_id)
        .map(|a| a.name.as_str())
        .unwrap_or(&alert.change.api_id);
    let id = alert.change.id.clone();

    let mut meta = row()
        .gap(6.0)
        .center_y()
        .child(text(api_name).font(ty::META).color(m.fg_muted));
    if let Some(sunset) = &alert.change.sunset_date {
        meta = meta
            .child(ui::meta_dot())
            .child(text(format!("Sunset {sunset}")).font(ty::META).color(m.warning));
    }
    if let Some(num) = alert.issue_number {
        meta = meta
            .child(ui::meta_dot())
            .child(text(format!("#{num}")).font(ty::MONO).color(m.fg_muted));
    }

    ui::list_row(
        format!("api-bot/alert/{}", alert.change.id),
        &alert.change.summary,
        is_sel,
        k,
    )
    .on_press(move |s: &mut State| {
        s.api_bot_ui.selected_alert = Some(AlertSelection::Alert(id.clone()));
        s.api_bot_ui.dismissing = None;
    })
    .child(
        row()
            .w_full()
            .gap(8.0)
            .child(ui::icon(icon, tone).mt(2.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        text(&alert.change.summary)
                            .font(if is_sel { ty::LABEL_MEDIUM } else { ty::LABEL })
                            .color(m.fg)
                            .wrap(),
                    )
                    .child(meta),
            ),
    )
}

fn feed_row(pf: &PendingFeedEntry, selected: Option<&AlertSelection>, k: &Kit) -> El {
    let m = colors();
    let is_sel = matches!(selected, Some(AlertSelection::PendingFeed(h)) if h == &pf.entry.content_hash);
    let hash = pf.entry.content_hash.clone();
    ui::list_row(
        format!("api-bot/feed/{}", pf.entry.content_hash),
        &pf.entry.title,
        is_sel,
        k,
    )
    .on_press(move |s: &mut State| {
        s.api_bot_ui.selected_alert = Some(AlertSelection::PendingFeed(hash.clone()));
        s.api_bot_ui.dismissing = None;
    })
    .child(
        row()
            .w_full()
            .gap(8.0)
            .child(ui::icon(&icons::SPARKLES, m.warning).mt(2.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        text(&pf.entry.title)
                            .font(if is_sel { ty::LABEL_MEDIUM } else { ty::LABEL })
                            .color(m.fg)
                            .wrap(),
                    )
                    .child(
                        text(format!("{} · Prose changelog", pf.api_id))
                            .font(ty::META)
                            .color(m.fg_muted),
                    ),
            ),
    )
}

fn active_selection(s: &State) -> Option<AlertSelection> {
    if let Some(sel) = &s.api_bot_ui.selected_alert {
        match sel {
            AlertSelection::Alert(id) if s.api_bot.alerts.iter().any(|a| &a.change.id == id) => {
                return Some(sel.clone());
            }
            AlertSelection::PendingFeed(h)
                if s.api_bot
                    .pending_feeds
                    .iter()
                    .any(|p| &p.entry.content_hash == h) =>
            {
                return Some(sel.clone());
            }
            _ => {}
        }
    }
    if let Some(first) = s
        .api_bot
        .alerts
        .iter()
        .find(|a| matches!(a.triage, TriageStatus::Open) && a.impact.verdict != ImpactVerdict::NotUsedHere)
    {
        return Some(AlertSelection::Alert(first.change.id.clone()));
    }
    if let Some(pf) = s.api_bot.pending_feeds.first() {
        return Some(AlertSelection::PendingFeed(pf.entry.content_hash.clone()));
    }
    s.api_bot
        .alerts
        .first()
        .map(|a| AlertSelection::Alert(a.change.id.clone()))
}

pub fn detail(s: &State, k: &Kit) -> El {
    let Some(sel) = active_selection(s) else {
        return ui::empty_state(
            "api-bot/detail-empty",
            EmptyKind::Detail,
            &icons::BOT,
            if s.api_bot.resolved.apis.is_empty() {
                "No external APIs registered yet"
            } else {
                "All clear"
            },
            if s.api_bot.resolved.apis.is_empty() {
                "Scan this repository to detect Stripe, GitHub, OpenAI, and other SDKs automatically, or add an OpenAPI spec manually."
            } else {
                "No upstream breaking changes or deprecations affect this repository right now."
            },
            Some(
                primary_btn(
                    Button::new("Scan repository")
                        .icon(&icons::SEARCH)
                        .on_press(|s: &mut State| {
                            s.api_bot_ui.tab = super::Tab::Apis;
                            if let Some(crate::local::Location::Local(root)) = s.local.location() {
                                s.api_bot.start_scan(root.clone());
                            }
                        }),
                    k,
                )
                .key("api-bot/empty-scan"),
            ),
        );
    };

    match sel {
        AlertSelection::Alert(id) => {
            if let Some(alert) = s.api_bot.alerts.iter().find(|a| a.change.id == id) {
                alert_detail(s, alert, k)
            } else {
                col()
            }
        }
        AlertSelection::PendingFeed(hash) => {
            if let Some(pf) = s
                .api_bot
                .pending_feeds
                .iter()
                .find(|p| p.entry.content_hash == hash)
            {
                feed_detail(s, pf, k)
            } else {
                col()
            }
        }
    }
}

fn alert_detail(s: &State, alert: &AlertRecord, k: &Kit) -> El {
    let m = colors();
    let api_name = s
        .api_bot
        .resolved
        .apis
        .iter()
        .find(|a| a.id == alert.change.api_id)
        .map(|a| a.name.as_str())
        .unwrap_or(&alert.change.api_id);

    let mut badges = row()
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .child(verdict_badge(alert.impact.verdict, k))
        .child(Badge::new(api_name).variant(BadgeVariant::Neutral).build(k))
        .child(
            Badge::new(&alert.change.source_label)
                .variant(BadgeVariant::Neutral)
                .build(k),
        );
    if let Some(sunset) = &alert.change.sunset_date {
        badges = badges.child(
            Badge::new(format!("Sunset {sunset}"))
                .variant(BadgeVariant::Warning)
                .build(k),
        );
    }
    if let Some(num) = alert.issue_number {
        badges = badges.child(
            Badge::new(format!("Issue #{num}"))
                .variant(BadgeVariant::Subtle)
                .build(k),
        );
    }
    match &alert.triage {
        TriageStatus::Resolved { issue } => {
            badges = badges.child(
                Badge::new(format!("Resolved via #{issue}"))
                    .variant(BadgeVariant::Success)
                    .build(k),
            );
        }
        TriageStatus::Dismissed { .. } => {
            badges = badges.child(
                Badge::new("Dismissed")
                    .variant(BadgeVariant::Neutral)
                    .build(k),
            );
        }
        TriageStatus::Open => {}
    }

    // Evidence card
    let evidence_card = col()
        .key("api-bot/alert-evidence")
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(8.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(ui::eyebrow("Upstream evidence"))
        .child(match &alert.change.evidence {
            Evidence::SpecDiff { before, after } => col()
                .gap(4.0)
                .child(text(format!("- {before}")).font(ty::MONO).color(m.danger).wrap())
                .child(text(format!("+ {after}")).font(ty::MONO).color(m.success).wrap()),
            Evidence::QuotedExcerpt { quote, url, title } => {
                let mut c = col()
                    .gap(6.0)
                    .child(text(title).font(ty::LABEL_MEDIUM).color(m.fg).wrap())
                    .child(
                        col()
                            .pl(10.0)
                            .border_sides([0.0, 0.0, 0.0, 2.0], m.primary)
                            .child(text(quote).font(ty::BODY).color(m.fg).wrap()),
                    );
                if let Some(u) = url {
                    let link = u.clone();
                    c = c.child(
                        Button::new("Open upstream source")
                            .icon(&icons::EXTERNAL_LINK)
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                if tx.open_url(&link).is_err() {
                                    s.toast("Couldn't open link.", true, tx);
                                }
                            })
                            .build(k),
                    );
                }
                c
            }
        });

    // Impact & call sites card
    let cid_impact = alert.change.id.clone();
    let mut impact_card = col()
        .key("api-bot/alert-impact")
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(
            row()
                .w_full()
                .center_y()
                .child(ui::eyebrow("Impact on this repository"))
                .child(spacer())
                .children((!alert.impact.ai_verified).then(|| {
                    Button::new("Verify call sites with AI")
                        .icon(&icons::SPARKLES)
                        .control_size(ControlSize::Small)
                        .disabled(s.api_bot.busy.is_some())
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if let Some(runner) = build_ai_runner(s) {
                                let root = match s.local.location() {
                                    Some(crate::local::Location::Local(p)) => Some(p.clone()),
                                    _ => None,
                                };
                                s.api_bot.start_impact_ai(runner, root, cid_impact.clone());
                            } else {
                                s.toast("Connect a coding tool in Settings → Account to run AI verification.", true, tx);
                            }
                        })
                        .build(k)
                        .key("api-bot/verify-ai")
                })),
        )
        .child(text(&alert.impact.explanation).font(ty::BODY).color(m.fg_muted).wrap());

    if !alert.impact.call_sites.is_empty() {
        for (idx, site) in alert.impact.call_sites.iter().enumerate() {
            let loc = format!("{}:{}", site.path, site.start_line);
            let copy_loc = loc.clone();
            impact_card = impact_card.child(
                col()
                    .key(format!("api-bot/site/{idx}"))
                    .w_full()
                    .px(10.0)
                    .py(10.0)
                    .gap(4.0)
                    .radius(size::RADIUS_SM)
                    .fill(m.bg)
                    .border(1.0, m.border)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        tx.copy(copy_loc.clone());
                        s.toast(format!("Copied {copy_loc}"), false, tx);
                    })
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(ui::icon(&icons::FILE_TEXT, m.primary))
                            .child(text(loc).font(ty::MONO).color(m.primary)),
                    )
                    .child(text(&site.excerpt).font(ty::MONO).color(m.fg).wrap()),
            );
        }
    }

    // Org blast radius preview for this API
    let org_rows: Vec<_> = s
        .api_bot
        .org_blast_radius
        .iter()
        .filter(|r| r.api_id == alert.change.api_id)
        .collect();
    let org_card = (!org_rows.is_empty()).then(|| {
        let mut c = col()
            .key("api-bot/alert-org-radius")
            .w_full()
            .px(14.0)
            .py(14.0)
            .gap(8.0)
            .radius(size::RADIUS_MD)
            .fill(m.surface)
            .border(1.0, m.border)
            .child(ui::eyebrow("Org blast radius"));
        for r in org_rows {
            let (ic, tone) = verdict_icon(r.verdict);
            c = c.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(ui::icon(ic, tone))
                    .child(text(&r.repo).font(ty::MONO).color(m.fg))
                    .child(spacer())
                    .child(verdict_badge(r.verdict, k))
                    .children(r.issue_number.map(|n| {
                        text(format!("#{n}")).font(ty::MONO).color(m.fg_muted)
                    })),
            );
        }
        c
    });

    // Action bar — AT MOST ONE primary teal button per screen!
    let cid_primary = alert.change.id.clone();
    let cid_copy = alert.change.id.clone();
    let cid_dismiss = alert.change.id.clone();
    let issue_url = alert.issue_url.clone();

    let primary = if let Some(num) = alert.issue_number {
        if !alert.impact.call_sites.is_empty() && alert.impact.ai_verified {
            primary_btn(
                Button::new(format!("Post affected lines to #{num}"))
                    .icon(&icons::SEND)
                    .disabled(s.api_bot.busy.is_some())
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if s.is_local() {
                            s.api_bot.start_post_call_sites(cid_primary.clone());
                        } else {
                            s.toast(format!("Posted verified call sites to #{num} (demo)."), false, tx);
                        }
                    }),
                k,
            )
            .key("api-bot/primary-action")
        } else {
            primary_btn(
                Button::new(format!("Open Issue #{num}"))
                    .icon(&icons::EXTERNAL_LINK)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if let Some(u) = &issue_url {
                            let _ = tx.open_url(u);
                        } else {
                            s.toast(format!("Issue #{num}"), false, tx);
                        }
                    }),
                k,
            )
            .key("api-bot/primary-action")
        }
    } else {
        primary_btn(
            Button::new("Create GitHub Issue")
                .icon(&icons::PLUS)
                .disabled(s.api_bot.busy.is_some())
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if s.is_local() {
                        s.api_bot.start_create_issue(cid_primary.clone());
                    } else {
                        s.toast("Created GitHub Issue (demo).", false, tx);
                    }
                }),
            k,
        )
        .key("api-bot/primary-action")
    };

    let mut actions = row()
        .key("api-bot/alert-actions")
        .w_full()
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .child(primary)
        .child(
            Button::new("Copy migration brief")
                .icon(&icons::COPY)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(brief) = s.api_bot.migration_brief(&cid_copy) {
                        tx.copy(brief);
                        s.toast("Copied migration brief to clipboard.", false, tx);
                    }
                })
                .build(k)
                .key("api-bot/copy-brief"),
        );

    if matches!(alert.triage, TriageStatus::Open) {
        let has_issue = alert.issue_number.is_some();
        actions = actions.child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| {
                    s.api_bot_ui.dismissing = Some(cid_dismiss.clone());
                    s.api_bot_ui.dismiss_also_close = has_issue;
                })
                .build(k)
                .key("api-bot/dismiss-start"),
        );
    }

    // Inline dismiss confirmation with optional "Also close #N on GitHub"
    let dismiss_confirm = (s.api_bot_ui.dismissing.as_deref() == Some(&alert.change.id)).then(|| {
        let cid_confirm = alert.change.id.clone();
        let mut box_el = col()
            .key("api-bot/dismiss-confirm")
            .w_full()
            .px(12.0)
            .py(12.0)
            .gap(10.0)
            .radius(size::RADIUS_SM)
            .fill(m.surface)
            .border(1.0, m.border_strong)
            .child(text("Dismiss this alert?").font(ty::LABEL_MEDIUM).color(m.fg));
        if let Some(num) = alert.issue_number {
            box_el = box_el.child(
                Checkbox::new(s.api_bot_ui.dismiss_also_close)
                    .label(format!("Also close GitHub Issue #{num}"))
                    .on_toggle(|s: &mut State| {
                        s.api_bot_ui.dismiss_also_close = !s.api_bot_ui.dismiss_also_close;
                    })
                    .build(k),
            );
        }
        box_el.child(
            row()
                .gap(8.0)
                .child(
                    Button::new("Confirm dismiss")
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| {
                            let close = s.api_bot_ui.dismiss_also_close && s.is_local();
                            s.api_bot.dismiss_alert(&cid_confirm, close);
                            s.api_bot_ui.dismissing = None;
                        })
                        .build(k),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.api_bot_ui.dismissing = None)
                        .build(k),
                ),
        )
    });

    col()
        .key("api-bot/alert-detail")
        .w_full()
        .gap(16.0)
        .child(badges)
        .child(
            text(&alert.change.summary)
                .font(ty::TITLE)
                .color(m.fg)
                .wrap(),
        )
        .child(actions)
        .children(dismiss_confirm)
        .child(evidence_card)
        .child(impact_card)
        .children(org_card)
}

fn feed_detail(s: &State, pf: &PendingFeedEntry, k: &Kit) -> El {
    let m = colors();
    let hash = pf.entry.content_hash.clone();
    let hash_dismiss = hash.clone();

    col()
        .key("api-bot/feed-detail")
        .w_full()
        .gap(16.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    Badge::new("Needs AI review")
                        .variant(BadgeVariant::Warning)
                        .build(k),
                )
                .child(Badge::new(&pf.api_id).variant(BadgeVariant::Neutral).build(k)),
        )
        .child(text(&pf.entry.title).font(ty::TITLE).color(m.fg).wrap())
        .child(
            text("Prose changelogs never auto-file GitHub Issues until quote-verified AI extraction confirms a breaking change or deprecation.")
                .font(ty::BODY)
                .color(m.fg_muted)
                .wrap(),
        )
        .child(
            col()
                .w_full()
                .px(14.0)
                .py(14.0)
                .gap(6.0)
                .radius(size::RADIUS_MD)
                .fill(m.surface)
                .border(1.0, m.border)
                .child(ui::eyebrow("Raw changelog entry"))
                .child(text(&pf.entry.body).font(ty::BODY).color(m.fg).wrap()),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    primary_btn(
                        Button::new("Review with AI")
                            .icon(&icons::SPARKLES)
                            .disabled(s.api_bot.busy.is_some())
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                if let Some(runner) = build_ai_runner(s) {
                                    s.api_bot.start_prose_ai(runner, hash.clone());
                                } else {
                                    s.toast(
                                        "Connect Claude Code or Codex in Settings → Account to run AI review.",
                                        true,
                                        tx,
                                    );
                                }
                            }),
                        k,
                    )
                    .key("api-bot/run-prose-ai"),
                )
                .child(
                    Button::new("Ignore entry")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| {
                            s.api_bot
                                .pending_feeds
                                .retain(|p| p.entry.content_hash != hash_dismiss);
                            s.api_bot_ui.selected_alert = None;
                        })
                        .build(k),
                ),
        )
}
