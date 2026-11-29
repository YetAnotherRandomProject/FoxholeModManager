//! Background check of the source list: does each source still offer at least one file
//! that can be a Foxhole mod? Sources without any are hidden from "Browse".
//! Results are cached for a few days to keep the number of requests low.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::config::{Paths, load_json, save_json};
use crate::manager::{self, Ctx};
use crate::registry::ModEntry;

const MAX_AGE_SECS: i64 = 3 * 24 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub checked: i64,
    /// Number of files that can be a mod (0 = nothing usable on this source).
    pub files: usize,
}

pub fn cache_file(paths: &Paths) -> std::path::PathBuf {
    // bump the version when the rules of what is a usable file change
    paths.cache_dir.join("source_checks_v2.json")
}

pub fn load(paths: &Paths) -> BTreeMap<String, Check> {
    load_json(&cache_file(paths))
}

/// Entries whose check is missing or too old.
pub fn stale<'a>(entries: &'a [ModEntry], checks: &BTreeMap<String, Check>) -> Vec<&'a ModEntry> {
    let now = chrono::Utc::now().timestamp();
    entries
        .iter()
        .filter(|e| checks.get(&e.key()).is_none_or(|c| now - c.checked > MAX_AGE_SECS))
        .collect()
}

/// Check the given entries one by one (list their files, no download) and save the results.
pub fn run(ctx: &Ctx, entries: &[ModEntry], progress: &dyn Fn(usize, usize)) -> BTreeMap<String, Check> {
    let mut checks = load(&ctx.paths);
    let todo = stale(entries, &checks);
    let total = todo.len();
    for (i, e) in todo.into_iter().enumerate() {
        progress(i, total);
        let files = match manager::fetch_release(ctx, e) {
            Ok(r) => Some(r.files.len()),
            // the page is gone: nothing to install there
            Err(err) if is_gone(&format!("{err:#}")) => Some(0),
            // network trouble: try again next time, keep showing the source
            Err(_) => None,
        };
        if let Some(files) = files {
            checks.insert(e.key(), Check { checked: chrono::Utc::now().timestamp(), files });
        }
        if i % 5 == 4 {
            let _ = save_json(&cache_file(&ctx.paths), &checks);
        }
        // be gentle with itch.io
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let _ = save_json(&cache_file(&ctx.paths), &checks);
    checks
}

fn is_gone(err: &str) -> bool {
    err.contains("HTTP 404") || err.contains("HTTP 410")
}
