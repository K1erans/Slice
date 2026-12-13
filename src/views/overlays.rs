//! Window-level overlays: the toast stack (owned by the toolbar area).

use rune::El;
use rune_kit::{Kit, Toast, ToastRegion};

use crate::icons;
use crate::state::State;
use crate::theme::{colors, size};
use crate::ui;

/// Toast width in points.
const TOAST_W: f32 = 360.0;
/// Gap between the stack and the window's bottom edge.
const INSET_BOTTOM: f32 = 24.0;

/// Bottom-centre toast stack from `s.toasts`, mounted in the overlay layer.
/// Each toast slides in from the bottom edge and fades out when it expires.
pub fn toasts(s: &State, k: &Kit) -> El {
    let m = colors();
    // rune-kit's toast surface is `layer_01`; the design puts toasts on `raised`.
    let mut tk = k.clone();
    tk.c.layer_01 = m.raised;

    let mut region = ToastRegion::new().pin(Some(0.0), None, Some(0.0), Some(INSET_BOTTOM)).gap(8.0);
    for t in &s.toasts {
        let id = t.id;
        let lead = if t.is_error { ui::icon(&icons::CIRCLE_ALERT, m.danger) } else { ui::icon(&icons::CIRCLE_CHECK, m.success) };
        let toast = Toast::new(format!("toasts/{id}"), t.message.clone())
            .lead(lead)
            .wrap_title(true)
            .width(TOAST_W)
            .role(if t.is_error { "alert" } else { "status" })
            .on_close(move |s: &mut State| s.toasts.retain(|t| t.id != id))
            .build(&tk)
            .radius(size::RADIUS_LG)
            .border(1.0, m.border);
        region = region.toast(toast);
    }
    region.build(k).key("toasts").items_center()
}
