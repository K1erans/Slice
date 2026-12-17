//! Feedback as the Markdown a connector receives. The Send dialog previews this exact text.

use super::{Feedback, Item};

/// Drops control characters (but newlines and tabs) and invisible ones: feedback can quote
/// model output, and the reviewer should see in the preview everything the tool will get.
fn clean(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|&c| !(c.is_control() && c != '\n' && c != '\t') && !slice_core::job::invisible(c))
        .collect()
}

/// Where an item is: "`src/a.rs:30-32`", "`src/a.rs`", or its chapter.
fn heading(item: &Item) -> String {
    match (&item.file, item.lines) {
        (Some(f), Some((a, b))) if b > a => format!("`{}:{a}-{b}`", clean(f)),
        (Some(f), Some((a, _))) => format!("`{}:{a}`", clean(f)),
        (Some(f), None) => format!("`{}`", clean(f)),
        (None, _) => match &item.chapter {
            Some(c) => format!("Chapter: {}", clean(c)),
            None => "The whole change".to_owned(),
        },
    }
}

/// The feedback as one Markdown document: a title, what it is on, then each item under where
/// it is, with its severity, source and chapter.
pub fn markdown(f: &Feedback) -> String {
    let count = match f.items.len() {
        1 => "1 item".to_owned(),
        n => format!("{n} items"),
    };
    let mut out = format!("# {}\n\n{}. {count}.\n", clean(&f.title), clean(&f.target));
    for (i, item) in f.items.iter().enumerate() {
        out.push_str(&format!("\n## {}. {}\n\n", i + 1, heading(item)));
        let mut meta: Vec<String> = Vec::new();
        if let Some(s) = item.severity {
            meta.push(s.label().to_owned());
        }
        if let Some(s) = &item.source {
            meta.push(clean(s));
        }
        if let (Some(c), Some(_)) = (&item.chapter, &item.file) {
            meta.push(format!("Chapter: {}", clean(c)));
        }
        if !meta.is_empty() {
            out.push_str(&format!("{}\n\n", meta.join(" · ")));
        }
        out.push_str(&clean(&item.text));
        out.push('\n');
    }
    out
}
