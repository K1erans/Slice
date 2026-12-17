//! A connector's command line, split into words the way a shell would split them, but never
//! run by one: the words become the program's argument list as they are.
//!
//! Spaces separate words. Single quotes keep everything up to the next single quote; double
//! quotes keep everything up to the next unescaped double quote, where `\"` and `\\` stand for
//! `"` and `\`; outside quotes a backslash keeps the next character. `{prompt}`, `{repo}`,
//! `{branch}`, `{pr}` and `{session}` are placeholders wherever they appear, quoted or not: each
//! fills inside its word and is never split again, so a prompt full of spaces, quotes, `$()` or
//! `;` stays one argument. Any other `{name}` is an error; a brace not around a name is text.

use slice_core::harness::Harness;

use super::{Connector, Mode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placeholder {
    Prompt,
    Repo,
    Branch,
    Pr,
    Session,
}

impl Placeholder {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "prompt" => Self::Prompt,
            "repo" => Self::Repo,
            "branch" => Self::Branch,
            "pr" => Self::Pr,
            "session" => Self::Session,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Hole(Placeholder),
}

/// A command line split into words, each a run of text and placeholders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    words: Vec<Vec<Piece>>,
}

/// What the placeholders stand for in one send.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values {
    /// The feedback as Markdown.
    pub prompt: String,
    /// The checkout root on the machine that runs the command.
    pub repo: String,
    pub branch: String,
    pub pr: Option<u32>,
    /// The newest session of the connector's coding tool in this checkout.
    pub session: Option<String>,
}

/// The program and its arguments, and what goes on its stdin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expanded {
    pub argv: Vec<String>,
    /// The prompt, when the command line has no `{prompt}`.
    pub stdin: Option<String>,
}

/// Splits `command` into words. Err: an unbalanced quote, an unknown placeholder, or nothing to run.
pub fn parse(command: &str) -> Result<Template, String> {
    let mut words: Vec<Vec<Piece>> = Vec::new();
    // The word being read, and whether one has started (`''` is an empty word, not none).
    let mut word: Vec<Piece> = Vec::new();
    let mut started = false;
    let mut chars = command.chars().peekable();
    let push = |word: &mut Vec<Piece>, c: char| match word.last_mut() {
        Some(Piece::Text(t)) => t.push(c),
        _ => word.push(Piece::Text(c.to_string())),
    };
    // One `{name}`: a placeholder, an error for an unknown name, or text when it isn't one.
    let brace = |chars: &mut std::iter::Peekable<std::str::Chars>,
                 word: &mut Vec<Piece>|
     -> Result<(), String> {
        let rest: String = chars.clone().take_while(|&c| c != '}').collect();
        let closed = chars.clone().nth(rest.chars().count()) == Some('}');
        let name = !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !(closed && name) {
            push(word, '{');
            return Ok(());
        }
        let hole = Placeholder::parse(&rest).ok_or_else(|| format!("{{{rest}}} isn't a placeholder. Use {{prompt}}, {{repo}}, {{branch}}, {{pr}} or {{session}}."))?;
        for _ in 0..=rest.chars().count() {
            chars.next();
        }
        word.push(Piece::Hole(hole));
        Ok(())
    };
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        None => return Err("A single quote isn't closed.".into()),
                        Some('\'') => break,
                        Some('{') => brace(&mut chars, &mut word)?,
                        Some(c) => push(&mut word, c),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        None => return Err("A double quote isn't closed.".into()),
                        Some('"') => break,
                        Some('\\') if matches!(chars.peek(), Some('"' | '\\')) => {
                            push(&mut word, chars.next().expect("peeked"))
                        }
                        Some('{') => brace(&mut chars, &mut word)?,
                        Some(c) => push(&mut word, c),
                    }
                }
            }
            '\\' => {
                started = true;
                match chars.next() {
                    Some(c) => push(&mut word, c),
                    None => push(&mut word, '\\'),
                }
            }
            '{' => {
                started = true;
                brace(&mut chars, &mut word)?;
            }
            c => {
                started = true;
                push(&mut word, c);
            }
        }
    }
    if started {
        words.push(word);
    }
    if words.is_empty() {
        return Err("Enter a command.".into());
    }
    Ok(Template { words })
}

impl Template {
    pub fn uses(&self, p: Placeholder) -> bool {
        self.words
            .iter()
            .flatten()
            .any(|piece| *piece == Piece::Hole(p))
    }

    /// The argument list with every placeholder filled. Err: a value this send doesn't have.
    pub fn fill(&self, v: &Values) -> Result<Expanded, String> {
        let mut argv = Vec::with_capacity(self.words.len());
        for word in &self.words {
            let mut out = String::new();
            for piece in word {
                match piece {
                    Piece::Text(t) => out.push_str(t),
                    Piece::Hole(Placeholder::Prompt) => out.push_str(&v.prompt),
                    Piece::Hole(Placeholder::Repo) => out.push_str(&v.repo),
                    Piece::Hole(Placeholder::Branch) => {
                        // A PR's author names its branch, and `--upload-pack=x` is a valid
                        // name: a tool would read it as an option.
                        if v.branch.starts_with('-') {
                            return Err(format!(
                                "The branch {} starts with -, so it isn't sent as an argument.",
                                v.branch
                            ));
                        }
                        out.push_str(&v.branch);
                    }
                    Piece::Hole(Placeholder::Pr) => {
                        let n = v.pr.ok_or(
                            "This feedback isn't on a pull request, so {pr} has nothing to fill.",
                        )?;
                        out.push_str(&n.to_string());
                    }
                    Piece::Hole(Placeholder::Session) => {
                        out.push_str(
                            v.session
                                .as_deref()
                                .ok_or("No session was found for {session}.")?,
                        );
                    }
                }
            }
            argv.push(out);
        }
        let stdin = (!self.uses(Placeholder::Prompt)).then(|| v.prompt.clone());
        Ok(Expanded { argv, stdin })
    }
}

/// Whether `c` can be sent: its command parses, and its mode and session fit it. The message
/// is the one Settings → Connectors shows.
pub fn check(c: &Connector) -> Result<Template, String> {
    let t = parse(&c.command)?;
    // The prompt, a PR's branch and a session id come from someone else: none names the program.
    for (p, name) in [
        (Placeholder::Prompt, "prompt"),
        (Placeholder::Branch, "branch"),
        (Placeholder::Session, "session"),
    ] {
        if t.words[0].contains(&Piece::Hole(p)) {
            return Err(format!(
                "The command has to start with a program, not {{{name}}}."
            ));
        }
    }
    if c.mode == Mode::Terminal && !t.uses(Placeholder::Prompt) {
        return Err("A terminal connector needs {prompt} in its command. Without it, choose Background and the prompt goes on stdin.".into());
    }
    if t.uses(Placeholder::Session) && c.session.is_none() {
        return Err("Choose whose session {session} names.".into());
    }
    Ok(t)
}

/// "Claude Code" or "Codex".
pub fn harness_name(h: Harness) -> &'static str {
    match h {
        Harness::Claude => "Claude Code",
        Harness::Codex => "Codex",
    }
}
