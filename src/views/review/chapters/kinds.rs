//! Pure helpers for the guide body, ported from guided-review's `src/core/`:
//! file kinds and generated-file detection (`file-kind.ts`), the chapter checks
//! read straight off the diff (`review-checks.ts`), the patch line helper from
//! `src/web/comments.ts`, plus the small markdown prose renderer
//! (`renderMarkdownProse` / `renderInlineMarkdown`) and this area's icons.

use rune::{Color, El, Icon, Span, col, row, text};

use crate::guide::Side;
use crate::theme::{colors, size, ty};

// ---------------------------------------------------------------------------
// File kinds (file-kind.ts)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Code,
    Docs,
    Test,
    Generated,
}

impl FileKind {
    pub fn label(self) -> &'static str {
        match self {
            FileKind::Code => "Code",
            FileKind::Test => "Tests",
            FileKind::Docs => "Docs",
            FileKind::Generated => "Generated",
        }
    }

    pub fn icon(self) -> &'static Icon {
        match self {
            FileKind::Code => &KIND_CODE,
            FileKind::Test => &KIND_TEST,
            FileKind::Docs => &KIND_DOCS,
            FileKind::Generated => &KIND_GENERATED,
        }
    }
}

const GENERATED_NAMES: &[&str] = &[
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "Cargo.lock",
    "Gemfile.lock",
    "composer.lock",
    "poetry.lock",
    "uv.lock",
    "Pipfile.lock",
    "go.sum",
    "flake.lock",
    "packages.lock.json",
];
const GENERATED_SUFFIXES: &[&str] = &[".min.js", ".min.css", ".bundle.js", ".map"];

fn last_segment(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Lockfiles, minified and bundled files, source maps: what linguist collapses by name.
pub fn is_default_generated(path: &str) -> bool {
    let name = last_segment(path);
    if name.is_empty() {
        return false;
    }
    GENERATED_NAMES.contains(&name) || GENERATED_SUFFIXES.iter().any(|s| name.len() > s.len() && name.ends_with(s))
}

const CODE_EXT: &[&str] = &[
    "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "rb", "py", "go", "rs", "java", "kt", "kts", "swift", "cs",
    "fs", "ex", "exs", "php", "scala", "dart", "groovy", "clj", "cljs", "cljc", "lua", "erl", "hs", "ml", "jl", "r",
    "c", "cc", "cpp", "h", "hpp", "m", "mm", "vue", "svelte",
];

fn is_code_ext(ext: &str) -> bool {
    CODE_EXT.contains(&ext.to_ascii_lowercase().as_str())
}

const TEST_FOLDERS: &[&str] = &[
    "__tests__", "__snapshots__", "__fixtures__", "__mocks__", "test", "tests", "spec", "e2e", "fixtures", "testdata",
    "testfixtures",
];

fn is_test_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".snap") && lower.len() > 5 {
        return true;
    }
    if lower == "conftest.py" || lower == "tests.py" || (lower.starts_with("test_") && lower.ends_with(".py")) {
        return true;
    }
    if !lower.starts_with('.') && lower.contains(".stories.") {
        return true;
    }
    let parts: Vec<&str> = lower.split('.').collect();
    if parts.len() >= 3 && !lower.starts_with('.') {
        let ext = parts[parts.len() - 1];
        let marker = parts[parts.len() - 2];
        if is_code_ext(ext) && ["test", "spec", "cy", "e2e", "test-d"].contains(&marker) {
            return true;
        }
    }
    if parts.len() >= 2 && is_code_ext(parts[parts.len() - 1]) {
        let stem = &lower[..lower.len() - parts[parts.len() - 1].len() - 1];
        if stem.len() > 5 && stem.ends_with("_test") {
            return true;
        }
    }
    false
}

/// Is the path a test, by its name or a test folder above it?
pub fn is_test_path(path: &str) -> bool {
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop().unwrap_or("");
    if is_test_name(name) {
        return true;
    }
    segments.iter().enumerate().any(|(i, seg)| {
        let lower = seg.to_ascii_lowercase();
        TEST_FOLDERS.contains(&lower.as_str())
            || lower.ends_with(".tests") && lower.len() > 6
            || lower.ends_with(".unittests") && lower.len() > 10
            || (i > 0 && segments[i - 1] == "src" && seg.len() > 4 && seg.ends_with("Test") && seg.starts_with(|c: char| c.is_ascii_lowercase()))
    })
}

/// Is the path documentation, by its extension, its name or a docs folder above it?
pub fn is_docs_path(path: &str) -> bool {
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop().unwrap_or("").to_ascii_lowercase();
    if [".md", ".mdx", ".markdown", ".rst", ".adoc"].iter().any(|e| name.ends_with(e)) {
        return true;
    }
    let base = name.split('.').next().unwrap_or("");
    let notes = [
        "readme", "changelog", "changes", "history", "license", "licence", "copying", "notice", "contributing", "authors",
        "code_of_conduct", "security", "support",
    ];
    if notes.contains(&base) || name.starts_with("license-") || name.starts_with("licence-") {
        return true;
    }
    segments.iter().any(|s| ["docs", "doc", "documentation"].contains(&s.to_ascii_lowercase().as_str()))
}

/// `0042_drop_refunds.sql`: three or more digits, then `_` or `-`.
fn numbered_migration_name(name: &str, exts: &[&str]) -> bool {
    let digits = name.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits < 3 {
        return false;
    }
    let rest = &name[digits..];
    if !(rest.starts_with('_') || rest.starts_with('-')) {
        return false;
    }
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    name.contains('.') && exts.contains(&ext.as_str())
}

/// Database migrations: never folded as generated, whatever their header says.
pub fn is_migration_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    if segments.len() > 1 && segments[..segments.len() - 1].iter().any(|s| ["migration", "migrations", "migrate"].contains(s)) {
        return true;
    }
    if lower.contains("alembic/versions/") || lower.contains("db/schema/") {
        return true;
    }
    numbered_migration_name(
        last_segment(path),
        &["sql", "js", "ts", "mjs", "cjs", "mts", "cts", "py", "rb", "go", "php"],
    )
}

/// Header comments that say a file is machine-written (`@generated`, Go's
/// "Code generated ... DO NOT EDIT", `<auto-generated`, "This file is generated").
fn generated_marker(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    if let Some(i) = l.find("@generated") {
        let after = l[i + 10..].chars().next();
        if !after.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            return true;
        }
    }
    if l.find("code generated").is_some_and(|i| l[i..].contains("do not edit")) {
        return true;
    }
    l.contains("<auto-generated")
        || ["auto-generated file", "auto-generated code", "auto-generated by", "autogenerated file", "autogenerated code", "autogenerated by"]
            .iter()
            .any(|p| l.contains(p))
        || ["this file is generated", "this file was generated", "this file is automatically generated", "this file was automatically generated"]
            .iter()
            .any(|p| l.contains(p))
}

/// A generated-file marker in the first five lines of the new file the patch shows.
pub fn has_generated_marker(unified: &str) -> bool {
    const MARKER_LINES: u32 = 5;
    let mut new_line = 0u32;
    let mut seen = 0u32;
    for row in unified.lines() {
        if row.starts_with("@@") {
            new_line = hunk_new_start(row);
            if new_line > MARKER_LINES {
                return false;
            }
            continue;
        }
        if new_line == 0 || row.starts_with('-') || row.starts_with('\\') {
            continue;
        }
        if row.starts_with('+') || row.starts_with(' ') {
            if new_line > MARKER_LINES || seen >= MARKER_LINES {
                return false;
            }
            if generated_marker(&row[1..]) {
                return true;
            }
            new_line += 1;
            seen += 1;
        }
    }
    false
}

/// Lockfiles and minified files by name, plus files whose header says they're
/// generated. Migrations never are.
pub fn is_generated(path: &str, unified: &str) -> bool {
    is_default_generated(path) || (!is_migration_path(path) && has_generated_marker(unified))
}

pub fn file_kind(path: &str, unified: &str) -> FileKind {
    if is_generated(path, unified) {
        FileKind::Generated
    } else if is_test_path(path) {
        FileKind::Test
    } else if is_docs_path(path) {
        FileKind::Docs
    } else {
        FileKind::Code
    }
}

// ---------------------------------------------------------------------------
// Patch lines (comments.ts)

/// `(old_start, new_start)` of an `@@ -a,b +c,d @@` header.
fn hunk_starts(h: &str) -> (u32, u32) {
    let inner = h.trim_start_matches('@').trim_start();
    let close = inner.find("@@").unwrap_or(inner.len());
    let (mut old, mut new) = (0, 0);
    for part in inner[..close].split_whitespace() {
        let n = |p: &str| p[1..].split(',').next().and_then(|v| v.parse().ok()).unwrap_or(0);
        if part.starts_with('-') {
            old = n(part);
        } else if part.starts_with('+') {
            new = n(part);
        }
    }
    (old, new)
}

fn hunk_new_start(h: &str) -> u32 {
    hunk_starts(h).1
}

/// Every line of one side of the patch with its line number on that side.
pub fn side_lines(unified: &str, side: Side) -> Vec<(u32, bool, String)> {
    let mut out = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunk = false;
    for line in unified.lines() {
        if line.starts_with("@@") {
            (old, new) = hunk_starts(line);
            in_hunk = true;
            continue;
        }
        if !in_hunk || line.starts_with('\\') {
            continue;
        }
        let (kind, body) = match line.chars().next() {
            Some(c) => (c, &line[c.len_utf8()..]),
            None => (' ', ""),
        };
        match kind {
            '+' => {
                if side == Side::Additions {
                    out.push((new, true, body.to_owned()));
                }
                new += 1;
            }
            '-' => {
                if side == Side::Deletions {
                    out.push((old, true, body.to_owned()));
                }
                old += 1;
            }
            _ => {
                let n = if side == Side::Additions { new } else { old };
                out.push((n, false, body.to_owned()));
                old += 1;
                new += 1;
            }
        }
    }
    out
}

/// The text of lines `start..=end` on one side of a file's patch.
pub fn lines_from_patch(unified: &str, side: Side, start: u32, end: u32) -> Vec<String> {
    side_lines(unified, side).into_iter().filter(|(n, _, _)| *n >= start && *n <= end).map(|(_, _, t)| t).collect()
}

// ---------------------------------------------------------------------------
// Chapter checks (review-checks.ts)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeKind {
    AsAny,
    DoubleCast,
    Any,
    NonNull,
    TsIgnore,
    LintOff,
}

impl EscapeKind {
    pub fn label(self) -> &'static str {
        match self {
            EscapeKind::AsAny => "as any",
            EscapeKind::DoubleCast => "as unknown as",
            EscapeKind::Any => "any",
            EscapeKind::NonNull => "non-null !",
            EscapeKind::TsIgnore => "type error silenced",
            EscapeKind::LintOff => "lint disabled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeEscape {
    pub file: String,
    pub line: u32,
    pub kind: EscapeKind,
    pub text: String,
}

fn typed_file(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    ["ts", "tsx", "mts", "cts", "mtsx", "ctsx", "vue", "svelte", "astro"].contains(&ext.as_str())
}

/// The line without string literals and its trailing `//` comment.
fn code_of(text: &str) -> String {
    let mut out = String::new();
    let mut quote: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                    out.push_str("\"\"");
                }
            }
            None => {
                if c == '"' || c == '\'' || c == '`' {
                    quote = Some(c);
                } else if c == '/' && chars.peek() == Some(&'/') {
                    break;
                } else {
                    out.push(c);
                }
            }
        }
    }
    if quote.is_some() {
        out.push_str("\"\"");
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// `needle` as whole words (whitespace collapsed).
fn has_words(code: &str, needle: &str) -> bool {
    let collapsed: String = code.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut from = 0;
    while let Some(i) = collapsed[from..].find(needle) {
        let at = from + i;
        let before = collapsed[..at].chars().next_back();
        let after = collapsed[at + needle.len()..].chars().next();
        if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
            return true;
        }
        from = at + needle.len();
    }
    false
}

fn has_any_type(code: &str) -> bool {
    let collapsed: String = code.split_whitespace().collect::<Vec<_>>().join(" ");
    has_words(&collapsed.replace(": any", " :any"), ":any")
        || collapsed.contains("<any>")
        || has_words(&collapsed, "any[]")
        || collapsed.contains("Array<any>")
        || (collapsed.contains("Record<") && (collapsed.contains(", any>") || collapsed.contains(",any>")))
}

fn has_non_null(code: &str) -> bool {
    let chars: Vec<char> = code.chars().collect();
    for i in 1..chars.len() {
        if chars[i] != '!' {
            continue;
        }
        let before = chars[i - 1];
        if !(is_word(before) || before == ')' || before == ']') {
            continue;
        }
        match chars.get(i + 1) {
            None => return true,
            Some('=') => continue,
            Some(c) if ".[(),;:".contains(*c) || c.is_whitespace() => return true,
            _ => {}
        }
    }
    false
}

fn escape_kind(raw: &str) -> Option<EscapeKind> {
    let code = code_of(raw);
    if ["@ts-ignore", "@ts-expect-error", "@ts-nocheck"].iter().any(|m| raw.contains(m)) {
        Some(EscapeKind::TsIgnore)
    } else if ["eslint-disable", "oxlint-disable", "biome-ignore"].iter().any(|m| raw.contains(m)) {
        Some(EscapeKind::LintOff)
    } else if has_words(&code, "as unknown as") {
        Some(EscapeKind::DoubleCast)
    } else if has_words(&code, "as any") {
        Some(EscapeKind::AsAny)
    } else if has_any_type(&code) {
        Some(EscapeKind::Any)
    } else if has_non_null(&code) {
        Some(EscapeKind::NonNull)
    } else {
        None
    }
}

/// Type escapes on the lines a change ADDS (`as any`, `as unknown as`, `!`,
/// `@ts-ignore`, eslint-disable, ...), one per line.
pub fn find_type_escapes<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<TypeEscape> {
    let mut out = Vec::new();
    for (path, unified) in files {
        if !typed_file(path) {
            continue;
        }
        for (line, added, text) in side_lines(unified, Side::Additions) {
            if !added {
                continue;
            }
            if let Some(kind) = escape_kind(&text) {
                out.push(TypeEscape { file: path.to_owned(), line, kind, text: text.trim().to_owned() });
            }
        }
    }
    out
}

/// A changed file that sits somewhere a mistake is expensive, with why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SensitiveFile {
    pub file: String,
    pub reason: &'static str,
}

fn sensitive_reason(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    let name = *segments.last().unwrap_or(&"");
    let folders = &segments[..segments.len().saturating_sub(1)];
    let folder = |names: &[&str]| folders.iter().any(|f| names.contains(f));

    if folder(&["migration", "migrations", "migrate"]) || lower.contains("alembic/versions/") || numbered_migration_name(name, &["sql"]) {
        return Some("migration");
    }
    if lower.contains(".github/workflows/")
        || name == ".gitlab-ci.yml"
        || name == ".gitlab-ci.yaml"
        || folder(&[".circleci", ".buildkite"])
        || name == "jenkinsfile"
    {
        return Some("CI");
    }
    if name.ends_with(".tf")
        || name.ends_with(".tfvars")
        || folder(&["terraform", "k8s", "kubernetes", "helm", "charts"])
        || name.starts_with("dockerfile")
        || (name.starts_with("docker-compose") && (name.ends_with(".yml") || name.ends_with(".yaml")))
        || ["wrangler.toml", "wrangler.json", "wrangler.jsonc"].contains(&name)
    {
        return Some("infrastructure");
    }
    if name == ".env"
        || name.starts_with(".env.")
        || lower.contains("secret")
        || lower.contains("credential")
        || name.ends_with(".pem")
        || name.ends_with(".key")
    {
        return Some("secrets");
    }
    let tokens: Vec<&str> = lower.split(|c: char| c == '/' || c == '_' || c == '.' || c == '-').collect();
    if ["crypto", "cipher", "encrypt", "decrypt", "signing", "signature", "hmac", "jwk"].iter().any(|w| lower.contains(w))
        || tokens.contains(&"jwt")
    {
        return Some("crypto");
    }
    let auth = [
        "auth", "authn", "authz", "oauth", "oidc", "saml", "sso", "login", "logout", "session", "password", "passwd",
        "permission", "permissions", "rbac", "acl", "policy", "policies", "csrf", "cors",
    ];
    if tokens.iter().any(|t| auth.contains(t)) || lower.contains("access-control") || lower.contains("access_control") || lower.contains("accesscontrol") {
        return Some("auth");
    }
    None
}

/// The changed files that sit somewhere a mistake is expensive, with why.
pub fn find_sensitive_files<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<SensitiveFile> {
    paths
        .into_iter()
        .filter_map(|p| sensitive_reason(p).map(|reason| SensitiveFile { file: p.to_owned(), reason }))
        .collect()
}

// ---------------------------------------------------------------------------
// Markdown prose (renderMarkdownProse / renderInlineMarkdown)

/// The one inline-markdown parser of the review views: appends `src` to `out`,
/// with a span per run. `code` renders mono on a muted chip (one point smaller than
/// `size`), **bold** in `fg` at 600; plain runs take `color` (and `weight`).
pub fn push_inline(out: &mut String, spans: &mut Vec<Span>, src: &str, size: f32, color: Color, weight: Option<f32>) {
    let m = colors();
    let plain = |out: &mut String, spans: &mut Vec<Span>, t: &str| {
        if t.is_empty() {
            return;
        }
        let start = out.len();
        out.push_str(t);
        let mut sp = Span::new(start, out.len()).color(color);
        if let Some(w) = weight {
            sp = sp.weight(w);
        }
        spans.push(sp);
    };
    let mut rest = src;
    while !rest.is_empty() {
        if let Some(body) = rest.strip_prefix('`') {
            if let Some(end) = body.find('`') {
                let start = out.len();
                out.push_str(&body[..end]);
                let mut sp = Span::new(start, out.len()).mono().color(m.fg);
                sp.bg = Some(m.muted);
                sp.bg_pad = 2.0;
                sp.size = Some((size - 1.0).max(10.0));
                spans.push(sp);
                rest = &body[end + 1..];
                continue;
            }
        }
        if let Some(body) = rest.strip_prefix("**") {
            if let Some(end) = body.find("**") {
                let start = out.len();
                out.push_str(&body[..end]);
                spans.push(Span::new(start, out.len()).bold().color(m.fg));
                rest = &body[end + 2..];
                continue;
            }
        }
        // Past the first character, which may be an unmatched marker or several bytes long.
        let first = rest.chars().next().map_or(0, char::len_utf8);
        let next = rest[first..].find(['`', '*']).map_or(rest.len(), |i| i + first);
        plain(out, spans, &rest[..next]);
        rest = &rest[next..];
    }
}

/// One line of inline markdown (`code`, **bold**) as a wrapping text element.
pub fn inline(src: &str, style: rune::tok::TextStyle, color: Color) -> El {
    let mut out = String::new();
    let mut spans = Vec::new();
    push_inline(&mut out, &mut spans, src, style.size, color, None);
    let mut t = text(out).font(style).color(color).wrap().selectable(true);
    if !spans.is_empty() {
        t = t.spans(spans);
    }
    t
}

/// Paragraphs, `- ` / `* ` bullets, `#` headings and ``` fences, with inline markdown.
pub fn prose(src: &str, style: rune::tok::TextStyle, color: Color) -> El {
    let m = colors();
    let mut out = col().w_full().min_w(0.0).gap(10.0);
    let lines: Vec<&str> = src.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if trimmed.starts_with("```") {
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code.push(lines[i]);
                i += 1;
            }
            i += 1;
            out = out.child(code_block(&code.join("\n"), false));
            continue;
        }
        if let Some(h) = trimmed.strip_prefix('#') {
            let h = h.trim_start_matches('#').trim();
            out = out.child(inline(h, ty::LABEL_SEMIBOLD, m.fg));
            i += 1;
            continue;
        }
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            let mut list = col().w_full().gap(4.0);
            while i < lines.len() {
                let t = lines[i].trim_start();
                if !(t.starts_with("- ") || t.starts_with("* ")) {
                    break;
                }
                list = list.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_start()
                        .child(row().h(if style.line_height > 0.0 { style.line_height } else { style.size * 1.25 }).items_center().child(rune::el().size(4.0, 4.0).radius(2.0).fill(m.fg_faint)))
                        .child(col().grow(1.0).min_w(0.0).child(inline(&t[2..], style, color))),
                );
                i += 1;
            }
            out = out.child(list);
            continue;
        }
        let mut para = vec![trimmed];
        i += 1;
        while i < lines.len() {
            let t = lines[i].trim();
            if t.is_empty() || t.starts_with("- ") || t.starts_with("* ") || t.starts_with('#') || t.starts_with("```") {
                break;
            }
            para.push(t);
            i += 1;
        }
        out = out.child(inline(&para.join(" "), style, color));
    }
    out
}

/// A monospaced block; with `diff`, `+` lines tint success and `-` lines danger.
/// Long lines scroll sideways (sketches are drawn with box characters, so they
/// must not wrap).
pub fn code_block(src: &str, diff: bool) -> El {
    let m = colors();
    let mut lines = col().w_full().min_w(0.0).py(8.0);
    for l in src.lines() {
        let (fill, color) = if diff && l.starts_with('+') && !l.starts_with("+++") {
            (Some(crate::theme::tint(m.bg, m.success, 0.12)), m.success)
        } else if diff && l.starts_with('-') && !l.starts_with("---") {
            (Some(crate::theme::tint(m.bg, m.danger, 0.12)), m.danger)
        } else if diff && l.starts_with("@@") {
            (None, m.fg_faint)
        } else {
            (None, m.fg)
        };
        let shown = if l.is_empty() { " ".to_owned() } else { l.replace('\t', "    ") };
        let mut r = row().w_full().px(12.0).h(20.0).items_center().child(text(shown).font(ty::MONO.lh(20.0)).color(color).nowrap());
        if let Some(f) = fill {
            r = r.fill(f);
        }
        lines = lines.child(r);
    }
    col()
        .w_full()
        .min_w(0.0)
        .radius(size::RADIUS_MD)
        .border(1.0, m.border)
        .border_layout()
        .fill(m.bg)
        .clip_rounded(size::RADIUS_MD)
        .child(col().w_full().min_w(0.0).scroll_x().child(lines))
}

// ---------------------------------------------------------------------------
// Icons (Lucide, same shape as `icons.rs`; the file kinds from FileKindIcon.tsx)

macro_rules! line_icon {
    ($id:ident, $name:literal, $body:literal) => {
        pub static $id: Icon = Icon {
            name: $name,
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };
    };
}

line_icon!(KIND_CODE, "slice-review-kind-code", r#"<path d="M8 6l-6 6 6 6M16 6l6 6-6 6" />"#);
line_icon!(
    KIND_TEST,
    "slice-review-kind-test",
    r#"<path d="M9 3h6M10 3v6l-5.5 9.5A1.7 1.7 0 0 0 6 21h12a1.7 1.7 0 0 0 1.5-2.5L14 9V3M7.5 15h9" />"#
);
line_icon!(KIND_DOCS, "slice-review-kind-docs", r#"<path d="M7 3h7l5 5v13H7zM14 3v5h5M10 13h6M10 17h6" />"#);
line_icon!(
    KIND_GENERATED,
    "slice-review-kind-generated",
    r#"<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9zM4 7.5l8 4.5 8-4.5M12 12v9" />"#
);
line_icon!(ARROW_RIGHT, "slice-review-arrow-right", r#"<path d="M5 12h14" /> <path d="m12 5 7 7-7 7" />"#);
line_icon!(
    ARROW_LEFT_RIGHT,
    "slice-review-arrow-left-right",
    r#"<path d="M8 3 4 7l4 4" /> <path d="M4 7h16" /> <path d="m16 21 4-4-4-4" /> <path d="M20 17H4" />"#
);
line_icon!(
    TRIANGLE_ALERT,
    "slice-review-triangle-alert",
    r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" /> <path d="M12 9v4" /> <path d="M12 17h.01" />"#
);
line_icon!(
    MESSAGE_SQUARE_PLUS,
    "slice-review-message-square-plus",
    r#"<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" /> <path d="M12 7v6" /> <path d="M9 10h6" />"#
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_detection() {
        assert!(is_generated("package-lock.json", ""));
        assert!(is_generated("web/dist/app.min.js", ""));
        assert!(is_generated("src/api.ts", "@@ -1,2 +1,3 @@\n+// @generated by protoc\n+export {}\n"));
        assert!(is_generated("gen/x.go", "@@ -0,0 +1,2 @@\n+// Code generated by sqlc. DO NOT EDIT.\n+package x\n"));
        // A bare "DO NOT EDIT" is a hand-written warning, not a marker.
        assert!(!is_generated("src/keys.ts", "@@ -0,0 +1,1 @@\n+// DO NOT EDIT without asking security\n"));
        // Migrations never fold, whatever their header says.
        assert!(!is_generated("db/migrations/0042_x.sql", "@@ -0,0 +1,1 @@\n+-- @generated by prisma\n"));
        assert!(is_migration_path("db/migrations/0042_drop_refunds_table.sql"));
    }

    #[test]
    fn kinds() {
        assert_eq!(file_kind("test/refunds/service.test.ts", ""), FileKind::Test);
        assert_eq!(file_kind("src/refunds/service.ts", ""), FileKind::Code);
        assert_eq!(file_kind("README.md", ""), FileKind::Docs);
        assert_eq!(file_kind("pkg/foo_test.go", ""), FileKind::Test);
        assert_eq!(file_kind("src/latest.ts", ""), FileKind::Code);
    }

    #[test]
    fn escapes_and_sensitive_files() {
        let patch = "@@ -1,2 +1,5 @@\n const a = 1;\n+const b = x as any;\n+const c = y as unknown as Z;\n+foo!.bar();\n+if (a !== b) say(\"Hi!\");\n";
        let found = find_type_escapes([("src/a.ts", patch)]);
        let kinds: Vec<EscapeKind> = found.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![EscapeKind::AsAny, EscapeKind::DoubleCast, EscapeKind::NonNull]);
        assert_eq!(found[0].line, 2);
        assert!(find_type_escapes([("src/a.rs", patch)]).is_empty());

        let s = find_sensitive_files(["db/migrations/0042_x.sql", "src/auth/session.ts", "src/refunds/service.ts"]);
        assert_eq!(s.iter().map(|f| f.reason).collect::<Vec<_>>(), vec!["migration", "auth"]);
    }

    #[test]
    fn inline_markdown_takes_text_that_starts_with_a_multi_byte_character() {
        for (src, want) in [
            ("Über das", "Über das"),
            ("“Quoted”", "“Quoted”"),
            ("🎉 `x` ok", "🎉 x ok"),
            ("`refund()`—now async", "refund()—now async"),
            ("**Bold**’s", "Bold’s"),
            ("*é", "*é"),
        ] {
            let (mut out, mut spans) = (String::new(), Vec::new());
            push_inline(&mut out, &mut spans, src, 13.0, colors().fg, None);
            assert_eq!(out, want);
        }
    }
}
