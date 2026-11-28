//! Mod sources: the remote list of known mods (`sources.json` on the project's GitHub)
//! plus the sources the user added.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::config::{Paths, load_json, save_json};
use crate::http;

/// Where a mod comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SourceRef {
    /// An itch.io project page, e.g. `https://author.itch.io/my-mod`.
    Itch { url: String },
    /// GitHub releases of `owner/repo`.
    Github {
        repo: String,
        /// Optional regex restricting which release assets are considered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assets: Option<String>,
    },
    /// A direct link to a `.pak` or `.zip`.
    Url { url: String },
    /// A file on disk (no automatic updates beyond detecting that the file changed).
    Local { path: PathBuf },
}

impl SourceRef {
    /// Stable identifier used as the mod key in the local state.
    pub fn key(&self) -> String {
        match self {
            SourceRef::Itch { url } => format!("itch:{}", normalize_url(url)),
            SourceRef::Github { repo, .. } => format!("github:{}", repo.to_lowercase()),
            SourceRef::Url { url } => format!("url:{}", url.trim()),
            SourceRef::Local { path } => format!("local:{}", path.display()),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            SourceRef::Itch { .. } => "itch.io",
            SourceRef::Github { .. } => "GitHub",
            SourceRef::Url { .. } => "URL",
            SourceRef::Local { .. } => "local",
        }
    }

    pub fn page_url(&self) -> Option<String> {
        match self {
            SourceRef::Itch { url } | SourceRef::Url { url } => Some(url.clone()),
            SourceRef::Github { repo, .. } => Some(format!("https://github.com/{repo}/releases")),
            SourceRef::Local { .. } => None,
        }
    }

    /// Guess the source type from what the user typed.
    pub fn parse(input: &str) -> Result<SourceRef> {
        let s = input.trim();
        if s.is_empty() {
            bail!("empty source");
        }
        let p = PathBuf::from(s);
        if !s.starts_with("http://") && !s.starts_with("https://") {
            if p.exists() {
                return Ok(SourceRef::Local { path: p });
            }
            // owner/repo shorthand
            let parts: Vec<_> = s.split('/').collect();
            if parts.len() == 2 && parts.iter().all(|x| !x.is_empty() && !x.contains(' ')) {
                return Ok(SourceRef::Github {
                    repo: s.to_string(),
                    assets: None,
                });
            }
            bail!("not a URL, a GitHub repository (owner/repo) or an existing file");
        }
        let lower = s.to_lowercase();
        let host = lower
            .split("://")
            .nth(1)
            .and_then(|r| r.split('/').next())
            .unwrap_or("");
        if host.ends_with(".itch.io") {
            return Ok(SourceRef::Itch {
                url: normalize_url(s),
            });
        }
        if host == "github.com" {
            let path: Vec<&str> = s
                .split("github.com/")
                .nth(1)
                .unwrap_or("")
                .split('/')
                .filter(|x| !x.is_empty())
                .collect();
            let is_file = lower.ends_with(".pak") || lower.ends_with(".zip");
            if path.len() >= 2 && !is_file {
                return Ok(SourceRef::Github {
                    repo: format!("{}/{}", path[0], path[1].trim_end_matches(".git")),
                    assets: None,
                });
            }
        }
        Ok(SourceRef::Url { url: s.to_string() })
    }
}

/// Lower-case scheme/host, no trailing slash, no query: two spellings of the same
/// itch page must give the same key.
fn normalize_url(u: &str) -> String {
    let u = u.trim();
    let u = u.split(['?', '#']).next().unwrap_or(u);
    let u = u.trim_end_matches('/');
    let u = u.replacen("http://", "https://", 1);
    match u.split_once("://") {
        Some((scheme, rest)) => match rest.split_once('/') {
            Some((host, path)) => format!("{scheme}://{}/{}", host.to_lowercase(), path),
            None => format!("{scheme}://{}", rest.to_lowercase()),
        },
        None => u.to_string(),
    }
}

/// A variant declared by the source list. Matching is done with regexes on the remote
/// file name (itch upload / release asset) and, optionally, on the `.pak` names inside.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VariantDef {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Regex (case-insensitive) on the remote file name.
    pub file: Option<String>,
    /// Regex (case-insensitive) on the pak file names to keep from those files.
    pub pak: Option<String>,
    /// Variants sharing a group are mutually exclusive.
    pub group: Option<String>,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModEntry {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub source: SourceRef,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub variants: Vec<VariantDef>,
    /// Set locally: true for sources the user added.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user: bool,
}

impl ModEntry {
    pub fn key(&self) -> String {
        self.source.key()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Registry {
    pub schema: u32,
    pub mods: Vec<ModEntry>,
}

pub const REGISTRY_SCHEMA: u32 = 1;

pub fn fetch_one(client: &reqwest::blocking::Client, url: &str) -> Result<Registry> {
    let resp = http::check(client.get(url).send().context("cannot reach source list")?)?;
    let reg: Registry = resp.json().context("invalid source list")?;
    if reg.schema > REGISTRY_SCHEMA {
        bail!(
            "source list {url} uses format v{} but this version only understands v{REGISTRY_SCHEMA}; please update the app",
            reg.schema
        );
    }
    Ok(reg)
}

/// Fetch all lists; on network failure, fall back to the last cached copy.
/// Returns (mods, warnings).
pub fn fetch_all(
    client: &reqwest::blocking::Client,
    paths: &Paths,
    urls: &[String],
) -> (Vec<ModEntry>, Vec<String>) {
    let cache_file = paths.registry_cache();
    let mut cache: std::collections::BTreeMap<String, Registry> = load_json(&cache_file);
    let mut warnings = Vec::new();
    let mut mods: Vec<ModEntry> = Vec::new();
    for url in urls {
        match fetch_one(client, url) {
            Ok(reg) => {
                cache.insert(url.clone(), reg);
            }
            Err(e) => warnings.push(format!("{url}: {e:#}")),
        }
        if let Some(reg) = cache.get(url) {
            for m in &reg.mods {
                if !mods.iter().any(|x| x.key() == m.key()) {
                    let mut m = m.clone();
                    m.user = false;
                    mods.push(m);
                }
            }
        }
    }
    cache.retain(|k, _| urls.contains(k));
    if let Err(e) = save_json(&cache_file, &cache) {
        warnings.push(format!("cache: {e:#}"));
    }
    (mods, warnings)
}

/// Cached copy, used at startup before the network answers.
pub fn cached(paths: &Paths, urls: &[String]) -> Vec<ModEntry> {
    let cache: std::collections::BTreeMap<String, Registry> = load_json(&paths.registry_cache());
    let mut mods: Vec<ModEntry> = Vec::new();
    for url in urls {
        for m in cache.get(url).map(|r| r.mods.as_slice()).unwrap_or_default() {
            if !mods.iter().any(|x| x.key() == m.key()) {
                mods.push(m.clone());
            }
        }
    }
    mods
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sources() {
        assert_eq!(
            SourceRef::parse("https://AshdeuzoFR.itch.io/foxhole-clean-ui-essential/?x=1").unwrap(),
            SourceRef::Itch {
                url: "https://ashdeuzofr.itch.io/foxhole-clean-ui-essential".into()
            }
        );
        assert_eq!(
            SourceRef::parse("https://github.com/foo/bar.git").unwrap(),
            SourceRef::Github {
                repo: "foo/bar".into(),
                assets: None
            }
        );
        assert_eq!(
            SourceRef::parse("foo/bar").unwrap(),
            SourceRef::Github {
                repo: "foo/bar".into(),
                assets: None
            }
        );
        assert!(matches!(
            SourceRef::parse("https://example.com/x.pak").unwrap(),
            SourceRef::Url { .. }
        ));
        let json = r#"{"type":"itch","url":"https://a.itch.io/b"}"#;
        let s: SourceRef = serde_json::from_str(json).unwrap();
        assert_eq!(s.key(), "itch:https://a.itch.io/b");
    }
}
