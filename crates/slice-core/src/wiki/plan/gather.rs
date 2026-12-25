//! What the outline job is told about a repository, read from its commit within fixed sizes. All of it is untrusted:
//! every name and text goes into the prompt inside a fence or as one clean line.

use crate::Result;
use crate::job::clean;
use crate::rules::noise::noise;
use crate::wiki::ask::fenced;
use crate::wiki::copy::CleanCopy;
use crate::wiki::files::Files;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};

/// The most bytes each part takes in the prompt. Together with the prompt's own text they stay under 100 KB.
const FILES_MAX: usize = 34_000;
const MANIFEST_MAX: usize = 8_000;
const README_MAX: usize = 16_000;
const DOCUMENTS_MAX: usize = 8_000;

const MANIFEST_LIMIT: usize = 4;
const LANGUAGE_LIMIT: usize = 10;
/// The most documents whose first heading is read.
const DOCUMENT_LIMIT: usize = 60;
/// More files than this are listed as some of each folder's.
const LIST_LIMIT: usize = 500;
/// How many of a folder's files are listed then: the most that fits.
const PER_FOLDER: [usize; 4] = [12, 4, 1, 0];
/// Longest path shown, in characters.
const PATH_MAX: usize = 300;
const HEADING_MAX: usize = 100;

/// Files that tell a planner nothing: images, fonts, media, archives and snapshots.
const SILENT: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "tiff", "svg", "ico", "icns", "psd",
    "afdesign", "woff", "woff2", "ttf", "otf", "eot", "mp3", "mp4", "mov", "webm", "wav", "ogg",
    "zip", "tar", "tgz", "gz", "br", "bz2", "xz", "zst", "7z", "rar", "jar", "snap",
];

const MANIFESTS: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "deno.json",
    "pyproject.toml",
    "setup.py",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "pubspec.yaml",
    "Package.swift",
    "CMakeLists.txt",
];

const DOCUMENTS: &[&str] = &["md", "mdx", "markdown", "rst", "adoc"];

const LANGUAGES: &[(&str, &[&str])] = &[
    ("Rust", &["rs"]),
    ("TypeScript", &["ts", "tsx", "mts", "cts"]),
    ("JavaScript", &["js", "jsx", "mjs", "cjs"]),
    ("Python", &["py", "pyi"]),
    ("Go", &["go"]),
    ("Java", &["java"]),
    ("Kotlin", &["kt", "kts"]),
    ("Swift", &["swift"]),
    ("Objective-C", &["m", "mm"]),
    ("C", &["c", "h"]),
    ("C++", &["cc", "cpp", "cxx", "hh", "hpp"]),
    ("C#", &["cs"]),
    ("F#", &["fs"]),
    ("Ruby", &["rb"]),
    ("PHP", &["php"]),
    ("Elixir", &["ex", "exs"]),
    ("Erlang", &["erl"]),
    ("Haskell", &["hs"]),
    ("OCaml", &["ml", "mli"]),
    ("Scala", &["scala"]),
    ("Clojure", &["clj", "cljs"]),
    ("Dart", &["dart"]),
    ("Lua", &["lua"]),
    ("Zig", &["zig"]),
    ("R", &["r"]),
    ("Julia", &["jl"]),
    ("Perl", &["pl", "pm"]),
    ("Shell", &["sh", "bash", "zsh", "fish"]),
    ("PowerShell", &["ps1"]),
    ("Nix", &["nix"]),
    ("Terraform", &["tf"]),
    ("SQL", &["sql"]),
    ("Protocol Buffers", &["proto"]),
    ("QML", &["qml"]),
    ("Vue", &["vue"]),
    ("Svelte", &["svelte"]),
    ("HTML", &["html", "htm"]),
    ("CSS", &["css", "scss", "sass", "less"]),
];

/// A repository as a planner sees it.
pub struct Repository {
    /// Every path the setup doesn't skip, sorted.
    paths: Vec<String>,
    /// The setup's `skip` globs that a rule can keep the job from reading.
    unread: Vec<String>,
    files: String,
    languages: String,
    manifests: String,
    readme: String,
    documents: String,
}

impl Repository {
    /// Reads `copy`'s commit without the paths `skip` matches. An error when that leaves no files.
    pub fn read(copy: &CleanCopy, skip: &[String]) -> Result<Repository> {
        let files = Files::at(&copy.root, &copy.commit)?;
        let unread = files.sparing_folders(skip);
        let files = files.skipping(skip);
        let paths = files.paths().to_vec();
        let telling: Vec<String> = paths.iter().filter(|p| !silent(p)).cloned().collect();
        let generated = crate::context::read(&copy.root, "", &telling, false)?.generated;
        let generated: HashSet<&str> = generated.iter().map(String::as_str).collect();
        let shown: Vec<&str> = telling
            .iter()
            .map(String::as_str)
            .filter(|path| !generated.contains(path))
            .collect();
        if shown.is_empty() {
            return Err("The repository has no files to plan a wiki from.".into());
        }
        let readme = readme(&shown);
        Ok(Repository {
            files: fenced("text", &file_list(&shown), FILES_MAX),
            languages: languages(&shown),
            manifests: manifests(&files, &shown),
            readme: readme
                .and_then(|path| files.text(path))
                .map_or_else(none, |text| fenced("markdown", &text, README_MAX)),
            documents: documents(&files, &shown, readme),
            paths,
            unread,
        })
    }

    /// The globs of files the job mustn't read.
    pub fn unread(&self) -> Vec<String> {
        self.unread.clone()
    }

    /// The prompt's parts, by the names they have in it.
    pub fn parts(&self) -> [(&'static str, &str); 5] {
        [
            ("files", &self.files),
            ("languages", &self.languages),
            ("manifests", &self.manifests),
            ("readme", &self.readme),
            ("documents", &self.documents),
        ]
    }

    /// Whether `path` is a file or a folder that isn't skipped.
    pub fn holds(&self, path: &str) -> bool {
        let folder = format!("{path}/");
        let below = self.paths.partition_point(|p| *p < folder);
        self.paths
            .get(below)
            .is_some_and(|p| p.starts_with(&folder))
            || self
                .paths
                .binary_search_by(|p| p.as_str().cmp(path))
                .is_ok()
    }
}

fn none() -> String {
    "(none)".into()
}

/// A path's folder ("" at the root) and file name.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Lowercase, "" without one.
fn extension(path: &str) -> String {
    let (_, name) = split(path);
    name.rsplit_once('.')
        .map_or_else(String::new, |(_, ext)| ext.to_ascii_lowercase())
}

fn depth(path: &str) -> usize {
    path.matches('/').count()
}

/// Whether `path` says nothing to a planner, by its name alone.
fn silent(path: &str) -> bool {
    noise(path)
        || SILENT.contains(&extension(path).as_str())
        || path.split('/').any(|part| part == "__snapshots__")
}

/// Every path, or some of each folder's and how many more it has.
fn file_list(paths: &[&str]) -> String {
    let all: Vec<String> = paths.iter().map(|path| clean(path, PATH_MAX)).collect();
    let all = all.join("\n");
    if paths.len() <= LIST_LIMIT && all.len() < FILES_MAX {
        return all;
    }
    let mut folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for path in paths {
        folders.entry(split(path).0).or_default().push(path);
    }
    let some = |most: usize| {
        let mut lines = Vec::new();
        for (folder, files) in &folders {
            lines.extend(files.iter().take(most).map(|path| clean(path, PATH_MAX)));
            if files.len() > most {
                let folder = match *folder {
                    "" => String::new(),
                    folder => clean(folder, PATH_MAX) + "/",
                };
                lines.push(format!("{folder}… {} more", files.len() - most));
            }
        }
        lines.join("\n")
    };
    let mut list = String::new();
    for most in PER_FOLDER {
        list = some(most);
        if list.len() < FILES_MAX - 100 {
            break;
        }
    }
    list
}

/// The languages with the most files first.
fn languages(paths: &[&str]) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for path in paths {
        let ext = extension(path);
        if let Some((name, _)) = LANGUAGES.iter().find(|(_, e)| e.contains(&ext.as_str())) {
            *counts.entry(name).or_default() += 1;
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(_, files)| Reverse(*files));
    let lines: Vec<String> = counts
        .into_iter()
        .take(LANGUAGE_LIMIT)
        .map(|(name, n)| format!("- {name}: {n} file{}", if n == 1 { "" } else { "s" }))
        .collect();
    if lines.is_empty() {
        none()
    } else {
        lines.join("\n")
    }
}

/// The manifests nearest the root, each under its path.
fn manifests(files: &Files, paths: &[&str]) -> String {
    let mut found: Vec<&str> = paths
        .iter()
        .copied()
        .filter(|path| MANIFESTS.contains(&split(path).1))
        .collect();
    found.sort_by_key(|path| depth(path));
    let shown: Vec<String> = found
        .into_iter()
        .take(MANIFEST_LIMIT)
        .filter_map(|path| {
            let lang = match extension(path).as_str() {
                "toml" => "toml",
                "json" => "json",
                _ => "text",
            };
            let text = fenced(lang, &files.text(path)?, MANIFEST_MAX);
            // Outside the fence, so the path can't hold what ends its code span.
            let path = clean(path, PATH_MAX).replace('`', "'");
            Some(format!("`{path}`\n{text}"))
        })
        .collect();
    if shown.is_empty() {
        none()
    } else {
        shown.join("\n\n")
    }
}

/// The repository's README: at the root, else where GitHub also looks. Markdown before other kinds.
fn readme<'a>(paths: &[&'a str]) -> Option<&'a str> {
    paths
        .iter()
        .copied()
        .filter_map(|path| {
            let (folder, name) = split(path);
            let place = ["", ".github", "docs"].iter().position(|f| *f == folder)?;
            let name = name.to_ascii_lowercase();
            let kind = [
                "readme.md",
                "readme",
                "readme.rst",
                "readme.adoc",
                "readme.txt",
            ]
            .iter()
            .position(|n| *n == name)?;
            Some(((place, kind), path))
        })
        .min()
        .map(|(_, path)| path)
}

/// The other documents nearest the root, each path with its first heading.
fn documents(files: &Files, paths: &[&str], readme: Option<&str>) -> String {
    let mut found: Vec<&str> = paths
        .iter()
        .copied()
        .filter(|path| DOCUMENTS.contains(&extension(path).as_str()) && Some(*path) != readme)
        .collect();
    if found.is_empty() {
        return none();
    }
    found.sort_by_key(|path| depth(path));
    let more = found.len().saturating_sub(DOCUMENT_LIMIT);
    let mut lines: Vec<String> = found
        .into_iter()
        .take(DOCUMENT_LIMIT)
        .map(|path| {
            let heading = files.text(path).and_then(|text| heading(&text));
            let path = clean(path, PATH_MAX);
            heading.map_or(path.clone(), |heading| format!("{path}: {heading}"))
        })
        .collect();
    if more > 0 {
        lines.push(format!("… {more} more"));
    }
    fenced("text", &lines.join("\n"), DOCUMENTS_MAX)
}

/// The first heading of a Markdown, AsciiDoc or reStructuredText document.
fn heading(text: &str) -> Option<String> {
    let underline = |line: &str| line.len() >= 3 && line.bytes().all(|b| b == b'=');
    let mut lines = text.lines().map(str::trim).peekable();
    let mut in_code = false;
    while let Some(line) = lines.next() {
        if line.starts_with("```") || line.starts_with("~~~") {
            in_code = !in_code;
        }
        if in_code || line.is_empty() || underline(line) {
            continue;
        }
        let title = line.trim_start_matches('#');
        let title = if title.len() < line.len() && title.starts_with(char::is_whitespace) {
            title.trim_end_matches('#')
        } else if let Some(title) = line.strip_prefix("= ") {
            title
        } else if lines.peek().is_some_and(|next| underline(next)) {
            line
        } else {
            continue;
        };
        return Some(clean(title, HEADING_MAX)).filter(|title| !title.is_empty());
    }
    None
}
