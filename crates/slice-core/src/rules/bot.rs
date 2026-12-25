//! A review bot's score (AM-11). Judges: Waiting or Blocked.
//!
//! The bot's posts and its template from the review settings are both cleaned ([`clean`]): parsed as GitHub-flavoured
//! Markdown with pulldown-cmark and reduced to the words GitHub shows. Then the template is matched with a small
//! hand-written matcher ([`find`]): no regular expressions, and linear in the post's length for a given template.

use super::condition::{BotScore, Check, Id};
use super::settings::{ReviewSettings, SETTINGS_PATH};
use super::snapshot::Snapshot;
use super::verdict::Reason;
use super::words::same_login;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// The placeholder for the score in a template.
const N: &str = "{n}";

/// Stands in for `{n}` while a template is cleaned: a private-use character no template can contain.
const SLOT: char = '\u{E000}';

/// The newest current post by `score.from` that [`find`] reads a score from with the bot's template in `settings`,
/// at or above `score.at_least`. No template for the bot: Blocked, with the login as evidence.
///
/// Current posts: review bodies on the head, check run titles and summaries and commit status descriptions on the
/// head, and issue comments last edited after `head_since` that name the head or no commit at all
/// ([`names_head_or_none`]). Newest first across all of them, by the time GitHub set:
/// a review's `submitted_at`, a check's or status's `updated_at`, a comment's `updated_at`. On a tie, reviews before
/// checks and statuses before comments, then the later in its list first, a check run's title before its summary.
/// Posts with no score are skipped. None: Waiting, "<bot> hasn't scored the latest push
/// yet". Under the minimum: Blocked, with the score as evidence. A check run counts only when the caller knows
/// its poster.
pub(super) fn check(score: &BotScore, snap: &Snapshot, settings: &ReviewSettings) -> Check {
    let bot = score.from.trim();
    let Some(template) = settings.template(bot) else {
        return Check::Unmet(Reason::blocked(
            Id::BotScore,
            bot,
            format!("No template for {bot} in {SETTINGS_PATH}"),
        ));
    };
    let found = posts(bot, snap)
        .into_iter()
        .find_map(|post| find(&clean(post), template));
    let min = score.at_least.0;
    match found {
        None => Check::Unmet(Reason::waiting(
            Id::BotScore,
            bot,
            format!("{bot} hasn't scored the latest push yet"),
        )),
        Some(n) if n >= min => Check::Holds(format!("{bot} scored {n}, at least {min}")),
        Some(n) => Check::Unmet(Reason::blocked(
            Id::BotScore,
            n.to_string(),
            format!("{bot} scored {n}, needs {min}"),
        )),
    }
}

/// Whether `find` is a usable template: exactly one `{n}` where the score goes, still there once the template is
/// cleaned (not in text GitHub doesn't show as the bot's own, such as code, a quote, a comment or struck-through
/// text), no `-` right before it (that reads as a
/// negative number, which is never a score, so the template could never match), no digit right after it, nor a
/// point and a digit (`{n}0`, `{n}.0/5`: the score would read them as its own), and at least two characters of
/// text besides it, one a letter or digit, to anchor it (`{n}/5` does, `{n}.` and `x{n}` don't). Spaces don't
/// count. `Err` holds why not, in lowercase words starting "the template". The settings parser and Slice's rule
/// editor call it, so both refuse the same templates.
pub fn validate(find: &str) -> Result<(), String> {
    tokens(find).map(|_| ())
}

/// The template cleaned into the tokens [`match_at`] walks, or why it isn't usable.
fn tokens(template: &str) -> Result<Vec<Token>, String> {
    if template.matches(N).count() != 1 {
        return Err("the template needs exactly one {n}".into());
    }
    let cleaned = clean(
        template
            .replace(SLOT, "")
            .replace(N, &SLOT.to_string())
            .trim(),
    );
    let tokens: Vec<Token> = cleaned
        .chars()
        .filter(|&c| c != ' ')
        .map(|c| match c {
            SLOT => Token::Number,
            c => Token::Char(c),
        })
        .collect();
    if !tokens.iter().any(|t| matches!(t, Token::Number)) {
        return Err(
            "the template's {n} is inside code, a quote, a comment, struck-through text or other text posts are \
             read without"
                .into(),
        );
    }
    if tokens.len() == 1 {
        return Err("the template needs text around {n}, as in `Confidence score: {n}/5`".into());
    }
    if cleaned.contains(&format!("-{SLOT}")) {
        return Err(
            "the template has a minus right before {n}, so it could only match a negative number, which is never \
             a score"
                .into(),
        );
    }
    let after: Vec<char> = cleaned
        .chars()
        .skip_while(|&c| c != SLOT)
        .skip(1)
        .take(2)
        .collect();
    let digit_after = match after[..] {
        ['.', d, ..] | [d, ..] => d.is_ascii_digit(),
        [] => false,
    };
    if digit_after {
        return Err(
            "the template has a digit right after {n}, which the score would read as its own, so it could never \
             match; put a space or other text between them"
                .into(),
        );
    }
    let anchor = || {
        tokens.iter().filter_map(|t| match t {
            Token::Char(c) => Some(*c),
            Token::Number => None,
        })
    };
    if anchor().count() < 2 || !anchor().any(char::is_alphanumeric) {
        return Err(
            "the template needs at least two characters of text besides {n}, one of them a letter or digit, as in \
             `Confidence score: {n}/5`"
                .into(),
        );
    }
    Ok(tokens)
}

/// `text` as templates see it: what GitHub shows as the post's own words. The post is parsed as GitHub-flavoured
/// Markdown (tables, strikethrough, task lists, footnotes, alerts), so every block rule (fences, indented code, lazy
/// quote lines, list items, setext headings, line ends) is CommonMark's, not ours. Left out, because they are often
/// someone else's words or not text at all:
/// - blockquotes (alerts such as `> [!TIP]` too), fenced and indented code, inline code, `~struck~` and
///   `~~struck~~` text, an image's alt text, and link reference definitions and link titles;
/// - HTML comments, `<?…>` and `<!…>` (which browsers read as comments), and the `<blockquote>`, `<q>`, `<pre>`,
///   `<code>`, `<kbd>`, `<samp>`, `<del>`, `<s>`, `<strike>` elements with their content, in any case and nested.
///   HTML state carries across Markdown blocks as it does in the browser: an unclosed comment, or tag with an open
///   attribute quote, hides the rest of the post. An unclosed element ends where the browser ends it: `<q>`,
///   `<kbd>`, `<samp>` and `<del>` with the paragraph, list item or other block they open in; `<blockquote>` and
///   `<pre>` with the block around the paragraph they open in; `<code>`, `<s>` and `<strike>` only at their end tag,
///   as the browser reopens them in every later paragraph;
/// - every other HTML tag with its attributes (`<img alt="…">`): only the text between tags is read. Block tags
///   ([`SPACED`]) separate words; any other tag joins them, as GitHub shows inline elements inline and drops the
///   tags it doesn't allow (`<template>`, `<T>`) without a space.
///
/// GitHub shows `<script>`, `<style>`, `<textarea>`, `<title>`, `<xmp>`, `<iframe>`, `<noembed>`, `<noframes>` and
/// `<plaintext>` tags as text (GFM's tagfilter), so those tags are read as text, attributes included, and so is
/// what they hold. `<details>` content stays: bots put their real summaries there. Emphasis, heading `#`s, list
/// markers, task list boxes and link brackets go; a link reads as its text. Footnotes go where GitHub shows them:
/// after the text, in the order they are first referenced (also from a quote), and not at all when nothing references
/// them; a definition's HTML is read there, not where it stands. A line ends at LF, CRLF or a lone CR. Every run of whitespace becomes a single space, and everything is lowercase.
pub fn clean(text: &str) -> String {
    // pulldown-cmark misses some lone-CR line ends (a fence after `text\r` reads as text), so make them LF first.
    let text = if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    };
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM;
    let mut reader = Reader::default();
    // Footnote definitions by label, as events, the one being collected (with how deep its definitions nest), and
    // the labels in the order they are first referenced.
    let mut notes: HashMap<String, Vec<Event<'static>>> = HashMap::new();
    let mut note: Option<(String, Vec<Event<'static>>, usize)> = None;
    let mut referenced: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut refer = |label: &str, referenced: &mut Vec<String>| {
        let label = label.to_lowercase();
        if seen.insert(label.clone()) {
            referenced.push(label);
        }
    };
    // GitHub lifts every footnote definition out of the text, wherever it is (in a quote too), and shows the
    // referenced ones after the text: a definition is read there, not where it stands.
    for event in Parser::new_ext(&text, options) {
        if let Some((label, events, depth)) = &mut note {
            match &event {
                Event::Start(Tag::FootnoteDefinition(_)) => *depth += 1,
                Event::End(TagEnd::FootnoteDefinition) => *depth -= 1,
                // GitHub numbers footnotes in document order, counting references inside definitions where they
                // stand, even in a definition nothing refers to.
                Event::FootnoteReference(r) => refer(r, &mut referenced),
                _ => {}
            }
            events.push(event.into_static());
            if *depth == 0 {
                let (label, events) = (std::mem::take(label), std::mem::take(events));
                // The first definition of a label wins, as on GitHub.
                notes.entry(label).or_insert(events);
                note = None;
            }
            continue;
        }
        match &event {
            Event::Start(Tag::FootnoteDefinition(label)) => {
                note = Some((label.to_lowercase(), vec![event.into_static()], 1));
                continue;
            }
            // A reference GitHub renders, even in text read without (a quote), brings its footnote to the end.
            Event::FootnoteReference(label) => refer(label, &mut referenced),
            _ => {}
        }
        reader.read(event);
    }
    // The footnotes, after the text and in the browser state it left, in the order first referenced, inside the
    // markup GitHub writes around them, which ends a tag or bogus comment the text left open.
    let mut shown = referenced
        .iter()
        .filter_map(|label| notes.remove(label))
        .peekable();
    if shown.peek().is_some() {
        reader.html.scan(
            "<section class=\"footnotes\" data-footnotes><ol>",
            &mut reader.out,
            false,
        );
    }
    for (k, events) in shown.enumerate() {
        let open = format!("<li id=\"fn-{}\"><p>", k + 1);
        reader.html.scan(&open, &mut reader.out, false);
        for event in events {
            reader.read(event);
        }
        reader.html.scan("</p></li>", &mut reader.out, false);
    }
    reader.out.text
}

/// Reads Markdown events into the cleaned text, keeping the browser's view of the raw HTML across them.
#[derive(Default)]
struct Reader {
    out: Out,
    html: Html,
    /// How deep inside a left-out Markdown construct, and whether raw HTML in it still reaches the page.
    skip: usize,
    skip_renders_html: bool,
    /// Whether each Markdown tag open here is a block, which ends the inline HTML elements opened in it.
    tags: Vec<bool>,
}

impl Reader {
    fn read(&mut self, event: Event) {
        let shown = self.skip == 0;
        let out = &mut self.out;
        match event {
            Event::Start(tag) => {
                let block = block(&tag);
                self.tags.push(block);
                if block {
                    self.html.open_block(matches!(tag, Tag::Paragraph));
                }
                if self.skip > 0 {
                    self.skip += 1;
                } else if left_out(&tag) {
                    self.skip = 1;
                    self.skip_renders_html = !matches!(tag, Tag::Image { .. });
                }
                if !inline(&tag) {
                    out.space = true;
                }
            }
            Event::End(end) => {
                if self.tags.pop() == Some(true) {
                    self.html.close_block();
                }
                self.skip = self.skip.saturating_sub(1);
                if !matches!(
                    end,
                    TagEnd::Emphasis | TagEnd::Strong | TagEnd::Link | TagEnd::Image
                ) {
                    out.space = true;
                }
            }
            Event::Text(t) if shown && !self.html.hides() => out.push(&t),
            Event::Html(raw) | Event::InlineHtml(raw) if shown || self.skip_renders_html => {
                self.html.scan(&raw, out, shown);
            }
            Event::Text(_) | Event::Html(_) | Event::InlineHtml(_) => {}
            Event::Code(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::Rule
            | Event::TaskListMarker(_)
            | Event::FootnoteReference(_) => out.space = true,
        }
    }
}

/// The Markdown constructs whose content isn't the bot's own visible words.
fn left_out(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::BlockQuote(_)
            | Tag::CodeBlock(_)
            | Tag::Strikethrough
            | Tag::Image { .. }
            | Tag::MetadataBlock(_)
    )
}

/// Markdown that GitHub renders as an HTML block element, such as `<p>` or `<li>`.
fn block(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Paragraph
            | Tag::Heading { .. }
            | Tag::BlockQuote(_)
            | Tag::CodeBlock(_)
            | Tag::List(_)
            | Tag::Item
            | Tag::FootnoteDefinition(_)
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::Table(_)
            | Tag::TableHead
            | Tag::TableRow
            | Tag::TableCell
    )
}

/// Inline Markdown that joins its text to the words around it.
fn inline(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Emphasis | Tag::Strong | Tag::Link { .. } | Tag::Image { .. }
    )
}

/// The cleaned text so far, and whether a space is owed before the next character.
#[derive(Default)]
struct Out {
    text: String,
    space: bool,
}

impl Out {
    fn push(&mut self, text: &str) {
        for c in text.chars() {
            if c.is_whitespace() {
                self.space = true;
            } else {
                if self.space && !self.text.is_empty() {
                    self.text.push(' ');
                }
                self.space = false;
                self.text.extend(c.to_lowercase());
            }
        }
    }
}

/// The HTML elements whose content GitHub shows as quoted, code, keyboard input, sample output or struck through.
const HIDDEN: [&str; 9] = [
    "blockquote",
    "q",
    "pre",
    "code",
    "kbd",
    "samp",
    "del",
    "s",
    "strike",
];

/// The hidden elements the browser reopens in each later block until their end tag (HTML's formatting elements).
const REOPENED: [&str; 3] = ["code", "s", "strike"];

/// The hidden elements that close the paragraph they start in, and that any later end tag of theirs closes.
const BLOCKS: [&str; 2] = ["blockquote", "pre"];

/// The tags GitHub shows as text (GFM's tagfilter).
const ESCAPED: [&str; 9] = [
    "title",
    "textarea",
    "style",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "script",
    "plaintext",
];

/// HTML's block elements and line breaks, whose tags separate words as GitHub shows them. Every other tag
/// joins the words around it (`x<b>y</b>` and `x<foo>y` read "xy"): GitHub shows inline elements inline and drops
/// the tags it doesn't allow, such as `<template>` or `<T>`, without a space.
const SPACED: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "caption",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "h7",
    "h8",
    "header",
    "hgroup",
    "hr",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// The browser's view of the raw HTML seen so far, which Markdown blocks don't reset.
#[derive(Default)]
struct Html {
    /// Inside a comment, until this text: `-->`, or `>` for `<?…>` and `<!…>`.
    comment: Option<&'static str>,
    /// Inside a tag, until its `>`.
    tag: Option<OpenTag>,
    /// The left-out elements open around this point, innermost last.
    hidden: Vec<Hidden>,
    /// The Markdown blocks open around this point, innermost last: whether each is a paragraph.
    blocks: Vec<bool>,
}

/// A left-out element and how many Markdown blocks were open around it.
struct Hidden {
    name: &'static str,
    depth: usize,
}

/// A tag not yet closed by its `>`: where in its attributes it is, the left-out element it starts or ends, and
/// whether it leaves a space between the words around it.
struct OpenTag {
    at: Attr,
    starts: bool,
    element: Option<&'static str>,
    spaced: bool,
}

impl Html {
    /// Whether text here is hidden: inside a comment, a tag or a left-out element.
    fn hides(&self) -> bool {
        self.comment.is_some() || self.tag.is_some() || !self.hidden.is_empty()
    }

    fn open_block(&mut self, paragraph: bool) {
        self.blocks.push(paragraph);
    }

    /// Ends the innermost Markdown block.
    fn close_block(&mut self) {
        let depth = self.blocks.len();
        self.blocks.pop();
        self.close_inside(depth);
    }

    /// Ends the left-out elements opened `depth` or more blocks deep, as the browser does when it ends the block they
    /// are in. The ones it reopens stay, now outside that block, so depths never decrease along `hidden` and only
    /// the elements ended are visited.
    fn close_inside(&mut self, depth: usize) {
        let from = self
            .hidden
            .iter()
            .rposition(|h| h.depth < depth)
            .map_or(0, |k| k + 1);
        let reopened: Vec<Hidden> = self
            .hidden
            .drain(from..)
            .filter(|h| REOPENED.contains(&h.name))
            .map(|h| Hidden {
                name: h.name,
                depth: depth - 1,
            })
            .collect();
        self.hidden.extend(reopened);
    }

    /// A left-out element's start tag. `<blockquote>` and `<pre>` end the paragraph they are in.
    fn start(&mut self, name: &'static str) {
        let mut depth = self.blocks.len();
        if BLOCKS.contains(&name) && self.blocks.last() == Some(&true) {
            self.close_inside(depth);
            depth -= 1;
        }
        self.hidden.push(Hidden { name, depth });
    }

    /// A left-out element's end tag. It closes the innermost such element and every one inside it. As in the
    /// browser, an end tag doesn't reach past a Markdown block, `<blockquote>` or `<pre>` opened since, except for
    /// those two and the elements the browser reopens, which their end tag always closes.
    fn end(&mut self, name: &'static str) {
        let Some(k) = self.hidden.iter().rposition(|h| h.name == name) else {
            return;
        };
        let reaches = REOPENED.contains(&name)
            || BLOCKS.contains(&name)
            || (self.hidden[k].depth == self.blocks.len()
                && self.hidden[k + 1..]
                    .iter()
                    .all(|h| !BLOCKS.contains(&h.name)));
        if reaches {
            self.hidden.truncate(k);
        }
    }

    /// Reads raw HTML, writing the text between tags to `out` when `shown` and nothing hides it.
    fn scan(&mut self, raw: &str, out: &mut Out, shown: bool) {
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if let Some(end) = self.comment {
                let Some(at) = raw[i..].find(end) else { return };
                i += at + end.len();
                self.comment = None;
                out.space = true;
                continue;
            }
            if let Some(tag) = &mut self.tag {
                let Some(at) = tag_end(&bytes[i..], &mut tag.at) else {
                    return;
                };
                i += at + 1;
                let tag = self.tag.take().expect("open tag");
                match (tag.element, tag.starts) {
                    (Some(name), true) => self.start(name),
                    (Some(name), false) => self.end(name),
                    (None, _) => {}
                }
                if tag.spaced {
                    out.space = true;
                }
                continue;
            }
            let next = raw[i..].find('<').map_or(raw.len(), |at| i + at);
            if shown && self.hidden.is_empty() {
                out.push(&decode(&raw[i..next]));
            }
            i = next;
            let rest = &bytes[i..];
            if rest.is_empty() {
                break;
            }
            if rest.starts_with(b"<!--") {
                self.comment = Some("-->");
                i += 4;
            } else if rest.starts_with(b"<?") || rest.starts_with(b"<!") {
                self.comment = Some(">");
                i += 2;
            } else if let Some((starts, name_end)) =
                tag_name(rest).filter(|&(_, end)| !escaped(rest, end))
            {
                let name = &raw[i + if starts { 1 } else { 2 }..i + name_end];
                // The name runs to whitespace, `/` or `>` (`<del_x>` is no `<del>`).
                let name = match rest.get(name_end) {
                    Some(c) if !c.is_ascii_whitespace() && *c != b'/' && *c != b'>' => "",
                    _ => name,
                };
                let element = HIDDEN
                    .iter()
                    .find(|h| h.eq_ignore_ascii_case(name))
                    .copied();
                self.tag = Some(OpenTag {
                    at: Attr::TagName,
                    starts,
                    element,
                    spaced: SPACED.iter().any(|t| t.eq_ignore_ascii_case(name)),
                });
                i += name_end;
            } else {
                // A `<` that starts no tag is text, as in `a<3` or `x < y`, and so is one GitHub escapes.
                if shown && self.hidden.is_empty() {
                    out.push("<");
                }
                i += 1;
            }
        }
    }
}

/// The text between raw HTML tags as the browser shows it, with its character references decoded: numeric ones
/// (`&#49;`, `&#x31;`), `&nbsp;` (a space, as everywhere else in the cleaned text) and every other name HTML5 knows.
/// As in the browser, a numeric reference or one of the older names may go without its `;`,
/// and one that names no character is shown as written. A decoded `<` is text: it never starts a tag.
fn decode(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('&') {
        return text.into();
    }
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        decoded.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some((c, len)) = reference(rest) {
            decoded.push(c);
            rest = &rest[len..];
        } else if let Some((text, len)) = named(rest) {
            decoded.push_str(&text);
            rest = &rest[len..];
        } else {
            decoded.push('&');
            rest = &rest[1..];
        }
    }
    decoded.push_str(rest);
    decoded.into()
}

/// The character the reference at the start of `text` (at its `&`) stands for, and the reference's length.
fn reference(text: &str) -> Option<(char, usize)> {
    let semicolon = |len: usize| len + usize::from(text[len..].starts_with(';'));
    if let Some(number) = text.strip_prefix("&#") {
        let (hex, from) = match number.as_bytes().first() {
            Some(b'x' | b'X') => (true, 3),
            _ => (false, 2),
        };
        let digits = text[from..]
            .bytes()
            .take_while(|b| {
                if hex {
                    b.is_ascii_hexdigit()
                } else {
                    b.is_ascii_digit()
                }
            })
            .count();
        if digits == 0 {
            return None;
        }
        let value = u32::from_str_radix(&text[from..from + digits], if hex { 16 } else { 10 }).ok();
        // Zero, a surrogate or a number past Unicode shows the replacement character.
        let c = value
            .filter(|&v| v != 0)
            .and_then(char::from_u32)
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        return Some((c, semicolon(from + digits)));
    }
    // The names, their characters and whether the browser reads them without a `;`.
    const NAMED: [(&str, char, bool); 6] = [
        ("amp", '&', true),
        ("lt", '<', true),
        ("gt", '>', true),
        ("quot", '"', true),
        ("apos", '\'', false),
        ("nbsp", ' ', true),
    ];
    NAMED.iter().find_map(|&(name, c, bare)| {
        let after = 1 + name.len();
        (text.get(1..after) == Some(name)).then_some(())?;
        if text[after..].starts_with(';') {
            Some((c, after + 1))
        } else {
            bare.then_some((c, after))
        }
    })
}

/// Any other name HTML5 knows, written with its `;` (`&colon;`, `&hellip;`), decoded as CommonMark decodes it in
/// Markdown text, and the reference's length.
fn named(text: &str) -> Option<(String, usize)> {
    let len = 1 + text[1..]
        .bytes()
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    if len == 1 || !text[len..].starts_with(';') {
        return None;
    }
    let reference = &text[..=len];
    let decoded: String = Parser::new(reference)
        .filter_map(|event| match event {
            Event::Text(text) => Some(text.into_string()),
            _ => None,
        })
        .collect();
    (decoded != reference).then_some((decoded, len + 1))
}

/// Whether the tag in `rest` (starting at `<`, its name ending at `name_end`) is one GitHub shows as text: an
/// [`ESCAPED`] name followed by whitespace, `>` or `/>`, as cmark-gfm's tagfilter checks it.
fn escaped(rest: &[u8], name_end: usize) -> bool {
    let from = if rest.get(1) == Some(&b'/') { 2 } else { 1 };
    let name = &rest[from..name_end];
    ESCAPED
        .iter()
        .any(|e| e.as_bytes().eq_ignore_ascii_case(name))
        && match rest.get(name_end) {
            Some(b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r' | b'>') => true,
            Some(b'/') => rest.get(name_end + 1) == Some(&b'>'),
            _ => false,
        }
}

/// Whether `rest` (starting at `<`) starts a start tag (`<img`) or an end tag (`</del`), and where its name ends.
fn tag_name(rest: &[u8]) -> Option<(bool, usize)> {
    let (starts, from) = if rest.get(1) == Some(&b'/') {
        (false, 2)
    } else {
        (true, 1)
    };
    if !rest.get(from)?.is_ascii_alphabetic() {
        return None;
    }
    let len = rest[from..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'-')
        .count();
    Some((starts, from + len))
}

/// Where the `>` that ends a tag is in `rest`, outside attribute values; `at` is where in the tag the browser is at
/// the start, and at the end when there is no such `>`. These are HTML's tokenizer states: a quote opens a value only
/// right after an attribute name's `=` (`<div title="x`), and is part of a name anywhere else (`<a b"c>`, `<a"b ="x>`
/// ends at its `>`).
fn tag_end(rest: &[u8], at: &mut Attr) -> Option<usize> {
    for (k, &c) in rest.iter().enumerate() {
        let space = c.is_ascii_whitespace();
        *at = match *at {
            Attr::Quoted(q) if c == q => Attr::BeforeName,
            Attr::Quoted(q) => Attr::Quoted(q),
            _ if c == b'>' => return Some(k),
            Attr::TagName | Attr::Unquoted if space => Attr::BeforeName,
            Attr::TagName if c == b'/' => Attr::BeforeName,
            Attr::TagName => Attr::TagName,
            Attr::Unquoted => Attr::Unquoted,
            Attr::BeforeName if space || c == b'/' => Attr::BeforeName,
            // A name can start with `=`: it isn't a value yet.
            Attr::BeforeName => Attr::Name,
            Attr::Name | Attr::AfterName if space => Attr::AfterName,
            Attr::Name | Attr::AfterName if c == b'/' => Attr::BeforeName,
            Attr::Name | Attr::AfterName if c == b'=' => Attr::BeforeValue,
            Attr::Name | Attr::AfterName => Attr::Name,
            Attr::BeforeValue if space => Attr::BeforeValue,
            Attr::BeforeValue if c == b'"' || c == b'\'' => Attr::Quoted(c),
            Attr::BeforeValue => Attr::Unquoted,
        };
    }
    None
}

/// Where in a tag the browser is (HTML's tokenizer states).
#[derive(Clone, Copy)]
enum Attr {
    /// In the tag's name, past the letters [`tag_name`] read (`<a"b`).
    TagName,
    /// Before an attribute name.
    BeforeName,
    /// In an attribute name.
    Name,
    /// After an attribute name, before any `=`.
    AfterName,
    /// After `=`, before the value.
    BeforeValue,
    /// In a value quoted with this quote.
    Quoted(u8),
    /// In an unquoted value.
    Unquoted,
}

/// The score in the last match of `template` in `cleaned_text` (already passed through [`clean`]). The template
/// is cleaned here. `{n}` matches a whole number or a decimal with a digit before its point (`4`, `4.5`, not `.5`),
/// read as far as it goes, and never one right after a digit or a `-` (`-3` is no score), nor the decimals of
/// another number (`4.5` holds no `5`). A match needs a boundary at both ends: the text's start or end, or a
/// character that isn't a letter or digit, so `{n}/5` doesn't read "4/50". Spacing doesn't matter: the text may
/// have a space between any two parts of the template, with or without one in the template, so `{n}/5` reads
/// "4 / 5". The last match is the post's most recent score: a bot that
/// writes "Previous confidence score: 5/5 … Confidence score: 2/5" scored 2. None when nothing matches or
/// [`validate`] refuses the template.
pub fn find(cleaned_text: &str, template: &str) -> Option<f64> {
    let tokens = tokens(template).ok()?;
    let text: Vec<char> = cleaned_text.chars().collect();
    (0..text.len())
        .rev()
        .find_map(|start| match_at(&text, start, &tokens))
}
/// One piece of a cleaned template.
enum Token {
    Char(char),
    Number,
}

/// The number when `tokens` match `text` from `start`, with a boundary before `start` and after the match. A space in
/// the text may come before any token but the first; cleaned text has at most one in a row, so skipping it when
/// present never needs backtracking.
fn match_at(text: &[char], start: usize, tokens: &[Token]) -> Option<f64> {
    if start > 0 && text[start - 1].is_alphanumeric() {
        return None;
    }
    let mut i = start;
    let mut number = None;
    for token in tokens {
        if i > start && text.get(i) == Some(&' ') {
            i += 1;
        }
        match token {
            Token::Char(c) => {
                if text.get(i) != Some(c) {
                    return None;
                }
                i += 1;
            }
            Token::Number => {
                if i > 0 && (text[i - 1].is_ascii_digit() || text[i - 1] == '-') {
                    return None;
                }
                // Nor digits after a point unless the point ends a word ("good.5/5"): "4.5" holds no score 5,
                // and ".5" isn't one either.
                if i > 0 && text[i - 1] == '.' && !(i > 1 && text[i - 2].is_alphabetic()) {
                    return None;
                }
                // Nor the digits after a decimal comma outside the template: "2,5/5" holds no
                // score 5, while an explicit comma prefix like "GPT-4,{n}/5" still matches.
                if i == start && i > 1 && text[i - 1] == ',' && text[i - 2].is_ascii_digit() {
                    return None;
                }
                let end = number_end(text, i)?;
                number = text[i..end]
                    .iter()
                    .collect::<String>()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite());
                i = end;
            }
        }
    }
    if text.get(i).is_some_and(|c| c.is_alphanumeric()) {
        return None;
    }
    number
}

/// Where the number starting at `i` ends: digits, then a point and digits if there are any.
fn number_end(text: &[char], i: usize) -> Option<usize> {
    let digits_end = |from: usize| {
        (from..text.len())
            .find(|&k| !text[k].is_ascii_digit())
            .unwrap_or(text.len())
    };
    let end = digits_end(i);
    if end == i {
        return None;
    }
    let decimal =
        text.get(end) == Some(&'.') && text.get(end + 1).is_some_and(char::is_ascii_digit);
    Some(if decimal { digits_end(end + 1) } else { end })
}

/// A post's place: its time newest first, then the documented tie order (source, place in its list, part).
type Rank = (Reverse<i64>, u8, Reverse<usize>, u8);

/// Every current post by `bot`, newest first, as [`check`] orders them.
fn posts<'a>(bot: &str, snap: &'a Snapshot) -> Vec<&'a str> {
    let mut found: Vec<(Rank, &'a str)> = Vec::new();
    for (at, r) in snap.reviews.iter().enumerate() {
        if same_login(&r.author, bot) && snap.is_head(&r.commit) {
            found.push(((Reverse(r.submitted_at), 0, Reverse(at), 0), &r.body));
        }
    }
    for (at, c) in snap.checks.iter().enumerate() {
        if snap.is_head(&c.commit) && c.poster.as_ref().is_some_and(|p| same_login(&p.login, bot)) {
            let key = |part| (Reverse(c.updated_at), 1, Reverse(at), part);
            found.push((key(0), &c.description));
            found.push((key(1), &c.summary));
        }
    }
    if let Some(since) = snap.head_since {
        for (at, c) in snap.comments.iter().enumerate() {
            if same_login(&c.author, bot)
                && c.updated_at > since
                && names_head_or_none(&c.body, &snap.head)
            {
                found.push(((Reverse(c.updated_at), 2, Reverse(at), 0), &c.body));
            }
        }
    }
    found.sort_by_key(|(key, _)| *key);
    found.into_iter().map(|(_, post)| post).collect()
}

/// Whether a comment's raw `body` names no commit ([`commits`]), or names `head`: `head` starts with one of the
/// commits it names, ignoring case. A bot that started on an older commit can post after a new push, so a comment
/// naming only other commits isn't about the head, whenever it was edited.
fn names_head_or_none(body: &str, head: &str) -> bool {
    let named = commits(body);
    named.is_empty()
        || named.iter().any(|sha| {
            head.get(..sha.len())
                .is_some_and(|h| h.eq_ignore_ascii_case(sha))
        })
}

/// The commits `body` names, as written: 7 to 40 hex digits right after `/commit/` or `/commits/` in a link
/// (`https://github.com/o/r/commit/0123abc`, `…/pull/7/commits/0123abc`), and 40 hex digits standing alone. Both
/// need no letter, digit, `_` or `-` touching them. Read from the raw text, so link targets and HTML attributes
/// count. A shorter hex word in prose (`deadbeef`) names nothing: too many words are hex.
fn commits(body: &str) -> Vec<&str> {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-');
    let bytes = body.as_bytes();
    let mut named = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        // Hex digits are ASCII, so `start` and `i` are character boundaries.
        let (before, sha, after) = (&body[..start], &body[start..i], &body[i..]);
        let linked = before.ends_with("/commit/") || before.ends_with("/commits/");
        let alone = !word(before.chars().next_back()) && !word(after.chars().next());
        if alone && (sha.len() == 40 || (linked && (7..=40).contains(&sha.len()))) {
            named.push(sha);
        }
    }
    named
}

#[cfg(test)]
mod tests;
