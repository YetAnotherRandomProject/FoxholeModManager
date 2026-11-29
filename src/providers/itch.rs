//! itch.io provider.
//!
//! - With an API key: official API (`api.itch.io/games/{id}/uploads`), stable and precise.
//! - Without a key: the public download flow of free / pay-what-you-want projects:
//!   project page -> `download_url` -> download page -> `file/{upload_id}` -> CDN link.

use anyhow::{Context, Result, bail};
use regex::Regex;
use reqwest::blocking::Client;
use serde::Deserialize;
use std::path::{Path, PathBuf};

use super::{Provider, Release, RemoteFile};
use crate::http::{self, Progress, html_unescape};

pub struct Itch {
    page: String,
    api_key: String,
    client: Client,
    /// Scraping session: download page csrf token (cookies live in the client).
    csrf: Option<String>,
    uses_api: bool,
}

impl Itch {
    pub fn new(page: &str, api_key: &str, client: Client) -> Self {
        Self {
            page: page.trim_end_matches('/').to_string(),
            api_key: api_key.trim().to_string(),
            client,
            csrf: None,
            uses_api: false,
        }
    }

    fn get_text(&self, url: &str) -> Result<String> {
        Ok(http::check(self.client.get(url).send()?)?.text()?)
    }

    // ---- API ----

    fn fetch_api(&mut self) -> Result<Release> {
        #[derive(Deserialize)]
        struct GameData {
            id: u64,
            title: Option<String>,
        }
        #[derive(Deserialize)]
        struct Uploads {
            #[serde(default)]
            uploads: Vec<Upload>,
            #[serde(default)]
            errors: Vec<String>,
        }
        #[derive(Deserialize)]
        struct Upload {
            id: u64,
            filename: String,
            display_name: Option<String>,
            size: Option<u64>,
            md5_hash: Option<String>,
            updated_at: Option<String>,
            created_at: Option<String>,
            build_id: Option<u64>,
            storage: Option<String>,
        }
        let data: GameData = serde_json::from_str(&self.get_text(&format!("{}/data.json", self.page))?)
            .context("itch.io data.json")?;
        let resp = self
            .client
            .get(format!("https://api.itch.io/games/{}/uploads", data.id))
            .bearer_auth(&self.api_key)
            .send()?;
        let up: Uploads = http::check(resp)?.json()?;
        if !up.errors.is_empty() {
            bail!("itch.io API: {}", up.errors.join(", "));
        }
        let mut files = Vec::new();
        let mut newest: Option<String> = None;
        for u in up.uploads {
            if u.storage.as_deref() == Some("external") {
                continue;
            }
            let updated = u.updated_at.or(u.created_at);
            if updated > newest {
                newest = updated.clone();
            }
            let fingerprint = format!(
                "{}:{}:{}:{}",
                u.id,
                u.md5_hash.clone().unwrap_or_default(),
                u.build_id.unwrap_or(0),
                updated.clone().unwrap_or_default()
            );
            files.push(RemoteFile {
                id: u.id.to_string(),
                name: u.display_name.filter(|s| !s.is_empty()).unwrap_or(u.filename),
                size: u.size,
                size_text: None,
                updated: updated.map(|d| d.chars().take(10).collect()),
                fingerprint,
            });
        }
        self.uses_api = true;
        Ok(Release {
            title: data.title,
            version: newest.map(|d| d.chars().take(10).collect()).unwrap_or_default(),
            notes: None,
            files,
        })
    }

    // ---- scraping ----

    fn csrf_from(html: &str) -> Option<String> {
        let re = Regex::new(r#"name="csrf_token"\s+value="([^"]+)""#).ok()?;
        re.captures(html).map(|c| c[1].to_string())
    }

    fn fetch_scrape(&mut self) -> Result<Release> {
        let page_html = self.get_text(&self.page)?;
        let title = Regex::new(r#"<meta property="og:title" content="([^"]*)""#)?
            .captures(&page_html)
            .map(|c| html_unescape(&c[1]));
        let csrf = Self::csrf_from(&page_html).context("itch.io: no csrf token on the page")?;

        let html = if page_html.contains("data-upload_id=") {
            // Free project with direct download buttons.
            page_html
        } else {
            #[derive(Deserialize)]
            struct DownloadUrl {
                url: Option<String>,
                #[serde(default)]
                errors: Vec<String>,
            }
            let resp = self
                .client
                .post(format!("{}/download_url", self.page))
                .form(&[("csrf_token", csrf.as_str())])
                .send()?;
            let d: DownloadUrl = http::check(resp)?.json().context("itch.io download_url")?;
            let Some(url) = d.url else {
                if d.errors.is_empty() {
                    bail!("itch.io: this project cannot be downloaded without purchase");
                }
                bail!("itch.io: {}", d.errors.join(", "));
            };
            self.get_text(&url)?
        };
        self.csrf = Some(Self::csrf_from(&html).unwrap_or(csrf));

        let files = parse_uploads(&html)?;
        if files.is_empty() {
            bail!("itch.io: no downloadable files found (the project may be paid; add an API key in the settings)");
        }
        let version = files
            .iter()
            .filter_map(|f| f.updated.clone())
            .max()
            .unwrap_or_default();
        Ok(Release {
            title,
            version,
            notes: None,
            files,
        })
    }

    fn scrape_download_link(&mut self, upload_id: &str) -> Result<String> {
        if self.csrf.is_none() {
            self.fetch_scrape()?;
        }
        #[derive(Deserialize)]
        struct FileUrl {
            url: Option<String>,
            #[serde(default)]
            errors: Vec<String>,
        }
        let resp = self
            .client
            .post(format!("{}/file/{upload_id}?source=game_download", self.page))
            .form(&[("csrf_token", self.csrf.as_deref().unwrap_or_default())])
            .send()?;
        let f: FileUrl = http::check(resp)?.json().context("itch.io file link")?;
        f.url
            .with_context(|| format!("itch.io refused the download: {}", f.errors.join(", ")))
    }
}

/// Parse the upload list of an itch.io page.
fn parse_uploads(html: &str) -> Result<Vec<RemoteFile>> {
    let id_re = Regex::new(r#"data-upload_id="(\d+)""#)?;
    // attributes come in either order: <strong class="name" title="x.pak">x.pak</strong>
    let name_re = Regex::new(r#"<strong\b[^>]*\bclass="name"[^>]*>([^<]*)</strong>"#)?;
    let title_re = Regex::new(r#"<strong\b[^>]*\btitle="([^"]*)"[^>]*\bclass="name""#)?;
    let size_re = Regex::new(r#"<span class="file_size"><span>([^<]*)</span>"#)?;
    let date_re = Regex::new(r#"<div class="upload_date"><abbr title="([^"]*)""#)?;
    let mut files = Vec::new();
    for block in html.split(r#"<div class="upload">"#).skip(1) {
        let Some(id) = id_re.captures(block).map(|c| c[1].to_string()) else {
            continue;
        };
        let name = name_re
            .captures(block)
            .map(|c| html_unescape(c[1].trim()))
            .filter(|n| !n.is_empty())
            .or_else(|| title_re.captures(block).map(|c| html_unescape(&c[1])))
            .unwrap_or_else(|| format!("upload {id}"));
        let size_text = size_re.captures(block).map(|c| c[1].to_string());
        let date = date_re.captures(block).map(|c| c[1].to_string());
        let fingerprint = format!(
            "{id}:{}:{}",
            date.clone().unwrap_or_default(),
            size_text.clone().unwrap_or_default()
        );
        files.push(RemoteFile {
            id,
            name,
            size: None,
            size_text,
            updated: date.map(|d| itch_date(&d)),
            fingerprint,
        });
    }
    Ok(files)
}

/// "14 August 2026 @ 22:34 UTC" -> "2026-08-14 22:34"
fn itch_date(s: &str) -> String {
    let cleaned = s.replace(" @ ", " ").replace(" UTC", "");
    chrono::NaiveDateTime::parse_from_str(&cleaned, "%d %B %Y %H:%M")
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| s.to_string())
}

impl Provider for Itch {
    fn fetch(&mut self) -> Result<Release> {
        if !self.api_key.is_empty() {
            match self.fetch_api() {
                Ok(r) => return Ok(r),
                Err(e) => eprintln!("itch.io API failed for {}, falling back to the web page: {e:#}", self.page),
            }
        }
        self.fetch_scrape()
    }

    fn download(&mut self, file: &RemoteFile, dir: &Path, progress: Progress) -> Result<PathBuf> {
        let fallback = format!("itch_{}.bin", file.id);
        if self.uses_api {
            let req = self
                .client
                .get(format!("https://api.itch.io/uploads/{}/download", file.id))
                .bearer_auth(&self.api_key);
            match http::download(req, dir, &fallback, progress) {
                Ok(p) => return Ok(p),
                Err(e) => eprintln!("itch.io API download failed, trying the web flow: {e:#}"),
            }
        }
        let link = self.scrape_download_link(&file.id)?;
        http::download(self.client.get(link), dir, &fallback, progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_upload_list() {
        let html = r#"<div class="upload"><a data-upload_id="18807730" class="button download_btn" href="javascript:void(0);">Download</a><div class="info_column"><div class="upload_name"><strong title="FULLPACKAGE v1.2.1" class="name">FULLPACKAGE v1.2.1</strong> <span class="file_size"><span>13 MB</span></span> <span class="download_platforms"></span></div><div class="upload_date"><abbr title="14 August 2026 @ 22:34 UTC"><span aria-hidden="true" class="icon icon-stopwatch"></span> Aug 14, 2026</abbr></div></div></div><div class="upload"><a data-upload_id="18807724" class="button download_btn">Download</a><div class="info_column"><div class="upload_name"><strong title="ACTION &amp; BUTTONS" class="name">ACTION &amp; BUTTONS</strong></div></div></div><div class="upload"><a href="javascript:void(0);" class="button download_btn" data-upload_id="17930978">Download</a><div class="info_column"><div class="upload_name"><strong class="name" title="War-WindowsNoEditor_WardenTankFlags64.pak">War-WindowsNoEditor_WardenTankFlags64.pak</strong> <span class="file_size"><span>42 MB</span></span></div></div></div>"#;
        let f = parse_uploads(html).unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!(f[2].name, "War-WindowsNoEditor_WardenTankFlags64.pak");
        assert_eq!(f[0].id, "18807730");
        assert_eq!(f[0].name, "FULLPACKAGE v1.2.1");
        assert_eq!(f[0].size_text.as_deref(), Some("13 MB"));
        assert_eq!(f[0].updated.as_deref(), Some("2026-08-14 22:34"));
        assert_eq!(f[1].name, "ACTION & BUTTONS");
    }

    /// Network test: `FMM_NET_TESTS=1 cargo test itch_live -- --nocapture`
    #[test]
    fn itch_live() {
        if std::env::var("FMM_NET_TESTS").is_err() {
            return;
        }
        let mut p = Itch::new(
            "https://ashdeuzofr.itch.io/foxhole-clean-ui-essential",
            "",
            crate::http::client(),
        );
        let r = p.fetch().unwrap();
        println!("{r:#?}");
        assert!(!r.files.is_empty());
        let small = r
            .files
            .iter()
            .find(|f| f.name.to_uppercase().starts_with("COMPASS"))
            .unwrap_or(&r.files[0])
            .clone();
        let dir = std::env::temp_dir().join("fmm_itch_test");
        let path = p.download(&small, &dir, &|_, _| {}).unwrap();
        println!("downloaded {}", path.display());
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
    }
}

