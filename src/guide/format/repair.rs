//! Mechanical repair of near-JSON answers (agent.ts `repairGuideJsonText`): a
//! code fence, prose around the object, trailing commas, and a cut-off end.
//! It never rewrites content.

use serde_json::Value;

/// The first of the ever more repaired versions of `text` that parses to an
/// object with at least one section.
pub(super) fn repair(text: &str) -> Option<Value> {
    let steps: [fn(&str) -> String; 5] = [
        strip_fence,
        slice_object,
        strip_trailing_commas,
        close_brackets,
        strip_trailing_commas,
    ];
    let mut attempts = vec![text.trim().to_string()];
    for step in steps {
        let last = attempts.last().expect("starts with the text");
        let next = step(last);
        if next != *last {
            attempts.push(next);
        }
    }
    attempts.iter().find_map(|a| {
        serde_json::from_str::<Value>(a)
            .ok()
            .filter(super::has_sections)
    })
}

/// From the first `{` to the last `}`, dropping prose around the object.
fn slice_object(text: &str) -> String {
    match (text.find('{'), text.rfind('}')) {
        (Some(first), Some(last)) if last > first => text[first..=last].to_string(),
        _ => text.to_string(),
    }
}

/// "```json … ```" → "…".
fn strip_fence(text: &str) -> String {
    let mut t = text;
    if let Some(rest) = t.strip_prefix("```") {
        t = match rest.get(..4) {
            Some(tag) if tag.eq_ignore_ascii_case("json") => &rest[4..],
            _ => rest,
        };
        t = t.trim_start();
    }
    let t = t.trim_end();
    t.strip_suffix("```").unwrap_or(t).trim().to_string()
}

/// A comma before `}` or `]` (outside a string) goes.
fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let (mut in_string, mut escaped) = (false, false);
    for (i, &ch) in chars.iter().enumerate() {
        if !in_string && ch == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}' | ']')) {
                continue;
            }
        }
        out.push(ch);
        if escaped {
            escaped = false;
        } else if ch == '\\' && in_string {
            escaped = true;
        } else if ch == '"' {
            in_string = !in_string;
        }
    }
    out
}

/// Closes an open string, then every open bracket, innermost first.
fn close_brackets(text: &str) -> String {
    let mut open = Vec::new();
    let (mut in_string, mut escaped) = (false, false);
    for ch in text.chars() {
        if escaped {
            escaped = false;
        } else if ch == '\\' && in_string {
            escaped = true;
        } else if ch == '"' {
            in_string = !in_string;
        } else if !in_string {
            match ch {
                '{' => open.push('}'),
                '[' => open.push(']'),
                '}' | ']' if open.last() == Some(&ch) => {
                    open.pop();
                }
                _ => {}
            }
        }
    }
    let mut out = text.to_string();
    if in_string {
        out.push('"');
    }
    out.extend(open.iter().rev());
    out
}
