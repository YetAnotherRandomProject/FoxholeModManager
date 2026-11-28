//! Matching files across versions of a mod.
//!
//! Authors usually ship several files per mod (variants, components) and rename them
//! on each release (`COMPASS v1.2.1` -> `COMPASS v1.3`, `ActaeonFlag55` -> `ActaeonFlag61`).
//! To update the variant the user picked, we match names in three passes:
//! exact name, then name without version tokens, then name without any digit.

use once_cell::sync::Lazy;
use regex::Regex;

use crate::providers::RemoteFile;
use crate::registry::VariantDef;

static EXT: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\.(pak|zip|rar|7z)$").unwrap());
static PREFIX: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^war-windowsnoeditor_(\d{3}_)?").unwrap());
static VERSION: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(\bv\s?\d+(\.\d+)*[a-z]?\b|v\d+(\.\d+)*|\d+(\.\d+)+|\bupdate\s?\d+\b|\bu\d+\b)").unwrap()
});

/// Name without extension, game prefix and version tokens, alphanumeric only.
pub fn strict_key(name: &str) -> String {
    let s = EXT.replace(name.trim(), "");
    let s = PREFIX.replace(&s, "");
    let s = s.replace(['_', '-'], " ");
    let s = VERSION.replace_all(&s, " ");
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// `strict_key` without digits at all.
pub fn loose_key(name: &str) -> String {
    strict_key(name).chars().filter(|c| !c.is_ascii_digit()).collect()
}

/// Find the candidate that corresponds to `old` (a name from the previous version).
/// Each pass only accepts a unique match, so ambiguous renames are reported instead
/// of guessed.
pub fn find_match<'a, T>(old: &str, candidates: &'a [T], name: impl Fn(&T) -> &str) -> Option<&'a T> {
    let passes: [&dyn Fn(&str) -> String; 3] = [
        &|s: &str| s.trim().to_lowercase(),
        &|s: &str| strict_key(s),
        &|s: &str| loose_key(s),
    ];
    for key in passes {
        let target = key(old);
        if target.is_empty() {
            continue;
        }
        let mut hits = candidates.iter().filter(|c| key(name(c)) == target);
        if let Some(first) = hits.next() {
            if hits.next().is_none() {
                return Some(first);
            }
            return None; // ambiguous
        }
    }
    None
}

fn re_ci(pattern: &str) -> Option<Regex> {
    Regex::new(&format!("(?i){pattern}")).ok()
}

/// Remote files selected by a source-list variant.
pub fn variant_files<'a>(v: &VariantDef, files: &'a [RemoteFile]) -> Vec<&'a RemoteFile> {
    match v.file.as_deref().and_then(re_ci) {
        Some(re) => files.iter().filter(|f| re.is_match(&f.name)).collect(),
        None => files.iter().collect(),
    }
}

/// Whether a pak (by file name) is part of at least one of the chosen variants.
pub fn pak_in_variants(chosen: &[&VariantDef], from_file: &str, pak_name: &str) -> bool {
    if chosen.is_empty() {
        return true;
    }
    chosen.iter().any(|v| {
        let file_ok = v
            .file
            .as_deref()
            .and_then(re_ci)
            .is_none_or(|re| re.is_match(from_file));
        let pak_ok = v
            .pak
            .as_deref()
            .and_then(re_ci)
            .is_none_or(|re| re.is_match(pak_name));
        file_ok && pak_ok
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(strict_key("COMPASS v1.2.1"), "compass");
        assert_eq!(strict_key("War-WindowsNoEditor_CleanUIEssential_COMPASS_v1.2.1.pak"), "cleanuiessentialcompass");
        assert_eq!(strict_key("War-WindowsNoEditor_UI_Label_Items_v7.1.pak"), "uilabelitems");
        assert_eq!(strict_key("War-WindowsNoEditor_007_ChadBlue_v3.pak"), "chadblue");
        assert_eq!(strict_key("ActaeonFlag55"), "actaeonflag55");
        assert_eq!(loose_key("ActaeonFlag55"), "actaeonflag");
    }

    #[test]
    fn matching() {
        let new = ["COMPASS v1.3", "FULLPACKAGE v1.3", "ACTIONBUTTONS v1.3"];
        assert_eq!(find_match("COMPASS v1.2.1", &new, |s| s), Some(&"COMPASS v1.3"));
        let flags = ["ActaeonFlag61.pak", "AresFlag61.pak"];
        assert_eq!(find_match("ActaeonFlag55.pak", &flags, |s| s), Some(&"ActaeonFlag61.pak"));
        let ambiguous = ["Map Red v2", "Map Red v3"];
        assert_eq!(find_match("Map Red v1", &ambiguous, |s| s), None);
        let exact = ["Map Red v2", "Map Red v3"];
        assert_eq!(find_match("map red v3", &exact, |s| s), Some(&"Map Red v3"));
    }
}
