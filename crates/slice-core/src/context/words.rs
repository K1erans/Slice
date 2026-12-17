//! The reviewer's own words in a coding-tool session: what they typed, their answers to the agent's questions and the
//! plans they approved. Tool output and the agent's replies never count: only the reviewer's words are "stated".
//! Ported from the reference app's `plan-context.ts`.

/// The whole session budget and the cap on one message.
const MAX_CHARS: usize = 20_000;
const MAX_MESSAGE_CHARS: usize = 3_000;
/// A reply this short ("yes to all", "do 1,2,3,4", "go with brief") means nothing without what it answers.
const SHORT_REPLY: usize = 200;
const REPLY_CONTEXT: usize = 1_500;

/// Tags a harness wraps around what it injects into the user turn; never the reviewer's words.
fn harness_tag(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "system-reminder",
        "task-notification",
        "user-prompt-submit-hook",
        // Codex
        "environment_context",
        "user_instructions",
        "user_shell_command",
        "turn_aborted",
        "skill",
    ];
    const PREFIXED: &[&str] = &["local-command-", "command-", "bash-"];
    EXACT.contains(&name)
        || PREFIXED.iter().any(|p| {
            name.strip_prefix(p).is_some_and(|rest| {
                !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase())
            })
        })
}

/// Whole messages a harness writes in the reviewer's name.
fn harness_message(text: &str) -> bool {
    const STARTS: &[&str] = &[
        "A session-scoped Stop hook is now active",
        "This session is being continued from a previous conversation",
        "Caveat: The messages below were generated",
        "# AGENTS.md instructions",
    ];
    STARTS.iter().any(|s| text.starts_with(s))
        || text
            .strip_prefix("[Request interrupted")
            .is_some_and(|rest| rest.contains(']'))
        || (text.starts_with("[Image") && text.find(']') == Some(text.len() - 1))
}

/// Removes every `<tag …>…</tag>` block a harness injected.
fn without_harness_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let name_len = after
            .find(|c: char| !(c.is_ascii_lowercase() || c == '-' || c == '_'))
            .unwrap_or(after.len());
        let name = &after[..name_len];
        let tail = &after[name_len..];
        let opens =
            harness_tag(name) && (tail.starts_with('>') || tail.starts_with(char::is_whitespace));
        let block = if opens { tail.find('>') } else { None }.and_then(|gt| {
            let close = format!("</{name}>");
            tail[gt..]
                .find(&close)
                .map(|end| open + 1 + name_len + gt + end + close.len())
        });
        match block {
            Some(end) => {
                out.push_str(&rest[..open]);
                rest = &rest[end..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Drops a chat client's `[T3 Code: …]` note at the start of a line (the first one only).
fn without_client_note(text: &str) -> String {
    const NOTE: &str = "[T3 Code:";
    let mut from = 0;
    while let Some(i) = text[from..].find(NOTE).map(|i| i + from) {
        if i == 0 || text.as_bytes()[i - 1] == b'\n' {
            if let Some(close) = text[i..].find(']') {
                let rest = text[i + close + 1..].trim_start();
                return format!("{}{rest}", &text[..i]);
            }
            return text.to_owned();
        }
        from = i + NOTE.len();
    }
    text.to_owned()
}

fn clean_user_text(text: &str) -> String {
    let cleaned = without_client_note(&without_harness_blocks(text));
    let cleaned = cleaned.trim();
    if harness_message(cleaned) {
        String::new()
    } else {
        cleaned.to_owned()
    }
}

/// The first `max` chars of `text`, with an ellipsis when it was longer.
fn head(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// A line that asks something or recommends an answer ("yes" accepts it).
fn asks(line: &str) -> bool {
    let end = line.strip_suffix("**").unwrap_or(line).trim_end();
    end.ends_with('?')
        || line
            .char_indices()
            .any(|(i, c)| c == '?' && line[i + 1..].starts_with(char::is_whitespace))
        || ["➡️", "->", "=>"].iter().any(|p| line.starts_with(p))
        || line.to_lowercase().contains("recommend")
}

/// What a short reply answers: the agent's questions and recommendations, else the end of what it said, where
/// questions usually are.
fn what_was_asked(said: &str) -> String {
    let lines: Vec<&str> = said
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let asked: Vec<&str> = lines.iter().copied().filter(|l| asks(l)).collect();
    let text = if asked.is_empty() {
        said.to_owned()
    } else {
        asked.join(" ")
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = text.chars().count();
    if count <= REPLY_CONTEXT {
        text
    } else if !asked.is_empty() {
        head(&text, REPLY_CONTEXT)
    } else {
        let tail: String = text.chars().skip(count - REPLY_CONTEXT).collect();
        format!("…{tail}")
    }
}

/// The reviewer's words in one session, in order.
#[derive(Default)]
pub(super) struct Words {
    words: Vec<String>,
    /// What the agent said since the reviewer last spoke: the question a short reply answers.
    agent_said: String,
}

impl Words {
    /// Something typed in the reviewer's turn, harness injections removed.
    pub fn reviewer(&mut self, raw: &str) {
        let text = clean_user_text(raw);
        if text.is_empty() {
            return;
        }
        let said = self.agent_said.trim();
        if text.chars().count() < SHORT_REPLY && !said.is_empty() {
            let asked = what_was_asked(said);
            self.words.push(format!(
                "{text}\n(replying to the agent, who had asked: {asked})"
            ));
        } else {
            self.words.push(text);
        }
        self.agent_said.clear();
    }

    /// A tool result that is the reviewer's answer to the agent's questions; anything else a tool returned is not
    /// theirs, even when it mentions the phrase.
    pub fn tool_result(&mut self, text: &str) {
        let text = text.trim_start();
        let Some(rest) = ["The user answered", "Your questions have been answered"]
            .iter()
            .find_map(|p| text.strip_prefix(p))
        else {
            return;
        };
        let rest = rest.strip_prefix(':').unwrap_or(rest).trim_start();
        let rest = rest
            .find("You can now continue")
            .map_or(rest, |i| &rest[..i]);
        self.words
            .push(format!("(answer to the agent's question) {}", rest.trim()));
    }

    /// A plan the reviewer approved.
    pub fn plan(&mut self, plan: &str) {
        self.words.push(format!("(plan) {plan}"));
    }

    pub fn agent(&mut self, text: &str) {
        self.agent_said.push_str(text);
        self.agent_said.push('\n');
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// The most recent words within the budget, oldest first, as a list, and how many were kept.
    pub fn capped(&self) -> (String, u32) {
        let mut kept: Vec<String> = Vec::new();
        let mut size = 0;
        for word in self.words.iter().rev() {
            let word = if word.chars().count() > MAX_MESSAGE_CHARS {
                head(word, MAX_MESSAGE_CHARS - 1)
            } else {
                word.clone()
            };
            let item = format!("- {}", collapse_breaks(&word));
            let len = item.chars().count() + usize::from(!kept.is_empty());
            if size + len > MAX_CHARS && !kept.is_empty() {
                break;
            }
            size += len;
            kept.push(item);
        }
        kept.reverse();
        (kept.join("\n"), kept.len() as u32)
    }
}

/// Indents a message's further lines under its list item, one break for any run of them.
fn collapse_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        out.push_str(line);
        if lines.peek().is_some() {
            while lines.peek() == Some(&"") {
                lines.next();
            }
            out.push_str("\n  ");
        }
    }
    out
}
