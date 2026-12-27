//! Settings → Appearance → Theme: the theme picker and the custom theme editor.
//!
//! Built-in themes can't be changed; Customize makes an editable copy. A custom theme
//! has a name and every colour of `theme::ROLES`: the editor shows one group at a time
//! (tabs), its colours in a list beside a picker for the selected one, and a live
//! preview of the app in the theme underneath. Changes
//! show live across the app (`app::view` applies the chosen theme every frame) and save
//! to `theme::store` when a pick completes. Copy theme / Paste theme move a theme
//! through the clipboard as text, so people can share them.

use rune::{Color, El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, ColorPicker, Hsv, Kit, SegmentedControl, TextInput};

use super::{group, setting_block};
use crate::icons;
use crate::state::*;
use crate::theme::{self, RoleGroup, Theme, colors, size, store, ty};
use crate::ui;

/// Theme cards per row.
const PER_ROW: usize = 3;
/// Width of the name field.
const NAME_W: f32 = 280.0;
/// Inner width of the editor group (the settings column, less its padding and border).
const EDITOR_W: f32 = super::CONTENT_MAX_W - 64.0 - 2.0;
/// The colour list beside the picker.
const LIST_W: f32 = 228.0;
/// The picker's square and strip.
const PICKER_W: f32 = EDITOR_W - 32.0 - LIST_W - 20.0;

// ---------------------------------------------------------------------------
// Actions

/// Use theme `id`.
pub(super) fn choose(s: &mut State, id: &str) {
    s.settings.theme_id = id.to_owned();
    let ui = &mut s.settings_ui;
    ui.color = None;
    ui.theme_name = TextEdit::new(&s.settings.theme().name);
    store::save_active(id);
    #[cfg(not(target_os = "macos"))]
    {
        let icon = crate::icons::app_icon(s.settings.theme().palette.is_light());
        if let Err(error) = rune::set_app_icon_choice(icon) {
            eprintln!("Could not update the Slice app icon: {error}");
        }
    }
    if s.settings.theme().custom {
        pick_group(s, s.settings_ui.color_group);
    }
}

/// A name like `base` that no custom theme has yet.
fn unique_name(s: &State, base: &str) -> String {
    let taken = |n: &str| s.settings.custom_themes.iter().any(|t| t.name.eq_ignore_ascii_case(n));
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} {n}")).find(|n| !taken(n)).expect("a free name")
}

/// Adds `t` as a new custom theme (with a fresh id), saves it and switches to it.
fn add_custom(s: &mut State, mut t: Theme) {
    let taken: Vec<&str> = s.settings.custom_themes.iter().map(|t| t.id.as_str()).collect();
    t.id = store::unique_id(&t.name, &taken);
    t.custom = true;
    store::save_custom(&t);
    let id = t.id.clone();
    s.settings.custom_themes.push(t);
    s.settings.custom_themes.sort_by_key(|t| t.name.to_lowercase());
    choose(s, &id);
}

/// Customize / Duplicate: an editable copy of the chosen theme.
pub(super) fn duplicate(s: &mut State) {
    let base = s.settings.theme().clone();
    let name = if base.custom { unique_name(s, &format!("{} copy", base.name)) } else { unique_name(s, &format!("My {}", base.name)) };
    add_custom(s, Theme { name, ..base });
}

/// Deletes the chosen custom theme and goes back to the built-in one it looks most like
/// (light or dark).
fn delete(s: &mut State, tx: &mut Tx) {
    let Some(i) = s.settings.custom_themes.iter().position(|t| t.id == s.settings.theme_id) else { return };
    let t = s.settings.custom_themes.remove(i);
    store::delete_custom(&t.id);
    let fallback = if t.palette.is_light() { "slice-light" } else { theme::DEFAULT_ID };
    choose(s, fallback);
    s.toast(format!("Deleted “{}”", t.name), false, tx);
}

/// Renames the chosen custom theme from the name field (Enter or leaving it). An empty
/// name puts the old one back.
fn rename(s: &mut State, _tx: &mut Tx) {
    let name = s.settings_ui.theme_name.text.trim().to_owned();
    let Some(t) = s.settings.custom_theme_mut() else { return };
    if name.is_empty() {
        s.settings_ui.theme_name = TextEdit::new(&t.name);
        return;
    }
    if t.name != name {
        t.name = name;
        store::save_custom(t);
    }
}

/// Selects colour `key` for the picker.
pub(super) fn select_color(s: &mut State, key: &'static str) {
    let Some(r) = theme::role(key) else { return };
    let hsv = Hsv::from_color((r.get)(&s.settings.theme().palette));
    let ui = &mut s.settings_ui;
    ColorPicker::sync_hex(&mut ui.color_hex, hsv);
    ui.color = Some((key, hsv));
}

/// Shows colour group `i` (of `RoleGroup::ALL`) and selects its first colour.
pub(super) fn pick_group(s: &mut State, i: usize) {
    let i = i.min(RoleGroup::ALL.len() - 1);
    s.settings_ui.color_group = i;
    if let Some(r) = theme::ROLES.iter().find(|r| r.group == RoleGroup::ALL[i]) {
        select_color(s, r.key);
    }
}

/// Sets colour `key` of the chosen custom theme; `save` writes it to disk (a completed
/// pick, not every step of a drag).
pub(super) fn set_color(s: &mut State, key: &'static str, hsv: Hsv, save: bool) {
    if let Some((k, _)) = s.settings_ui.color
        && k == key
    {
        s.settings_ui.color = Some((key, hsv));
    }
    let Some(r) = theme::role(key) else { return };
    let Some(t) = s.settings.custom_theme_mut() else { return };
    (r.set)(&mut t.palette, hsv.to_color());
    if save {
        store::save_custom(t);
    }
}

fn copy(s: &mut State, tx: &mut Tx) {
    let t = s.settings.theme();
    tx.copy(theme::to_text(t));
    let msg = format!("Copied “{}”. Paste it into Slice on another computer to use it there.", t.name);
    s.toast(msg, false, tx);
}

fn paste(_s: &mut State, tx: &mut Tx) {
    tx.read_clipboard(|s: &mut State, content: &rune::ClipboardContent, tx: &mut Tx| import(s, content.text(), tx));
}

/// Adds the theme in `text` (the Copy theme format) as a new custom theme.
pub(super) fn import(s: &mut State, text: &str, tx: &mut Tx) {
    match theme::from_text(text) {
        Ok(mut t) => {
            t.name = unique_name(s, &t.name);
            let msg = format!("Added “{}”", t.name);
            add_custom(s, t);
            s.toast(msg, false, tx);
        }
        Err(e) => s.toast(format!("The clipboard doesn't hold a Slice theme. {e}."), true, tx),
    }
}

// ---------------------------------------------------------------------------
// Views

/// The Theme group: a card per theme, then a footer with what you can do with them.
pub(super) fn picker(s: &State, k: &Kit) -> El {
    let m = colors();
    let chosen = &s.settings.theme_id;
    let all: Vec<&Theme> = theme::presets().iter().chain(s.settings.custom_themes.iter()).collect();
    let mut grid = col().key("settings/appearance/themes").w_full().padding(16.0).gap(12.0);
    for chunk in all.chunks(PER_ROW) {
        let mut r = row().w_full().gap(12.0);
        for t in chunk {
            r = r.child(card(t, &t.id == chosen, k));
        }
        // Keep the last row's cards the same width as the others.
        for _ in chunk.len()..PER_ROW {
            r = r.child(col().grow(1.0).w(0.0).min_w(0.0).padding(8.0).border(1.0, Color::TRANSPARENT));
        }
        grid = grid.child(r);
    }

    let current = s.settings.theme();
    let (make_label, make_icon, helper) = if current.custom {
        ("Duplicate", &icons::COPY, format!("Saved in {}. Edit its colours below.", store::themes_dir_label()))
    } else {
        ("Customize…", &icons::PALETTE, "Built-in themes can’t be changed. Customize makes a copy you can edit.".to_owned())
    };
    let footer = row()
        .key("settings/appearance/theme-actions")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(4.0)
        .center_y()
        .child(text(helper).font(ty::LABEL).color(m.fg_muted).wrap().grow(1.0).shrink().min_w(0.0).pr(12.0))
        .child(
            Button::new("Paste")
                .variant(ButtonVariant::Ghost)
                .icon(&icons::PLUS)
                .on_press(paste)
                .build(k)
                .key("settings/appearance/paste"),
        )
        .child(
            Button::new("Copy")
                .variant(ButtonVariant::Ghost)
                .icon(&icons::COPY)
                .on_press(copy)
                .build(k)
                .key("settings/appearance/copy"),
        )
        .child(
            Button::new(make_label)
                .variant(ButtonVariant::Neutral)
                .icon(make_icon)
                .on_press(duplicate)
                .build(k)
                .key("settings/appearance/customize"),
        );
    group("settings/appearance/theme", "Theme", vec![grid, footer])
}

/// A theme's card: a miniature of the app in its colours, and its name.
fn card(t: &Theme, selected: bool, k: &Kit) -> El {
    let m = colors();
    let p = t.palette.ui;
    let line = |w: f32, c: Color| row().w(w).h(5.0).radius(2.5).fill(c);
    let preview = row()
        .w_full()
        .h(68.0)
        .radius(size::RADIUS_SM)
        .clip_rounded(size::RADIUS_SM)
        .fill(p.bg)
        .border(1.0, m.border)
        // Sidebar.
        .child(
            col()
                .w(34.0)
                .h_full()
                .fill(p.surface)
                .border_sides([0.0, 1.0, 0.0, 0.0], p.border)
                .padding(7.0)
                .gap(6.0)
                .child(row().w_full().h(5.0).radius(2.5).fill(p.muted))
                .child(line(16.0, p.fg_muted))
                .child(line(12.0, p.fg_faint)),
        )
        // Detail: a title, text, an added and a removed line, and the primary button.
        .child(
            col()
                .grow(1.0)
                .h_full()
                .padding(8.0)
                .gap(6.0)
                .child(line(44.0, p.fg))
                .child(line(64.0, p.fg_muted))
                .child(row().gap(4.0).child(line(28.0, p.success)).child(line(20.0, p.danger)))
                .child(rune::spacer())
                .child(row().w_full().child(rune::spacer()).child(row().w(26.0).h(9.0).radius(3.0).fill(p.primary))),
        );
    let mut foot = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(text(t.name.clone()).font(ty::LABEL_MEDIUM).color(m.fg).nowrap().truncate().shrink().min_w(0.0));
    if t.custom {
        foot = foot.child(text("Custom").font(ty::META).color(m.fg_faint));
    }
    if selected {
        foot = foot.child(rune::spacer()).child(ui::icon(&icons::CHECK, m.fg));
    }
    let id = t.id.clone();
    col()
        .key(format!("settings/appearance/theme/{}", t.id))
        .label(t.name.clone())
        .role("radio")
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .padding(8.0)
        .gap(10.0)
        .radius(size::RADIUS_LG)
        .fill(if selected { m.muted } else { m.surface })
        .hover_fill(if selected { m.muted } else { m.hover })
        .border(1.0, if selected { m.primary } else { m.border })
        .focusable(true)
        .focus_selected(selected)
        .focus_ring(2.0, 0.0, k.c.border_focus)
        .on_press(move |s: &mut State| choose(s, &id))
        .child(preview)
        .child(foot)
}

/// The editor for the chosen custom theme, as one group: name and Delete; a
/// readability warning; tabs for the colour groups; that group's colours beside the
/// picker for the selected one; and a live preview. Nothing for a built-in theme.
pub(super) fn editor(s: &State, k: &Kit) -> Option<El> {
    let m = colors();
    let t = s.settings.theme();
    if !t.custom {
        return None;
    }
    let ui = &s.settings_ui;

    let name = TextInput::new(&ui.theme_name)
        .label("Theme name")
        .placeholder("My theme")
        .width(None)
        .on_edit(|s: &mut State| &mut s.settings_ui.theme_name)
        .on_submit(rename)
        .on_blur(rename)
        .build(k)
        .key("settings/appearance/theme-name");
    let header = row()
        .key("settings/appearance/name-row")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(text("Name").font(ty::LABEL_MEDIUM).color(m.fg))
        .child(col().grow(1.0).min_w(0.0).max_w(NAME_W).child(name))
        .child(rune::spacer())
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .icon(&icons::TRASH_2)
                .on_press(delete)
                .build(k)
                .key("settings/appearance/delete"),
        );

    let gi = ui.color_group.min(RoleGroup::ALL.len() - 1);
    let tabs = SegmentedControl::new(&RoleGroup::ALL.map(RoleGroup::label), Some(gi))
        .label("Colour group")
        .as_tabs()
        .width(Some(EDITOR_W - 32.0))
        .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| pick_group(s, i))
        .build(k)
        .key("settings/appearance/color-tabs");

    let group_now = RoleGroup::ALL[gi];
    let roles: Vec<&'static theme::Role> = theme::ROLES.iter().filter(|r| r.group == group_now).collect();
    // The selected colour: the one picked, else the group's first.
    let (sel_key, sel_hsv) = match ui.color {
        Some((key, hsv)) if roles.iter().any(|r| r.key == key) => (key, hsv),
        _ => (roles[0].key, Hsv::from_color((roles[0].get)(&t.palette))),
    };
    let mut list = col().key("settings/appearance/color-list").w(LIST_W).gap(2.0).role("listbox").focus_group();
    for r in &roles {
        list = list.child(color_item(t, r, r.key == sel_key, k));
    }
    let sel = theme::role(sel_key).expect("a role");
    let body = row()
        .w_full()
        .gap(20.0)
        .child(list)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(12.0)
                .child(
                    col()
                        .gap(2.0)
                        .child(text(sel.label).font(ty::LABEL_SEMIBOLD).color(m.fg))
                        .child(text(sel.help).font(ty::LABEL).color(m.fg_muted).wrap().w_full()),
                )
                .child(picker_for(s, sel, sel_hsv, k)),
        );

    let mut colours = col().key("settings/appearance/colors").w_full().padding(16.0).gap(16.0);
    if let Some(w) = readability(t, k) {
        colours = colours.child(w);
    }
    colours = colours.child(tabs).child(body);

    let preview = setting_block("settings/appearance/live-preview", "Preview", None, None, live_preview(&t.palette));

    Some(group(&format!("settings/appearance/custom/{}", t.id), &format!("Edit {}", t.name), vec![header, colours, preview]))
}

/// One colour in the list: swatch, name and hex code. Pressing it selects it.
fn color_item(t: &Theme, r: &'static theme::Role, selected: bool, k: &Kit) -> El {
    let m = colors();
    let value = (r.get)(&t.palette);
    let key = r.key;
    row()
        .key(format!("settings/appearance/color/{key}"))
        .label(format!("{}: {}", r.label, theme::to_hex(value)))
        .role("option")
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .fill(if selected { m.muted } else { Color::TRANSPARENT })
        .hover_fill(if selected { m.muted } else { m.hover })
        .focusable(true)
        .focus_selected(selected)
        .focus_ring(2.0, 0.0, k.c.border_focus)
        .on_press(move |s: &mut State| select_color(s, key))
        .child(row().w(18.0).h(18.0).radius(size::RADIUS_SM).fill(value).border(1.0, m.border_strong))
        .child(
            text(r.label)
                .font(if selected { ty::LABEL_MEDIUM } else { ty::LABEL })
                .color(if selected { m.fg } else { m.fg_muted })
                .nowrap()
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(text(theme::to_hex(value)).font(ty::META_MONO).color(m.fg_faint))
}

/// The colour picker for `r`, with the same colour from each built-in theme as swatches.
fn picker_for(s: &State, r: &'static theme::Role, hsv: Hsv, k: &Kit) -> El {
    let mut suggested: Vec<Hsv> = Vec::new();
    for p in theme::presets() {
        let h = Hsv::from_color((r.get)(&p.palette));
        if !suggested.iter().any(|x| x.hex() == h.hex()) {
            suggested.push(h);
        }
    }
    let key = r.key;
    ColorPicker::new(hsv)
        .label(r.label)
        .size(PICKER_W, 132.0)
        .swatches(suggested)
        .on_change(move |s: &mut State, hsv, _tx| set_color(s, key, hsv, false))
        .on_commit(move |s: &mut State, hsv, _tx| set_color(s, key, hsv, true))
        .hex_field(&s.settings_ui.color_hex, |s: &mut State| &mut s.settings_ui.color_hex)
        .build(k)
        .key(format!("settings/appearance/picker/{key}"))
}

/// A small mock of Slice in `p`: sidebar, list and a diff with real code colours, so
/// every colour shows somewhere while you edit (Settings itself only shows some).
fn live_preview(p: &theme::Palette) -> El {
    let (u, c) = (p.ui, p.code);
    let m = colors();
    let bar = |w: f32, col: Color| row().w(w).h(6.0).radius(3.0).fill(col);
    let side_row = |label: &'static str, on: bool| {
        row()
            .w_full()
            .h(24.0)
            .px(8.0)
            .center_y()
            .radius(size::RADIUS_SM)
            .fill(if on { u.muted } else { Color::TRANSPARENT })
            .child(text(label).font(ty::META).color(if on { u.fg } else { u.fg_muted }))
    };
    let sidebar = col()
        .w(112.0)
        .h_full()
        .padding(8.0)
        .gap(2.0)
        .fill(u.surface)
        .border_sides([0.0, 1.0, 0.0, 0.0], u.border)
        .child(side_row("Changes", true))
        .child(side_row("History", false))
        .child(
            row()
                .w_full()
                .h(24.0)
                .px(8.0)
                .center_y()
                .radius(size::RADIUS_SM)
                .fill(u.hover)
                .child(text("Pull requests").font(ty::META).color(u.fg_muted))
                .child(rune::spacer())
                .child(row().w(8.0).h(8.0).radius(4.0).fill(u.primary)),
        )
        .child(rune::spacer())
        .child(text("Fetched 2 min ago").font(ty::META).color(u.fg_faint));

    let code_line = |parts: &[(&str, Color)], fill: Color, sign: (&'static str, Color)| {
        let mut s = String::new();
        let mut spans = Vec::new();
        for (t, col) in parts {
            let start = s.len();
            s.push_str(t);
            spans.push(rune::Span::new(start, s.len()).color(*col));
        }
        row()
            .w_full()
            .h(20.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .fill(fill)
            .child(text(sign.0).font(ty::LABEL_MONO).color(sign.1).w(8.0))
            .child(text(s).font(ty::LABEL_MONO).color(c.variable).spans(spans).nowrap())
    };
    let added = theme::tint(u.bg, u.success, 0.085);
    let removed = theme::tint(u.bg, u.danger, 0.085);
    let code = col()
        .w_full()
        .radius(size::RADIUS_SM)
        .clip_rounded(size::RADIUS_SM)
        .border(1.0, u.border)
        .fill(u.bg)
        .child(code_line(&[("// Read it from config", c.comment)], Color::TRANSPARENT, (" ", u.fg_faint)))
        .child(code_line(
            &[("let", c.keyword), (" timeout ", c.variable), ("=", c.operator), (" ", c.variable), ("30", c.number), (";", c.punctuation)],
            removed,
            ("−", u.danger),
        ))
        .child(code_line(
            &[
                ("let", c.keyword),
                (" timeout ", c.variable),
                ("=", c.operator),
                (" ", c.variable),
                ("config", c.variable),
                (".", c.punctuation),
                ("get", c.function),
                ("(", c.punctuation),
                ("\"ledger\"", c.string),
                (")", c.punctuation),
                (";", c.punctuation),
            ],
            added,
            ("+", u.success),
        ))
        .child(code_line(
            &[("type", c.keyword), (" ", c.variable), ("Ledger", c.type_), (" = { ", c.punctuation), ("retries", c.property), (": ", c.punctuation), ("number", c.type_), (" }", c.punctuation)],
            Color::TRANSPARENT,
            (" ", u.fg_faint),
        ));
    let detail = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(12.0)
        .gap(8.0)
        .fill(u.bg)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text("Read ledger timeout").font(ty::LABEL_SEMIBOLD).color(u.fg).nowrap())
                .child(text("⚠ Not pushed").font(ty::META).color(u.warning))
                .child(rune::spacer())
                .child(
                    row()
                        .h(22.0)
                        .px(10.0)
                        .center_y()
                        .radius(size::RADIUS_SM)
                        .fill(u.primary)
                        .child(text("Push").font(ty::META).color(u.primary_fg)),
                ),
        )
        .child(row().gap(6.0).child(bar(80.0, u.fg_muted)).child(bar(40.0, u.fg_faint)))
        .child(
            col()
                .w_full()
                .radius(size::RADIUS_SM)
                .fill(u.raised)
                .border(1.0, u.border_strong)
                .px(8.0)
                .py(6.0)
                .child(text("src/config/ledger.ts").font(ty::META_MONO).color(u.fg_muted)),
        )
        .child(code);
    row()
        .w_full()
        .h(196.0)
        .radius(size::RADIUS_MD)
        .clip_rounded(size::RADIUS_MD)
        .border(1.0, m.border)
        .fill(u.pane)
        .child(sidebar)
        .child(detail)
}

/// A warning when text would be hard to read on the theme's backgrounds.
fn readability(t: &Theme, k: &Kit) -> Option<El> {
    let p = t.palette.ui;
    let checks = [
        ("Text", p.fg, p.bg, 4.5),
        ("Text", p.fg, p.surface, 4.5),
        ("Secondary text", p.fg_muted, p.bg, 3.0),
        ("Text on accent", p.primary_fg, p.primary, 3.0),
    ];
    let mut names: Vec<&str> = Vec::new();
    for (n, fg, bg, min) in checks {
        if theme::contrast(fg, bg) < min && !names.contains(&n) {
            names.push(n);
        }
    }
    if names.is_empty() {
        return None;
    }
    Some(
        Callout::warning()
            .title("Some text may be hard to read")
            .description(format!(
                "{} doesn’t stand out enough from the colour behind it. Make one of them lighter or darker.",
                names.join(", ")
            ))
            .build(k)
            .key("settings/appearance/readability"),
    )
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 2400.0), Env::new(true, 1.0));
        rt.frame(0.0);
        super::super::open(&mut rt.state, SettingsTab::Appearance);
        run(&mut rt);
        rt
    }

    fn run(rt: &mut Runtime<State>) {
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn choosing_a_theme_recolours_the_app() {
        let mut rt = app();
        let dark_logo = icons::logo().id();
        rt.click("settings/appearance/theme/slice-light");
        run(&mut rt);
        assert_eq!(rt.state.settings.theme_id, "slice-light");
        assert_eq!(colors().bg, theme::preset("slice-light").unwrap().palette.ui.bg);
        assert_ne!(icons::logo().id(), dark_logo);
        assert!(rt.find("settings/appearance/theme-name").is_none(), "built-in themes have no editor");

        rt.click("settings/appearance/theme/midnight");
        run(&mut rt);
        assert_eq!(icons::logo().id(), dark_logo);
    }

    #[test]
    fn customize_makes_an_editable_copy() {
        let mut rt = app();
        rt.click("settings/appearance/theme/midnight");
        run(&mut rt);
        rt.click("settings/appearance/customize");
        run(&mut rt);
        let t = rt.state.settings.theme().clone();
        assert!(t.custom);
        assert_eq!(t.name, "My Midnight");
        assert_eq!(t.palette, theme::preset("midnight").unwrap().palette);
        assert!(rt.find("settings/appearance/theme-name").is_some());

        // The accent is under "Accent and status": pick it and a colour; the whole app follows.
        assert!(rt.find("settings/appearance/color/primary").is_none(), "other tabs' colours are hidden");
        rt.update(|s, _| pick_group(s, 2));
        run(&mut rt);
        rt.click("settings/appearance/color/primary");
        run(&mut rt);
        assert!(rt.find("settings/appearance/picker/primary").is_some());
        rt.update(|s, _| set_color(s, "primary", Hsv::from_hex("#00AA55").unwrap(), true));
        run(&mut rt);
        assert_eq!(theme::to_hex(colors().primary), "#00AA55");
        assert_eq!(theme::preset("midnight").unwrap().palette.ui.primary, theme::parse_hex("#5B8CFF").unwrap(), "the preset is untouched");
    }

    #[test]
    fn pasted_themes_are_added_and_deleted_ones_fall_back() {
        let mut rt = app();
        let mut tx = Tx::default();
        import(&mut rt.state, "name = Paper\nbg = #FFFFFF\nfg = #111111\n", &mut tx);
        run(&mut rt);
        assert_eq!(rt.state.settings.theme().name, "Paper");
        import(&mut rt.state, "name = Paper\nbg = #FFFFFF\n", &mut tx);
        assert_eq!(rt.state.settings.theme().name, "Paper 2", "names stay unique");
        assert_ne!(rt.state.settings.custom_themes[0].id, rt.state.settings.custom_themes[1].id);
        import(&mut rt.state, "not a theme", &mut tx);
        assert_eq!(rt.state.settings.custom_themes.len(), 2, "junk adds nothing");
        run(&mut rt);
        rt.click("settings/appearance/delete");
        run(&mut rt);
        assert_eq!(rt.state.settings.custom_themes.len(), 1);
        assert_eq!(rt.state.settings.theme_id, "slice-light", "a light theme falls back to Slice Light");
    }

    #[test]
    fn unreadable_colours_are_flagged() {
        let mut rt = app();
        rt.click("settings/appearance/customize");
        run(&mut rt);
        assert!(rt.find("settings/appearance/readability").is_none());
        rt.update(|s, _| set_color(s, "fg", Hsv::from_hex("#202124").unwrap(), true));
        run(&mut rt);
        assert!(rt.find("settings/appearance/readability").is_some());
    }
}
