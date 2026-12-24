//! Where a file can state a reason: anywhere in a document or in GitHub's own YAML, but in other code and settings only
//! in comments and doc strings.

use super::shell::heredoc;
use std::collections::HashMap;
use std::ops::Range;

/// Whether the file at `path` is prose. Decided by its name, not by what a job calls it.
pub fn is_prose(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    if name == "cmakelists.txt" || (name.starts_with("requirements") && name.ends_with(".txt")) {
        return false;
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => matches!(
            ext,
            "md" | "markdown"
                | "mdown"
                | "mdx"
                | "txt"
                | "rst"
                | "adoc"
                | "asciidoc"
                | "org"
                | "rdoc"
                | "textile"
        ),
        _ => matches!(
            name.as_str(),
            "readme"
                | "license"
                | "licence"
                | "copying"
                | "notice"
                | "authors"
                | "changelog"
                | "changes"
                | "news"
                | "contributing"
                | "security"
                | "install"
                | "hacking"
                | "todo"
        ),
    }
}

/// Whether the file at `path` is one of the repository's YAML files for GitHub: issue forms, workflows and the like,
/// whose text is mostly messages for people.
pub fn is_github_yaml(path: &str) -> bool {
    path.starts_with(".github/") && (path.ends_with(".yml") || path.ends_with(".yaml"))
}

/// A quote sign without its pair in this many characters isn't a string.
const LONGEST_STRING: usize = 5_000;

/// How a language writes comments and strings.
#[derive(Clone, Copy)]
struct Syntax {
    line: &'static [&'static str],
    block: &'static [(&'static str, &'static str)],
    /// Quote signs whose strings end on their line.
    strings: &'static str,
    /// Quote signs whose strings may span lines.
    long_strings: &'static str,
    /// `'` holds one character, as in Rust and C.
    chars: bool,
    /// A quote sign right after a letter opens a string too, as in Python's `r"…"`.
    prefixed: bool,
    /// What triple quotes hold.
    triple: Triple,
    /// Lines of text that no sign on them marks.
    text: Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Triple {
    /// They mean nothing.
    No,
    /// Documentation, on a line of their own.
    Doc,
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Text {
    No,
    /// What follows `<<EOF`.
    Heredoc,
    /// The same in Ruby, where `<< word` is something else.
    RubyHeredoc,
    /// What is indented under `key: |`.
    YamlBlock,
}

const C: Syntax = Syntax {
    line: &["//"],
    block: &[("/*", "*/")],
    strings: "",
    long_strings: "\"",
    chars: true,
    prefixed: false,
    triple: Triple::No,
    text: Text::No,
};
const SCRIPT: Syntax = Syntax {
    strings: "\"'",
    long_strings: "`",
    chars: false,
    ..C
};
const HASH: Syntax = Syntax {
    line: &["#"],
    block: &[],
    strings: "\"'",
    long_strings: "",
    chars: false,
    prefixed: false,
    triple: Triple::No,
    text: Text::No,
};
const DASH: Syntax = Syntax {
    line: &["--"],
    ..HASH
};
const MARKUP: Syntax = Syntax {
    line: &[],
    block: &[("<!--", "-->")],
    strings: "",
    ..HASH
};

/// `None`: a language Slice doesn't know, or one without comments.
fn syntax(path: &str) -> Option<Syntax> {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    Some(match ext {
        "rs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "cs" | "java" | "kt" | "kts"
        | "swift" | "scala" | "m" | "mm" | "zig" | "sol" | "proto" | "glsl" | "wgsl" | "metal"
        | "ino" => C,
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "go" | "dart" | "groovy"
        | "gradle" | "qml" | "jsonc" | "json5" | "scss" | "sass" | "less" => SCRIPT,
        "json" | "lock" => return None,
        "css" => Syntax {
            line: &[],
            ..SCRIPT
        },
        "php" | "tf" | "hcl" => Syntax {
            line: &["//", "#"],
            ..SCRIPT
        },
        "vue" | "svelte" | "astro" => Syntax {
            block: &[("/*", "*/"), ("<!--", "-->")],
            ..SCRIPT
        },
        "fs" | "fsi" | "fsx" => Syntax {
            block: &[("(*", "*)")],
            ..C
        },
        "ml" | "mli" => Syntax {
            line: &[],
            block: &[("(*", "*)")],
            ..C
        },
        "py" | "pyi" => Syntax {
            prefixed: true,
            triple: Triple::Doc,
            ..HASH
        },
        "ex" | "exs" => Syntax {
            triple: Triple::Doc,
            ..HASH
        },
        "toml" => Syntax {
            triple: Triple::Text,
            ..HASH
        },
        "yml" | "yaml" => Syntax {
            text: Text::YamlBlock,
            ..HASH
        },
        "rb" | "rake" | "gemspec" => Syntax {
            block: &[("=begin", "\n=end")],
            text: Text::RubyHeredoc,
            ..HASH
        },
        "nix" => Syntax {
            block: &[("/*", "*/")],
            ..HASH
        },
        "ps1" => Syntax {
            block: &[("<#", "#>")],
            ..HASH
        },
        "sql" => Syntax {
            block: &[("/*", "*/")],
            ..DASH
        },
        "lua" => Syntax {
            block: &[("--[[", "]]")],
            ..DASH
        },
        "hs" | "elm" => Syntax {
            block: &[("{-", "-}")],
            strings: "\"",
            ..DASH
        },
        "ada" | "adb" | "ads" | "vhd" => DASH,
        "html" | "htm" | "xml" | "svg" | "plist" | "xaml" | "csproj" => MARKUP,
        "clj" | "cljs" | "el" | "lisp" | "scm" | "asm" => Syntax {
            line: &[";"],
            strings: "\"",
            ..HASH
        },
        "ini" => Syntax {
            line: &[";", "#"],
            ..HASH
        },
        "tex" | "erl" => Syntax {
            line: &["%"],
            strings: "",
            ..HASH
        },
        "bat" | "cmd" => Syntax {
            line: &["rem ", "REM ", "::"],
            strings: "\"",
            ..HASH
        },
        // Shell, Make, Docker, dotfiles and most other configuration.
        _ => Syntax {
            text: Text::Heredoc,
            ..HASH
        },
    })
}

/// The bytes of `text`, the file at `path`, that can state a reason. This decides it; what says so elsewhere has to
/// follow: `ask_again` in `prompt.rs`, `prompts/page.md` and `prompts/reason_check.md` tell the jobs, `in_comment` in
/// `sources.rs` tells which of these are comments, and decision 9 and "Checks before saving" in `docs/AUTO_WIKI.md` tell
/// people.
pub fn stating(path: &str, text: &str) -> Vec<Range<usize>> {
    match is_prose(path) || is_github_yaml(path) {
        true => std::iter::once(0..text.len()).collect(),
        false => comments(path, text),
    }
}

/// The bytes of `text`, the code or settings file at `path`, in its comments and doc strings.
pub fn comments(path: &str, text: &str) -> Vec<Range<usize>> {
    let Some(syntax) = syntax(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut ends = Ends::new(text);
    // Whether code came before this, whether this line is empty so far, and the last sign of code.
    let (mut code_before, mut line_empty, mut last) = (false, true, '\n');
    // How many brackets are open.
    let mut depth = 0usize;
    let (mut at, mut line_start, mut line_end) = (0, 0, 0);
    // Where this line's comment starts.
    let mut code_end = None;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        if at >= line_end {
            line_end = rest.find('\n').map_or(text.len(), |n| at + n);
        }
        let line = &text[at..line_end.max(at)];
        // Python's r"""…""" is documentation too.
        let prefix = usize::from(line_empty && matches!(c, 'r' | 'R' | 'u' | 'U'));
        let quotes = rest.get(prefix..prefix + 3);
        if let Some(quotes @ ("\"\"\"" | "'''")) = quotes.filter(|_| syntax.triple != Triple::No) {
            let inner = prefix + 3;
            let end = rest[inner..]
                .find(quotes)
                .map_or(rest.len(), |n| n + inner + 3);
            // Under `def …:` or first in the file, and not a value in a list or a dictionary.
            let doc =
                line_empty && depth == 0 && (!code_before || last == ':') || after_doc(&text[..at]);
            if doc && syntax.triple == Triple::Doc {
                out.push(at..at + end);
            }
            (code_before, line_empty, last) = (true, false, '"');
            at += end;
            continue;
        }
        let block = syntax.block.iter().find(|(open, _)| {
            rest.starts_with(open)
                // Ruby's stands at the start of a line, and `(*)` is F#'s name for `*`.
                && (*open != "=begin" || at == line_start)
                && !(*open == "(*" && rest.starts_with("(*)"))
        });
        if let Some((open, close)) = block {
            let end = rest[open.len()..]
                .find(close)
                .map_or(rest.len(), |n| n + open.len() + close.len());
            out.push(at..at + end);
            at += end;
            continue;
        }
        let sign = syntax.line.iter().any(|sign| rest.starts_with(sign));
        // PHP's `#[Attribute("…")]` is code.
        let attribute = path.ends_with(".php") && rest.starts_with("#[");
        if sign && !attribute && comment_fits(&text[..at], c) {
            out.push(at..at + line.len());
            code_end = Some(at);
            at += line.len();
            continue;
        }
        if c == '\n' {
            let code = &text[line_start..code_end.unwrap_or(at)];
            at += 1 + text_under(syntax.text, code, at + 1, &mut ends);
            (line_empty, line_start, code_end) = (true, at, None);
            continue;
        }
        if !c.is_whitespace() {
            (code_before, line_empty, last) = (true, false, c);
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        at += string(&syntax, line, at, &mut ends).unwrap_or(c.len_utf8());
    }
    out
}

/// Where in a text the last end of its strings and here-documents stands, each noted once: without it, a text full of
/// openings would be read to its end for every one of them.
struct Ends<'a> {
    text: &'a str,
    /// Where the last line starts that holds only this word.
    words: Option<HashMap<&'a str, usize>>,
    /// Where the last `"` stands that has this many `#` after it, or more.
    raw: Option<Vec<usize>>,
}

impl<'a> Ends<'a> {
    fn new(text: &'a str) -> Self {
        Ends {
            text,
            words: None,
            raw: None,
        }
    }

    /// Whether a line with only `word` starts at `from` or later.
    fn has_line(&mut self, word: &str, from: usize) -> bool {
        let words = self.words.get_or_insert_with(|| {
            let mut at = 0;
            let mut words = HashMap::new();
            for line in self.text.split_inclusive('\n') {
                let text = line.trim();
                if text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    words.insert(text, at);
                }
                at += line.len();
            }
            words
        });
        words.get(word).is_some_and(|last| *last >= from)
    }

    /// Whether a `"` with `signs` times `#` after it stands at `from` or later.
    fn has_raw(&mut self, signs: usize, from: usize) -> bool {
        let raw = self.raw.get_or_insert_with(|| {
            let mut raw = Vec::new();
            for (at, _) in self.text.match_indices('"') {
                let after = self.text[at + 1..].bytes().take_while(|b| *b == b'#');
                for (n, _) in std::iter::once(b'"').chain(after).enumerate() {
                    match raw.get_mut(n) {
                        Some(last) => *last = at,
                        None => raw.push(at),
                    }
                }
            }
            raw
        });
        raw.get(signs).is_some_and(|last| *last >= from)
    }
}

/// How many bytes from `at` on, where the lines after `code` start, are text that `code` opened.
fn text_under(kind: Text, code: &str, at: usize, ends: &mut Ends) -> usize {
    let rest = &ends.text[at..];
    let lines = || {
        rest.split_inclusive('\n').scan(0, |end, line| {
            *end += line.len();
            Some((line, *end))
        })
    };
    match kind {
        Text::No => 0,
        Text::Heredoc | Text::RubyHeredoc => heredoc(code, kind == Text::RubyHeredoc)
            .filter(|word| ends.has_line(word, at))
            .and_then(|word| lines().find(|(line, _)| line.trim() == word))
            .map_or(0, |(_, end)| end),
        Text::YamlBlock => {
            let Some(indent) = yaml_block(code) else {
                return 0;
            };
            let under = |line: &str| {
                let text = line.trim_start_matches(' ');
                text.trim().is_empty() || line.len() - text.len() > indent
            };
            let last = lines().take_while(|(line, _)| under(line)).last();
            last.map_or(0, |(_, end)| end)
        }
    }
}

/// The indent that the text under `code` must pass, when `code` ends in a block sign: `key: |`, `- >-`.
fn yaml_block(code: &str) -> Option<usize> {
    let code = code.trim_end();
    let before = code
        .trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-'))
        .strip_suffix(['|', '>'])?;
    if !before.is_empty() && !before.ends_with(' ') {
        return None;
    }
    // Under `- key: |` it's the key's indent that counts, under `- |` the dash's.
    let mut from = before.len() - before.trim_start().len();
    while let Some(item) = before[from..].strip_prefix("- ") {
        let item = item.trim_start();
        if item.is_empty() {
            break;
        }
        from = before.len() - item.len();
    }
    Some(from)
}

/// `https://` doesn't start a comment, nor does the `#` of `a#b`.
fn comment_fits(before: &str, sign: char) -> bool {
    match before.chars().next_back() {
        None => true,
        Some(last) if sign == '/' => last != ':',
        Some(last) => last.is_whitespace(),
    }
}

/// Whether `before` ends in Elixir's `@doc` or `@moduledoc`, on the same line.
fn after_doc(before: &str) -> bool {
    before
        .trim_end_matches(|c: char| c != '\n' && c.is_whitespace())
        .ends_with("doc")
}

/// How many `#` stand between Rust's `r` for a raw string and the quote after `before`. `None`: there is no such `r`.
fn raw(before: &str) -> Option<usize> {
    let word = before.trim_end_matches('#');
    let start = word.strip_suffix("br").or_else(|| word.strip_suffix('r'))?;
    let whole = !start.ends_with(|c: char| c.is_alphanumeric() || c == '_');
    whole.then_some(before.len() - word.len())
}

/// The length of the string that starts at `at`, when one does. `line` is the rest of its line.
fn string(syntax: &Syntax, line: &str, at: usize, ends: &mut Ends) -> Option<usize> {
    let (before, rest) = ends.text.split_at(at);
    let quote = rest.chars().next()?;
    if quote == '\'' && syntax.chars {
        // `'a'` and `'\u{1f}'`, but not the lifetime `'a`.
        let inner = line.get(1..)?;
        let end = match inner.starts_with('\\') {
            true => 2 + inner.get(2..)?.find('\'')?,
            false => inner.chars().next()?.len_utf8(),
        };
        return (inner[end..].starts_with('\'') && end <= 10).then_some(end + 2);
    }
    let long = syntax.long_strings.contains(quote);
    let within = match quote {
        _ if long => rest,
        // An apostrophe in a word isn't a quote.
        _ if syntax.strings.contains(quote)
            && (syntax.prefixed || !before.ends_with(char::is_alphanumeric)) =>
        {
            line
        }
        _ => return None,
    };
    if syntax.chars
        && let Some(signs) = raw(before)
    {
        // Rust's r"…" and r#"…"#, where `\` is a sign like any other.
        if !ends.has_raw(signs, at + 1) {
            return None;
        }
        let close = format!("\"{}", "#".repeat(signs));
        return within[1..].find(&close).map(|end| end + 2);
    }
    let mut escaped = false;
    let mut signs = within[1..].char_indices().take(LONGEST_STRING);
    let end = signs.find(|(_, c)| {
        let closes = *c == quote && !escaped;
        escaped = *c == '\\' && !escaped;
        closes
    });
    match end {
        Some((end, _)) => Some(end + 2),
        // Without its pair it's taken to hide the rest of its line.
        None => long.then_some(line.len().max(1)),
    }
}
