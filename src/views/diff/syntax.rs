//! Syntax colours for diffs. A file's language comes from its path; each side is
//! highlighted as one text (the whole file when the diff knows it, else that side's
//! hunk lines in order), so block comments and strings carry across lines, then cut
//! into colour ranges per line number. [`spans`] lays word-change highlights over
//! them.

use std::collections::HashMap;
use std::ops::Range;

use rune::{Color, Span};
use rune_kit::diff::LineKind;
use rune_kit::syntax::{Highlighter, lang_for_path};

use super::model::{LineView, Parsed};

/// The highlighter's language for `path`, or `None` to draw it plain. Lockfiles and
/// `.env` files, which `lang_for_path` doesn't name, get the format they're written in.
pub fn lang_for(path: &str) -> Option<&'static str> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let special = match name {
        "Cargo.lock" | "poetry.lock" | "uv.lock" | "Pipfile.lock" => Some("toml"),
        "yarn.lock" | "pnpm-lock.yaml" => Some("yaml"),
        "package-lock.json" | "composer.lock" | "flake.lock" | "deno.lock" => Some("json"),
        "bun.lock" => Some("jsonc"),
        ".env" => Some("sh"),
        _ if name.starts_with(".env.") => Some("sh"),
        _ => None,
    };
    special.or_else(|| lang_for_path(path)).filter(|l| rune_kit::syntax::known(l))
}

/// Colour ranges per line number, for each side of one file.
pub struct FileSyntax {
    old: HashMap<u32, Vec<(Range<usize>, Color)>>,
    new: HashMap<u32, Vec<(Range<usize>, Color)>>,
}

impl FileSyntax {
    /// The colours of a line: removed lines from the old side, the rest from the new.
    pub fn line(&self, l: &LineView) -> &[(Range<usize>, Color)] {
        let got = match l.kind {
            LineKind::Removed => l.old.and_then(|n| self.old.get(&n)),
            _ => l.new.and_then(|n| self.new.get(&n)),
        };
        got.map_or(&[], Vec::as_slice)
    }
}

/// The file's syntax colours, computed once per parsed diff.
pub fn of(p: &Parsed) -> Option<&FileSyntax> {
    if let Some(cached) = p.syntax.get() {
        if let Some(lang) = lang_for(&p.path) {
            crate::profiler::record_syntax_highlight(&p.path, lang, true, 0.0, 0);
        }
        return cached.as_ref();
    }
    let start = crate::profiler::is_recording().then(std::time::Instant::now);
    let out = p.syntax.get_or_init(|| build(p)).as_ref();
    if let Some(start) = start {
        if let Some(lang) = lang_for(&p.path) {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let lines = p
                .head
                .as_ref()
                .map_or_else(|| p.hunks.iter().map(|h| h.lines.len()).sum(), Vec::len);
            crate::profiler::record_syntax_highlight(&p.path, lang, false, ms, lines);
        }
    }
    out
}

fn build(p: &Parsed) -> Option<FileSyntax> {
    let lang = lang_for(&p.path)?;
    let old = side(p, p.base.as_ref(), |l| if l.kind == LineKind::Added { None } else { l.old });
    let new = side(p, p.head.as_ref(), |l| if l.kind == LineKind::Removed { None } else { l.new });
    Some(FileSyntax { old: highlight(lang, &old), new: highlight(lang, &new) })
}

/// One side's lines by number: the whole file when known, else its hunk lines.
fn side<'a>(p: &'a Parsed, whole: Option<&'a Vec<String>>, pick: fn(&LineView) -> Option<u32>) -> Vec<(u32, &'a str)> {
    match whole {
        Some(lines) => lines.iter().enumerate().map(|(i, t)| (i as u32 + 1, t.as_str())).collect(),
        None => p
            .hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .filter_map(|l| pick(&LineView::from(l)).map(|n| (n, l.text.as_str())))
            .collect(),
    }
}

/// Highlights `lines` as one text and cuts the colours back into lines.
pub fn highlight(lang: &str, lines: &[(u32, &str)]) -> HashMap<u32, Vec<(Range<usize>, Color)>> {
    let mut text = String::new();
    let mut starts = Vec::with_capacity(lines.len());
    for (_, t) in lines {
        starts.push(text.len());
        text.push_str(t);
        text.push('\n');
    }
    let theme = crate::theme::syntax_theme();
    let mut out: HashMap<u32, Vec<(Range<usize>, Color)>> = HashMap::new();
    for (r, paint) in Highlighter::builtin().highlight(Some(lang), &text).iter() {
        let color = theme.paint(*paint);
        // A range may run over several lines (a block comment): cut it at each.
        let mut i = starts.partition_point(|&s| s <= r.start).saturating_sub(1);
        while i < lines.len() && starts[i] < r.end {
            let line_end = starts[i] + lines[i].1.len();
            let (a, b) = (r.start.max(starts[i]), r.end.min(line_end));
            if a < b {
                out.entry(lines[i].0).or_default().push((a - starts[i]..b - starts[i], color));
            }
            i += 1;
        }
    }
    out
}

/// How a line's text is shown: tabs as four spaces, and with "show whitespace" spaces
/// as `·` and tabs as `→`. Returns the text and where each byte of the original
/// (and its end) lands in it.
pub fn display(text: &str, show_ws: bool) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len() + 1);
    for ch in text.chars() {
        let at = out.len();
        for _ in 0..ch.len_utf8() {
            map.push(at);
        }
        match ch {
            '\t' if show_ws => out.push_str("→   "),
            '\t' => out.push_str("    "),
            ' ' if show_ws => out.push('·'),
            c => out.push(c),
        }
    }
    map.push(out.len());
    (out, map)
}

/// A line's spans: syntax colours, then word changes on `word` backgrounds (a
/// background-only span leaves the glyph colour to the syntax span under it).
/// `map` moves byte offsets into the shown text (see [`display`]).
pub fn spans(colors: &[(Range<usize>, Color)], words: &[Range<usize>], word: Option<Color>, map: &[usize]) -> Vec<Span> {
    let at = |i: usize| map.get(i).copied().unwrap_or_else(|| map.last().copied().unwrap_or(0));
    let len = map.len().saturating_sub(1);
    let mut out: Vec<Span> = colors
        .iter()
        .filter(|(r, _)| r.start < r.end && r.end <= len)
        .map(|(r, c)| Span::new(at(r.start), at(r.end)).color(*c))
        .collect();
    if let Some(bg) = word {
        out.extend(words.iter().filter(|r| r.start < r.end && r.end <= len).map(|r| {
            let mut sp = Span::new(at(r.start), at(r.end));
            sp.bg = Some(bg);
            sp
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_come_from_paths() {
        assert_eq!(lang_for("src/ledger/client.ts"), Some("typescript"));
        assert_eq!(lang_for("web/App.tsx"), Some("tsx"));
        assert_eq!(lang_for("scripts/run.js"), Some("javascript"));
        assert_eq!(lang_for("db/migrations/0042_drop_refunds_table.sql"), Some("sql"));
        assert_eq!(lang_for("package.json"), Some("json"));
        assert_eq!(lang_for("src/main.rs"), Some("rust"));
        assert_eq!(lang_for("README.md"), Some("markdown"));
        assert_eq!(lang_for(".github/workflows/ci.yml"), Some("yml"));
        assert_eq!(lang_for("config.yaml"), Some("yaml"));
        assert_eq!(lang_for("Cargo.toml"), Some("toml"));
        // Lockfiles, in the format they're written in.
        assert_eq!(lang_for("package-lock.json"), Some("json"));
        assert_eq!(lang_for("Cargo.lock"), Some("toml"));
        assert_eq!(lang_for("yarn.lock"), Some("yaml"));
        assert_eq!(lang_for("pnpm-lock.yaml"), Some("yaml"));
        assert_eq!(lang_for(".env.example"), Some("sh"));
        // Unknown: plain.
        assert_eq!(lang_for("LICENSE"), None);
        assert_eq!(lang_for("notes.txt"), None);
    }

    #[test]
    fn a_block_comment_colours_every_line_it_spans() {
        let lines = [(10, "/**"), (11, " * Books a refund."), (12, " */"), (13, "const x = 1;")];
        let hl = highlight("typescript", &lines);
        let comment = crate::theme::code().comment;
        for n in 10..=12 {
            let c = hl.get(&n).unwrap_or_else(|| panic!("line {n} coloured"));
            assert!(c.iter().all(|(_, col)| *col == comment), "line {n} is all comment");
        }
        let code = hl.get(&13).expect("line 13 coloured");
        assert!(code.iter().any(|(_, col)| *col == crate::theme::code().keyword), "`const` is a keyword again");
    }

    #[test]
    fn shown_text_keeps_colours_on_their_characters() {
        let (shown, map) = display("\ta b", true);
        assert_eq!(shown, "→   a·b");
        let sp = spans(&[(1..2, crate::theme::code().keyword)], &[3..4], Some(crate::theme::colors().muted), &map);
        assert_eq!(&shown[sp[0].start as usize..sp[0].end as usize], "a");
        assert_eq!(&shown[sp[1].start as usize..sp[1].end as usize], "b");
        assert!(sp[1].bg.is_some() && sp[1].color.is_none(), "word change: background only");
    }

    #[test]
    fn tokens_stay_readable_on_every_diff_tint() {
        let m = crate::theme::colors();
        let c = crate::theme::code();
        let tokens = [
            ("keyword", c.keyword),
            ("string", c.string),
            ("number", c.number),
            ("type", c.type_),
            ("function", c.function),
            ("property", c.property),
            ("operator", c.operator),
            ("regex", c.regex),
            ("variable", c.variable),
        ];
        let quiet = [("comment", c.comment), ("punctuation", c.punctuation)];
        for hue in [m.success, m.danger] {
            for (bg_name, amount) in [("line", 0.085), ("word", 0.24)] {
                let bg = crate::theme::tint(m.bg, hue, amount);
                for (name, col) in tokens {
                    let r = crate::theme::contrast(col, bg);
                    assert!(r >= 4.5, "{name} on the {bg_name} tint: {r:.2}");
                }
                for (name, col) in quiet {
                    let r = crate::theme::contrast(col, bg);
                    assert!(r >= 3.8, "{name} on the {bg_name} tint: {r:.2}");
                }
            }
        }
        // Keep syntax highlighting distinct from the primary action and deletions.
        for (name, col) in tokens.iter().chain(quiet.iter()) {
            assert!(crate::theme::contrast(*col, m.primary) > 1.5 || (col.r - m.primary.r).abs() > 0.2, "{name} is distinct from the accent");
            assert!(!(col.r > 0.5 && col.g < 0.15 && col.b < 0.2), "{name} isn't red");
        }
    }
}
