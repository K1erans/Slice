//! What a line of shell carries over to the next ones: a here-document, an open quote, a `\` at the end.

/// The word that ends the here-document `line` opens (`<<EOF`, `<< 'EOF'`, Ruby's `<<~EOF`). Whether a line with only
/// that word follows is for the caller to check: `1 << N` looks the same. With `ruby` a space after the sign makes it
/// another one: `class << self`.
pub fn heredoc(line: &str, ruby: bool) -> Option<&str> {
    line.match_indices("<<")
        .filter(|(at, _)| !line[..*at].ends_with('<') && !line[at + 2..].starts_with('<'))
        .find_map(|(at, _)| {
            let word = line[at + 2..].trim_start_matches(['-', '~']);
            let word = if ruby { word } else { word.trim_start() };
            let word = word.trim_start_matches(['"', '\'', '\\']);
            let len = word
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let named = word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
            named.then(|| &word[..len])
        })
}

/// How a line of shell ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The command ends with it.
    Whole,
    /// A `\` carries it on.
    Continued,
    /// This quote sign is still open.
    Open(char),
}

/// How `line` ends when `open` was still open before it.
pub fn end(line: &str, open: Option<char>) -> End {
    let mut quote = open;
    let mut last = ' ';
    let mut signs = line.chars();
    while let Some(c) = signs.next() {
        match quote {
            Some('\'') | None if c == '\'' => quote = quote.xor(Some('\'')),
            Some('"') | None if c == '"' => quote = quote.xor(Some('"')),
            Some('"') | None if c == '\\' => {
                if signs.next().is_none() && quote.is_none() {
                    return End::Continued;
                }
            }
            None if c == '#' && last.is_whitespace() => return End::Whole,
            _ => {}
        }
        last = c;
    }
    quote.map_or(End::Whole, End::Open)
}
