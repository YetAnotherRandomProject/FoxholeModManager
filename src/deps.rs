//! References between the assets of a pak.
//!
//! The header of a `.uasset` holds the names of the packages it uses (imports and soft
//! references) as `/Game/...` paths. Reading them tells which assets of a mod use which
//! other assets of the same mod, so that disabling one asset can also disable what would
//! break without it.

use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use crate::pak::read_index;

/// Assets of one pak (lower-case path without extension) and the other assets of the
/// same pak each one uses.
#[derive(Default)]
pub struct Deps {
    pub uses: BTreeMap<String, BTreeSet<String>>,
}

/// Larger headers are not read (a header is usually a few KB).
const MAX_HEADER: u64 = 16 * 1024 * 1024;

impl Deps {
    pub fn read(pak: &Path) -> Result<Self> {
        let idx = read_index(pak)?;
        let stems: HashSet<String> = idx
            .entries
            .iter()
            .filter_map(|e| e.path.rsplit_once('.').map(|(s, _)| s.to_lowercase()))
            .collect();
        let mut uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for e in idx.entries.iter().filter(|e| e.path.to_lowercase().ends_with(".uasset")) {
            if e.uncompressed_size > MAX_HEADER {
                continue;
            }
            let Ok(bytes) = idx.read(pak, e) else { continue };
            let me = e.path[..e.path.len() - ".uasset".len()].to_lowercase();
            let set = uses.entry(me.clone()).or_default();
            for target in game_paths(&bytes) {
                if target != me && stems.contains(&target) {
                    set.insert(target);
                }
            }
        }
        Ok(Self { uses })
    }

    /// Assets that use `stem`, directly.
    fn users_of<'a>(&'a self, stem: &'a str) -> impl Iterator<Item = &'a String> + 'a {
        self.uses.iter().filter(move |(_, u)| u.contains(stem)).map(|(k, _)| k)
    }

    /// What else to disable with `stems`: the assets that use one of them, when it does
    /// not exist elsewhere (`replaces_original(stem)` = false), and so on through what they
    /// use. Lower-case stems, without `stems` themselves and `already` excluded ones.
    pub fn broken_by_excluding(
        &self,
        stems: &[String],
        already: &HashSet<String>,
        replaces_original: impl Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let start: HashSet<String> = stems.iter().map(|s| s.to_lowercase()).collect();
        let mut out = BTreeSet::new();
        let mut todo: Vec<String> = start.iter().cloned().collect();
        let mut seen = start.clone();
        while let Some(s) = todo.pop() {
            // the game falls back to its own asset: nothing breaks
            if replaces_original(&s) {
                continue;
            }
            for u in self.users_of(&s) {
                if already.contains(u) || !seen.insert(u.clone()) {
                    continue;
                }
                out.insert(u.clone());
                todo.push(u.clone());
            }
        }
        out
    }

    /// What to enable again with `stems`: the excluded assets they need (that do not exist
    /// elsewhere), and what those need. Lower-case stems.
    pub fn needed_by_including(
        &self,
        stems: &[String],
        excluded: &HashSet<String>,
        replaces_original: impl Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut todo: Vec<String> = stems.iter().map(|s| s.to_lowercase()).collect();
        let mut seen: HashSet<String> = todo.iter().cloned().collect();
        while let Some(s) = todo.pop() {
            for t in self.uses.get(&s).into_iter().flatten() {
                if !excluded.contains(t) || replaces_original(t) || !seen.insert(t.clone()) {
                    continue;
                }
                out.insert(t.clone());
                todo.push(t.clone());
            }
        }
        out
    }
}

/// `/Game/UI/Foo` (or `/Game/UI/Foo.Foo`) names in a file -> `war/content/ui/foo`.
fn game_paths(bytes: &[u8]) -> BTreeSet<String> {
    const NEEDLE: &[u8] = b"/Game/";
    let mut out = BTreeSet::new();
    let mut i = 0;
    while let Some(k) = bytes[i..].windows(NEEDLE.len()).position(|w| w == NEEDLE) {
        let start = i + k + NEEDLE.len();
        let len = bytes[start..]
            .iter()
            .position(|&b| !(b.is_ascii_alphanumeric() || b == b'/' || b == b'_' || b == b'-'))
            .unwrap_or(bytes.len() - start);
        if len > 0 {
            let path = String::from_utf8_lossy(&bytes[start..start + len]).to_lowercase();
            out.insert(format!("war/content/{}", path.trim_end_matches('/')));
        }
        i = start + len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_header() {
        let b = b"\x10\0\0\0/Game/UI/Foo\0junk/Game/Materials/Bar.Bar\0/Script/Engine\0";
        let p = game_paths(b);
        assert!(p.contains("war/content/ui/foo"));
        assert!(p.contains("war/content/materials/bar"));
        assert_eq!(p.len(), 2);
    }

    fn deps(edges: &[(&str, &str)]) -> Deps {
        let mut d = Deps::default();
        for (a, b) in edges {
            d.uses.entry(a.to_string()).or_default().insert(b.to_string());
            d.uses.entry(b.to_string()).or_default();
        }
        d
    }

    #[test]
    fn cascade() {
        // mesh -> material -> texture
        let d = deps(&[("mesh", "mat"), ("mat", "tex")]);
        let none = HashSet::new();
        // all new: everything above the texture breaks
        let b = d.broken_by_excluding(&["tex".into()], &none, |_| false);
        assert_eq!(b.into_iter().collect::<Vec<_>>(), vec!["mat", "mesh"]);
        // the texture replaces an original: nothing breaks
        assert!(d.broken_by_excluding(&["tex".into()], &none, |s| s == "tex").is_empty());
        // the material replaces an original: the mesh keeps working with it
        let b = d.broken_by_excluding(&["tex".into()], &none, |s| s == "mat");
        assert_eq!(b.into_iter().collect::<Vec<_>>(), vec!["mat"]);
        // enabling the mesh again needs the material and the texture
        let excluded: HashSet<String> = ["mesh", "mat", "tex"].iter().map(|s| s.to_string()).collect();
        let n = d.needed_by_including(&["mesh".into()], &excluded, |_| false);
        assert_eq!(n.into_iter().collect::<Vec<_>>(), vec!["mat", "tex"]);
    }
}
