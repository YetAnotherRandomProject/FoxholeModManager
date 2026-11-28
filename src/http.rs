//! HTTP helpers: client construction and streaming downloads.

use anyhow::{Context, Result, bail};
use reqwest::blocking::{Client, RequestBuilder, Response};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::{USER_AGENT, sanitize};

pub fn client() -> Client {
    Client::builder()
        .user_agent(USER_AGENT)
        .cookie_store(true)
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(60 * 30))
        .build()
        .expect("http client")
}

pub fn check(resp: Response) -> Result<Response> {
    let status = resp.status();
    if !status.is_success() {
        let url = resp.url().to_string();
        let body = resp.text().unwrap_or_default();
        let body: String = body.chars().take(300).collect();
        bail!("HTTP {status} for {url}: {body}");
    }
    Ok(resp)
}

pub type Progress<'a> = &'a dyn Fn(u64, Option<u64>);

/// Stream a response to `dir`, returning the written file path.
/// The file name comes from Content-Disposition, then the URL, then `fallback`.
pub fn download(req: RequestBuilder, dir: &Path, fallback: &str, progress: Progress) -> Result<PathBuf> {
    let mut resp = check(req.send().context("download request failed")?)?;
    let name = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(filename_from_disposition)
        .or_else(|| {
            resp.url()
                .path_segments()
                .and_then(|mut s| s.next_back().map(|x| x.to_string()))
                .map(|s| percent_decode(&s))
                .filter(|s| s.contains('.'))
        })
        .unwrap_or_else(|| fallback.to_string());
    let name = sanitize(&name);
    std::fs::create_dir_all(dir)?;
    let dest = dir.join(&name);
    let tmp = dir.join(format!("{name}.part"));
    let total = resp.content_length();
    let mut out = std::fs::File::create(&tmp)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        done += n as u64;
        progress(done, total);
    }
    out.flush()?;
    drop(out);
    if let Some(t) = total
        && done != t {
            let _ = std::fs::remove_file(&tmp);
            bail!("incomplete download ({done}/{t} bytes)");
        }
    std::fs::rename(&tmp, &dest)?;
    Ok(dest)
}

fn filename_from_disposition(v: &str) -> Option<String> {
    // filename*=UTF-8''name.pak  or  filename="name.pak"
    for part in v.split(';') {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("filename*=") {
            let rest = rest.trim_matches('"');
            let value = rest.split("''").nth(1).unwrap_or(rest);
            return Some(percent_decode(value));
        }
    }
    for part in v.split(';') {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("filename=") {
            return Some(rest.trim_matches('"').to_string());
        }
    }
    None
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len()
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Decode the few HTML entities itch.io uses in titles.
pub fn html_unescape(s: &str) -> String {
    s.replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disposition() {
        assert_eq!(
            filename_from_disposition(r#"attachment; filename="War-WindowsNoEditor_X_v1.2.1.pak""#).unwrap(),
            "War-WindowsNoEditor_X_v1.2.1.pak"
        );
        assert_eq!(
            filename_from_disposition("attachment; filename*=UTF-8''a%20b.zip").unwrap(),
            "a b.zip"
        );
        assert_eq!(percent_decode("a%2"), "a%2");
    }
}
