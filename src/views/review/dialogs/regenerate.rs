//! "Regenerate the guide" (App.tsx `RegenerateDialog`): instructions, then
//! the guide is written again for the same target. Comments stay; chapter
//! ticks and quiz answers start over.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, TextArea};

use super::Open;
use crate::icons;
use crate::state::*;
use crate::theme::{primary_kit, colors, ty};

/// Standing instructions cap (same as Settings → Guided review).
pub const MAX_INSTRUCTIONS: usize = 12_000;

/// "12,000".
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "Regenerate guide": keep the instructions and the comments, drop the
/// guide, and write it again (the shell's `review::regenerate`).
pub(super) fn confirm(s: &mut State, tx: &mut Tx) {
    let instructions: String = s.review_ui.dialogs.instructions.text.chars().take(MAX_INSTRUCTIONS).collect();
    s.review_ui.dialogs.open = Open::None;
    if let Some(x) = s.review_ui.real.as_mut() {
        x.instructions = Some(instructions.clone());
    }
    let Some(r) = s.review.as_mut() else { return };
    r.instructions = instructions;
    crate::views::review::regenerate(s, tx);
}

pub(super) fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let m = colors();
    let ui = &s.review_ui.dialogs;
    let len = ui.instructions.text.chars().count();

    let body = col()
        .w_full()
        .gap(8.0)
        .child(text("Instructions").font(ty::LABEL_MEDIUM).color(m.fg))
        .child(
            TextArea::new(&ui.instructions)
                .label("Instructions")
                .placeholder("Call the new module the ledger. Put the migration first.")
                .width(None)
                .rows(4)
                .max_len(MAX_INSTRUCTIONS)
                .return_inserts_newline(true)
                .autofocus()
                .on_edit(|s: &mut State| &mut s.review_ui.dialogs.instructions)
                .build(k)
                .key("review/regenerate/instructions"),
        )
        .child(
            row().w_full().child(spacer()).child(
                text(format!("{} / {}", thousands(len), thousands(MAX_INSTRUCTIONS)))
                    .font(ty::COUNT)
                    .color(if len >= MAX_INSTRUCTIONS { m.warning } else { m.fg_faint })
                    .key("review/regenerate/count"),
            ),
        );

    let footer = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(super::close)
                .build(k)
                .key("review/regenerate/cancel"),
        )
        .child(
            Button::new("Regenerate guide")
                .variant(ButtonVariant::Contrast)
                .icon(&icons::REFRESH_CW)
                .on_press(confirm)
                .build(&primary_kit(k))
                .key("review/regenerate/confirm"),
        );

    Dialog::new("review/regenerate", "Regenerate the guide")
        .description("Claude writes the chapters again. Your comments stay; chapter ticks and Defend-it answers start over. Instructions are optional: names to use, what to stress, what goes first.")
        .width(540.0)
        .fit()
        .body_padded(true)
        .open(true)
        .on_close(super::close)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    #[test]
    fn thousands_separator() {
        assert_eq!(super::thousands(12_000), "12,000");
        assert_eq!(super::thousands(57), "57");
        assert_eq!(super::thousands(1_234_567), "1,234,567");
    }
}
