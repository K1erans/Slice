//! The one comment card and the one composer of the review: line, range,
//! chapter and global comments all use these ("Comment cards (line, chapter,
//! global): one look", guided-review `styles.css`).
//!
//! A composer never loses what was typed into it: Esc and Cancel put the text
//! aside and the same composer opens with it again, and closing one hands
//! focus back to the control that opened it (`review::drafts`).

use rune::{El, Key, KeyEvent, TextEdit, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Keybind, Kit, SegmentedControl, TextArea};

use super::kinds;
use crate::guide::{PostMark, Severity};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::views::review::dialogs::posted::{self, CardMark};
use crate::views::review::dialogs::send;
use crate::views::review::drafts::{self, Which};
use crate::views::review::whiteboard::atoms::stripe_box;

/// Blocking / Should fix / Nit.
pub fn severity_badge(sev: Severity, k: &Kit) -> El {
    let variant = match sev {
        Severity::Blocking => BadgeVariant::Danger,
        Severity::ShouldFix => BadgeVariant::Warning,
        Severity::Nit => BadgeVariant::Subtle,
    };
    Badge::new(sev.label()).variant(variant).build(k)
}

/// The stripe of a saved comment: only Blocking gets a coloured edge. Should
/// fix is the default severity, so it reads as a plain comment, not a warning.
fn stripe(sev: Severity) -> Option<rune::Color> {
    (sev == Severity::Blocking).then(|| colors().danger)
}

/// The Blocking | Should fix | Nit segmented control of a composer.
pub fn severity_picker(key: &str, current: Severity, set: fn(&mut State, Severity), k: &Kit) -> El {
    let idx = Severity::ALL.iter().position(|v| *v == current).unwrap_or(1);
    let labels: Vec<&str> = Severity::ALL.iter().map(|v| v.label()).collect();
    SegmentedControl::new(&labels, Some(idx))
        .label("How much it matters")
        .fit()
        .on_pick(move |s: &mut State, i: usize, _tx: &mut Tx| set(s, Severity::ALL[i]))
        .build(k)
        .key(key.to_owned())
}

/// A posted comment's mark among its card's tags: "✓ Posted" while it reads
/// here as it does on the pull request, "Edited since posting" once it was
/// changed (the next post sends the edit as an update, not a second comment).
/// Keyed `{key}/posted` or `{key}/edited`.
fn post_marker(key: &str, mark: &CardMark) -> El {
    let m = colors();
    let tag = row().gap(4.0).items_center();
    match mark.mark {
        PostMark::Edited => tag
            .key(format!("{key}/edited"))
            .help(format!("Posted {}, and edited here since. The next post sends the edit as an update to it.", mark.age))
            .child(rune::el().size(6.0, 6.0).radius(3.0).fill(m.warning))
            .child(text("Edited since posting").font(ty::META).color(m.fg).nowrap()),
        _ => tag
            .key(format!("{key}/posted"))
            .help(format!("Posted to the pull request {}. A follow-up doesn't send it again.", mark.age))
            .child(rune::icon(&icons::CHECK, 12.0).color(m.success))
            .child(text("Posted").font(ty::META).color(m.fg_muted).nowrap()),
    }
}

/// A saved comment: its severity when it isn't the default (plus `extra`
/// tags), whether it is already on the pull request ([`post_marker`]), the
/// text, Edit / Delete. `key` gets `/edit` and `/delete` for its buttons.
pub fn comment_card(
    key: String,
    sev: Severity,
    body: &str,
    extra: Vec<El>,
    on_edit: impl Fn(&mut State) + 'static,
    on_delete: impl Fn(&mut State) + 'static,
    k: &Kit,
) -> El {
    let m = colors();
    let mut tags = row().gap(8.0).items_center();
    let mut any = false;
    if sev != Severity::ShouldFix {
        tags = tags.child(severity_badge(sev, k));
        any = true;
    }
    for e in extra {
        tags = tags.child(e);
        any = true;
    }
    // Set for the frame by `review::view`, since the card is drawn without the state.
    let mark = posted::card_mark(&key);
    if let Some(mark) = &mark {
        tags = tags.child(post_marker(&key, mark));
        any = true;
    }
    let mut delete = Button::new("Delete").variant(ButtonVariant::Ghost).control_size(ControlSize::Small).on_press(on_delete);
    if mark.is_some() {
        delete = delete.help("Removes it from this review. It stays on the pull request.");
    }
    let mut content = col().min_w(0.0).gap(4.0).pl(12.0).pr(8.0).pt(8.0).pb(4.0);
    if any {
        content = content.child(tags);
    }
    let content = content.child(kinds::inline(body, ty::LABEL, m.fg)).child(
        row()
            .w_full()
            .justify_end()
            .gap(4.0)
            .children(send_chapter(&key, k))
            .child(
                Button::new("Edit")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(on_edit)
                    .build(k)
                    .key(format!("{key}/edit")),
            )
            .child(delete.build(k).key(format!("{key}/delete"))),
    );
    stripe_box(stripe(sev), m.surface, size::RADIUS_MD, content).key(key)
}

/// "Send to…" on a chapter comment of a real review: the chapter's comments, to a connector.
fn send_chapter(key: &str, k: &Kit) -> Option<El> {
    let id: u64 = key.strip_prefix("review/sc/")?.parse().ok()?;
    send::sendable().then(|| {
        Button::new("Send chapter…")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .help("Send this chapter's comments to one of your connectors")
            .on_press(move |s: &mut State| send::send_chapter_of(s, id))
            .build(k)
            .key(format!("{key}/send"))
    })
}

// ---------------------------------------------------------------------------
// Composer

/// What a composer edits and what its buttons do. Its parts are keyed
/// `{key}/input`, `{key}/severity`, `{key}/cancel` and `{key}/save`.
pub struct ComposerSpec {
    pub key: String,
    pub placeholder: &'static str,
    pub label: String,
    pub editing: bool,
    /// What it's on: "Line 30", "Chapter 02", "Whole change"…
    pub context: Vec<El>,
    pub edit: fn(&mut State) -> &mut TextEdit,
    pub set_severity: fn(&mut State, Severity),
    pub save: fn(&mut State),
    pub cancel: fn(&mut State),
}

/// A context tag for [`ComposerSpec::context`]: a quiet badge, in mono for a ref with a
/// number ("Line 30", "Chapter 02") and in sans for words ("Whole change").
pub fn context_tag(label: impl Into<String>, k: &Kit) -> El {
    let label = label.into();
    let is_ref = label.chars().any(|c| c.is_ascii_digit());
    let badge = Badge::new(label).variant(BadgeVariant::Subtle);
    if is_ref { badge.mono() } else { badge }.build(k)
}

/// Cancel: keep the draft, close, focus the opener.
fn cancel_composer(s: &mut State, which: Option<Which>, cancel: fn(&mut State), tx: &mut Tx) {
    let back = which.and_then(|w| drafts::opener(s, w));
    if let Some(w) = which {
        drafts::keep(s, w);
    }
    cancel(s);
    drafts::closed(s, back, tx);
}

/// Save: the comment is written, so nothing is kept for this composer any more.
fn save_composer(s: &mut State, which: Option<Which>, edit: fn(&mut State) -> &mut TextEdit, save: fn(&mut State), tx: &mut Tx) {
    if edit(s).text.trim().is_empty() {
        return;
    }
    let back = which.and_then(|w| drafts::opener(s, w));
    if let Some(w) = which {
        drafts::forget(s, w);
    }
    save(s);
    if which.is_none_or(|w| !w.is_open(s)) {
        if let Some(key) = back {
            let ring = tx.by_keys();
            tx.focus(key, ring);
        }
    }
}

pub fn composer(edit: &TextEdit, severity: Severity, c: ComposerSpec, k: &Kit) -> El {
    let m = colors();
    let (save, cancel, field) = (c.save, c.cancel, c.edit);
    let which = Which::of_key(&c.key);
    let input = TextArea::new(edit)
        .placeholder(c.placeholder)
        .label(c.label.clone())
        .width(None)
        .auto_grow(3, 10)
        .return_inserts_newline(true)
        .on_edit(c.edit)
        .on_submit(move |s: &mut State, tx: &mut Tx| save_composer(s, which, field, save, tx))
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                cancel_composer(s, which, cancel, tx);
                true
            } else {
                false
            }
        })
        .build(k)
        .key(format!("{}/input", c.key));
    let mut out = col()
        .key(c.key.clone())
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .padding(12.0)
        .radius(size::RADIUS_MD)
        .border(1.0, m.border_strong)
        .fill(m.surface)
        // A composer that opens empty gets back what it held when it was
        // cancelled, and wherever it opens it comes into view, buttons and all
        // (under a line near the foot of the pane it would open below the fold).
        .on_mount({
            let key = c.key.clone();
            move |s: &mut State, tx: &mut Tx| {
                if let Some(w) = which {
                    drafts::restore(s, w);
                }
                tx.scroll_into_view(key.clone());
            }
        });
    if !c.context.is_empty() {
        let mut head = row().w_full().min_w(0.0).gap(8.0).items_center();
        for e in c.context {
            head = head.child(e);
        }
        out = out.child(head);
    }
    // Cancel and Comment are one group: in a narrow column they wrap together,
    // right-aligned under the severity control, never apart.
    let actions = row()
        .key(format!("{}/actions", c.key))
        .grow(1.0)
        .gap(8.0)
        .items_center()
        .justify_end()
        .child(
            row()
                .key(format!("{}/hint", c.key))
                .gap(4.0)
                .items_center()
                .child(Keybind::new(&["Ctrl", "↵"]).build(k))
                .child(text("to save").font(ty::META).color(m.fg_faint).nowrap()),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| cancel_composer(s, which, cancel, tx))
                .build(k)
                .key(format!("{}/cancel", c.key)),
        )
        .child(
            Button::new(if c.editing { "Save" } else { "Comment" })
                .control_size(ControlSize::Small)
                .disabled(edit.text.trim().is_empty())
                .on_press(move |s: &mut State, tx: &mut Tx| save_composer(s, which, field, save, tx))
                .build(k)
                .key(format!("{}/save", c.key)),
        );
    out.child(input).child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .flex_wrap()
            .child(severity_picker(&format!("{}/severity", c.key), severity, c.set_severity, k))
            .child(actions),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_blocking_gets_a_coloured_edge() {
        assert_eq!(stripe(Severity::Blocking), Some(colors().danger));
        assert_eq!(stripe(Severity::ShouldFix), None, "the default severity reads as a plain comment");
        assert_eq!(stripe(Severity::Nit), None);
    }
}

