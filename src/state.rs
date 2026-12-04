//! Persistent local state: user sources, installed mods, manually installed paks.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::providers::Release;
use crate::registry::{ModEntry, SourceRef, VariantDef};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub user_sources: Vec<ModEntry>,
    /// Managed mods, in priority order: index 0 = highest priority (loaded last).
    pub mods: Vec<InstalledMod>,
    /// Paks in the game folder that this app did not install, by file name.
    pub manual: BTreeMap<String, ManualPak>,
    /// Game version seen at the last check.
    pub game_version: Option<String>,
}

impl State {
    pub fn get(&self, key: &str) -> Option<&InstalledMod> {
        self.mods.iter().find(|m| m.key == key)
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut InstalledMod> {
        self.mods.iter_mut().find(|m| m.key == key)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledMod {
    pub key: String,
    pub name: String,
    pub source: SourceRef,
    pub version: String,
    pub installed_at: String,
    pub enabled: bool,
    /// Variant ids (from the source list) chosen by the user.
    #[serde(default)]
    pub variants: Vec<String>,
    /// Variant definitions known at install time (refreshed from the source list).
    #[serde(default)]
    pub variant_defs: Vec<VariantDef>,
    /// Remote files the installed paks come from.
    pub files: Vec<TrackedFile>,
    pub paks: Vec<InstalledPak>,
    /// Set by the update check when the source has newer files.
    #[serde(default)]
    pub update: Option<UpdateInfo>,
    /// Something needs the user's decision (variant disappeared, new variants...).
    #[serde(default)]
    pub attention: Option<String>,
    /// Files the source offered when the user last looked at them (None = not recorded
    /// yet: the next update check records them without reporting anything).
    #[serde(default)]
    pub seen_files: Option<Vec<SeenFile>>,
    /// Variant ids the source list declared when the user last looked at them.
    #[serde(default)]
    pub seen_variants: Option<Vec<String>>,
    /// Files and variants that appeared on the source since then.
    #[serde(default)]
    pub news: News,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenFile {
    pub id: String,
    pub name: String,
}

/// What a source offers that the user has not looked at yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct News {
    /// New files (not part of any declared variant, or of a mod without variants).
    pub files: Vec<SeenFile>,
    /// New variants declared by the source list: (id, name).
    pub variants: Vec<SeenFile>,
}

impl News {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.variants.is_empty()
    }
    pub fn len(&self) -> usize {
        self.files.len() + self.variants.len()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackedFile {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledPak {
    /// Name of the remote file this pak came from.
    pub from_file: String,
    /// Path of the pak inside the downloaded file (just the file name for a bare .pak).
    /// Folders matter: variants are often shipped as `Variant A/x.pak`, `Variant B/x.pak`.
    pub name: String,
    /// Copy kept in the app's data folder.
    pub stored: PathBuf,
    pub enabled: bool,
    /// File name currently in the game's Paks folder, if deployed.
    #[serde(default)]
    pub deployed: Option<String>,
    #[serde(default)]
    pub impact: Impact,
    /// Assets left out of the deployed copy (paths in the pak without extension).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded: Vec<String>,
    /// `excluded` when the deployed copy was written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deployed_excluded: Vec<String>,
}


#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManualPak {
    /// Moved out of the game folder by the user (disabled).
    pub parked: bool,
    pub impact: Impact,
}

/// What a pak overrides, and the state of those assets in the base game when the
/// snapshot was taken. Comparing with the current base game tells whether a game
/// update touched the assets this pak replaces.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Impact {
    /// asset path -> fingerprint, for the assets inside the pak.
    pub assets: BTreeMap<String, String>,
    /// asset path -> fingerprint in the base game (None = asset not in the base game).
    pub base: BTreeMap<String, Option<String>>,
    /// Game version of the `base` snapshot. Empty = no snapshot yet.
    pub base_version: String,
    /// Assets the game changed since the snapshot (filled by the game update check).
    pub changed: Vec<String>,
    /// Error reading the pak, if any.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub version: String,
    pub release: Release,
    /// Names of the installed files that changed.
    pub changed_files: Vec<String>,
}
