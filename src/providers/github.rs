//! GitHub Releases provider.

use anyhow::{Context, Result, bail};
use regex::Regex;
use reqwest::blocking::{Client, RequestBuilder};
use serde::Deserialize;
use std::path::{Path, PathBuf};

use super::{Provider, Release, RemoteFile, is_supported_name};
use crate::http::{self, Progress};

pub struct Github {
    repo: String,
    filter: Option<String>,
    token: String,
    client: Client,
    urls: std::collections::HashMap<String, String>,
}

#[derive(Deserialize)]
pub struct GhRelease {
    pub tag_name: String,
    pub name: Option<String>,
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
pub struct GhAsset {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub updated_at: Option<String>,
    pub browser_download_url: String,
}

pub fn api_get(client: &Client, url: &str, token: &str) -> RequestBuilder {
    let req = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if token.trim().is_empty() {
        req
    } else {
        req.bearer_auth(token.trim())
    }
}

impl Github {
    pub fn new(repo: &str, filter: Option<&str>, token: &str, client: Client) -> Self {
        Self {
            repo: repo.trim().to_string(),
            filter: filter.map(str::to_string),
            token: token.to_string(),
            client,
            urls: Default::default(),
        }
    }
}

impl Provider for Github {
    fn fetch(&mut self) -> Result<Release> {
        let url = format!("https://api.github.com/repos/{}/releases?per_page=20", self.repo);
        let releases: Vec<GhRelease> = http::check(api_get(&self.client, &url, &self.token).send()?)?
            .json()
            .context("GitHub releases")?;
        let rel = releases
            .iter()
            .find(|r| !r.draft && !r.prerelease)
            .or_else(|| releases.iter().find(|r| !r.draft))
            .with_context(|| format!("{} has no release", self.repo))?;
        let filter = match &self.filter {
            Some(f) => Some(Regex::new(&format!("(?i){f}"))?),
            None => None,
        };
        let mut files = Vec::new();
        for a in &rel.assets {
            let keep = match &filter {
                Some(re) => re.is_match(&a.name),
                None => is_supported_name(&a.name),
            };
            if !keep {
                continue;
            }
            self.urls.insert(a.id.to_string(), a.browser_download_url.clone());
            files.push(RemoteFile {
                id: a.id.to_string(),
                name: a.name.clone(),
                size: Some(a.size),
                size_text: None,
                updated: a.updated_at.as_ref().map(|d| d.chars().take(10).collect()),
                fingerprint: format!("{}:{}:{}", a.id, a.size, a.updated_at.clone().unwrap_or_default()),
            });
        }
        if files.is_empty() {
            bail!("release {} of {} has no .pak/.zip asset", rel.tag_name, self.repo);
        }
        Ok(Release {
            title: rel.name.clone().filter(|n| !n.is_empty()),
            version: rel.tag_name.clone(),
            notes: rel.body.clone(),
            files,
        })
    }

    fn download(&mut self, file: &RemoteFile, dir: &Path, progress: Progress) -> Result<PathBuf> {
        if !self.urls.contains_key(&file.id) {
            self.fetch()?;
        }
        let url = self
            .urls
            .get(&file.id)
            .context("asset is no longer in the latest release")?
            .clone();
        http::download(self.client.get(url), dir, &file.name, progress)
    }
}
