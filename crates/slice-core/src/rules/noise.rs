//! Noise files: lock files, bundles and source maps. Left out of what a guide job sends; only lock files are left out
//! of size and risk counts ([`lock_file`]).
//!
//! Reading them costs usage and says nothing a reviewer needs (Cloudflare's AI review drops the same files before its
//! agents see them). This is the name rule only; files marked `@generated` are found on the repository's machine, by
//! `crate::context`.

/// Lock files package managers write. Matched by exact file name: a lock file is always spelled this way.
const LOCK_FILES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "bun.lock",
    "bun.lockb",
    "yarn.lock",
    "pnpm-lock.yaml",
    "deno.lock",
    "go.sum",
    "composer.lock",
    "Gemfile.lock",
    "poetry.lock",
    "uv.lock",
    "pdm.lock",
    "Pipfile.lock",
    "flake.lock",
    "mix.lock",
    "pubspec.lock",
    "Podfile.lock",
    "Package.resolved",
    "Cartfile.resolved",
    "packages.lock.json",
    "gradle.lockfile",
];

/// Minified and bundled output, and source maps.
const BUILT_SUFFIXES: &[&str] = &[".min.js", ".min.css", ".bundle.js", ".map"];

/// Whether `path` is a lock file a package manager writes, by its file name alone. The only noise Jev leaves unread
/// and size and risk counts leave out: minified and bundled files can still hide code.
pub fn lock_file(path: &str) -> bool {
    LOCK_FILES.contains(&path.rsplit('/').next().unwrap_or(path))
}

/// Whether `path` is noise by its file name alone.
pub fn noise(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    LOCK_FILES.contains(&name)
        || BUILT_SUFFIXES
            .iter()
            .any(|s| name.len() > s.len() && name.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::noise;

    #[test]
    fn noise_is_lock_files_bundles_and_source_maps() {
        for path in [
            "Cargo.lock",
            "crates/x/Cargo.lock",
            "web/package-lock.json",
            "npm-shrinkwrap.json",
            "bun.lock",
            "bun.lockb",
            "yarn.lock",
            "pnpm-lock.yaml",
            "go.sum",
            "composer.lock",
            "Gemfile.lock",
            "poetry.lock",
            "uv.lock",
            "Pipfile.lock",
            "flake.lock",
            "dist/app.min.js",
            "static/site.min.css",
            "out/main.bundle.js",
            "out/main.js.map",
            "styles.css.map",
        ] {
            assert!(noise(path), "{path}");
        }
    }

    #[test]
    fn noise_is_by_file_name_only() {
        for path in [
            "src/lib.rs",
            "Cargo.toml",
            "package.json",
            "go.mod",
            "src/map.rs",
            "src/sitemap.rs",
            ".map",
            ".min.js",
            "Cargo.lock/notes.md",
            "docs/yarn.lock.md",
            "cargo.lock",
            "src/minify.js",
            "lib/bundle.js",
            "",
        ] {
            assert!(!noise(path), "{path}");
        }
    }
}
