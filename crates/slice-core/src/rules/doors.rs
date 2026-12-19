//! Door kinds as people and models spell them, and the door a PR's author
//! declares in its body's Merge Danger section (the `pr` skill's template:
//! `## Merge Danger`, then `**Door:** one-way` or `two-way`).

use serde::{Deserialize, Serialize};

/// How hard a change is to undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DoorKind {
    /// Cheap and easy to reverse.
    TwoWay,
    /// Destructive or hard to reverse.
    OneWay,
}

impl DoorKind {
    /// "One-way" or "Two-way".
    pub fn label(self) -> &'static str {
        match self {
            DoorKind::OneWay => "One-way",
            DoorKind::TwoWay => "Two-way",
        }
    }
}

/// "one-way", "One way", "oneway", "one_way", "TWO-WAY door" …; anything
/// else is no door, never a default.
pub fn kind(s: &str) -> Option<DoorKind> {
    let lower = s.trim().to_ascii_lowercase();
    let lower = lower.strip_suffix(" door").unwrap_or(&lower);
    let (kind, rest) = if let Some(rest) = lower.strip_prefix("one") {
        (DoorKind::OneWay, rest)
    } else {
        (DoorKind::TwoWay, lower.strip_prefix("two")?)
    };
    matches!(rest, "-way" | " way" | "_way" | "way").then_some(kind)
}

/// The first `**Door:**` label in the body's `## Merge Danger` section.
/// `None` is "not declared": no section, no label in it, or a value that is
/// not a door kind. Code blocks and HTML comments are not the body's own
/// words (a template's comment often shows the label), so neither counts.
pub fn declared(pr_body: &str) -> Option<DoorKind> {
    let visible = visible_lines(pr_body);
    let mut lines = visible.iter().map(|l| l.trim());
    lines.find(|line| {
        line.strip_prefix("## ")
            .is_some_and(|title| title.trim().eq_ignore_ascii_case("merge danger"))
    })?;
    for line in lines {
        if heading_level(line).is_some_and(|level| level <= 2) {
            return None;
        }
        if let Some(label) = line.get(..9)
            && label.eq_ignore_ascii_case("**door:**")
        {
            return kind(&line[9..]);
        }
    }
    None
}

/// One-way if any chapter is; two-way if some chapter has a door and none is one-way; none otherwise.
pub fn overall(assessed: &[Option<DoorKind>]) -> Option<DoorKind> {
    let doors = || assessed.iter().flatten();
    if doors().any(|d| *d == DoorKind::OneWay) {
        Some(DoorKind::OneWay)
    } else {
        doors().next().copied()
    }
}

/// The body's lines outside fenced code blocks, with HTML comments cut out.
fn visible_lines(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    // The open fence's character and length.
    let mut fence: Option<(char, usize)> = None;
    let mut comment = false;
    for line in body.lines() {
        if let Some((mark, len)) = fence {
            let t = line.trim();
            let run = t.chars().take_while(|&c| c == mark).count();
            if run >= len && run == t.chars().count() {
                fence = None;
            }
            continue;
        }
        let mut rest = line;
        let mut shown = String::new();
        loop {
            if comment {
                match rest.find("-->") {
                    Some(end) => {
                        rest = &rest[end + 3..];
                        comment = false;
                    }
                    None => break,
                }
            } else {
                match rest.find("<!--") {
                    Some(start) => {
                        shown.push_str(&rest[..start]);
                        rest = &rest[start + 4..];
                        comment = true;
                    }
                    None => {
                        shown.push_str(rest);
                        break;
                    }
                }
            }
        }
        let t = shown.trim_start();
        let mark = t.chars().next().filter(|&c| c == '`' || c == '~');
        if let Some(mark) = mark {
            let len = t.chars().take_while(|&c| c == mark).count();
            if len >= 3 {
                fence = Some((mark, len));
                continue;
            }
        }
        out.push(shown);
    }
    out
}

fn heading_level(line: &str) -> Option<usize> {
    let level = line.chars().take_while(|&c| c == '#').count();
    (level > 0 && (line.len() == level || line[level..].starts_with(' '))).then_some(level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use DoorKind::{OneWay, TwoWay};

    #[test]
    fn kind_accepts_one_way_and_two_way_in_any_case_and_separator() {
        for s in [
            "one-way",
            "One-Way",
            "ONE WAY",
            "oneway",
            "one_way",
            " one-way ",
            "One-way door",
            "One Way",
        ] {
            assert_eq!(kind(s), Some(OneWay), "{s:?}");
        }
        for s in [
            "two-way",
            "TWO-WAY",
            "Two way",
            "twoway",
            "two_way",
            "two-way door",
        ] {
            assert_eq!(kind(s), Some(TwoWay), "{s:?}");
        }
    }

    #[test]
    fn kind_rejects_anything_else() {
        for s in [
            "",
            " ",
            "maybe",
            "one",
            "way",
            "one--way",
            "one-way-ish",
            "three-way",
            "one-way, probably",
            "1-way",
            "door",
        ] {
            assert_eq!(kind(s), None, "{s:?}");
        }
    }

    fn body(door_line: &str) -> String {
        format!(
            "## Summary\n\nDoes a thing.\n\n## Merge Danger\n{door_line}\n\nDrops a column.\n\n**Blast Radius:** Large\n"
        )
    }

    #[test]
    fn declared_reads_the_merge_danger_door() {
        assert_eq!(declared(&body("**Door:** one-way")), Some(OneWay));
        assert_eq!(declared(&body("**Door:** One Way")), Some(OneWay));
        assert_eq!(declared(&body("**Door:** twoway")), Some(TwoWay));
        assert_eq!(declared(&body("  **Door:**   Two-Way  ")), Some(TwoWay));
        assert_eq!(declared(&body("**door:** one-way")), Some(OneWay));
    }

    #[test]
    fn declared_handles_crlf_bodies() {
        assert_eq!(
            declared(&body("**Door:** one-way").replace('\n', "\r\n")),
            Some(OneWay)
        );
        assert_eq!(
            declared("## Merge Danger\r\n**Door:** Two-way\r\n"),
            Some(TwoWay)
        );
    }

    #[test]
    fn an_unknown_door_is_not_declared() {
        assert_eq!(declared(&body("**Door:** maybe")), None);
        assert_eq!(declared(&body("**Door:**")), None);
        assert_eq!(declared(&body("**Door:** <one-way or two-way>")), None);
    }

    #[test]
    fn a_missing_section_or_label_is_not_declared() {
        assert_eq!(declared(""), None);
        assert_eq!(declared("**Door:** one-way"), None);
        assert_eq!(declared("## Summary\n**Door:** one-way\n"), None);
        assert_eq!(declared("## Merge Danger\nNothing risky.\n"), None);
        assert_eq!(declared("## Merge Danger\nDoor: one-way\n"), None);
        assert_eq!(declared("### Merge Danger\n**Door:** one-way\n"), None);
        assert_eq!(declared("# Merge Danger\n**Door:** one-way\n"), None);
    }

    #[test]
    fn the_label_must_be_inside_the_section() {
        assert_eq!(
            declared("## Merge Danger\nSafe.\n\n## Notes\n**Door:** one-way\n"),
            None
        );
        assert_eq!(
            declared("## Merge Danger\nSafe.\n# Appendix\n**Door:** one-way\n"),
            None
        );
        assert_eq!(
            declared("**Door:** one-way\n## Merge Danger\nSafe.\n"),
            None
        );
        // A deeper heading stays inside the section.
        assert_eq!(
            declared("## Merge Danger\n### Details\n**Door:** one-way\n"),
            Some(OneWay)
        );
    }

    #[test]
    fn a_label_in_a_code_block_or_comment_is_not_declared() {
        for body in [
            "<!--\n## Merge Danger\n**Door:** two-way\n-->",
            "## Merge Danger\n<!-- **Door:** two-way -->\nSafe.\n",
            "## Merge Danger\n<!--\n**Door:** two-way\n-->\nSafe.\n",
            "```\n## Merge Danger\n**Door:** two-way\n```",
            "## Merge Danger\n```md\n**Door:** two-way\n```\n",
            "## Merge Danger\n~~~~\n```\n**Door:** two-way\n~~~~\n",
            "## Merge Danger\n  ```\n**Door:** two-way\n",
        ] {
            assert_eq!(declared(body), None, "{body:?}");
        }
    }

    #[test]
    fn a_label_after_a_closed_block_or_comment_counts() {
        assert_eq!(
            declared("## Merge Danger\n```\n**Door:** two-way\n```\n**Door:** one-way\n"),
            Some(OneWay)
        );
        assert_eq!(
            declared("## Merge Danger\n<!-- template: **Door:** two-way -->\n**Door:** one-way\n"),
            Some(OneWay)
        );
        assert_eq!(
            declared("<!-- a -->\n## Merge Danger\n<!--\nx\n-->\n**Door:** one-way\n"),
            Some(OneWay)
        );
        // A heading in a code block ends nothing.
        assert_eq!(
            declared("## Merge Danger\n```\n## Notes\n```\n**Door:** one-way\n"),
            Some(OneWay)
        );
    }

    #[test]
    fn the_first_door_label_in_the_section_counts() {
        assert_eq!(
            declared("## Merge Danger\n**Door:** two-way\n**Door:** one-way\n"),
            Some(TwoWay)
        );
        assert_eq!(
            declared("## Merge Danger  \n**Door:** maybe\n**Door:** one-way\n"),
            None
        );
    }
}
