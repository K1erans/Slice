//! The send log: what was sent to each connector, when, and how it went. It is how Slice knows
//! a comment already went to a connector, so it asks before sending it there again.

use serde::{Deserialize, Serialize};

use super::Item;

/// Entries kept, newest last; older ones drop off.
const KEEP: usize = 200;
/// Bytes of each output stream kept in the log.
const OUTPUT_KEEP: usize = 4096;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The command's output, each stream cut to what the log keeps.
    pub fn of(o: &slice_core::exec::CommandOutput) -> Output {
        Output {
            code: o.code,
            stdout: cut(&o.stdout),
            stderr: cut(&o.stderr),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.stdout.trim().is_empty() && self.stderr.trim().is_empty()
    }
}

/// The last [`OUTPUT_KEEP`] bytes of `s`, on a character boundary.
fn cut(s: &str) -> String {
    let mut start = s.len().saturating_sub(OUTPUT_KEEP);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_owned()
}

/// How a send ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum Outcome {
    /// A background command exited 0.
    Sent { output: Output },
    /// The terminal opened on the command.
    Opened,
    Failed {
        reason: String,
        output: Option<Output>,
    },
}

impl Outcome {
    /// It reached the connector: sending the same items again would repeat them.
    pub fn delivered(&self) -> bool {
        !matches!(self, Outcome::Failed { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The connector's id.
    pub connector: String,
    /// Its command when this was sent: a connector deleted and added again with the same command
    /// still knows what reached it.
    #[serde(default)]
    pub command: String,
    /// Where the feedback was about ([`super::Place::scope`]): the same comment about another
    /// pull request, branch or repository is new there. Empty in entries written before Slice
    /// kept it; those count everywhere.
    #[serde(default)]
    pub scope: String,
    /// The items' keys ([`Item::key`]).
    pub keys: Vec<String>,
    /// Seconds since the Unix epoch.
    pub at: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Log {
    pub entries: Vec<Entry>,
}

impl Log {
    /// Of `items`, about `scope`, how many already reached the connector with this id, or one
    /// with the same command.
    pub fn already_sent(
        &self,
        connector: &str,
        command: &str,
        scope: &str,
        items: &[Item],
    ) -> usize {
        let same = |e: &Entry| {
            (e.connector == connector || (!e.command.is_empty() && e.command == command))
                && (e.scope.is_empty() || e.scope == scope)
        };
        let sent = |key: &str| {
            self.entries.iter().any(|e| {
                same(e) && e.outcome.delivered() && e.keys.iter().any(|k| k == key)
            })
        };
        items.iter().filter(|i| sent(&i.key)).count()
    }

    pub fn record(&mut self, entry: Entry) {
        self.entries.push(entry);
        if self.entries.len() > KEEP {
            self.entries.drain(..self.entries.len() - KEEP);
        }
    }

    /// `connector`'s entries, newest first.
    pub fn of<'a>(&'a self, connector: &'a str) -> impl Iterator<Item = &'a Entry> + 'a {
        self.entries
            .iter()
            .rev()
            .filter(move |e| e.connector == connector)
    }
}
