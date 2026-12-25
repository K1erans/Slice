//! What a run did, drawn the same for a first wiki and for an update: rows in a card, the sentences the checks took
//! out, and amounts in short.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};
use slice_core::wiki::PageId;
use slice_core::wiki::text as wiki_text;
use slice_core::wiki::write::{Removed, RemovedWhy};

use super::find;
use super::markup::{self, Links};
use super::sources::follow;
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};

/// The bordered card rows sit in, a hairline between each.
pub fn card(key: &str, rows: impl IntoIterator<Item = El>) -> El {
    let m = colors();
    let mut c = col()
        .key(key.to_owned())
        .w_full()
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_LG);
    for (i, r) in rows.into_iter().enumerate() {
        c = c.child(if i == 0 {
            r
        } else {
            r.border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        });
    }
    c
}

/// A section's title and what it holds.
pub fn section_head(title: &str, hint: &str) -> El {
    let m = colors();
    col()
        .w_full()
        .gap(2.0)
        .child(
            text(title.to_owned())
                .font(ty::H2)
                .color(m.fg)
                .role("heading"),
        )
        .child(
            text(hint.to_owned())
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        )
}

/// A sentence the checks took out of page `page`, in full, with why and a way to copy it. `key` is the row's.
pub fn removed_row(s: &State, key: &str, page: PageId, r: &Removed, k: &Kit) -> El {
    let m = colors();
    let why = match r.why {
        RemovedWhy::ReasonNotStated => "It gives a reason that nothing in the repository states.",
        RemovedWhy::QuoteNotFound => "Slice couldn't find the words its source was said to have.",
        RemovedWhy::SourceGone => "The lines it cited don't exist.",
    };
    let exists = |name: &str| find(s, name).is_some();
    let page = s.autowiki.page(page);
    // A person gets the markers whose sources the page still has.
    let sentence = wiki_text::map_markers(&r.sentence, |id| {
        page.is_some_and(|p| p.sources.contains_key(id))
            .then(|| id.to_owned())
    });
    let links = Links {
        exists: &exists,
        cites: &markup::Cites::default(),
        on_link: follow,
    };
    let mut words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(markup::rich(
            &markup::inline(&wiki_text::plain(&r.sentence)),
            ty::LABEL,
            m.fg,
            links,
        ));
    if !r.instead.is_empty() {
        let instead = markup::inline(&wiki_text::plain(&r.instead)).text;
        words = words.child(
            text(format!("Now reads: {instead}"))
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap()
                .selectable(true),
        );
    }
    words = words.child(text(why).font(ty::META).color(m.fg_muted).wrap());
    row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(12.0)
        .items_start()
        .child(words)
        .child(
            Button::new("Copy")
                .icon(&icons::COPY)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.copy(sentence.clone());
                    s.toast("Copied the sentence", false, tx);
                })
                .build(k)
                .key(format!("{key}/copy")),
        )
}

/// What a job does now, from its tool's own line: "Read: src/a.ts" is "Reading src/a.ts".
pub fn doing(step: &str) -> String {
    let (tool, what) = step.split_once(": ").unwrap_or((step, ""));
    let verb = match tool {
        "" => return "Starting".to_owned(),
        "Read" => "Reading",
        "Grep" | "Search" => "Searching for",
        "Glob" | "List" => "Looking through",
        "Bash" => "Running",
        "Edit" => "Writing",
        _ => return step.to_owned(),
    };
    match what {
        "" => verb.split(' ').next().unwrap_or(verb).to_owned(),
        what => format!("{verb} {what}"),
    }
}

/// "840", "12k", "1.4M".
pub fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..999_500 => format!("{}k", (n + 500) / 1_000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// "42 s", "3 min", "1 h 5 min".
pub fn duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3_570 => format!("{} min", (secs + 30) / 60),
        _ => {
            let min = (secs + 30) / 60;
            format!("{} h {} min", min / 60, min % 60)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tools_line_reads_as_words() {
        let said = [
            "Read: a: b.ts",
            "Grep: retries",
            "Glob: src/**",
            "Bash",
            "",
            "Checking the text",
        ];
        assert_eq!(
            said.map(doing),
            [
                "Reading a: b.ts",
                "Searching for retries",
                "Looking through src/**",
                "Running",
                "Starting",
                "Checking the text"
            ]
        );
    }

    #[test]
    fn amounts_read_short() {
        assert_eq!(
            [0, 999, 1_499, 84_500, 999_499, 999_500, 1_440_000].map(tokens),
            ["0", "999", "1k", "85k", "999k", "1.0M", "1.4M"]
        );
        assert_eq!(
            [0, 59, 60, 89, 3_569, 3_570, 3_900].map(duration),
            [
                "0 s",
                "59 s",
                "1 min",
                "1 min",
                "59 min",
                "1 h 0 min",
                "1 h 5 min"
            ]
        );
    }
}
