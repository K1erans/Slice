//! Slice's design tokens, layered on rune-kit.
//!
//! Structure, greys, type scale and radii come from the "Guided Review — Desktop
//! concepts" Paper file (page 00 · Overview). The stock palettes draw on the Jade Coast icon.
//!
//! The colours are themeable: [`presets`] are built in, users make their own in
//! Settings → Appearance ([`store`] keeps them on disk), and [`apply`] picks the one
//! [`colors`], [`kit`] and [`code`] return. Views must read colours through those every
//! frame (never cache them), so a theme change shows everywhere at once.
//!
//! Use rune-kit components with [`kit`] (they read `Kit` semantic tokens, which are
//! seeded from the same colours), and [`Colors`] for the exact design greys and type
//! scale when building Slice-specific layout. Never hard-code colours in views.
//!
//! Rule from the design: at most one primary button per screen, and none
//! when nothing is waiting on the user.

use rune::Color;
use rune::tok::{Family, TextStyle};
use rune_kit::{Kit, PaletteFocus, PaletteSeed};

pub mod store;

/// `#rrggbb` (sRGB) to Rune's linear `Color`. For the built-in palettes only: user input
/// goes through [`parse_hex`].
fn c(hex: &str) -> Color {
    parse_hex(hex).expect("valid hex colour")
}

/// `#rgb` or `#rrggbb` (the `#` optional) to Rune's linear `Color`, or `None`.
pub fn parse_hex(hex: &str) -> Option<Color> {
    let h = hex.trim().trim_start_matches('#');
    let h: String = match h.len() {
        3 => h.chars().flat_map(|ch| [ch, ch]).collect(),
        6 => h.to_owned(),
        _ => return None,
    };
    if !h.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let ch = |i: usize| from_srgb(u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f32 / 255.0);
    Some(Color { r: ch(0), g: ch(2), b: ch(4), a: 1.0 })
}

/// A linear `Color` as `#RRGGBB` (sRGB, alpha dropped).
pub fn to_hex(color: Color) -> String {
    let b = |x: f32| (to_srgb(x.clamp(0.0, 1.0)) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", b(color.r), b(color.g), b(color.b))
}

/// Linear `Color` back to sRGB components (0..1).
fn to_srgb(x: f32) -> f32 {
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

fn from_srgb(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// Mix `base` toward `tone` by `amount` **in sRGB**, the way CSS `color-mix(in srgb)` and
/// the design files do. `Color::mix` interpolates in linear light, which makes small
/// amounts (0.03–0.1) render 2–3× stronger than intended: use this for every tint.
pub fn tint(base: Color, tone: Color, amount: f32) -> Color {
    let m = |a: f32, b: f32| from_srgb(to_srgb(a) + (to_srgb(b) - to_srgb(a)) * amount);
    Color { r: m(base.r, tone.r), g: m(base.g, tone.g), b: m(base.b, tone.b), a: 1.0 }
}

/// Fonts bundled into the binary, for `AppSpec::fonts`.
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../assets/fonts/Geist-Medium.ttf"),
    include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Geist-Bold.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Medium.ttf"),
];

/// `AppSpec::families`: (sans, mono).
pub const FAMILIES: (&str, &str) = ("Geist", "Geist Mono");

/// The interface colours of the active theme (see [`colors`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    /// Window / detail pane background.
    pub bg: Color,
    /// Middle list pane.
    pub pane: Color,
    /// Sidebar, cards.
    pub surface: Color,
    /// Raised controls (repo picker, popovers).
    pub raised: Color,
    /// Selected row, avatar tiles.
    pub muted: Color,
    /// Hovered row.
    pub hover: Color,
    pub border: Color,
    pub border_strong: Color,
    pub fg: Color,
    pub fg_muted: Color,
    pub fg_faint: Color,
    /// The main action and active selection accent.
    pub primary: Color,
    /// Text on a primary fill.
    pub primary_fg: Color,
    pub success: Color,
    pub danger: Color,
    pub warning: Color,
}

/// The active theme's interface colours. Views call this every frame, so a theme change
/// (Settings → Appearance) shows everywhere at once.
pub fn colors() -> Colors {
    ACTIVE.with(|a| a.borrow().palette.ui)
}

pub fn is_light() -> bool {
    ACTIVE.with(|a| a.borrow().palette.is_light())
}

/// The rune-kit `Kit` for the active theme (built once per theme change).
pub fn kit() -> Kit {
    ACTIVE.with(|a| a.borrow().kit.clone())
}

/// The rune-kit `Kit` for `m`: seeded from its bg/fg and primary,
/// with the greys, borders and text tones pinned to its exact values.
fn build_kit(m: &Colors) -> Kit {
    // Use ink for focus rings throughout the interface.
    let mut k = Kit::from_palette_focus(PaletteSeed { bg: m.bg, fg: m.fg, accent: m.primary }, PaletteFocus::Ink);
    // Control heights: 20 / 24 / 28 / 32 / 36. Regular (28) is the default page action,
    // Large (32 = size::BUTTON_H) matches the toolbar and review header controls.
    let mut bm = rune_kit::ButtonMetrics::kit(&k);
    bm.mini.height = 20.0;
    bm.small.height = 24.0;
    bm.regular.height = 28.0;
    bm.large.height = 32.0;
    bm.extra_large.height = 36.0;
    k.metrics.button = Some(bm);
    // Checked and mixed checkboxes are ink too: an fg box with a bg mark.
    k.metrics.checkbox = Some(rune_kit::CheckboxColors { fill: m.fg, border: m.fg, mark: m.bg });
    let p = &mut k.c;
    // Only the next action uses a filled primary button. Switches, radios
    // and other "on" controls use ink: a light track/ring with a dark knob/dot.
    p.bg_accent = m.fg;
    p.knob_on = m.bg;
    // Off: a border-strong track with a light knob in every theme.
    p.layer_04 = m.border_strong;
    p.knob = if luminance(m.bg) > luminance(m.fg) { m.raised } else { m.fg };
    // Dim the page under dialogs so a primary button behind one doesn't compete.
    p.scrim = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.55 };
    p.page = m.bg;
    p.bg_base = m.bg;
    p.layer_01 = m.surface;
    p.layer_02 = m.raised;
    p.layer_03 = m.muted;
    p.text_base = m.fg;
    p.text_strong = m.fg;
    p.text_muted = m.fg_muted;
    p.text_weak = m.fg_muted;
    p.text_faint = m.fg_faint;
    p.icon_base = m.fg;
    p.icon_muted = m.fg_muted;
    p.icon_faint = m.fg_faint;
    p.border_weak = m.border;
    p.border_muted = m.border;
    p.border_base = m.border;
    p.border_strong = m.border_strong;
    p.hover = m.hover;
    p.pressed = m.muted;
    p.surface_base = m.surface;
    p.surface_raised = m.raised;
    p.surface_float = m.raised;
    // rune-kit derives these from tinted lifts of bg; pin them so no control shows an
    // off-palette hue. Neutral buttons sit on `raised`, a step above cards and panes,
    // and keep their kit ring so they still read on a raised dialog.
    p.bg_button_neutral = m.raised;
    p.surface_disabled = m.surface;
    p.border_disabled = m.border;
    // Status roles: Slice's gold, coral and green, tinted over its own surface.
    let state = |tone: Color| rune_kit::StateColors {
        bg: tint(m.surface, tone, 0.12),
        fg: tone,
        border: tint(m.surface, tone, 0.35),
        icon: tone,
    };
    p.success = state(m.success);
    p.warning = state(m.warning);
    p.danger = state(m.danger);
    // rune-kit fills Progress bars and toast countdowns with border_active.
    p.border_active = m.fg_faint;
    k
}

/// `kit()` with the `Contrast` and `Submit` button variants recoloured to the theme's
/// primary. rune-kit has no accent-filled button, so build the screen's ONE primary
/// button with `.variant(ButtonVariant::Contrast).build(&primary_kit(k))` (or
/// `Submit`). Only that button: everything else uses the plain kit.
pub fn primary_kit(k: &Kit) -> Kit {
    let m = colors();
    let mut ck = k.clone();
    ck.c.bg_contrast = m.primary;
    ck.c.text_contrast = m.primary_fg;
    ck.c.contrast_hover = m.primary_fg.alpha(0.10);
    ck.c.contrast_pressed = m.bg.alpha(0.18);
    ck.c.bg_icon_button_contrast = m.primary;
    ck.c.submit_fg = m.primary_fg;
    ck.c.submit_icon = m.primary_fg;
    // The Submit variant doesn't need an extra highlight.
    ck.c.submit_highlight = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    ck
}

/// Syntax colours for code in diffs and code blocks.
///
/// Calm, desaturated hues at about the same lightness, so no kind of token shouts
/// and every one stays readable on the add / remove tints and on word-change
/// highlights (`views::diff` tests the contrast). Reserve red for removed lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Code {
    /// Keywords, tags, preprocessor lines.
    pub keyword: Color,
    pub string: Color,
    /// Numbers, booleans, constants, escapes.
    pub number: Color,
    pub comment: Color,
    /// Types, classes, components.
    pub type_: Color,
    pub function: Color,
    /// Object and JSON keys, properties.
    pub property: Color,
    pub punctuation: Color,
    pub operator: Color,
    pub variable: Color,
    pub regex: Color,
    /// Markup attributes, CSS classes.
    pub attribute: Color,
}

/// The active theme's syntax colours.
pub fn code() -> Code {
    ACTIVE.with(|a| a.borrow().palette.code)
}

/// [`code`] as rune-kit's `SyntaxTheme`, for the built-in highlighter.
pub fn syntax_theme() -> rune_kit::syntax::SyntaxTheme {
    use rune_kit::syntax::Syntax as K;
    let m = colors();
    let c = code();
    rune_kit::syntax::SyntaxTheme::from_kit(&kit())
        .with(K::Keyword, c.keyword)
        .with(K::String, c.string)
        .with(K::Number, c.number)
        .with(K::Comment, c.comment)
        .with(K::Type, c.type_)
        .with(K::Function, c.function)
        .with(K::Property, c.property)
        .with(K::Punctuation, c.punctuation)
        .with(K::Inserted, m.success)
        .with(K::Deleted, m.danger)
        .with(K::Parameter, m.fg)
        .with(K::Heading, c.keyword)
        .with(K::Link, c.function)
        .with(K::Operator, c.operator)
        .with(K::Regex, c.regex)
        .with(K::Attribute, c.attribute)
        .with(K::Variable, c.variable)
}

// ---------------------------------------------------------------------------
// Themes

/// Every colour a theme sets: the interface and code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub ui: Colors,
    pub code: Code,
}

impl Palette {
    /// Whether this is a light theme (dark text on a light background).
    pub fn is_light(&self) -> bool {
        luminance(self.ui.bg) > luminance(self.ui.fg)
    }
}

/// A named palette: one of the built-in [`presets`], or one the user made.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Stable id: the file name of a custom theme, kept when it's renamed.
    pub id: String,
    pub name: String,
    pub palette: Palette,
    /// Made by the user (editable, saved on disk), not built in.
    pub custom: bool,
}

/// The stock theme's id, used when a saved choice no longer exists.
pub const DEFAULT_ID: &str = "slice-dark";

/// Built-in themes, in the order Settings shows them. The first is the stock theme.
pub fn presets() -> &'static [Theme] {
    static PRESETS: std::sync::LazyLock<Vec<Theme>> = std::sync::LazyLock::new(|| {
        let t = |id: &str, name: &str, palette: Palette| Theme { id: id.into(), name: name.into(), palette, custom: false };
        vec![
            t(DEFAULT_ID, "Slice Dark", slice_dark()),
            t("slice-light", "Slice Light", slice_light()),
            t("midnight", "Midnight", midnight()),
            t("forest", "Forest", forest()),
            t("sand", "Sand", sand()),
            t("high-contrast", "High Contrast", high_contrast()),
        ]
    });
    &PRESETS
}

/// The built-in theme `id`, if there is one.
pub fn preset(id: &str) -> Option<&'static Theme> {
    presets().iter().find(|t| t.id == id)
}

/// Desaturated hues for dark backgrounds.
fn dark_code(fg: Color) -> Code {
    Code {
        keyword: c("#C3A6E8"),
        string: c("#A9CA8F"),
        number: c("#DFAC7E"),
        comment: c("#999DA5"),
        type_: c("#E0C78E"),
        function: c("#8DB7F0"),
        property: c("#9CCDD5"),
        punctuation: c("#A6A9AF"),
        operator: c("#B9BCC2"),
        variable: fg,
        regex: c("#82CABD"),
        attribute: c("#DFAC7E"),
    }
}

/// The same hues, darker, for light backgrounds.
fn light_code(fg: Color) -> Code {
    Code {
        keyword: c("#7A4BB8"),
        string: c("#3D7A27"),
        number: c("#A65A1E"),
        comment: c("#6E727A"),
        type_: c("#866510"),
        function: c("#2C66B8"),
        property: c("#1C7482"),
        punctuation: c("#5C5F66"),
        operator: c("#4A4D54"),
        variable: fg,
        regex: c("#1B7A69"),
        attribute: c("#A65A1E"),
    }
}

/// Jade Coast uses deep blue surfaces, a teal accent and warm sunset alerts.
fn slice_dark() -> Palette {
    let ui = Colors {
        bg: c("#0D1421"),
        pane: c("#121C2B"),
        surface: c("#172334"),
        raised: c("#202F43"),
        muted: c("#283D51"),
        hover: c("#203346"),
        border: c("#2A3B50"),
        border_strong: c("#486079"),
        fg: c("#EDF5FA"),
        fg_muted: c("#ACBDCE"),
        fg_faint: c("#8B9FB6"),
        primary: c("#21C4BE"),
        primary_fg: c("#042327"),
        success: c("#69D39B"),
        danger: c("#FF858A"),
        warning: c("#FFBE73"),
    };
    Palette { ui, code: dark_code(ui.fg) }
}

fn slice_light() -> Palette {
    let ui = Colors {
        bg: c("#FBFDFE"),
        pane: c("#F4F8FB"),
        surface: c("#ECF3F7"),
        raised: c("#FFFFFF"),
        muted: c("#DDE9F0"),
        hover: c("#E4EEF3"),
        border: c("#D2DFE7"),
        border_strong: c("#ACBFCF"),
        fg: c("#122339"),
        fg_muted: c("#455D74"),
        fg_faint: c("#607287"),
        primary: c("#006870"),
        primary_fg: c("#FFFFFF"),
        success: c("#136E47"),
        danger: c("#B83448"),
        warning: c("#925408"),
    };
    Palette { ui, code: light_code(ui.fg) }
}

fn midnight() -> Palette {
    let ui = Colors {
        bg: c("#0F1420"),
        pane: c("#111725"),
        surface: c("#141B2B"),
        raised: c("#1A2236"),
        muted: c("#222B42"),
        hover: c("#1B2335"),
        border: c("#263049"),
        border_strong: c("#36425F"),
        fg: c("#E6EAF2"),
        fg_muted: c("#98A1B6"),
        fg_faint: c("#7C869D"),
        primary: c("#5B8CFF"),
        primary_fg: c("#FFFFFF"),
        success: c("#4CC38A"),
        danger: c("#F2555F"),
        warning: c("#E9B44C"),
    };
    Palette { ui, code: dark_code(ui.fg) }
}

fn forest() -> Palette {
    let ui = Colors {
        bg: c("#141A16"),
        pane: c("#161D18"),
        surface: c("#19211B"),
        raised: c("#1F2921"),
        muted: c("#263228"),
        hover: c("#1E2720"),
        border: c("#2C3A2F"),
        border_strong: c("#3E5042"),
        fg: c("#E9EFE9"),
        fg_muted: c("#9BA99E"),
        fg_faint: c("#7F8D82"),
        primary: c("#2E8F55"),
        primary_fg: c("#FFFFFF"),
        success: c("#7FD39B"),
        danger: c("#F2685F"),
        warning: c("#E9B44C"),
    };
    Palette { ui, code: dark_code(ui.fg) }
}

fn sand() -> Palette {
    let ui = Colors {
        bg: c("#FBF7F2"),
        pane: c("#F7F2EB"),
        surface: c("#F2ECE4"),
        raised: c("#FFFDFA"),
        muted: c("#E7DFD4"),
        hover: c("#EEE7DE"),
        border: c("#E0D7CB"),
        border_strong: c("#CBBFAF"),
        fg: c("#2B2520"),
        fg_muted: c("#6B6157"),
        fg_faint: c("#857A6E"),
        primary: c("#C2410C"),
        primary_fg: c("#FFFFFF"),
        success: c("#2F8A57"),
        danger: c("#C9353F"),
        warning: c("#9C640F"),
    };
    Palette { ui, code: light_code(ui.fg) }
}

fn high_contrast() -> Palette {
    let ui = Colors {
        bg: c("#000000"),
        pane: c("#050505"),
        surface: c("#0B0B0B"),
        raised: c("#161616"),
        muted: c("#2A2A2A"),
        hover: c("#1C1C1C"),
        border: c("#5A5A5A"),
        border_strong: c("#8C8C8C"),
        fg: c("#FFFFFF"),
        fg_muted: c("#D6D6D6"),
        fg_faint: c("#B3B3B3"),
        primary: c("#FF3D5E"),
        primary_fg: c("#000000"),
        success: c("#5BE39C"),
        danger: c("#FF6B73"),
        warning: c("#FFD166"),
    };
    let code = Code {
        keyword: c("#D9C2FF"),
        string: c("#BFE8A0"),
        number: c("#FFC48F"),
        comment: c("#B8BCC4"),
        type_: c("#FFE29E"),
        function: c("#A8CCFF"),
        property: c("#B0EAF2"),
        punctuation: c("#C8CBD0"),
        operator: c("#DADDE2"),
        variable: ui.fg,
        regex: c("#9CEBDD"),
        attribute: c("#FFC48F"),
    };
    Palette { ui, code }
}

/// Where a colour shows up, for grouping the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleGroup {
    Surfaces,
    Text,
    Accents,
    Code,
}

impl RoleGroup {
    pub const ALL: [RoleGroup; 4] = [RoleGroup::Surfaces, RoleGroup::Text, RoleGroup::Accents, RoleGroup::Code];

    pub fn label(self) -> &'static str {
        match self {
            RoleGroup::Surfaces => "Surfaces",
            RoleGroup::Text => "Text and lines",
            RoleGroup::Accents => "Accent and status",
            RoleGroup::Code => "Code",
        }
    }
}

/// One editable colour of a [`Palette`].
pub struct Role {
    /// Key in theme files, and in element keys.
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub group: RoleGroup,
    pub get: fn(&Palette) -> Color,
    pub set: fn(&mut Palette, Color),
}

macro_rules! role {
    ($key:literal, $label:literal, $help:literal, $group:ident, $($field:ident).+) => {
        Role {
            key: $key,
            label: $label,
            help: $help,
            group: RoleGroup::$group,
            get: |p: &Palette| p.$($field).+,
            set: |p: &mut Palette, c: Color| p.$($field).+ = c,
        }
    };
}

/// Every colour a theme sets, in editor order.
pub const ROLES: &[Role] = &[
    role!("bg", "Background", "The window and the detail pane.", Surfaces, ui.bg),
    role!("pane", "List pane", "The middle list beside the detail.", Surfaces, ui.pane),
    role!("surface", "Surface", "The sidebar, cards and grouped settings.", Surfaces, ui.surface),
    role!("raised", "Raised", "Popovers, menus and raised controls.", Surfaces, ui.raised),
    role!("muted", "Selected", "Selected rows and pressed controls.", Surfaces, ui.muted),
    role!("hover", "Hover", "Rows under the pointer.", Surfaces, ui.hover),
    role!("fg", "Text", "Titles and body text.", Text, ui.fg),
    role!("fg_muted", "Secondary text", "Descriptions, metadata and icons.", Text, ui.fg_muted),
    role!("fg_faint", "Faint text", "Hints, placeholders and zero counts.", Text, ui.fg_faint),
    role!("border", "Border", "Dividers and outlines.", Text, ui.border),
    role!("border_strong", "Strong border", "Selected cards and emphasised outlines.", Text, ui.border_strong),
    role!("primary", "Accent", "The one primary button on a screen.", Accents, ui.primary),
    role!("primary_fg", "Text on accent", "Label of the primary button.", Accents, ui.primary_fg),
    role!("success", "Added / success", "Added lines and passing checks.", Accents, ui.success),
    role!("danger", "Removed / danger", "Removed lines, errors and destructive actions.", Accents, ui.danger),
    role!("warning", "Warning", "Warnings and things to look at.", Accents, ui.warning),
    role!("code.keyword", "Keywords", "if, fn, return, tags.", Code, code.keyword),
    role!("code.string", "Strings", "Quoted text.", Code, code.string),
    role!("code.number", "Numbers", "Numbers, booleans and constants.", Code, code.number),
    role!("code.comment", "Comments", "Comments in code.", Code, code.comment),
    role!("code.type", "Types", "Types, classes and components.", Code, code.type_),
    role!("code.function", "Functions", "Function and method names.", Code, code.function),
    role!("code.property", "Properties", "Object keys and fields.", Code, code.property),
    role!("code.punctuation", "Punctuation", "Brackets, commas and semicolons.", Code, code.punctuation),
    role!("code.operator", "Operators", "+, =, => and friends.", Code, code.operator),
    role!("code.variable", "Variables", "Names and parameters.", Code, code.variable),
    role!("code.regex", "Regular expressions", "Regex literals.", Code, code.regex),
    role!("code.attribute", "Attributes", "Markup attributes and CSS classes.", Code, code.attribute),
];

/// The role with file key `key`.
pub fn role(key: &str) -> Option<&'static Role> {
    ROLES.iter().find(|r| r.key == key)
}

/// A theme as text: `key = #RRGGBB` lines under a `name = …` line. This is the format of
/// theme files and of a copied theme, so a theme can be shared by pasting it.
pub fn to_text(t: &Theme) -> String {
    let mut out = String::from("# Slice theme\n");
    out.push_str(&format!("name = {}\n", t.name));
    for r in ROLES {
        out.push_str(&format!("{} = {}\n", r.key, to_hex((r.get)(&t.palette))));
    }
    out
}

/// Reads [`to_text`]'s format. Colours it doesn't set come from Slice Light when its
/// background is light, else from Slice Dark; unknown keys are skipped. The id is
/// left empty for the caller to give.
pub fn from_text(text: &str) -> Result<Theme, String> {
    let mut name = None;
    let mut colours = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("Line {} isn't `key = value`", n + 1));
        };
        let (k, v) = (k.trim(), v.trim().trim_matches('"'));
        if k == "name" {
            name = Some(v.to_owned());
        } else if let Some(r) = role(k) {
            let c = parse_hex(v).ok_or_else(|| format!("{} isn't a colour like #1E1F22 (line {})", v, n + 1))?;
            colours.push((r, c));
        }
    }
    if colours.is_empty() {
        return Err("No theme colours found".into());
    }
    let light_bg = colours.iter().find(|(r, _)| r.key == "bg").is_some_and(|(_, c)| luminance(*c) > 0.5);
    let mut palette = if light_bg { slice_light() } else { slice_dark() };
    for (r, c) in colours {
        (r.set)(&mut palette, c);
    }
    let name = name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Imported theme".into());
    Ok(Theme { id: String::new(), name, palette, custom: true })
}

// ---------------------------------------------------------------------------
// The active theme

struct Active {
    palette: Palette,
    kit: Kit,
    generation: u64,
}

thread_local! {
    static ACTIVE: std::cell::RefCell<Active> = std::cell::RefCell::new({
        let palette = slice_dark();
        Active { palette, kit: build_kit(&palette.ui), generation: 0 }
    });
}

/// Makes `palette` the one [`colors`], [`kit`] and [`code`] return. `app::view` calls it
/// at the top of every frame with the chosen theme; it's free when nothing changed.
pub fn apply(palette: &Palette) {
    ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        if a.palette != *palette {
            a.palette = *palette;
            a.kit = build_kit(&palette.ui);
            a.generation += 1;
        }
    });
}

/// Bumped on every theme change, for caches of derived colours (syntax highlighting).
pub fn generation() -> u64 {
    ACTIVE.with(|a| a.borrow().generation)
}

/// Relative luminance of a linear colour (0 to 1).
pub fn luminance(c: Color) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

/// WCAG contrast ratio of `fg` on `bg` (1 to 21).
pub fn contrast(fg: Color, bg: Color) -> f32 {
    let (a, b) = (luminance(fg), luminance(bg));
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

/// Layout constants from the design (1440×900 reference screens).
pub mod size {
    pub const SIDEBAR_W: f32 = 220.0;
    pub const LIST_W: f32 = 320.0;
    pub const TOOLBAR_H: f32 = 52.0;
    pub const ROW_H: f32 = 28.0;
    pub const BUTTON_H: f32 = 32.0;
    pub const RADIUS_SM: f32 = 4.0;
    pub const RADIUS_MD: f32 = 6.0;
    pub const RADIUS_LG: f32 = 8.0;
    /// Header row of a list or detail pane (list headers, file headers): one height so
    /// the rules line up across the split.
    pub const PANE_HEADER_H: f32 = 44.0;
    /// Detail pane gutters (History, Branch, PR, Stashes, Tags…).
    pub const DETAIL_PX: f32 = 32.0;
    pub const DETAIL_PT: f32 = 28.0;
    /// Max reading width of prose in a detail pane.
    pub const READING_W: f32 = 760.0;
}

/// Type scale from the design. Weights are CSS weights.
///
/// | Role       | Size/LH | Weight | Notes                 |
/// |------------|---------|--------|-----------------------|
/// | TITLE      | 20/28   | 600    | detail headings       |
/// | ROW_TITLE  | 15/22   | 600    |                       |
/// | BODY       | 14/22   | 400    | fg_muted              |
/// | LABEL      | 13/20   | 400    | 500 when active       |
/// | COUNT      | 12/17   | 400    | tabular nums          |
/// | EYEBROW    | 11/16   | 500    | UPPERCASE, +0.08em    |
/// | META       | 11/16   | 400    | fg_muted              |
/// | MONO       | 12/22   | 400    | SHAs, paths, code     |
pub mod ty {
    use super::*;

    pub const TITLE: TextStyle = TextStyle::new(20.0, 600.0).lh(28.0).tracking(-0.2);
    pub const ROW_TITLE: TextStyle = TextStyle::new(15.0, 600.0).lh(22.0).tracking(-0.15);
    pub const BODY: TextStyle = TextStyle::new(14.0, 400.0).lh(22.0);
    pub const LABEL: TextStyle = TextStyle::new(13.0, 400.0).lh(20.0);
    pub const LABEL_MEDIUM: TextStyle = TextStyle::new(13.0, 500.0).lh(20.0);
    pub const LABEL_SEMIBOLD: TextStyle = TextStyle::new(13.0, 600.0).lh(20.0);
    pub const COUNT: TextStyle = TextStyle::new(12.0, 400.0).lh(17.0).features("'tnum' 1");
    pub const EYEBROW: TextStyle = TextStyle::new(11.0, 500.0).lh(16.0).tracking(0.88);
    pub const META: TextStyle = TextStyle::new(11.0, 400.0).lh(16.0).tracking(0.11);
    pub const MONO: TextStyle = TextStyle::new(12.0, 400.0).lh(22.0).family(Family::Mono);

    /// Hero headings: idle review, done screens, Welcome.
    pub const DISPLAY: TextStyle = TextStyle::new(28.0, 600.0).lh(34.0).tracking(-0.6);
    /// A page's own H1 (the guide title).
    pub const H1: TextStyle = TextStyle::new(24.0, 600.0).lh(30.0).tracking(-0.4);
    /// Section / chapter headings inside a page.
    pub const H2: TextStyle = TextStyle::new(17.0, 600.0).lh(24.0).tracking(-0.2);
    /// A question the reviewer answers (quiz, checks, prompts).
    pub const QUESTION: TextStyle = TextStyle::new(15.0, 500.0).lh(22.0).tracking(-0.1);
    /// Mono at meta size: SHAs, stash ids, log lines, line refs.
    pub const META_MONO: TextStyle = TextStyle::new(11.0, 400.0).lh(16.0).family(Family::Mono);
    /// Mono at label size: paths and refs in rows.
    pub const LABEL_MONO: TextStyle = TextStyle::new(12.0, 400.0).lh(18.0).family(Family::Mono);
    /// Branch / tag names as a detail title.
    pub const TITLE_MONO: TextStyle = TextStyle::new(20.0, 500.0).lh(28.0).family(Family::Mono).tracking(-0.2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_rejects_junk() {
        for h in ["#18191B", "#FFFFFF", "#000000", "#5B8CFF"] {
            assert_eq!(to_hex(parse_hex(h).unwrap()), h);
        }
        assert_eq!(to_hex(parse_hex("fff").unwrap()), "#FFFFFF");
        assert!(parse_hex("#12345").is_none());
        assert!(parse_hex("#GGGGGG").is_none());
    }

    #[test]
    fn a_theme_survives_text() {
        for t in presets() {
            let back = from_text(&to_text(t)).expect("parses");
            assert_eq!(back.name, t.name);
            for r in ROLES {
                assert_eq!(to_hex((r.get)(&back.palette)), to_hex((r.get)(&t.palette)), "{} of {}", r.key, t.name);
            }
        }
    }

    #[test]
    fn partial_themes_fill_in_from_the_matching_stock_theme() {
        let t = from_text("name = Paper\nbg = #FFFFFF\nprimary = #00AA55\nnonsense = 1\n").unwrap();
        assert_eq!(t.name, "Paper");
        assert_eq!(to_hex(t.palette.ui.primary), "#00AA55");
        assert_eq!(t.palette.ui.fg, slice_light().ui.fg, "light background: light defaults");
        assert!(from_text("hello").is_err());
        assert!(from_text("bg = red").is_err());
        assert!(from_text("# only a comment").is_err());
    }

    #[test]
    fn jade_coast_actions_and_status_labels_are_readable() {
        for palette in [slice_dark(), slice_light()] {
            let p = palette.ui;
            assert!(contrast(p.primary_fg, p.primary) >= 4.5);
            let selected = tint(p.surface, p.primary, 0.16);
            assert!(contrast(tint(p.primary, p.fg, 0.30), selected) >= 3.0);
            for bg in [p.bg, p.pane, p.surface] {
                for fg in [p.primary, p.warning, p.danger, p.success, p.fg_muted] {
                    let ratio = contrast(fg, bg);
                    assert!(ratio >= 4.5, "{} on {} = {ratio:.2}", to_hex(fg), to_hex(bg));
                }
            }
        }
    }

    #[test]
    fn every_preset_is_readable() {
        for t in presets() {
            let p = t.palette.ui;
            for (what, fg, bg, min) in [
                ("text on bg", p.fg, p.bg, 7.0),
                ("text on surface", p.fg, p.surface, 7.0),
                ("secondary text on bg", p.fg_muted, p.bg, 4.5),
                ("faint text on bg", p.fg_faint, p.bg, 3.0),
                ("text on accent", p.primary_fg, p.primary, 3.0),
            ] {
                let c = contrast(fg, bg);
                assert!(c >= min, "{}: {what} is {c:.2}, under {min}", t.name);
            }
            let k = t.palette.code;
            for (what, c) in [("keyword", k.keyword), ("string", k.string), ("comment", k.comment), ("function", k.function)] {
                let r = contrast(c, p.bg);
                assert!(r >= 4.5, "{}: code {what} is {r:.2}", t.name);
            }
        }
    }

    #[test]
    fn applying_a_theme_changes_every_reader() {
        let before = generation();
        let light = preset("slice-light").unwrap().palette;
        apply(&light);
        assert_eq!(colors(), light.ui);
        assert_eq!(code(), light.code);
        assert_eq!(kit().c.page, light.ui.bg);
        assert!(generation() > before);
        let g = generation();
        apply(&light);
        assert_eq!(generation(), g, "same theme: nothing rebuilt");
        apply(&presets()[0].palette);
    }

    #[test]
    fn the_kit_draws_controls_and_status_from_the_palette() {
        for p in [slice_dark(), slice_light()] {
            let m = p.ui;
            let k = build_kit(&m);
            assert_eq!(k.c.bg_button_neutral, m.raised);
            assert_eq!(k.c.surface_disabled, m.surface);
            assert_eq!(k.c.border_disabled, m.border);
            let cb = k.metrics.checkbox.expect("checkbox colours pinned");
            assert_eq!((cb.fill, cb.border, cb.mark), (m.fg, m.fg, m.bg));
            assert_eq!(k.c.layer_04, m.border_strong);
            assert_eq!(k.c.knob, if p.is_light() { m.raised } else { m.fg });
            for (role, tone) in [(&k.c.success, m.success), (&k.c.warning, m.warning), (&k.c.danger, m.danger)] {
                assert_eq!((role.fg, role.icon), (tone, tone));
                assert_eq!(role.bg, tint(m.surface, tone, 0.12));
                assert_eq!(role.border, tint(m.surface, tone, 0.35));
            }
            assert_eq!(k.c.border_active, m.fg_faint);
        }
    }

    #[test]
    fn saved_theme_ids_resolve_to_slice_presets() {
        assert_eq!(preset("slice-dark").unwrap().name, "Slice Dark");
        assert_eq!(preset("slice-light").unwrap().name, "Slice Light");
    }

    #[test]
    fn custom_ids_never_shadow_presets() {
        assert_eq!(store::unique_id("Slice Dark", &[]), "slice-dark-2");
        assert_eq!(store::unique_id("My Theme!", &["my-theme"]), "my-theme-2");
        assert_eq!(store::unique_id("   ", &[]), "theme");
    }
}
