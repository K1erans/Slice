//! `jev-cache.json`: Jev scores by [`slice_core::rules::jev::cache_key`], oldest first, at most [`MAX_ENTRIES`].
//!
//! The file is one JSON object, `{"<key>": 0.93, ...}`, written in insertion order so the oldest entries are the ones
//! dropped after a restart too. A missing or broken file is an empty cache: scores are only worth re-buying, never
//! worth stopping for.

use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::Path;

/// The most scores kept; past it the oldest go.
pub const MAX_ENTRIES: usize = 20_000;

/// Scores in memory, with the order they arrived in.
#[derive(Clone)]
pub struct Cache {
    scores: HashMap<String, f64>,
    order: VecDeque<String>,
    /// [`MAX_ENTRIES`]; tests cut it down.
    pub(super) limit: usize,
}

impl Default for Cache {
    fn default() -> Cache {
        Cache {
            scores: HashMap::new(),
            order: VecDeque::new(),
            limit: MAX_ENTRIES,
        }
    }
}

impl Cache {
    /// The cache saved at `path`; empty when there is none or it can't be read. Entries that aren't a score in 0..=1
    /// are skipped.
    pub fn load(path: &Path) -> Cache {
        let mut cache = Cache::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return cache;
        };
        match serde_json::from_str::<Ordered>(&text) {
            Ok(Ordered(entries)) => {
                for (key, value) in entries {
                    if let Some(score) = value.as_f64().filter(|s| (0.0..=1.0).contains(s)) {
                        cache.insert(key, score);
                    }
                }
            }
            Err(e) => eprintln!(
                "slice-merge: ignoring the Jev cache {}: {e}",
                path.display()
            ),
        }
        cache
    }

    /// The score kept under `key`.
    pub fn get(&self, key: &str) -> Option<f64> {
        self.scores.get(key).copied()
    }

    /// Keeps `score` under `key`, dropping the oldest entries past the limit.
    pub fn insert(&mut self, key: String, score: f64) {
        if self.scores.insert(key.clone(), score).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > self.limit {
            if let Some(old) = self.order.pop_front() {
                self.scores.remove(&old);
            }
        }
    }

    /// Writes the cache to `path` through the state folder's atomic writer: a temporary file and a rename, mode 0600,
    /// in a folder created 0700.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("Can't save the Jev cache {}: {e}", path.display());
        let mut text = String::from("{");
        for (i, key) in self.order.iter().enumerate() {
            let score = self.scores.get(key).copied().unwrap_or(0.0);
            let sep = if i == 0 { "\n" } else { ",\n" };
            let key = serde_json::to_string(key).map_err(|e| e.to_string())?;
            text.push_str(&format!("{sep}{key}: {score}"));
        }
        text.push_str("\n}\n");
        if let Some(dir) = path.parent() {
            slice_app_kit::fs::create_dir(dir).map_err(fail)?;
        }
        slice_app_kit::fs::replace(path, text.as_bytes()).map_err(fail)
    }
}

/// A JSON object's entries in file order (serde_json's own map sorts them).
struct Ordered(Vec<(String, serde_json::Value)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Ordered, D::Error> {
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = Ordered;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object of scores")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        d.deserialize_map(Entries)
    }
}
