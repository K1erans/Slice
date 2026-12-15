//! "PR evidence" (PrEvidence.tsx + core/pr-evidence.ts): the Evidence /
//! Before & After section and screenshots of the PR body, folded under a
//! quiet toggle above the chapters. Images are mock placeholders.

use rune::{El, col, row, text};

use crate::guide::ReviewTarget;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;
use rune_kit::Kit;

/// What the PR body shows as evidence.
#[derive(Clone, Debug, PartialEq)]
pub struct PrEvidence {
    /// The section's text, images stripped.
    pub text: String,
    /// (url, alt)
    pub images: Vec<(String, String)>,
}

/// The mock PR #1482's body has no Evidence section; this is what one would hold.
const MOCK_1482: &str = "## Evidence\n\nBefore: refunding a settled payment wrote a row to `refunds` and the ledger never saw it.\nAfter: the refund is booked on the ledger with the payment’s idempotency key, and a retry books nothing.\n\n![Payments DB: no new row in refunds](https://github.com/user-attachments/assets/refunds-before.png)\n![Ledger dashboard: the refund booked once](https://github.com/user-attachments/assets/ledger-after.png)";

fn heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim();
    let level = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &t[level..];
    rest.starts_with(char::is_whitespace).then(|| (level, rest.trim()))
}

fn is_evidence_title(title: &str) -> bool {
    let t = title.to_lowercase();
    let starts = |w: &str| {
        t.strip_prefix(w).is_some_and(|rest| rest.is_empty() || !rest.starts_with(char::is_alphanumeric))
    };
    ["evidence", "screenshot", "screenshots", "verification", "demo", "visual", "visuals", "test results", "test result", "test plan", "test output"]
        .iter()
        .any(|w| starts(w))
        || (t.starts_with("before") && t.contains("after"))
}

/// `![alt](https://…)` images, in order, without duplicates; and the text without them.
fn split_images(md: &str) -> (String, Vec<(String, String)>) {
    let mut images: Vec<(String, String)> = Vec::new();
    let mut out = String::new();
    let mut rest = md;
    while let Some(i) = rest.find("![") {
        let after = &rest[i + 2..];
        let parsed = after.find("](").and_then(|close| {
            let alt = &after[..close];
            let tail = &after[close + 2..];
            let end = tail.find(')')?;
            let url = tail[..end].split_whitespace().next()?;
            (url.starts_with("https://") && !alt.contains(']')).then(|| (alt.trim().to_owned(), url.to_owned(), i + 2 + close + 2 + end + 1))
        });
        match parsed {
            Some((alt, url, consumed)) => {
                out.push_str(&rest[..i]);
                if !images.iter().any(|(u, _)| *u == url) {
                    images.push((url, alt));
                }
                rest = &rest[consumed..];
            }
            None => {
                out.push_str(&rest[..i + 2]);
                rest = &rest[i + 2..];
            }
        }
    }
    out.push_str(rest);
    let mut text = String::new();
    let mut blank = 0;
    for line in out.trim().lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    (text.trim().to_owned(), images)
}

/// The Evidence-like sections of a PR body and its screenshots (`extractPrEvidence`).
pub fn extract(body: &str) -> Option<PrEvidence> {
    let lines: Vec<&str> = body.lines().collect();
    let mut chunks: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((level, title)) = heading(lines[i]).filter(|(_, t)| is_evidence_title(t)) else {
            i += 1;
            continue;
        };
        let _ = title;
        let mut j = i + 1;
        let mut chunk = Vec::new();
        let mut fence = false;
        while j < lines.len() {
            if lines[j].trim_start().starts_with("```") {
                fence = !fence;
            }
            if !fence && heading(lines[j]).is_some_and(|(l, _)| l <= level) {
                break;
            }
            chunk.push(lines[j]);
            j += 1;
        }
        let text = chunk.join("\n").trim().to_owned();
        if !text.is_empty() {
            chunks.push(text);
        }
        i = j;
    }
    let section = chunks.join("\n\n");
    let (text, images) = if section.is_empty() {
        (String::new(), split_images(body).1)
    } else {
        split_images(&section)
    };
    (!text.is_empty() || !images.is_empty()).then_some(PrEvidence { text, images })
}

/// The open PR review's evidence, if its body has any.
pub fn of(s: &State) -> Option<PrEvidence> {
    let ReviewTarget::PullRequest(n) = s.review.as_ref()?.target else { return None };
    let pr = s.pull_requests.iter().find(|p| p.number == n)?;
    extract(&pr.body).or_else(|| (n == 1482).then(|| extract(MOCK_1482)).flatten())
}

/// Lucide `image`.
static IMAGE: rune::Icon = rune::Icon { name: "slice-image", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2" ry="2" /> <circle cx="9" cy="9" r="2" /> <path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21" /></g>"# };

fn screenshot(i: usize, url: &str, alt: &str) -> El {
    let m = colors();
    let file = url.rsplit('/').next().unwrap_or(url).to_owned();
    let mut card = col()
        .key(format!("review/evidence/image/{i}"))
        .min_w(0.0)
        .radius(size::RADIUS_MD)
        .border(1.0, m.border)
        .fill(m.bg)
        .clip_rounded(size::RADIUS_MD)
        .help(if alt.is_empty() { "Pull request evidence screenshot".to_owned() } else { alt.to_owned() })
        .child(
            col()
                .w_full()
                .h(150.0)
                .fill(m.muted)
                .center()
                .gap(8.0)
                .child(rune::icon(&IMAGE, 24.0).color(m.fg_faint))
                .child(text(file).font(ty::META).color(m.fg_muted)),
        );
    if !alt.is_empty() {
        card = card.child(
            row()
                .w_full()
                .px(12.0)
                .py(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .child(text(alt.to_owned()).font(ty::META).color(m.fg_muted).truncate()),
        );
    }
    card
}

/// The Briefing's "PR evidence" tab: the Evidence section of the PR body and
/// its screenshots, one to a row.
pub(super) fn column(s: &State, k: &Kit) -> Option<El> {
    let _ = k;
    let ev = of(s)?;
    let m = colors();
    let meta = match ev.images.len() {
        0 => "Before / After".to_owned(),
        1 => "1 screenshot".to_owned(),
        n => format!("{n} screenshots"),
    };
    let mut c = col()
        .key("review/evidence")
        .w_full()
        .gap(12.0)
        .px(24.0)
        .py(16.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(ui::icon(&IMAGE, m.fg_muted))
                .child(text("From the PR description").font(ty::LABEL_MEDIUM).color(m.fg))
                .child(rune::spacer())
                .child(text(meta).font(ty::META).color(m.fg_muted)),
        );
    let mut inner = col().key("review/evidence/panel").w_full().gap(12.0);
    if !ev.text.is_empty() {
        let mut prose = col().w_full().gap(8.0);
        for line in ev.text.lines().filter(|l| !l.trim().is_empty()) {
            prose = prose.child(crate::views::review::chapters::kinds::inline(line.trim(), ty::LABEL.lh(20.0), m.fg_muted));
        }
        inner = inner.child(prose);
    }
    for (i, (url, alt)) in ev.images.iter().enumerate() {
        inner = inner.child(screenshot(i, url, alt).w_full());
    }
    c = c.child(inner);
    Some(c)
}
