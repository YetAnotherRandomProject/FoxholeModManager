//! Application settings and on-disk locations.

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::i18n::Lang;

pub const REPO_OWNER: &str = "YetAnotherRandomProject";
pub const REPO_NAME: &str = "FoxholeModManager";
pub const DEFAULT_REGISTRY_URL: &str =
    "https://raw.githubusercontent.com/YetAnotherRandomProject/FoxholeModManager/main/sources.json";
pub const USER_AGENT: &str = concat!("FoxholeModManager/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Foxhole install directory (the folder containing `War/`). Auto-detected when empty.
    pub game_dir: Option<PathBuf>,
    /// Optional itch.io API key (https://itch.io/user/settings/api-keys).
    pub itch_api_key: String,
    /// Optional GitHub token, only to raise the API rate limit.
    pub github_token: String,
    pub lang: Lang,
    pub registry_url: String,
    /// Additional source lists (same format as `sources.json`) added by the user.
    pub extra_registries: Vec<String>,
    pub check_updates_on_start: bool,
    pub check_app_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_dir: None,
            itch_api_key: String::new(),
            github_token: String::new(),
            lang: Lang::detect(),
            registry_url: DEFAULT_REGISTRY_URL.to_string(),
            extra_registries: Vec::new(),
            check_updates_on_start: true,
            check_app_update: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl Paths {
    pub fn new() -> Result<Self> {
        // `FMM_HOME` keeps everything in one folder (portable use, tests).
        let p = if let Some(home) = std::env::var_os("FMM_HOME") {
            let home = PathBuf::from(home);
            Self { config_dir: home.join("config"), data_dir: home.join("data"), cache_dir: home.join("cache") }
        } else {
            let dirs = ProjectDirs::from("io.github", "YetAnotherRandomProject", "FoxholeModManager")
                .context("cannot determine user directories")?;
            Self {
                config_dir: dirs.config_dir().to_path_buf(),
                data_dir: dirs.data_dir().to_path_buf(),
                cache_dir: dirs.cache_dir().to_path_buf(),
            }
        };
        for d in [&p.config_dir, &p.data_dir, &p.cache_dir] {
            std::fs::create_dir_all(d)?;
        }
        Ok(p)
    }
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }
    pub fn state_file(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }
    pub fn registry_cache(&self) -> PathBuf {
        self.cache_dir.join("registry.json")
    }
    /// Downloaded and extracted mod files, per mod.
    pub fn mod_store(&self, mod_id: &str) -> PathBuf {
        self.data_dir.join("mods").join(sanitize(mod_id))
    }
    /// Where disabled unmanaged paks are parked.
    pub fn parked_dir(&self) -> PathBuf {
        self.data_dir.join("disabled")
    }
    pub fn downloads_dir(&self) -> PathBuf {
        self.cache_dir.join("downloads")
    }
}

pub fn load_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            eprintln!("warning: cannot parse {}: {e}", path.display());
            // keep a copy so that a broken file is never silently lost
            let _ = std::fs::copy(path, path.with_extension("json.bak"));
            T::default()
        }),
        Err(_) => T::default(),
    }
}

/// Atomic write (write to temp file then rename).
pub fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Make a string safe to use as a file name.
pub fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let out = out.trim_matches('.').to_string();
    if out.is_empty() { "_".into() } else { out }
}
