//! HTTP helpers: client construction and streaming downloads.

use anyhow::{Context, Result, bail};
use reqwest::blocking::{Client, RequestBuilder, Response};
use std::io::{Read, Seek, SeekFrom, Write};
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

/// What a download reports while it runs.
pub enum Dl {
    /// Bytes written so far, and the expected total when the server gave one.
    Bytes(u64, Option<u64>),
    /// The connection failed; the download will resume (attempt `attempt` of `of`).
    Retry { attempt: u32, of: u32, error: String },
}

pub type Progress<'a> = &'a dyn Fn(Dl);

/// Attempts per download. Each retry resumes where the previous one stopped when the
/// server supports ranges, otherwise it starts over.
const ATTEMPTS: u32 = 5;

struct Partial {
    dest: PathBuf,
    tmp: PathBuf,
    out: std::fs::File,
    done: u64,
    total: Option<u64>,
}

/// Stream a response to `dir`, returning the written file path.
/// The file name comes from Content-Disposition, then the URL, then `fallback`.
/// Network errors and dropped connections are retried, resuming the partial file.
pub fn download(req: RequestBuilder, dir: &Path, fallback: &str, progress: Progress) -> Result<PathBuf> {
    let mut partial: Option<Partial> = None;
    let mut attempt = 1;
    loop {
        let r = req.try_clone().context("request cannot be retried")?;
        match download_once(r, dir, fallback, &mut partial, progress) {
            Ok(p) => return Ok(p),
            Err((retryable, e)) if retryable && attempt < ATTEMPTS => {
                attempt += 1;
                progress(Dl::Retry {
                    attempt,
                    of: ATTEMPTS,
                    error: format!("{e:#}"),
                });
                std::thread::sleep(Duration::from_secs(2 * attempt as u64));
            }
            Err((_, e)) => {
                if let Some(p) = partial.take() {
                    drop(p.out);
                    let _ = std::fs::remove_file(&p.tmp);
                }
                return Err(e);
            }
        }
    }
}

/// One request. Errors carry whether trying again could help.
fn download_once(
    req: RequestBuilder,
    dir: &Path,
    fallback: &str,
    partial: &mut Option<Partial>,
    progress: Progress,
) -> std::result::Result<PathBuf, (bool, anyhow::Error)> {
    let net = |e: anyhow::Error| (true, e);
    let resuming = partial.as_ref().is_some_and(|p| p.done > 0);
    let req = match partial.as_ref() {
        Some(p) if p.done > 0 => req.header(reqwest::header::RANGE, format!("bytes={}-", p.done)),
        _ => req,
    };
    let mut resp = req
        .send()
        .context("download request failed")
        .map_err(|e| (!e.chain().any(|c| c.downcast_ref::<reqwest::Error>().is_some_and(|r| r.is_builder())), e))?;
    let status = resp.status();
    if resuming && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        // the server lost track of the range: start over on the next attempt
        if let Some(p) = partial.as_mut() {
            p.done = 0;
        }
        return Err((true, anyhow::anyhow!("HTTP {status} when resuming")));
    }
    if !status.is_success() {
        let code = status.as_u16();
        let retryable = code >= 500 || code == 408 || code == 429;
        return Err((retryable, check(resp).err().unwrap_or_else(|| anyhow::anyhow!("HTTP {status}"))));
    }
    let p = match partial {
        Some(p) => {
            if status != reqwest::StatusCode::PARTIAL_CONTENT && p.done > 0 {
                // no range support: rewrite the file from the start
                p.out.set_len(0).map_err(|e| (false, e.into()))?;
                p.out.seek(SeekFrom::Start(0)).map_err(|e| (false, e.into()))?;
                p.done = 0;
                p.total = resp.content_length();
            }
            p
        }
        None => {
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
            let local = || -> Result<Partial> {
                std::fs::create_dir_all(dir)?;
                let tmp = dir.join(format!("{name}.part"));
                Ok(Partial {
                    dest: dir.join(&name),
                    out: std::fs::File::create(&tmp)?,
                    tmp,
                    done: 0,
                    total: resp.content_length(),
                })
            };
            partial.insert(local().map_err(|e| (false, e))?)
        }
    };
    progress(Dl::Bytes(p.done, p.total));
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = resp.read(&mut buf).map_err(|e| net(anyhow::Error::new(e).context("connection lost")))?;
        if n == 0 {
            break;
        }
        p.out.write_all(&buf[..n]).map_err(|e| (false, e.into()))?;
        p.done += n as u64;
        progress(Dl::Bytes(p.done, p.total));
    }
    p.out.flush().map_err(|e| (false, e.into()))?;
    if let Some(t) = p.total
        && p.done != t
    {
        return Err(net(anyhow::anyhow!("incomplete download ({}/{t} bytes)", p.done)));
    }
    let p = partial.take().expect("partial download");
    drop(p.out);
    std::fs::rename(&p.tmp, &p.dest).map_err(|e| (false, e.into()))?;
    Ok(p.dest)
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

    /// The server drops the connection mid-file, then honours the Range request.
    #[test]
    fn resumes_after_dropped_connection() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let served = data.clone();
        let server = std::thread::spawn(move || {
            let mut ranges = vec![];
            for n in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut from = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(r) = line.to_lowercase().strip_prefix("range: bytes=") {
                        from = r.trim().trim_end_matches('-').parse().unwrap();
                    }
                }
                ranges.push(from);
                if n == 0 {
                    let head = format!("HTTP/1.1 200 OK
Content-Length: {}
Content-Disposition: attachment; filename=\"x.pak\"

", served.len());
                    sock.write_all(head.as_bytes()).unwrap();
                    sock.write_all(&served[..70_000]).unwrap();
                    // dropped here: "end of file before message length reached"
                } else {
                    let rest = &served[from..];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content
Content-Length: {}
Content-Range: bytes {from}-{}/{}

",
                        rest.len(),
                        served.len() - 1,
                        served.len()
                    );
                    sock.write_all(head.as_bytes()).unwrap();
                    sock.write_all(rest).unwrap();
                }
            }
            ranges
        });
        let dir = std::env::temp_dir().join(format!("fmm_resume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let retries = std::cell::Cell::new(0);
        let path = download(
            client().get(format!("http://{addr}/f")),
            &dir,
            "f.bin",
            &|d| {
                if let Dl::Retry { .. } = d {
                    retries.set(retries.get() + 1);
                }
            },
        )
        .unwrap();
        assert_eq!(path.file_name().unwrap(), "x.pak");
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert_eq!(retries.get(), 1);
        assert_eq!(server.join().unwrap(), vec![0, 70_000]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
