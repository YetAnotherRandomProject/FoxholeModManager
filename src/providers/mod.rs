//! Source providers: list the downloadable files of a mod and download them.

pub mod github;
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
pub fn is_supported_name(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".pak") || l.ends_with(".zip")
}
