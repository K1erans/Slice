//! Custom themes on disk: one `<id>.theme` file each (the [`super::to_text`] format) in
//! `$XDG_CONFIG_HOME/slice/themes/` (or `~/.config/slice/themes/`), and the chosen theme's
//! id in `$XDG_CONFIG_HOME/slice/theme`. `SLICE_CONFIG_DIR` overrides the folder.
//!
//! Every call is best effort: a missing folder or an unreadable file is skipped, so a
//! broken theme file can never stop Slice starting. Tests never touch the disk, except
//! inside the connected-inbox fixture, whose `SLICE_CONFIG_DIR` is its own temporary folder.

use std::path::PathBuf;

use super::{Theme, from_text, to_text};

/// Slice's config folder, or `None` when there's no home folder. Tests have one only inside
/// the connected-inbox fixture (`SLICE_INBOX_FIXTURE`): its `SLICE_CONFIG_DIR`.
pub fn config_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(test) {
        return env("SLICE_INBOX_FIXTURE").and(env("SLICE_CONFIG_DIR"));
    }
    env("SLICE_CONFIG_DIR")
        .or_else(|| env("XDG_CONFIG_HOME").map(|d| d.join("slice")))
        .or_else(|| env("HOME").map(|d| d.join(".config/slice")))
}

/// Where custom theme files live.
pub fn themes_dir() -> Option<PathBuf> {
    config_dir().map(|d| d.join("themes"))
}

/// `themes_dir` for showing to people: `~` for the home folder.
pub fn themes_dir_label() -> String {
    let Some(dir) = themes_dir() else { return "~/.config/slice/themes".into() };
    let dir = dir.to_string_lossy().into_owned();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && dir.starts_with(&home) => format!("~{}", &dir[home.len()..]),
        _ => dir,
    }
}

/// Every readable custom theme, by name.
pub fn load_custom() -> Vec<Theme> {
    let Some(dir) = themes_dir() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Theme> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension()? != "theme" {
                return None;
            }
            let id = path.file_stem()?.to_str()?.to_owned();
            let mut t = from_text(&std::fs::read_to_string(&path).ok()?).ok()?;
            t.id = id;
            Some(t)
        })
        .collect();
    out.sort_by_key(|t| t.name.to_lowercase());
    out
}

/// Writes `t` to its file atomically.
pub fn save_custom(t: &Theme) {
    let Some(dir) = themes_dir() else { return };
    if t.id.is_empty() {
        return;
    }
    let path = dir.join(format!("{}.theme", t.id));
    if let Err(e) = crate::private_file::write(&path, to_text(t).as_bytes()) {
        eprintln!("Could not save custom theme to {}: {e}", path.display());
    }
}

/// Removes custom theme `id`'s file.
pub fn delete_custom(id: &str) {
    if let Some(dir) = themes_dir().filter(|_| !id.is_empty()) {
        let _ = std::fs::remove_file(dir.join(format!("{id}.theme")));
    }
}

/// The chosen theme's id, as last saved.
pub fn load_active() -> Option<String> {
    let id = std::fs::read_to_string(config_dir()?.join("theme")).ok()?;
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

/// Remembers `id` as the chosen theme, atomically.
pub fn save_active(id: &str) {
    let Some(dir) = config_dir() else { return };
    let path = dir.join("theme");
    if let Err(e) = crate::private_file::write(&path, format!("{id}\n").as_bytes()) {
        eprintln!("Could not save theme preference to {}: {e}", path.display());
    }
}

/// A file-name-safe id from `name`, not in `taken`.
pub fn unique_id(name: &str, taken: &[&str]) -> String {
    let mut slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        slug = "theme".into();
    }
    // Never shadow a built-in id, or a file could replace a preset.
    let clash = |id: &str| taken.contains(&id) || super::preset(id).is_some();
    if !clash(&slug) {
        return slug;
    }
    (2..).map(|n| format!("{slug}-{n}")).find(|id| !clash(id)).expect("a free id")
}

use crate::state::{Layout, ReviewLayout};

/// Navigation and file density are independent of the colour theme.
pub fn load_layout() -> (Layout, bool, ReviewLayout) {
    let prefs = config_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("layout")).ok())
        .unwrap_or_default();
    let mut fields = prefs.split_whitespace();
    let id = fields.next().unwrap_or_default();
    let layout = Layout::ALL.into_iter().find(|l| l.id() == id).unwrap_or_default();
    let compact = fields.next() == Some("compact");
    let id = fields.next().unwrap_or_default();
    let review = ReviewLayout::ALL.into_iter().find(|l| l.id() == id).unwrap_or_default();
    (layout, compact, review)
}

pub fn save_layout(layout: Layout, compact: bool, review: ReviewLayout) {
    let Some(dir) = config_dir() else { return };
    let path = dir.join("layout");
    let density = if compact { "compact" } else { "detailed" };
    if let Err(e) =
        crate::private_file::write(&path, format!("{} {density} {}\n", layout.id(), review.id()).as_bytes())
    {
        eprintln!("Could not save layout preference to {}: {e}", path.display());
    }
}
