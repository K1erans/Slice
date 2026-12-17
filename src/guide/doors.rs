//! Door kinds as people and models spell them, and the door a PR's author
//! declares in its body's Merge Danger section (the `pr` skill's template:
//! `## Merge Danger`, then `**Door:** one-way` or `two-way`).

use super::DoorKind;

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
/// not a door kind.
pub fn declared(pr_body: &str) -> Option<DoorKind> {
    let mut lines = pr_body.lines().map(str::trim);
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
