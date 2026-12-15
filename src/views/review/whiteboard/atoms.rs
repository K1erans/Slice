//! Small building blocks shared by the whiteboard and the deep read: inline
//! markdown (`code` spans), ref chips, provenance pills, labels, icons and the
//! deterministic option shuffle.
//!
//! OWNER: whiteboard/deep-read agent.

use rune::{Color, El, Icon, Span, Tx, el, rich, row, text, tok::TextStyle};
use rune_kit::{Badge, BadgeVariant, Kit};

use crate::guide::{CodeRef, Provenance};
use crate::state::*;
use crate::theme::{colors, size, tint, ty};

// ---------------------------------------------------------------------------
// Icons (Lucide 0.460.0, same shape as `icons.rs`)

pub static SWORDS: Icon = Icon { name: "slice-wb-swords", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><polyline points="14.5 17.5 3 6 3 3 6 3 17.5 14.5" /> <line x1="13" x2="19" y1="19" y2="13" /> <line x1="16" x2="20" y1="16" y2="20" /> <line x1="19" x2="21" y1="21" y2="19" /> <polyline points="14.5 6.5 18 3 21 3 21 6 17.5 9.5" /> <line x1="5" x2="9" y1="14" y2="18" /> <line x1="7" x2="4" y1="17" y2="20" /> <line x1="3" x2="5" y1="19" y2="21" /></g>"# };
pub static PRESENTATION: Icon = Icon { name: "slice-wb-presentation", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M2 3h20" /> <path d="M21 3v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V3" /> <path d="m7 21 5-5 5 5" /></g>"# };
pub static FOOTPRINTS: Icon = Icon { name: "slice-wb-footprints", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M4 16v-2.38C4 11.5 2.97 10.5 3 8c.03-2.72 1.49-6 4.5-6C9.37 2 10 3.8 10 5.5c0 3.11-2 5.66-2 8.68V16a2 2 0 1 1-4 0Z" /> <path d="M20 20v-2.38c0-2.12 1.03-3.12 1-5.62-.03-2.72-1.49-6-4.5-6C14.63 6 14 7.8 14 9.5c0 3.11 2 5.66 2 8.68V20a2 2 0 1 0 4 0Z" /> <path d="M16 17h4" /> <path d="M4 13h4" /></g>"# };
pub static PEN_LINE: Icon = Icon { name: "slice-wb-pen-line", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9" /> <path d="M16.376 3.622a1 1 0 0 1 3.002 3.002L7.368 18.635a2 2 0 0 1-.855.506l-2.872.838a.5.5 0 0 1-.62-.62l.838-2.872a2 2 0 0 1 .506-.854z" /></g>"# };
pub static SHIELD_CHECK: Icon = Icon { name: "slice-wb-shield-check", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" /> <path d="m9 12 2 2 4-4" /></g>"# };
pub static TRIANGLE_ALERT: Icon = Icon { name: "slice-wb-triangle-alert", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" /> <path d="M12 9v4" /> <path d="M12 17h.01" /></g>"# };

// ---------------------------------------------------------------------------
// Type (theme tokens; kept as names so the panels read the same)

/// Body copy inside the panels.
pub const PROSE: TextStyle = ty::BODY;
/// Secondary copy.
pub const SMALL: TextStyle = ty::LABEL;
/// A question.
pub const QUESTION: TextStyle = ty::QUESTION;

// ---------------------------------------------------------------------------
// Inline markdown

/// Text built from segments, each parsed as inline markdown by the review's one
/// parser ([`crate::views::review::chapters::kinds::push_inline`]). Wraps at its width.
#[derive(Default)]
pub struct Rich {
    content: String,
    spans: Vec<Span>,
    size: f32,
}

impl Rich {
    pub fn new() -> Self {
        Self { size: 13.0, ..Self::default() }
    }

    /// Append `src` in `color` (weight 400 unless `weight`).
    pub fn push(mut self, src: &str, color: Color, weight: Option<f32>) -> Self {
        super::super::chapters::kinds::push_inline(&mut self.content, &mut self.spans, src, self.size, color, weight);
        self
    }

    pub fn build(self, font: TextStyle) -> El {
        rich(self.content, self.spans).font(font).min_w(0.0)
    }
}

/// One paragraph of inline markdown in one colour.
pub fn md(src: &str, font: TextStyle, color: Color) -> El {
    Rich::new().push(src, color, None).build(font)
}

// ---------------------------------------------------------------------------
// Atoms

/// Small uppercase section label (`wb-label`).
pub fn label(s: &str) -> El {
    crate::ui::eyebrow(s)
}

/// Make a hand-rolled pressable reachable by keyboard: Tab focus, the kit's focus
/// ring (inset, so clipping parents don't cut it), Space and Return press it.
pub fn keyable(e: El, k: &Kit) -> El {
    k.focus_ring(e.focusable(true).press_on_return(), 2.0, -2.0)
}

/// [`keyable`] plus the standard hover / press fills.
pub fn pressable(e: El, k: &Kit) -> El {
    let m = colors();
    keyable(e.hover_fill(m.hover).press_fill(m.muted), k)
}

/// A framed box with a neutral border and an optional 2pt semantic stripe on its
/// left edge (the source's `box-shadow: inset 2px 0 0`), in place of a coloured border.
pub fn stripe_box(stripe: Option<Color>, fill: Color, radius: f32, body: El) -> El {
    let m = colors();
    let mut r = row()
        .w_full()
        .min_w(0.0)
        .items_stretch()
        .radius(radius)
        .border(1.0, m.border)
        .border_layout()
        .fill(fill)
        .clip_rounded(radius);
    if let Some(c) = stripe {
        r = r.child(el().w(2.0).fill(c));
    }
    r.child(body.grow(1.0).min_w(0.0))
}

/// A 6pt bullet dot; warning-tinted when `warn`.
pub fn dot(warn: bool) -> El {
    let m = colors();
    row().h(20.0).w(6.0).center().child(el().size(5.0, 5.0).radius(2.5).fill(if warn { m.warning } else { m.fg_faint }))
}

/// `client.ts:29–31`: file name and lines, as the web shows them.
pub fn short_ref(r: &CodeRef) -> String {
    let name = r.file.rsplit('/').next().unwrap_or(&r.file);
    if r.end > r.start { format!("{name}:{}–{}", r.start, r.end) } else { format!("{name}:{}", r.start) }
}

/// One clickable chip; `on` runs on press.
pub fn chip(key: String, label: String, help: String, on: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let m = colors();
    row()
        .key(key)
        .role("button")
        .label(format!("Open {help}"))
        .help(help)
        .h(20.0)
        .px(6.0)
        .radius(size::RADIUS_SM)
        .fill(m.muted)
        .hover_fill(m.border)
        .press_fill(m.border_strong)
        .center_y()
        .child(text(label).font(ty::META_MONO).color(m.fg_muted))
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 1.0, ring_color())
        .on_press(on)
}

/// The kit's focus-ring colour, for atoms that don't take a `Kit`.
pub fn ring_color() -> Color {
    // Ink focus rings (`PaletteFocus::Ink`): the theme's text colour.
    crate::theme::colors().fg
}

/// Ref chips (file:start–end). Each one calls [`super::reveal`].
/// `key` must be unique on screen.
pub fn ref_chips(key: &str, refs: &[CodeRef]) -> El {
    let m = colors();
    if refs.is_empty() {
        return text("no code linked").font(ty::META).color(m.fg_faint);
    }
    let mut r = row().gap(4.0).flex_wrap().min_w(0.0);
    for (n, cr) in refs.iter().enumerate() {
        let c = cr.clone();
        r = r.child(chip(format!("{key}/ref/{n}"), short_ref(cr), cr.label(), move |s: &mut State, tx: &mut Tx| {
            super::reveal(s, &c, tx)
        }));
    }
    r
}

/// Provenance hint, from the web's PROVENANCE table.
pub fn provenance_hint(p: Provenance) -> &'static str {
    match p {
        Provenance::Stated => "Asked for in the PR, an issue, a commit message or the instructions.",
        Provenance::Inferred => "Nobody asked, but the existing code or a constraint made it the clear choice.",
        Provenance::Default => "Nothing specified it and nothing forced it: the author’s or agent’s habitual pick. Check these first.",
        Provenance::Guess => "The code itself looks unsure here.",
    }
}

/// Default and guess decisions were nobody's explicit call.
pub fn flagged(p: Provenance) -> bool {
    matches!(p, Provenance::Default | Provenance::Guess)
}

/// Stated / Inferred / Default / Guess badge.
pub fn pill(p: Provenance, k: &Kit) -> El {
    let variant = match p {
        Provenance::Stated => BadgeVariant::Success,
        Provenance::Inferred => BadgeVariant::Neutral,
        Provenance::Default => BadgeVariant::Warning,
        Provenance::Guess => BadgeVariant::Warning,
    };
    let b = Badge::new(p.label()).variant(variant);
    let b = if variant == BadgeVariant::Neutral { b.high_contrast() } else { b };
    row().child(b.build(k)).help(provenance_hint(p))
}

/// The web's `shuffledOrder`: a stable per-question order of the options
/// (FNV-1a over UTF-16 units, then an LCG Fisher–Yates), so the answer isn't
/// always first.
pub fn shuffled_order(question: &str, count: usize) -> Vec<usize> {
    let mut seed: u32 = 2166136261;
    for unit in question.encode_utf16() {
        seed = (seed ^ unit as u32).wrapping_mul(16777619);
    }
    let mut order: Vec<usize> = (0..count).collect();
    for i in (1..count).rev() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let j = (seed % (i as u32 + 1)) as usize;
        order.swap(i, j);
    }
    order
}

/// One multiple-choice option row: graded colours once `answered`.
pub fn option_row(
    key: String,
    label_text: &str,
    is_answer: bool,
    is_chosen: bool,
    answered: bool,
    font: TextStyle,
    on: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let m = colors();
    let (border, fill, mark) = if !answered {
        (m.border, None, None)
    } else if is_answer {
        (tint(m.border, m.success, 0.5), Some(tint(m.surface, m.success, 0.08)), Some((&crate::icons::CHECK, m.success)))
    } else if is_chosen {
        (tint(m.border, m.danger, 0.5), Some(tint(m.surface, m.danger, 0.08)), Some((&crate::icons::X, m.danger)))
    } else {
        (m.border, None, None)
    };
    let mark_el = {
        let ring = row().size(16.0, 16.0).radius(8.0).center();
        match mark {
            Some((i, c)) => ring.fill(tint(m.surface, c, 0.18)).child(rune::icon(i, 11.0).color(c)),
            None => ring.border(1.0, m.border_strong),
        }
    };
    let mut r = row()
        .key(key)
        .role("radio")
        .label(label_text.to_owned())
        .w_full()
        .items_start()
        .gap(12.0)
        .px(12.0)
        .py(6.0)
        .radius(size::RADIUS_MD)
        .border(1.0, border)
        .child(row().h(font.line_px().max(16.0)).center().child(mark_el))
        .child(md(label_text, font, m.fg).grow(1.0).shrink());
    if let Some(f) = fill {
        r = r.fill(f);
    }
    if answered {
        if !is_answer && !is_chosen {
            r = r.opacity(0.55);
        }
        r
    } else {
        r.hover_fill(m.hover)
            .press_fill(m.muted)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, -2.0, ring_color())
            .on_press(on)
    }
}
