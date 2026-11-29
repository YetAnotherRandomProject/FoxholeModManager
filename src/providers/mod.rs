//! Source providers: list the downloadable files of a mod and download them.

pub mod github;
pub mod info;
mod itch;
mod local;
mod url;

use anyhow::Result;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::config::Settings;
use crate::http::Progress;
use crate::registry::SourceRef;

/// One downloadable file of a mod (an itch upload, a release asset...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteFile {
    /// Provider-specific identifier (upload id, asset id, URL...).
    pub id: String,
    /// Display name (itch upload title, asset name...).
    pub name: String,
    pub size: Option<u64>,
    pub size_text: Option<String>,
    pub updated: Option<String>,
    /// Changes whenever the file content changes.
    pub fingerprint: String,
}

impl RemoteFile {
    pub fn size_label(&self) -> String {
        match (self.size, &self.size_text) {
            (Some(s), _) => human_size(s),
            (None, Some(t)) => t.clone(),
            _ => String::new(),
        }
    }
}

/// The current state of a mod on its source.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub title: Option<String>,
    /// Human-readable version (tag, date...).
    pub version: String,
    pub notes: Option<String>,
    pub files: Vec<RemoteFile>,
}

pub trait Provider {
    fn fetch(&mut self) -> Result<Release>;
    /// Download `file` into `dir` and return the path of the downloaded file.
    fn download(&mut self, file: &RemoteFile, dir: &Path, progress: Progress) -> Result<PathBuf>;
}

pub fn for_source(source: &SourceRef, settings: &Settings, client: Client) -> Box<dyn Provider> {
    match source {
        SourceRef::Itch { url } => Box::new(itch::Itch::new(url, &settings.itch_api_key, client)),
        SourceRef::Github { repo, assets } => Box::new(github::Github::new(
            repo,
            assets.as_deref(),
            &settings.github_token,
            client,
        )),
        SourceRef::Url { url } => Box::new(url::Direct::new(url, client)),
        SourceRef::Local { path } => Box::new(local::Local::new(path)),
    }
}

pub fn human_size(b: u64) -> String {
    const U: [&str; 4] = ["B", "kB", "MB", "GB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// Only these file types can contain mods we know how to install.
/// A `.pak` file (at any depth of an archive). The game only loads paks named
/// `War-WindowsNoEditor_*.pak`, but the manager gives that name to every pak it deploys,
/// so paks shipped as `UI_Label_Items_v7.1.pak` work too.
pub fn is_pak_name(name: &str) -> bool {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name).to_lowercase();
    file.ends_with(".pak") && file.len() > 4
}

/// Whether a file offered by a source can be a Foxhole mod: a `.pak`, or a `.zip` (its paks
/// are checked once downloaded). itch.io uploads with a display name and no extension are
/// kept too, their content is checked after download. Everything else (installers, 3D
/// models, 7z/rar archives, text...) is not offered.
pub fn is_supported_name(name: &str) -> bool {
    let l = name.trim().to_lowercase();
    if l.ends_with(".pak") {
        return is_pak_name(&l);
    }
    if l.ends_with(".zip") {
        return true;
    }
    // "COMPASS v1.2" is a display name, "setup.exe" / "TrenchKit-1.4.0.AppImage" are not mods
    match l.rsplit_once('.') {
        Some((_, ext)) => !(1..=8).contains(&ext.len()) || ext.chars().all(|c| c.is_ascii_digit()),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_file_rules() {
        assert!(is_pak_name("War-WindowsNoEditor_WidowFlag55.pak"));
        assert!(is_pak_name("Variant A/UI_Label_Items_v7.1.PAK"));
        assert!(!is_pak_name("Variant A/.pak"));
        assert!(is_supported_name("War-WindowsNoEditor_X.pak"));
        assert!(is_supported_name("UI_Label_Items_v7.1.pak"));
        assert!(is_supported_name("Clean UI v1.2.zip"));
        assert!(is_supported_name("FULLPACKAGE v1.2.1")); // itch display name
        assert!(is_supported_name("COMPASS v1.3"));
        assert!(!is_supported_name("TrenchKit-1.4.0.AppImage"));
        assert!(!is_supported_name("TrenchKit Setup 1.4.0.exe"));
        assert!(!is_supported_name("readme.txt"));
        assert!(!is_supported_name("mod.7z"));
    }
}
