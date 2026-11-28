//! Direct link provider. Updates are detected with ETag / Last-Modified / size.

use anyhow::Result;
use reqwest::blocking::Client;
use reqwest::header::{CONTENT_LENGTH, ETAG, LAST_MODIFIED};
use std::path::{Path, PathBuf};

use super::{Provider, Release, RemoteFile};
use crate::http::{self, Progress, percent_decode};

pub struct Direct {
    url: String,
    client: Client,
}

impl Direct {
    pub fn new(url: &str, client: Client) -> Self {
        Self {
            url: url.trim().to_string(),
            client,
        }
    }

    fn name(&self) -> String {
        let path = self.url.split(['?', '#']).next().unwrap_or(&self.url);
        percent_decode(path.rsplit('/').next().unwrap_or("download"))
    }
}

impl Provider for Direct {
    fn fetch(&mut self) -> Result<Release> {
        let resp = http::check(self.client.head(&self.url).send()?)?;
        let h = resp.headers();
        let get = |k| h.get(k).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok()).map(str::to_string);
        let etag = get(ETAG);
        let modified = get(LAST_MODIFIED);
        let size = get(CONTENT_LENGTH).and_then(|s| s.parse::<u64>().ok());
        let fingerprint = format!(
            "{}|{}|{}",
            etag.clone().unwrap_or_default(),
            modified.clone().unwrap_or_default(),
            size.unwrap_or(0)
        );
        let version = modified
            .as_deref()
            .and_then(|m| chrono::DateTime::parse_from_rfc2822(m).ok())
            .map(|d| d.format("%Y-%m-%d").to_string())
            .or(etag.map(|e| e.trim_matches('"').chars().take(10).collect()))
            .unwrap_or_default();
        Ok(Release {
            title: None,
            version: version.clone(),
            notes: None,
            files: vec![RemoteFile {
                id: self.url.clone(),
                name: self.name(),
                size,
                size_text: None,
                updated: Some(version),
                fingerprint,
            }],
        })
    }

    fn download(&mut self, file: &RemoteFile, dir: &Path, progress: Progress) -> Result<PathBuf> {
        http::download(self.client.get(&self.url), dir, &file.name, progress)
    }
}
