//! Small Slice-specific building blocks shared by every area. Prefer rune-kit
//! components (Button, IconButton, Checkbox, TextInput, SegmentedControl, Badge,
//! Keybind, Popover, Menu, Dialog, …) built with `theme::kit()`; use these for
//! the design's own atoms.

use std::cell::Cell;

use rune::{El, Icon, row, text};

use crate::theme::{Colors, colors, size, ty};

thread_local! {
    static WINDOW_CONTROLS: Cell<f32> = const { Cell::new(0.0) };
}

/// Record how far the macOS traffic lights reach from the window's left edge this frame
/// (`Cx::titlebar_inset`: 0 on other platforms and in full screen). `app::view` calls it.
pub fn set_window_controls(inset: f32) {
    WINDOW_CONTROLS.set(inset);
}

/// Whether the traffic lights are drawn over the content this frame.
pub fn has_window_controls() -> bool {
    WINDOW_CONTROLS.get() > 0.0
}

/// Leading padding for a header that starts at the window's left edge: `base`, or enough to
/// clear the traffic lights with a 14pt gap.
pub fn leading(base: f32) -> f32 {
    let inset = WINDOW_CONTROLS.get();
    if inset > 0.0 { base.max(inset + 14.0) } else { base }
}

/// A 16pt line icon tinted `color`.
pub fn icon(i: &'static Icon, color: rune::Color) -> El {
    rune::icon(i, 16.0).color(color)
}

/// The Slice logo, `size` points square. Decorative: the name sits beside it.
pub fn logo(size: f32) -> El {
    rune::el().size(size, size).pixels(crate::icons::logo().pixels()).a11y_hidden()
}

/// Section eyebrow: 11/16, weight 500, UPPERCASE, fg_muted.
pub fn eyebrow(label: &str) -> El {
    text(label.to_uppercase()).font(ty::EYEBROW).color(colors().fg_muted)
}

/// Muted count text (tabular numerals).
pub fn count(n: usize) -> El {
    text(n.to_string()).font(ty::COUNT).color(colors().fg_muted)
}

/// Initials avatar: round for people, radius-4 tile for repos.
pub fn avatar(initials: &str, diameter: f32, round: bool) -> El {
    let m: Colors = colors();
    row()
        .size(diameter, diameter)
        .radius(if round { diameter / 2.0 } else { size::RADIUS_SM })
        .fill(m.muted)
        .center()
        .child(
            text(initials.to_owned())
                .font(rune::tok::TextStyle::new((diameter * 0.45).max(10.0), 600.0))
                .color(m.fg),
        )
}

/// Accent unread pill (18pt tall, radius 9).
pub fn unread_badge(n: usize) -> El {
    let m = colors();
    row()
        .h(18.0)
        .min_w(18.0)
        .px(5.0)
        .radius(9.0)
        .fill(m.primary)
        .center()
        .child(text(n.to_string()).font(rune::tok::TextStyle::new(11.0, 600.0)).color(m.primary_fg))
}

/// Accent unread dot (6pt) for icon-only navigation, where [`unread_badge`] has no room.
pub fn unread_dot() -> El {
    rune::el().size(6.0, 6.0).radius(3.0).fill(colors().primary).a11y_hidden()
}

/// 3pt separator dot for meta lines.
pub fn meta_dot() -> El {
    rune::el().size(3.0, 3.0).radius(1.5).fill(colors().fg_faint)
}

/// A selectable row in a `listbox` (Stashes, Tags, Conflicts, pickers): keyboard
/// focusable with the kit focus ring, and **selected reads differently from hover**:
/// selected is `muted` with a `border_strong` hairline, hover is a plain `hover` fill.
/// Put rows in a list with [`pages_listbox`] so arrow keys move the selection.
pub fn pages_list_option(e: El, k: &rune_kit::Kit, selected: bool) -> El {
    let m = colors();
    let e = e
        .role("option")
        .focusable(true)
        .focus_selected(selected)
        .radius(size::RADIUS_MD)
        .fill(if selected { m.muted } else { rune::Color::TRANSPARENT })
        .border(1.0, if selected { m.border_strong } else { rune::Color::TRANSPARENT })
        .hover_fill(if selected { m.muted } else { m.hover })
        .press_fill(m.muted);
    k.focus_ring(e, 2.0, 0.0)
}

/// A `listbox` column of [`pages_list_option`] rows: Up/Down/Home/End rove focus and
/// selection follows it (a source list).
pub fn pages_listbox(key: &str, label: &str) -> El {
    rune::col().key(key.to_owned()).role("listbox").label(label.to_owned()).focus_group().focus_follows()
}

/// The screen's ONE primary button. `actionable`: the primary `Contrast` fill (via
/// `theme::primary_kit`). Otherwise (disabled, or nothing to act on yet) the plain kit's
/// Neutral look, so a disabled primary stays neutral.
pub fn primary_when_actionable(b: rune_kit::Button, actionable: bool, k: &rune_kit::Kit) -> El {
    if actionable {
        b.variant(rune_kit::ButtonVariant::Contrast).build(&crate::theme::primary_kit(k))
    } else {
        b.variant(rune_kit::ButtonVariant::Neutral).build(k)
    }
}

// ---------------------------------------------------------------------------
// Core atoms (lists, commit rows, empty states, confirm dialogs). Fully qualified
// paths below so this block doesn't touch the shared `use` lines.

/// Make a hand-rolled pressable keyboard reachable: Tab stop, Space and Enter press it,
/// the kit's ink focus ring (2pt, inset so scroll viewports can't clip it), and the
/// design's hover / press fills. Use for any `on_press` element that isn't a kit control.
pub fn pressable(e: El, k: &rune_kit::Kit) -> El {
    let m = colors();
    k.focus_ring(e.focusable(true).press_on_return().hover_fill(m.hover).press_fill(m.muted), 2.0, -2.0)
}

/// A pane's header row (list header, file header): [`size::PANE_HEADER_H`] tall, 16pt
/// gutters, bottom rule. One height on both sides of the split so the rules line up.
pub fn list_header(key: &str) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .h(size::PANE_HEADER_H)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], colors().border)
}

/// One inset row of a middle list (a column: add its lines as children, then `on_press`).
/// Same look as [`pages_list_option`] (selected = `muted` + hairline, hover = `hover`),
/// with the core lists' 8pt inner padding. Put rows in [`list_body`].
pub fn list_row(key: impl Into<String>, label: impl Into<String>, selected: bool, k: &rune_kit::Kit) -> El {
    list_option(key, label, selected, k).press_on_return()
}

/// [`list_row`] without Return activation, for lists where selecting is the whole action
/// (Stashes, Tags): the arrow keys already select.
pub fn list_option(key: impl Into<String>, label: impl Into<String>, selected: bool, k: &rune_kit::Kit) -> El {
    let e = rune::col().key(key.into()).label(label.into()).w_full().px(8.0).py(8.0).gap(2.0);
    pages_list_option(e, k, selected)
}

/// The scrolling body of a middle list: 8pt inset from the pane edges, 2pt between rows,
/// a `listbox` whose arrow keys move focus and selection ([`pages_listbox`]).
pub fn list_body(key: &str, label: &str) -> El {
    pages_listbox(key, label).w_full().grow(1.0).min_h(0.0).px(8.0).py(8.0).gap(2.0).scroll(rune::ScrollSpec::default())
}

/// A count as a small pill (COUNT on `muted`), or nothing when it is zero.
pub fn count_chip(n: usize) -> Option<El> {
    (n > 0).then(|| {
        let m = colors();
        row()
            .h(18.0)
            .min_w(18.0)
            .px(6.0)
            .radius(9.0)
            .fill(m.muted)
            .center()
            .child(text(n.to_string()).font(ty::COUNT).color(m.fg_muted))
    })
}

/// The one "not pushed" marker: a 12pt ↑ in `warning`. Used in every commit row.
pub fn unpushed_marker() -> El {
    rune::icon(&crate::icons::ARROW_UP, 12.0).color(colors().warning).label("Not pushed").help("Not pushed yet")
}

/// "↑ Not pushed" in `warning` (LABEL), for detail headers.
pub fn unpushed_label() -> El {
    let m = colors();
    row()
        .gap(4.0)
        .center_y()
        .child(rune::icon(&crate::icons::ARROW_UP, 12.0).color(m.warning))
        .child(text("Not pushed").font(ty::LABEL).color(m.warning))
}

/// Small outlined pill for a tag name in a commit row.
pub fn tag_pill_core(name: &str) -> El {
    let m = colors();
    row()
        .h(16.0)
        .px(4.0)
        .radius(size::RADIUS_SM)
        .border(1.0, m.border_strong)
        .center()
        .child(text(name.to_owned()).font(ty::META_MONO).color(m.fg_muted))
}

/// What [`commit_row`] shows.
pub struct CommitRowInfo<'a> {
    pub summary: &'a str,
    pub author: &'a str,
    pub age: &'a str,
    pub short_sha: &'a str,
    pub unpushed: bool,
    pub tags: &'a [String],
}

/// The one commit row (History and Branch lists): summary (+ tags, ↑ when unpushed) over
/// "author · age" and the short SHA. Add `on_press` to it.
pub fn commit_row(key: impl Into<String>, c: CommitRowInfo<'_>, selected: bool, k: &rune_kit::Kit) -> El {
    let m = colors();
    let mut top = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(text(c.summary.to_owned()).font(ty::LABEL_MEDIUM).color(m.fg).truncate().grow(1.0).shrink().min_w(0.0));
    for t in c.tags {
        top = top.child(tag_pill_core(t));
    }
    if c.unpushed {
        top = top.child(unpushed_marker());
    }
    let bottom = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(format!("{} · {}", c.author, c.age)).font(ty::META).color(m.fg_muted).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(c.short_sha.to_owned()).font(ty::META_MONO).color(m.fg_faint));
    list_row(key, c.summary.to_owned(), selected, k).child(top).child(bottom)
}

/// Where an [`empty_state`] sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyKind {
    /// In a middle list: 20pt icon, LABEL_MEDIUM title, META hint.
    List,
    /// In a detail pane: 28pt icon, H2 title, BODY hint.
    Detail,
}

/// One empty-state anatomy, always centred in the space it is given (it grows to fill it):
/// faint icon, title, hint, and an optional action below.
pub fn empty_state(key: &str, kind: EmptyKind, icon: &'static Icon, title: &str, hint: &str, action: Option<El>) -> El {
    let m = colors();
    let (icon_size, title_font, hint_font, hint_w) = match kind {
        EmptyKind::List => (20.0, ty::LABEL_MEDIUM, ty::META, 240.0),
        EmptyKind::Detail => (28.0, ty::H2, ty::BODY, size::READING_W.min(420.0)),
    };
    let mut c = rune::col()
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .px(24.0)
        .gap(if kind == EmptyKind::List { 4.0 } else { 8.0 })
        .center()
        .child(rune::icon(icon, icon_size).color(m.fg_faint).mb(4.0))
        .child(text(title.to_owned()).font(title_font).color(m.fg).align(rune::Align::Center).wrap());
    if !hint.is_empty() {
        c = c.child(
            text(hint.to_owned()).font(hint_font).color(m.fg_muted).align(rune::Align::Center).wrap().max_w(hint_w),
        );
    }
    if let Some(a) = action {
        c = c.child(row().pt(8.0).child(a));
    }
    c
}

/// How a [`ConfirmDialog`]'s confirm button looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmTone {
    /// Destructive / one-way: `Danger`.
    Danger,
    /// Reversible: plain `Neutral`.
    Neutral,
    /// The screen's single forward action: accented once it is enabled, neutral before.
    Primary,
}

/// One confirm-dialog anatomy: kit header + description, optional body (inset 16 to
/// line up with the title), and a footer with a Ghost "Cancel" and the confirm button
/// (keys `{key}/cancel`, `{key}/confirm`). One width (440) unless set.
pub struct ConfirmDialog {
    key: String,
    title: String,
    description: Option<String>,
    confirm: String,
    tone: ConfirmTone,
    enabled: bool,
    width: f32,
    body: Vec<El>,
    lead: Option<El>,
    on_confirm: Option<rune::TxHandler>,
}

/// Start a [`ConfirmDialog`].
pub fn confirm_dialog(key: &str, title: impl Into<String>, confirm: impl Into<String>, tone: ConfirmTone) -> ConfirmDialog {
    ConfirmDialog {
        key: key.to_owned(),
        title: title.into(),
        description: None,
        confirm: confirm.into(),
        tone,
        enabled: true,
        width: 440.0,
        body: Vec::new(),
        lead: None,
        on_confirm: None,
    }
}

impl ConfirmDialog {
    pub fn description(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }
    /// Extra body content (fields), padded to the title's inset.
    pub fn child(mut self, e: El) -> Self {
        self.body.push(e);
        self
    }
    /// Content at the footer's left (e.g. "head → base").
    pub fn footer_lead(mut self, e: El) -> Self {
        self.lead = Some(e);
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
    pub fn width(mut self, w: f32) -> Self {
        self.width = w;
        self
    }
    pub fn on_confirm<M>(mut self, h: impl rune::IntoPressHandler<M>) -> Self {
        self.on_confirm = Some(h.into_tx_handler());
        self
    }
    /// Mount it. `on_cancel` runs for Cancel, Escape and the close button.
    pub fn build(
        self,
        on_cancel: impl Fn(&mut crate::state::State) + Clone + 'static,
        k: &rune_kit::Kit,
        layer: &mut Vec<El>,
    ) {
        use rune_kit::{Button, ButtonVariant};
        let cancel = Button::new("Cancel")
            .variant(ButtonVariant::Ghost)
            .on_press(on_cancel.clone())
            .build(k)
            .key(format!("{}/cancel", self.key));
        let mut confirm = Button::new(self.confirm.clone()).disabled(!self.enabled);
        if let Some(h) = self.on_confirm.clone() {
            confirm = confirm.on_press(h);
        }
        let confirm = match self.tone {
            ConfirmTone::Danger => confirm.variant(ButtonVariant::Danger).build(k),
            ConfirmTone::Neutral => confirm.variant(ButtonVariant::Neutral).build(k),
            ConfirmTone::Primary => primary_when_actionable(confirm, self.enabled, k),
        }
        .key(format!("{}/confirm", self.key));
        let mut footer = row().w_full().gap(8.0).center_y();
        footer = match self.lead {
            Some(l) => footer.child(l.shrink().min_w(0.0)).child(rune::spacer()),
            None => footer.child(rune::spacer()),
        };
        footer = footer.child(cancel).child(confirm);

        let mut d = rune_kit::Dialog::new(self.key.clone(), self.title).width(self.width).fit().open(true).on_close(on_cancel);
        if let Some(desc) = self.description {
            d = d.description(desc);
        }
        if !self.body.is_empty() {
            d = d.body_padded(true).child(rune::col().w_full().gap(16.0).children(self.body));
        }
        d.footer(footer).build(k, layer);
    }
}

/// Opens `url` in the system browser, showing an error toast if the OS launcher fails.
pub fn open_url(s: &mut crate::state::State, url: &str, tx: &mut rune::Tx) {
    if tx.open_url(url).is_err() {
        s.toast(
            "Slice couldn’t open the link. Copy it into your browser.",
            true,
            tx,
        );
    }
}
