//! A file's text by line number.

/// Lines are counted from 1 and end in `\n`, however the file ends them.
pub struct Numbered {
    /// Starts with a `\n`, so whole lines can be searched for with one on each side.
    text: String,
    /// Where each line starts in `text`, and where one after the last would.
    starts: Vec<usize>,
}

impl Numbered {
    pub fn new(text: &str) -> Numbered {
        let mut all = String::with_capacity(text.len() + 2);
        all.push('\n');
        let mut starts = vec![1];
        for line in text.lines() {
            all.push_str(line);
            all.push('\n');
            starts.push(all.len());
        }
        Numbered { text: all, starts }
    }

    pub fn count(&self) -> u32 {
        u32::try_from(self.starts.len() - 1).unwrap_or(u32::MAX)
    }

    /// Lines `start` to `end`, joined with `\n`. `None`: they aren't all there.
    pub fn range(&self, start: u32, end: u32) -> Option<&str> {
        let there = 1 <= start && start <= end && end <= self.count();
        there.then(|| &self.text[self.starts[start as usize - 1]..self.starts[end as usize] - 1])
    }

    /// "" for a line that isn't there.
    pub fn line(&self, number: u32) -> &str {
        self.range(number, number).unwrap_or_default()
    }

    pub fn holds(&self, words: &str) -> bool {
        self.text.contains(words)
    }

    /// The first lines where `lines` stands, in order.
    pub fn places(&self, lines: &str) -> impl Iterator<Item = u32> {
        let whole = format!("\n{lines}\n");
        let mut from = 0;
        std::iter::from_fn(move || {
            let at = from + self.text[from..].find(&whole)?;
            from = at + 1;
            Some(self.starts.partition_point(|start| *start <= from) as u32)
        })
    }
}
