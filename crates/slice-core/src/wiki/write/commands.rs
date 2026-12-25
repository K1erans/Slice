//! Commands a reader could copy: one that the repository doesn't have is marked.

use super::before::Before;
use super::shell::{self, End};
use super::sources::Repository;
use crate::wiki::text::{Kind, UnitKind, parts};
use std::collections::HashMap;

const MARK: &str = " # Not checked";

/// `body` with [`MARK`] after every command of a shell code block that the repository doesn't contain. A line that
/// stood there before stays as it is: when a new command goes on into one, the mark gets a line of its own above it.
pub fn mark(body: &str, repository: &Repository, before: &Before) -> String {
    parts(body)
        .into_iter()
        .map(|part| match part.kind {
            Kind::Code => block(&body[part.span], repository, before),
            _ => body[part.span].to_owned(),
        })
        .collect()
}

fn block(source: &str, repository: &Repository, before: &Before) -> String {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let language = lines[0].trim().trim_start_matches('`').to_lowercase();
    let prompts = lines[1..]
        .iter()
        .any(|line| line.trim_start().starts_with("$ "));
    let shell = match language.split_whitespace().next() {
        Some(name) => matches!(name, "sh" | "bash" | "shell" | "console" | "zsh"),
        None => prompts,
    };
    if !shell {
        return source.to_owned();
    }
    let last = lines.iter().zip(0..).map(|(line, n)| (line.trim(), n));
    let last: HashMap<&str, usize> = last.collect();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < lines.len() {
        let command = lines[i].trim();
        let fence = i == 0 || command.starts_with("```");
        // Among lines with a prompt, the others are output.
        let output = prompts && !command.starts_with("$ ");
        if fence || output || command.is_empty() || command.starts_with('#') {
            out.push_str(lines[i]);
            i += 1;
            continue;
        }
        let Command { typed, after } = command_at(&lines, i, &last);
        let known = lines[i..=typed].iter().all(|line| {
            let line = line.trim();
            let line = line.strip_prefix("$ ").unwrap_or(line);
            is_known(line.trim_end_matches('\\').trim(), repository)
        });
        let stood = |line: &&str| before.had(UnitKind::CodeLine, line.trim_end());
        let marked = lines[typed].trim_end().ends_with(MARK);
        let mark = !known && !marked && !lines[i..=typed].iter().all(stood);
        let above = mark && stood(&lines[typed]);
        if above {
            let (indent, end) = (
                lines[i].len() - lines[i].trim_start().len(),
                lines[i].trim_end().len(),
            );
            out.push_str(&lines[i][..indent]);
            out.push_str(MARK.trim_start());
            out.push_str(&lines[i][end..]);
        }
        for (n, line) in lines.iter().enumerate().take(after).skip(i) {
            let text = line.trim_end();
            out.push_str(text);
            if n == typed && mark && !above {
                out.push_str(MARK);
            }
            out.push_str(&line[text.len()..]);
        }
        i = after;
    }
    out
}

/// The lines of one command.
struct Command {
    /// The last one of the command itself, where [`MARK`] can stand.
    typed: usize,
    /// The line after it, and after its here-document.
    after: usize,
}

/// The command that starts on line `from`: `\`, an open quote and a here-document carry it on. `last_of` has the last line
/// with each text, so a block of `<<A` lines isn't read to its end for every one of them.
fn command_at(lines: &[&str], from: usize, last_of: &HashMap<&str, usize>) -> Command {
    let closes = |line: &&&str| line.trim_start().starts_with("```");
    let last = lines
        .iter()
        .rposition(|line| !closes(&line))
        .unwrap_or(from);
    let mut typed = from;
    let mut open = None;
    loop {
        match shell::end(lines[typed].trim_end(), open) {
            End::Whole => break,
            End::Open(_) if typed == last => {
                // A lone apostrophe: it opened nothing.
                typed = from;
                break;
            }
            End::Continued if typed == last => break,
            End::Continued => open = None,
            End::Open(quote) => open = Some(quote),
        }
        typed += 1;
    }
    let word = shell::heredoc(lines[typed], false);
    let word = word.filter(|word| last_of.get(word).is_some_and(|last| *last > typed));
    let body = word.and_then(|word| {
        let ends = |line: &&str| line.trim() == word;
        lines[typed + 1..].iter().position(ends)
    });
    Command {
        typed,
        after: typed + 1 + body.map_or(0, |end| end + 1),
    }
}

fn is_known(command: &str, repository: &Repository) -> bool {
    let command = without_comment(command);
    let one = |command: &str| {
        command.is_empty() || repository.mentions(command) || is_defined(command, repository)
    };
    one(command) || command.contains(" && ") && command.split(" && ").all(|c| one(c.trim()))
}

/// Whether the command names something the repository defines: a package script, a build target or a folder.
fn is_defined(command: &str, repository: &Repository) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    match words[..] {
        ["npm" | "pnpm" | "yarn" | "bun", "run", script, ..] => {
            repository.named(&["package.json"]).iter().any(|text| {
                serde_json::from_str::<serde_json::Value>(text)
                    .is_ok_and(|file| file["scripts"][script].is_string())
            })
        }
        ["make", target, ..] => {
            has_target(target, &["Makefile", "makefile", "GNUmakefile"], repository)
        }
        ["just", target, ..] => {
            has_target(target, &["justfile", "Justfile", ".justfile"], repository)
        }
        ["cd", folder] => {
            matches!(folder, "." | ".." | "-" | "~")
                || repository.has_folder(folder.trim_matches(['"', '\'']))
        }
        _ => false,
    }
}

/// Whether one of the `files` has a line `target …:`.
fn has_target(target: &str, files: &[&str], repository: &Repository) -> bool {
    repository.named(files).iter().any(|text| {
        text.lines().any(|line| {
            line.trim_start_matches('@')
                .strip_prefix(target)
                .is_some_and(|rest| {
                    let sign = rest.trim_start();
                    rest.starts_with([':', ' '])
                        && rest.contains(':')
                        && !sign.starts_with(":=")
                        && !sign.starts_with('=')
                })
        })
    })
}

/// `command` without the comment after it.
fn without_comment(command: &str) -> &str {
    let mut quote = None;
    let mut last = ' ';
    for (at, c) in command.char_indices() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c == '#' && last.is_whitespace() => return command[..at].trim_end(),
            None => {}
        }
        last = c;
    }
    command
}
