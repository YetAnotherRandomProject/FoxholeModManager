//! Application self-update from the project's GitHub releases.
//!
//! - Windows: downloads the installer (`*-setup.exe`) and runs it silently; the
//!   installer closes nothing itself, we exit right after launching it and it restarts
//!   the app when done.
//! - Linux: downloads the `*-linux-x86_64` binary and replaces the running executable.

use anyhow::{Context, Result};
use reqwest::blocking::Client;
use std::path::PathBuf;

use crate::config::{REPO_NAME, REPO_OWNER};
use crate::http::{self, Progress};
use crate::providers::github::{GhRelease, api_get};

#[derive(Debug, Clone)]
pub struct AppRelease {
    pub version: semver::Version,
    pub notes: String,
    pub page: String,
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
}

pub fn current_version() -> semver::Version {
    semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("valid crate version")
}

fn asset_matches(name: &str) -> bool {
    let n = name.to_lowercase();
    if cfg!(windows) {
        n.ends_with("-setup.exe")
    } else {
        n.contains("linux") && n.contains("x86_64") && !n.ends_with(".sha256")
    }
}

/// Latest release if it is newer than this build.
pub fn check(client: &Client) -> Result<Option<AppRelease>> {
    let url = format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/releases/latest");
    let resp = api_get(client, &url, "").send()?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None); // no release published yet
    }
    let rel: GhRelease = http::check(resp)?.json()?;
    let Ok(version) = semver::Version::parse(rel.tag_name.trim_start_matches('v')) else {
        return Ok(None);
    };
    if version <= current_version() {
        return Ok(None);
    }
    let asset = rel.assets.iter().find(|a| asset_matches(&a.name));
    Ok(Some(AppRelease {
        version,
        notes: rel.body.clone().unwrap_or_default(),
        page: format!("https://github.com/{REPO_OWNER}/{REPO_NAME}/releases/tag/{}", rel.tag_name),
        asset_url: asset.map(|a| a.browser_download_url.clone()),
        asset_name: asset.map(|a| a.name.clone()),
    }))
}

/// Download and start the update. On success the caller must exit the app.
pub fn apply(client: &Client, rel: &AppRelease, progress: Progress) -> Result<()> {
    let url = rel
        .asset_url
        .as_ref()
        .context("this release has no package for your system")?;
    let dir: PathBuf = std::env::temp_dir().join("FoxholeModManager-update");
    let _ = std::fs::remove_dir_all(&dir);
    let file = http::download(
        client.get(url),
        &dir,
        rel.asset_name.as_deref().unwrap_or("update"),
        progress,
    )?;

    #[cfg(windows)]
    {
        // Inno Setup: silent install, then the [Run] entry restarts the app.
        std::process::Command::new(&file)
            .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS"])
            .spawn()
            .context("cannot start the installer")?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let exe = std::env::current_exe()?;
        let staged = exe.with_extension("new");
        std::fs::copy(&file, &staged)?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
        // Replacing a running binary is fine on Linux: the old inode stays alive.
        std::fs::rename(&staged, &exe).context("cannot replace the executable (permissions?)")?;
        std::process::Command::new(&exe).spawn()?;
        Ok(())
    }
}
