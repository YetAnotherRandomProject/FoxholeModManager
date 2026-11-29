//! Presentation images of mod pages (itch.io screenshots and images of the description),
//! downloaded once and cached on disk.

use anyhow::Result;
use regex::Regex;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::config::{Paths, load_json, sanitize, save_json};
use crate::http;

const MAX_IMAGES: usize = 12;
/// Re-download the image list after this long.
const MAX_AGE_SECS: i64 = 3 * 24 * 3600;

#[derive(Default, Serialize, Deserialize)]
struct CacheIndex {
    fetched: i64,
    files: Vec<String>,
}

/// Image URLs of an itch.io page: screenshots first, then images of the description.
pub fn itch_image_urls(html: &str) -> Vec<String> {
    let img_re = Regex::new(r#"<img\b[^>]*>"#).unwrap();
    let src_re = Regex::new(r#"\bsrc="(https://img\.itch\.zone/[^"]+)""#).unwrap();
    let srcset_2x = Regex::new(r#"(https://img\.itch\.zone/[^\s"]+) 2x"#).unwrap();
    let mut out: Vec<String> = Vec::new();
    let mut push = |u: String| {
        if !out.contains(&u) {
            out.push(u);
        }
    };
    if let Some(i) = html.find("screenshot_list") {
        let section = &html[i..];
        let section = &section[..section.find("</div>").unwrap_or(section.len())];
        for tag in img_re.find_iter(section) {
            let tag = tag.as_str();
            if let Some(c) = srcset_2x.captures(tag).or_else(|| src_re.captures(tag)) {
                push(http::html_unescape(&c[1]));
            }
        }
    }
    if let Some(i) = html.find("formatted_description") {
        let section = &html[i..];
        let end = ["more_information_toggle", "game_info_panel_widget", "screenshot_list"]
            .iter()
            .filter_map(|m| section.find(m))
            .min()
            .unwrap_or(section.len());
        for c in src_re.captures_iter(&section[..end]) {
            push(http::html_unescape(&c[1]));
        }
    }
    out
}

/// Download (or reuse) the presentation images of a mod page. Returns local files.
pub fn fetch(client: &Client, paths: &Paths, page: &str) -> Result<Vec<PathBuf>> {
    let dir = paths.cache_dir.join("media").join(sanitize(page));
    let index_file = dir.join("index.json");
    let now = chrono::Utc::now().timestamp();
    let cached: CacheIndex = load_json(&index_file);
    let cached_files: Vec<PathBuf> = cached.files.iter().map(|f| dir.join(f)).collect();
    let complete = cached_files.iter().all(|f| f.exists());
    if cached.fetched > 0 && complete && now - cached.fetched < MAX_AGE_SECS {
        return Ok(cached_files);
    }

    let html = match http::check(client.get(page).send()?).and_then(|r| Ok(r.text()?)) {
        Ok(h) => h,
        // offline: keep showing what we have
        Err(_) if cached.fetched > 0 && complete => return Ok(cached_files),
        Err(e) => return Err(e),
    };
    let urls: Vec<String> = itch_image_urls(&html).into_iter().take(MAX_IMAGES).collect();
    std::fs::create_dir_all(&dir)?;
    let mut files = Vec::new();
    for (i, url) in urls.iter().enumerate() {
        let ext = url
            .rsplit('.')
            .next()
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp"))
            .unwrap_or_else(|| "png".into());
        let name = format!("{i:02}.{ext}");
        let path = dir.join(&name);
        if !path.exists() {
            let bytes = match http::check(client.get(url).send()?).and_then(|r| Ok(r.bytes()?)) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("image {url}: {e:#}");
                    continue;
                }
            };
            std::fs::write(&path, &bytes)?;
        }
        files.push(name);
    }
    save_json(&index_file, &CacheIndex { fetched: now, files: files.clone() })?;
    Ok(files.into_iter().map(|f| dir.join(f)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_itch_images() {
        let html = r#"<div class="formatted_description user_formatted"><p><img src="https://img.itch.zone/aaa/original/x.gif" loading="lazy"></p></div><div class="more_information_toggle"></div>
<div class="screenshot_list"><a data-image_lightbox="true" href="https://img.itch.zone/bbb/original/er4rkf.png"><img class="screenshot" srcset="https://img.itch.zone/bbb/347x500/Okk1Vs.png 1x, https://img.itch.zone/bbb/794x1000/W5pVQA.png 2x" src="https://img.itch.zone/bbb/347x500/Okk1Vs.png"/></a><a href="x"><img class="screenshot" src="https://img.itch.zone/ccc/347x500/z.png"/></a></div>"#;
        assert_eq!(
            itch_image_urls(html),
            vec![
                "https://img.itch.zone/bbb/794x1000/W5pVQA.png",
                "https://img.itch.zone/ccc/347x500/z.png",
                "https://img.itch.zone/aaa/original/x.gif",
            ]
        );
    }
}
