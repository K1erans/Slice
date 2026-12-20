//! What the merge App tells Slice about one head, inside its `Slice merge` check run.
//!
//! The App writes [`write`]'s block into the check run's output text (never the summary people read), and Slice
//! reads it back with [`read`]: the App's Jev results, which only the App can compute, and when the App first saw the
//! head on the pull request, which GitHub doesn't record for a fast-forward. One versioned JSON block inside an HTML
//! comment, so GitHub shows nothing of it and a change of shape is refused rather than misread.

use super::snapshot::JevResult;
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

/// The merge App's check run name.
pub const CHECK_NAME: &str = "Slice merge";

/// The block's opening, version included. A reader that finds another version reads nothing.
const OPEN: &str = "<!-- slice-merge-report v1 ";
/// The block's end.
const CLOSE: &str = " -->";

/// The App's facts about one head of one pull request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppReport {
    /// The head commit these facts are about. A reader compares it with the head it judges and ignores a report for
    /// another head.
    pub head: String,
    /// When the App first saw this head on this pull request, in Unix seconds. `None`: not recorded.
    pub head_seen: Option<i64>,
    /// Jev's result for each statement the App's rules ask about, as the App last scored them on this head.
    pub jev: Vec<JevResult>,
}

/// The block to put in the check run's output text. `<` and `>` inside strings are written as `<` and `>`,
/// so a statement that contains `-->` can't end the comment early.
pub fn write(report: &AppReport) -> String {
    let json = serde_json::to_string(report).unwrap_or_default();
    // JSON has `<` and `>` only inside strings, where the \u escapes mean the same characters.
    let json = json.replace('<', "\\u003c").replace('>', "\\u003e");
    format!("{OPEN}{json}{CLOSE}")
}

/// The report in a check run's output text, or `None` when the text holds no block of this version or the block
/// doesn't parse. The first block counts.
pub fn read(text: &str) -> Option<AppReport> {
    let start = text.find(OPEN)? + OPEN.len();
    let len = text[start..].find(CLOSE)?;
    serde_json::from_str(&text[start..start + len]).ok()
}
