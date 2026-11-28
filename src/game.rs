//! Foxhole install detection (Steam on Windows and Linux/Proton).

use anyhow::{Context, Result, bail};
use regex::Regex;
use std::path::{Path, PathBuf};

pub const STEAM_APP_ID: &str = "505460";
pub const BASE_PAK: &str = "War-WindowsNoEditor.pak";
pub const MOD_PREFIX: &str = "War-WindowsNoEditor_";

#[derive(Debug, Clone)]
pub struct GameInstall {
    pub root: PathBuf,
    /// Steam manifest, used to read the current build id.
    pub manifest: Option<PathBuf>,
}

impl GameInstall {
    pub fn from_dir(root: PathBuf) -> Result<Self> {
        let g = Self {
            manifest: find_manifest_for(&root),
            root,
        };
        if !g.paks_dir().join(BASE_PAK).exists() {
            bail!("{} does not look like a Foxhole install", g.root.display());
        }
        Ok(g)
    }

    pub fn paks_dir(&self) -> PathBuf {
        self.root.join("War").join("Content").join("Paks")
    }

    /// Steam build id of the installed game; changes on every game update.
    pub fn build_id(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.manifest.as_ref()?).ok()?;
        vdf_value(&text, "buildid")
    }

    /// Fallback "version" when there is no Steam manifest: base pak size + mtime.
    pub fn version_key(&self) -> String {
        if let Some(b) = self.build_id() {
            return b;
        }
        let meta = std::fs::metadata(self.paks_dir().join(BASE_PAK)).ok();
        match meta {
            Some(m) => {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                format!("pak:{}:{}", m.len(), mtime)
            }
            None => "unknown".into(),
        }
    }

    pub fn base_paks(&self) -> Vec<PathBuf> {
        list_paks(&self.paks_dir())
            .into_iter()
            .filter(|p| is_base_pak(&file_name(p)))
            .collect()
    }

    /// All mod paks currently in the game's Paks folder.
    pub fn mod_paks(&self) -> Vec<PathBuf> {
        list_paks(&self.paks_dir())
            .into_iter()
            .filter(|p| !is_base_pak(&file_name(p)))
            .collect()
    }
}

pub fn is_base_pak(name: &str) -> bool {
    name.eq_ignore_ascii_case(BASE_PAK) || name.to_ascii_lowercase().starts_with("pakchunk")
}

pub fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn list_paks(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("pak"))
        })
        .collect();
    v.sort();
    v
}

pub fn detect() -> Result<GameInstall> {
    for lib in steam_libraries() {
        let manifest = lib.join("steamapps").join(format!("appmanifest_{STEAM_APP_ID}.acf"));
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        let installdir = vdf_value(&text, "installdir").unwrap_or_else(|| "Foxhole".into());
        let root = lib.join("steamapps").join("common").join(installdir);
        if root.join("War").exists() {
            return Ok(GameInstall {
                root,
                manifest: Some(manifest),
            });
        }
    }
    bail!("Foxhole not found in any Steam library")
}

fn find_manifest_for(root: &Path) -> Option<PathBuf> {
    // <lib>/steamapps/common/<installdir>  ->  <lib>/steamapps/appmanifest_505460.acf
    let steamapps = root.parent()?.parent()?;
    let m = steamapps.join(format!("appmanifest_{STEAM_APP_ID}.acf"));
    m.exists().then_some(m)
}

fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam")
            && let Ok(p) = k.get_value::<String, _>("SteamPath") {
                roots.push(PathBuf::from(p));
            }
        for sub in ["SOFTWARE\\WOW6432Node\\Valve\\Steam", "SOFTWARE\\Valve\\Steam"] {
            if let Ok(k) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(sub)
                && let Ok(p) = k.get_value::<String, _>("InstallPath") {
                    roots.push(PathBuf::from(p));
                }
        }
        roots.push(PathBuf::from("C:\\Program Files (x86)\\Steam"));
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) {
            for rel in [
                ".steam/steam",
                ".steam/root",
                ".local/share/Steam",
                ".var/app/com.valvesoftware.Steam/.local/share/Steam",
                "snap/steam/common/.local/share/Steam",
            ] {
                roots.push(home.join(rel));
            }
        }
    }
    roots.retain(|r| r.exists());
    roots
}

fn steam_libraries() -> Vec<PathBuf> {
    let mut libs: Vec<PathBuf> = Vec::new();
    for root in steam_roots() {
        libs.push(root.clone());
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = std::fs::read_to_string(vdf) {
            for p in vdf_values(&text, "path") {
                libs.push(PathBuf::from(p));
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    libs.retain(|l| {
        let key = l.to_string_lossy().to_lowercase().replace('\\', "/");
        seen.insert(key)
    });
    libs
}

/// Values of `"key"  "value"` pairs in a Valve KeyValues text file.
fn vdf_values(text: &str, key: &str) -> Vec<String> {
    let re = Regex::new(&format!(r#"(?i)"{}"\s+"((?:[^"\\]|\\.)*)""#, regex::escape(key)))
        .expect("valid regex");
    re.captures_iter(text)
        .map(|c| c[1].replace("\\\\", "\\"))
        .collect()
}

fn vdf_value(text: &str, key: &str) -> Option<String> {
    vdf_values(text, key).into_iter().next()
}

pub fn validate_dir(p: &Path) -> Result<GameInstall> {
    GameInstall::from_dir(p.to_path_buf()).context("invalid game folder")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vdf() {
        let t = r#""libraryfolders" { "0" { "path" "C:\\Program Files (x86)\\Steam" } "1" { "path" "D:\\SteamLibrary" "apps" { "505460" "1" } } }"#;
        assert_eq!(
            vdf_values(t, "path"),
            vec!["C:\\Program Files (x86)\\Steam", "D:\\SteamLibrary"]
        );
        assert_eq!(vdf_value(r#""buildid"		"26058282""#, "buildid").unwrap(), "26058282");
    }
}
