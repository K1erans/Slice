//! Shared navigation for the sidebar, icon rail and top tabs.
use rune::{Color, El, Icon, ScrollSpec, Tx, col, row, text};
use rune_kit::{Combobox, ComboboxEvent, ComboboxOption, ComboboxState, ControlSize, IconButton, IconButtonVariant, Kit};

use crate::app::keys;
use crate::icons;
use crate::local::Location;
use crate::state::*;
use crate::theme::{colors, size, tint, ty};
use crate::ui;
use crate::views::pull_requests;

/// Opening the PR reader starts in focus mode without changing the normal layout.
pub fn visible(s: &State) -> bool {
    if pull_requests::guided::focused(s) {
        s.prs_ui.reader_navigation
    } else if crate::views::history::focused(s) {
        s.history_ui.navigation
    } else {
        s.sidebar_visible
    }
}

pub fn set_visible(s: &mut State, visible: bool) {
    if pull_requests::guided::focused(s) {
        s.prs_ui.reader_navigation = visible;
    } else if crate::views::history::focused(s) {
        s.history_ui.navigation = visible;
    } else if s.sidebar_visible != visible {
        s.sidebar_visible = visible;
        s.save_prefs();
    }
}

const REPO_PICKER: &str = "sidebar/repo-picker";

#[derive(Default)]
pub struct SidebarUi {
    pub repo_picker: ComboboxState,
    more_open: bool,
    /// The collaboration row's width as last laid out: its eyebrow shows only where every tab fits beside it.
    collaboration_w: f32,
}

/// The connected row (seven tabs) fits its Collaboration eyebrow from this width up.
const EYEBROW_FITS: f32 = 1100.0;

/// One set of destinations keeps keyboard behaviour and badges consistent across layouts.
fn destination(s: &State, route: Route, icons_only: bool, tabs: bool) -> El {
    let m = colors();
    let grouped = !tabs && !icons_only && matches!(route, Route::PullRequests(_));
    let (key, icon, label, count) = match route {
        Route::Changes => ("changes", &icons::FILE_DIFF, "Changes", s.changes.len()),
        Route::History => ("history", &icons::HISTORY, "History", 0),
        Route::Branch(_) => ("branches", &icons::GIT_BRANCH, "Branches", 0),
        Route::Stashes => ("stashes", &icons::ARCHIVE, "Stashes", 0),
        Route::Tags => ("tags", &icons::TAG, "Tags", 0),
        Route::PullRequests(_) if grouped => ("prs", &icons::GIT_PULL_REQUEST, "Pull requests", s.waiting_on_you().count()),
        Route::PullRequests(f) => {
            let (key, icon) = match f {
                PrFilter::All => ("prs", &icons::GIT_PULL_REQUEST),
                PrFilter::WaitingOnYou => ("review-requests", &icons::INBOX),
                PrFilter::Yours => ("my-prs", &icons::USER),
                PrFilter::Pending => ("pending-reviews", &icons::MESSAGE_SQUARE),
            };
            (key, icon, f.label(), pull_requests::count(s, f))
        }
        Route::AutoMerge => ("auto-merge", &icons::LIST_CHECKS, "Auto-merge", 0),
        Route::Automations => ("automations", &icons::SPARKLES, "Automations", 0),
        Route::AutoWiki => ("autowiki", &icons::BOOK_TEXT, "AutoWiki", 0),
        Route::ApiBot => ("api-bot", &icons::BOT, "API Bot", 0),
        Route::Conflicts => (
            "conflicts",
            &icons::GIT_MERGE,
            "Conflicts",
            s.merge.iter().flat_map(|mg| &mg.files).filter(|f| !f.resolved()).count(),
        ),
        Route::Review => ("review", &icons::BOOK_OPEN, "Guided review", 0),
        Route::Welcome | Route::Settings(_) => unreachable!(),
    };
    let selected = match route {
        Route::PullRequests(_) if grouped => {
            matches!(s.route, Route::PullRequests(_))
                || (s.route == Route::Review
                    && s.settings.review_layout != ReviewLayout::Shortcut
                    && s.review.as_ref().and_then(crate::views::review::pr_number).is_some())
        }
        Route::PullRequests(f) => {
            (s.route != Route::Review || (s.settings.review_layout != ReviewLayout::Shortcut && !s.is_local()))
                && s.route != Route::Automations
                && s.route != Route::AutoMerge
                && !pull_requests::shows_wiki(s)
                && pull_requests::current_filter(s) == Some(f)
        }
        _ => std::mem::discriminant(&route) == std::mem::discriminant(&s.route),
    };
    let unread = (grouped || matches!(route, Route::PullRequests(PrFilter::WaitingOnYou)))
        && s.github.live.is_none()
        && s.waiting_on_you().any(|p| p.unread);
    let accent = tint(m.primary, m.fg, 0.30);
    let fill = if selected {
        tint(m.surface, m.primary, 0.16)
    } else {
        Color::TRANSPARENT
    };
    let mut item = row()
        .key(format!("sidebar/{key}"))
        .role("button")
        .label(label)
        .help(if grouped && count > 0 {
            format!("Review requests · {count}")
        } else if count > 0 {
            format!("{label} · {count}")
        } else {
            label.to_owned()
        })
        .h(if tabs { 34.0 } else { 36.0 })
        .radius(size::RADIUS_LG)
        .gap(if tabs { 6.0 } else { 9.0 })
        .center_y()
        .fill(fill)
        .hover_fill(if selected { fill } else { m.hover })
        .press_fill(m.muted)
        .focusable(true)
        .press_on_return()
        .focus_selected(selected)
        .focus_ring(2.0, -2.0, m.fg)
        .child(
            rune::icon(icon, if icons_only { 18.0 } else { 16.0 }).color(if selected { accent } else { m.fg_muted }),
        );
    if icons_only {
        item = item.w(38.0).center();
        if unread {
            item = item.child(ui::unread_dot().pin(None, Some(6.0), Some(6.0), None));
        }
    } else {
        item = item.px(if tabs { 6.0 } else { 10.0 }).child(
            text(label)
                .font(if selected { ty::LABEL_SEMIBOLD } else { ty::LABEL_MEDIUM })
                .color(if selected { m.fg } else { tint(m.fg_muted, m.fg, 0.43) }),
        );
        if !tabs {
            item = item.w_full().child(rune::spacer());
        }
        if unread {
            item = item.child(ui::unread_badge(count));
        } else if count > 0 {
            item = item.children(ui::count_chip(count));
        }
    }
    item.on_press(move |s: &mut State, tx: &mut Tx| {
        if matches!(
            s.route,
            Route::History | Route::Stashes | Route::PullRequests(_) | Route::Changes | Route::Review
        ) {
            tx.instant();
        }
        match route {
            Route::Branch(_) => crate::views::branch::show_branches(s, tx),
            Route::PullRequests(f) => pull_requests::filter(s, f, tx),
            Route::AutoMerge => pull_requests::auto_merge::queue::show(s),
            Route::Automations => pull_requests::automations::show(s),
            Route::Review => crate::views::review::choose_source(s),
            // The open History entry goes back from a commit to the list.
            Route::History if s.route == Route::History => s.history_ui.open = None,
            _ => s.navigate(route.clone()),
        }
    })
}

fn collaboration(s: &State) -> impl Iterator<Item = Route> {
    PrFilter::TABS
        .into_iter()
        .map(Route::PullRequests)
        .chain(Some(Route::AutoMerge))
        .chain(s.github.live.is_some().then_some(Route::Automations))
        .chain(pull_requests::has_wiki(s).then_some(Route::AutoWiki))
}

/// The live workspace and hidden sidebar still expose every collaboration tab.
pub(super) fn collaboration_tabs(s: &State) -> El {
    let m = colors();
    let eyebrow = s.github.live.is_none() || s.sidebar_ui.collaboration_w >= EYEBROW_FITS;
    row()
        .key("prs/collaboration")
        .on_layout(|s: &mut State, rect: [f32; 4]| s.sidebar_ui.collaboration_w = rect[2])
        .w_full()
        .h(46.0)
        .center_y()
        .gap(6.0)
        .px(12.0)
        .fill(m.pane)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .children(eyebrow.then(|| ui::eyebrow("Collaboration").mr(10.0)))
        .children(collaboration(s).map(|route| destination(s, route, false, true)))
}

fn action(k: &Kit, key: &str, icon: &'static Icon, label: &str, on_press: fn(&mut State)) -> El {
    IconButton::new(icon)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .label(label)
        .on_press(on_press)
        .build(k)
        .key(format!("sidebar/{key}"))
}

pub fn view(s: &State, (width, height): (f32, f32), k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let rail = s.settings.layout == Layout::Rail;
    let tabs = s.settings.layout == Layout::Tabs;
    let icons_only = rail || (tabs && width < if s.merge.is_some() { 1900.0 } else { 1770.0 });
    let mut repository = vec![Route::Changes, Route::History, Route::Branch(s.current_branch)];
    if s.merge.is_some() {
        repository.insert(1, Route::Conflicts);
    }
    let tools = [Route::Stashes, Route::Tags, Route::AutoWiki, Route::ApiBot];
    if rail || tabs {
        repository.extend(tools.clone());
    }
    let shortcut = s.settings.review_layout == ReviewLayout::Shortcut;
    let collaboration = collaboration(s).chain(shortcut.then_some(Route::Review));
    let compact = !tabs && height < 710.0;
    let items = |r| {
        let item = destination(s, r, icons_only, tabs);
        if compact { item.h(29.0) } else { item }
    };
    let hide = || action(k, "hide", &icons::PANEL_LEFT, "Hide navigation  Ctrl \\", |s| set_visible(s, false));
    let appearance = action(k, "appearance", &icons::PALETTE, "Layout and appearance", |s| {
        crate::views::settings::open(s, SettingsTab::Appearance)
    });
    let settings = action(k, "settings", &icons::SETTINGS, "Settings  Ctrl ,", |s| {
        crate::views::settings::open(s, SettingsTab::Account)
    });
    let repo = repo_picker(s, k, layer);
    let mut nav = if tabs { row() } else { col() }.key("sidebar").fill(m.surface);
    if tabs {
        return nav
            .w_full()
            .h(56.0)
            .pl(ui::leading(14.0))
            .pr(14.0)
            .gap(4.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
            .window_drag()
            .child(ui::logo(18.0).mr(8.0))
            .child(repo.mr(12.0))
            .children(repository.into_iter().map(items))
            .child(row().w(1.0).h(18.0).mx(6.0).fill(m.border).a11y_hidden())
            .children(collaboration.map(items))
            .child(rune::spacer())
            .child(appearance)
            .child(settings)
            .child(hide());
    }
    // On macOS the rail widens to hold the traffic lights in its header.
    let rail_w = if ui::has_window_controls() { ui::leading(0.0) - 4.0 } else { 58.0 };
    nav = nav
        .w(if rail { rail_w.max(58.0) } else { size::SIDEBAR_W })
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border);
    let header = row().key("sidebar/header").w_full().h(size::TOOLBAR_H).center_y().gap(8.0).window_drag();
    let footer = if rail {
        col()
            .w_full()
            .items_center()
            .gap(4.0)
            .py(10.0)
            .child(appearance)
            .child(settings)
            .child(hide())
    } else {
        row()
            .w_full()
            .h(64.0)
            .px(12.0)
            .gap(6.0)
            .center_y()
            .child(ui::avatar(&s.account.initials, 30.0, true))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text(s.account.login.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                    .child(text(s.account.host.clone()).font(ty::META).color(m.fg_muted).truncate()),
            )
            .child(appearance)
            .child(settings)
    };
    let header = if rail {
        // The traffic lights fill the rail's header on macOS.
        if ui::has_window_controls() { header } else { header.center().child(ui::logo(26.0)) }
    } else {
        header
            .pl(ui::leading(18.0))
            .pr(10.0)
            .child(ui::logo(18.0))
            .child(text("Slice").font(ty::ROW_TITLE).color(m.fg))
            .child(rune::spacer())
            .child(hide())
    };
    let section = |label| {
        if rail {
            row().w(24.0).h(1.0).my(if compact { 4.0 } else { 9.0 }).fill(m.border)
        } else {
            row()
                .w_full()
                .pl(10.0)
                .h(if compact { 23.0 } else { 31.0 })
                .center_y()
                .child(ui::eyebrow(label))
        }
    };
    let mut sections = col()
        .key("sidebar/sections")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(9.0)
        .py(if compact { 4.0 } else { 12.0 })
        .gap(if compact { 1.0 } else { 2.0 })
        .items_center()
        .child(section("Repository"))
        .children(repository.into_iter().map(items));
    if !rail {
        let open = s.sidebar_ui.more_open;
        let active = !open && tools.contains(&s.route);
        let more = row()
            .expanded(open)
            .key("sidebar/more")
            .role("button")
            .label(if open { "Collapse more tools" } else { "Expand more tools" })
            .w_full()
            .h(if compact { 29.0 } else { 36.0 })
            .px(10.0)
            .gap(9.0)
            .center_y()
            .radius(size::RADIUS_LG)
            .child(ui::icon(&icons::ELLIPSIS, if active { tint(m.primary, m.fg, 0.30) } else { m.fg_muted }))
            .child(
                text("More tools")
                    .font(if active { ty::LABEL_SEMIBOLD } else { ty::LABEL_MEDIUM })
                    .color(if active { m.fg } else { tint(m.fg_muted, m.fg, 0.43) }),
            )
            .child(rune::spacer())
            .child(ui::icon(
                if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT },
                m.fg_muted,
            ));
        // Collapsed over an open tool, More tools is the visible active destination.
        let more = ui::pressable(more, k);
        let more = if active {
            let fill = tint(m.surface, m.primary, 0.16);
            more.fill(fill).hover_fill(fill)
        } else {
            more
        };
        sections = sections.child(more.on_press(|s: &mut State| s.sidebar_ui.more_open ^= true));
        if open {
            sections = sections.child(col().key("sidebar/tools").w_full().pl(16.0).children(tools.into_iter().map(items)));
        }
    }
    sections = sections.child(section("Collaboration").mt(if compact { 4.0 } else { 12.0 }));
    if rail {
        sections = sections.children(collaboration.map(items));
    } else {
        sections = sections.child(items(Route::PullRequests(PrFilter::All)));
        if shortcut {
            sections = sections.child(items(Route::Review));
        }
        sections = sections.child(items(Route::AutoMerge));
        if s.github.live.is_some() {
            sections = sections.child(items(Route::Automations));
        }
    }
    nav.child(header)
        .child(repo)
        .child(sections)
        .child(footer.key("sidebar/footer").border_sides([1.0, 0.0, 0.0, 0.0], m.border))
}

fn repo_picker(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let repo = s.repo();
    let rail = s.settings.layout == Layout::Rail;
    let tabs = s.settings.layout == Layout::Tabs;
    let mut trigger = row()
        .key("sidebar/repo")
        .label(format!("Repository: {}", repo.full_name()))
        .help(format!("{}  {}", repo.full_name(), keys::SWITCH_REPO))
        .w_full()
        .h(if tabs || rail { 36.0 } else { 50.0 })
        .gap(9.0)
        .center_y()
        .radius(size::RADIUS_LG)
        .fill(m.raised)
        .border(1.0, m.border)
        .hover_border(m.border_strong)
        .press_fill(m.muted)
        .focusable(true);
    if rail {
        trigger = trigger.center().child(ui::avatar(&repo.initial(), 24.0, false));
    } else {
        trigger = trigger
            .px(10.0)
            .child(ui::icon(&icons::FOLDER_GIT_2, m.fg_muted))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text(repo.name.clone()).font(ty::LABEL_SEMIBOLD).color(m.fg).truncate())
                    .children((!tabs).then(|| text(match s.local.location() {
                        Some(Location::Remote { host, .. }) => format!("{} · {}", repo.owner, host.as_str()),
                        _ if s.is_local() => repo.owner.clone(),
                        _ => format!("Demo · {}",repo.owner),
                    }).font(ty::META).color(m.fg_muted).truncate())),
            )
            .child(ui::icon(&icons::CHEVRONS_UP_DOWN, m.fg_muted));
    }
    let options: Vec<ComboboxOption> = s
        .repos
        .iter()
        .enumerate()
        .map(|(i, r)| ComboboxOption::new(i.to_string(), match s.local.paths.get(&i) {
            Some(Location::Local(path)) => path.display().to_string(),
            Some(Location::Remote { host, .. }) => format!("{} · Remote repository · {}", r.name, host.as_str()),
            None => format!("Demo · {}",r.full_name()),
        }))
        .collect();
    let initials: Vec<String> = s.repos.iter().map(Repo::initial).collect();
    let current = s.active_repo.to_string();

    let picker = Combobox::new(REPO_PICKER, &s.sidebar_ui.repo_picker, &options, |s: &mut State| {
        &mut s.sidebar_ui.repo_picker
    })
    .label("Repository")
    .search_placeholder("Filter repositories")
    .empty_message("No matching repositories")
    .current(Some(&current))
    .trigger(trigger)
    .fill()
    .menu_width(300.0)
    .footer(crate::views::add_repo::picker_footer(k))
    .option_leading(move |o| {
        let i: usize = o.id.parse().ok()?;
        Some(ui::avatar(&initials[i], 20.0, false))
    })
    .on_choose(|s: &mut State, id: &str, tx: &mut Tx| {
        s.sidebar_ui.repo_picker.close();
        let Ok(i) = id.parse::<usize>() else { return };
        if i < s.repos.len() && i != s.active_repo {
            crate::local::select(s,i,tx);
        }
    })
    .build(k, layer);

    let wrap = row().key("sidebar/repo-wrap").child(picker);
    // In the tab strip the picker gives way first, so every destination fits a narrow window.
    if tabs { wrap.w(192.0).shrink().min_w(132.0) } else { wrap.w_full().px(10.0) }
}

/// Open (or close) the repository picker popover.
fn toggle_repo_picker(s: &mut State) {
    let current = s.active_repo.to_string();
    set_visible(s, true);
    s.sidebar_ui.repo_picker.step(ComboboxEvent::Toggle { current: Some(&current) });
}

/// Ctrl+T: open the repository picker.
pub fn open_repo_picker(s: &mut State, _tx: &mut rune::Tx) {
    toggle_repo_picker(s);
}

/// Headless scene setup: repository picker open.
pub fn scene_repo_picker(s: &mut State) {
    toggle_repo_picker(s);
}
