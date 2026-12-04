//! Local file provider (a .pak or .zip already on disk).

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use super::{Provider, Release, RemoteFile};
use crate::config::sanitize;
use crate::http::Progress;

pub struct Local {
    path: PathBuf,
}

impl Local {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }
}

impl Provider for Local {
    fn fetch(&mut self) -> Result<Release> {
        let meta = std::fs::metadata(&self.path)
            .with_context(|| format!("{} not found", self.path.display()))?;
        let mtime = meta
            .modified()
            .ok()
            .map(chrono::DateTime::<chrono::Local>::from)
            .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let name = self
            .path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Release {
            title: None,
            version: mtime.clone(),
            notes: None,
            files: vec![RemoteFile {
                id: self.path.display().to_string(),
                name,
                size: Some(meta.len()),
                size_text: None,
                updated: Some(mtime.clone()),
                fingerprint: format!("{}:{mtime}", meta.len()),
            }],
        })
    }

    fn download(&mut self, file: &RemoteFile, dir: &Path, progress: Progress) -> Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let dest = dir.join(sanitize(&file.name));
        let n = std::fs::copy(&self.path, &dest)?;
        progress(crate::http::Dl::Bytes(n, Some(n)));
        Ok(dest)
    }
}
