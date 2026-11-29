//! Name, author and description of a source, to pre-fill "Add a source".

use anyhow::Result;
use regex::Regex;
use reqwest::blocking::Client;
use serde::Deserialize;

use crate::config::Settings;
use crate::http::{self, html_unescape, percent_decode};
use crate::registry::SourceRef;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceInfo {
    pub name: String,
    pub author: String,
    pub description: String,
}

pub fn fetch(source: &SourceRef, settings: &Settings, client: &Client) -> Result<SourceInfo> {
    match source {
        SourceRef::Itch { url } => {
            let html = http::check(client.get(url).send()?)?.text()?;
            Ok(parse_itch(&html, url))
        }
        SourceRef::Github { repo, .. } => {
            #[derive(Deserialize)]
            struct Repo {
                name: String,
                description: Option<String>,
                owner: Owner,
            }
            #[derive(Deserialize)]
            struct Owner {
                login: String,
            }
            let url = format!("https://api.github.com/repos/{repo}");
            let r: Repo = http::check(super::github::api_get(client, &url, &settings.github_token).send()?)?.json()?;
            Ok(SourceInfo {
                name: words(&r.name),
                author: r.owner.login,
                description: r.description.unwrap_or_default(),
            })
        }
        SourceRef::Url { url } => {
            let file = percent_decode(url.split(['?', '#']).next().unwrap_or(url).rsplit('/').next().unwrap_or(""));
            let host = url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("");
            Ok(SourceInfo { name: file_title(&file), author: host.to_string(), description: String::new() })
        }
        SourceRef::Local { path } => Ok(SourceInfo {
            name: file_title(&path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
            ..Default::default()
        }),
    }
}

/// Title, author and short description of an itch.io project page.
pub fn parse_itch(html: &str, url: &str) -> SourceInfo {
    let cap = |re: &str| -> Option<String> {
        Regex::new(re)
            .ok()?
            .captures(html)
            .map(|c| html_unescape(c[1].trim()))
            .filter(|s| !s.is_empty())
    };
    let title = cap(r#"<h1[^>]*class="game_title"[^>]*>([^<]+)<"#)
        .or_else(|| cap(r#"<meta content="([^"]+)" property="og:title""#))
        .or_else(|| cap(r#"<title>([^<]+)"#));
    // "Title by Author" in <title> / twitter:title
    let by_line = cap(r#"<meta content="([^"]+)" name="twitter:title""#).or_else(|| cap(r#"<title>([^<]+)"#));
    let author = cap(r#"<td>Authors?</td><td><a[^>]*>([^<]+)</a>"#)
        .or_else(|| by_line.as_ref().and_then(|t| t.rsplit_once(" by ").map(|(_, a)| a.trim().to_string())))
        .or_else(|| {
            // https://author.itch.io/mod
            url.split("://").nth(1).and_then(|r| r.split('.').next()).map(str::to_string)
        })
        .unwrap_or_default();
    let mut name = title.unwrap_or_default();
    if !author.is_empty()
        && let Some(stripped) = name.strip_suffix(&format!(" by {author}"))
    {
        name = stripped.to_string();
    }
    let description = cap(r#"<meta content="([^"]*)" property="og:description""#)
        .or_else(|| cap(r#"<meta content="([^"]*)" name="description""#))
        .unwrap_or_default();
    SourceInfo { name: strip_game_prefix(&name), author, description: strip_game_prefix(&description) }
}

/// "Foxhole: Warden Tank Flags Mod" -> "Warden Tank Flags Mod"
/// "Clean UI - Foxhole Mod" -> "Clean UI", "| Desert Warfare" -> "Desert Warfare"
fn strip_game_prefix(s: &str) -> String {
    let mut t: String = s.chars().filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}')).collect();
    t = t.trim().to_string();
    let lower = t.to_lowercase();
    for p in ["foxhole:", "foxhole |", "foxhole -", "foxhole –", "[foxhole]"] {
        if lower.starts_with(p) && !t[p.len()..].trim().is_empty() {
            t = t[p.len()..].trim().to_string();
            break;
        }
    }
    let lower = t.to_lowercase();
    for p in [" - foxhole mod", " | foxhole mod", " - foxhole", " | foxhole", " – foxhole mod", " – foxhole"] {
        if lower.ends_with(p) && t.len() > p.len() {
            t = t[..t.len() - p.len()].trim().to_string();
            break;
        }
    }
    t.trim_start_matches(['|', '-', '–', ' ']).trim().to_string()
}

/// "better-hex_colours" -> "Better Hex Colours"
fn words(s: &str) -> String {
    s.split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "War-WindowsNoEditor_Better_Hex-v2.pak" -> "Better Hex V2"
fn file_title(file: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let stem = stem.strip_prefix(crate::game::MOD_PREFIX).unwrap_or(stem);
    words(stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_titles() {
        assert_eq!(strip_game_prefix("Clean UI Essential - Foxhole Mod"), "Clean UI Essential");
        assert_eq!(strip_game_prefix("Puffy's Overhaul! | Foxhole"), "Puffy's Overhaul!");
        assert_eq!(strip_game_prefix("| Desert Warfare"), "Desert Warfare");
        assert_eq!(strip_game_prefix("Foxhole | UI Label Icons"), "UI Label Icons");
        assert_eq!(strip_game_prefix("\u{200b}Remaster\u{200b}"), "Remaster");
        assert_eq!(strip_game_prefix("Foxhole"), "Foxhole");
    }

    #[test]
    fn parses_itch_page() {
        let html = r#"<title>Foxhole: Warden Tank Flags Mod by Danetello</title>
<meta content="Foxhole: Come get your tanks with flags today!" property="og:description"/>
<meta content="Foxhole: Warden Tank Flags Mod by Danetello" name="twitter:title"/>
<h1 itemprop="name" class="game_title">Foxhole: Warden Tank Flags Mod</h1>
<tr><td>Author</td><td><a href="https://danetello.itch.io">Danetello</a></td></tr>"#;
        let i = parse_itch(html, "https://danetello.itch.io/foxhole-warden-tank-flags-mod");
        assert_eq!(i.name, "Warden Tank Flags Mod");
        assert_eq!(i.author, "Danetello");
        assert_eq!(i.description, "Come get your tanks with flags today!");

        // minimal page: title only, author from the subdomain
        let i = parse_itch("<title>Better &amp; Bigger by Someone</title>", "https://someone.itch.io/x");
        assert_eq!(i.name, "Better & Bigger");
        assert_eq!(i.author, "Someone");
    }

    #[test]
    fn names_from_files() {
        assert_eq!(file_title("War-WindowsNoEditor_Better_Hex-v2.pak"), "Better Hex V2");
        assert_eq!(words("foxhole-clean_ui"), "Foxhole Clean Ui");
    }

    /// `FMM_NET_TESTS=1 cargo test info_live -- --nocapture`
    #[test]
    fn info_live() {
        if std::env::var("FMM_NET_TESTS").is_err() {
            return;
        }
        let c = crate::http::client();
        let s = Settings::default();
        let i = fetch(&SourceRef::Itch { url: "https://danetello.itch.io/foxhole-warden-tank-flags-mod".into() }, &s, &c).unwrap();
        println!("{i:?}");
        assert_eq!(i.author, "Danetello");
        let g = fetch(&SourceRef::Github { repo: "YetAnotherRandomProject/FoxholeModManager".into(), assets: None }, &s, &c).unwrap();
        println!("{g:?}");
        assert_eq!(g.author, "YetAnotherRandomProject");
    }
}
