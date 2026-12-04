//! Core operations: install, update, deploy (load order), uninstall, manual paks,
//! conflicts and game-update impact. Everything here is blocking and meant to run on
//! a worker thread.

use anyhow::{Context, Result, bail};
use reqwest::blocking::Client;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::config::{Paths, Settings, sanitize, save_json};
use crate::game::{self, GameInstall, MOD_PREFIX};
use crate::i18n::{t, tf};
use crate::pak;
use crate::providers::{self, Release, RemoteFile};
use crate::registry::{ModEntry, VariantDef};
use crate::state::{Impact, InstalledMod, InstalledPak, ManualPak, News, SeenFile, State, TrackedFile, UpdateInfo};
use crate::variants;

pub type Shared = Arc<Mutex<State>>;

pub fn lock(s: &Shared) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Clone)]
pub struct Ctx {
    pub paths: Paths,
    pub settings: Settings,
    pub game: Option<GameInstall>,
    pub client: Client,
}

pub struct Report<'a> {
    pub log: &'a dyn Fn(String),
    /// Overall progress in 0..=1, None = indeterminate.
    pub progress: &'a dyn Fn(Option<f32>),
    /// Detailed progress of mods and their files, for the downloads panel.
    pub step: &'a dyn Fn(Step),
}

/// Detailed progress of installs and updates.
#[derive(Debug, Clone)]
pub enum Step {
    /// Mods about to be processed, in order: (key, name).
    Queue(Vec<(String, String)>),
    Mod(String, ModPhase),
    /// The version being installed and the files of a mod, with their variants.
    Files(String, String, Vec<FileInfo>),
    /// A file of a mod (index in the `Files` list).
    File(String, usize, FilePhase),
}

#[derive(Debug, Clone)]
pub enum ModPhase {
    /// Asking the source what it offers.
    Fetching,
    Downloading,
    /// Extracting done, deploying to the game folder.
    Installing,
    Done,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct FileInfo {
    pub name: String,
    pub size: Option<u64>,
    /// Names of the chosen variants this file belongs to.
    pub variants: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum FilePhase {
    Bytes(u64, Option<u64>),
    Retry { attempt: u32, of: u32, error: String },
    Extracting,
    /// Number of paks kept (after variant filtering) out of those in the file.
    Done { kept: usize, found: usize },
    Failed(String),
}

impl Ctx {
    pub fn game(&self) -> Result<&GameInstall> {
        self.game
            .as_ref()
            .context("Foxhole folder not set (see Settings)")
    }
    pub fn save(&self, st: &State) -> Result<()> {
        save_json(&self.paths.state_file(), st)
    }
}

// ---------------------------------------------------------------- base game index

pub struct BaseIndex {
    pub version: String,
    /// lower-case asset path -> fingerprint
    pub fp: HashMap<String, String>,
}

pub fn load_base(game: &GameInstall) -> Result<BaseIndex> {
    let mut fp = HashMap::new();
    let paks = game.base_paks();
    if paks.is_empty() {
        bail!("base game pak not found");
    }
    for p in paks {
        let idx = pak::read_index(&p).with_context(|| format!("reading {}", p.display()))?;
        for e in &idx.entries {
            fp.insert(e.path.to_lowercase(), e.fingerprint());
        }
    }
    Ok(BaseIndex {
        version: game.version_key(),
        fp,
    })
}

impl Impact {
    pub fn from_pak(path: &Path) -> Impact {
        match pak::read_index(path) {
            Ok(idx) => Impact {
                assets: idx.fingerprints(),
                ..Default::default()
            },
            Err(e) => Impact {
                error: Some(format!("{e:#}")),
                ..Default::default()
            },
        }
    }

    pub fn snapshot(&mut self, base: &BaseIndex) {
        self.base = self
            .assets
            .keys()
            .map(|a| (a.clone(), base.fp.get(&a.to_lowercase()).cloned()))
            .collect();
        self.base_version = base.version.clone();
        self.changed.clear();
    }

    /// Compare the snapshot with the current base game.
    pub fn evaluate(&mut self, base: &BaseIndex) {
        if self.base_version.is_empty() {
            self.snapshot(base);
            return;
        }
        if self.base_version == base.version {
            self.changed.clear();
            return;
        }
        self.changed = self
            .assets
            .keys()
            .filter(|a| {
                let now = base.fp.get(&a.to_lowercase());
                let then = self.base.get(*a).cloned().flatten();
                now != then.as_ref()
            })
            .cloned()
            .collect();
    }

    /// The mod only adds assets that never existed in the base game.
    pub fn only_new_assets(&self) -> bool {
        !self.base.is_empty() && self.base.values().all(|v| v.is_none())
    }
}

/// Re-check every tracked pak against the current base game.
/// Returns the number of paks touched by a game update.
pub fn check_game_impact(ctx: &Ctx, shared: &Shared) -> Result<usize> {
    let game = ctx.game()?;
    let base = load_base(game)?;
    let mut st = lock(shared);
    scan_manual(ctx, &mut st, Some(&base));
    let mut affected = 0;
    for m in &mut st.mods {
        for p in &mut m.paks {
            p.impact.evaluate(&base);
            if p.deployed.is_some() && !p.impact.changed.is_empty() {
                affected += 1;
            }
        }
    }
    for mp in st.manual.values_mut() {
        mp.impact.evaluate(&base);
        if !mp.parked && !mp.impact.changed.is_empty() {
            affected += 1;
        }
    }
    st.game_version = Some(base.version.clone());
    ctx.save(&st)?;
    Ok(affected)
}

pub enum AckTarget {
    Mod(String),
    Manual(String),
    All,
}

/// The user checked the mod still works: take a new snapshot.
pub fn acknowledge(ctx: &Ctx, shared: &Shared, target: AckTarget) -> Result<()> {
    let base = load_base(ctx.game()?)?;
    let mut st = lock(shared);
    for m in &mut st.mods {
        if matches!(&target, AckTarget::All) || matches!(&target, AckTarget::Mod(k) if *k == m.key) {
            m.paks.iter_mut().for_each(|p| p.impact.snapshot(&base));
        }
    }
    for (name, mp) in &mut st.manual {
        if matches!(&target, AckTarget::All) || matches!(&target, AckTarget::Manual(n) if n == name) {
            mp.impact.snapshot(&base);
        }
    }
    ctx.save(&st)
}

// ---------------------------------------------------------------- fetching

/// Files offered by a source, keeping only those that can be a Foxhole mod.
pub fn fetch_release(ctx: &Ctx, entry: &ModEntry) -> Result<Release> {
    let mut r = providers::for_source(&entry.source, &ctx.settings, ctx.client.clone()).fetch()?;
    r.files.retain(|f| providers::is_supported_name(&f.name));
    Ok(r)
}

// ---------------------------------------------------------------- install

pub struct InstallRequest {
    pub entry: ModEntry,
    pub release: Release,
    /// Ids of the remote files to install.
    pub files: Vec<String>,
    /// Chosen variant ids (when the source list declares variants).
    pub variants: Vec<String>,
    /// Key of another installed mod this one replaces (an imported local mod being
    /// linked to its real source). It takes that mod's place in the load order.
    pub replaces: Option<String>,
    /// The user saw every file and variant of the source (install dialog): clears the
    /// news. False for updates, which keep the news until the user looks at them.
    pub mark_seen: bool,
}

pub fn install(ctx: &Ctx, shared: &Shared, req: InstallRequest, rep: &Report) -> Result<()> {
    let game = ctx.game()?.clone();
    let key = req.entry.key();
    let files: Vec<RemoteFile> = req
        .release
        .files
        .iter()
        .filter(|f| req.files.contains(&f.id))
        .cloned()
        .collect();
    if files.is_empty() {
        bail!("no file selected");
    }
    let chosen: Vec<&VariantDef> = req
        .entry
        .variants
        .iter()
        .filter(|v| req.variants.contains(&v.id))
        .collect();

    let mut provider = providers::for_source(&req.entry.source, &ctx.settings, ctx.client.clone());
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let store = ctx.paths.mod_store(&key).join(&stamp);
    let dl_dir = ctx.paths.downloads_dir().join(sanitize(&key));
    let _ = std::fs::remove_dir_all(&dl_dir);

    let infos = files
        .iter()
        .map(|f| FileInfo {
            name: f.name.clone(),
            size: f.size,
            variants: chosen
                .iter()
                .filter(|v| variants::variant_files(v, std::slice::from_ref(f)).len() == 1)
                .map(|v| if v.name.is_empty() { v.id.clone() } else { v.name.clone() })
                .collect(),
        })
        .collect();
    (rep.step)(Step::Files(key.clone(), req.release.version.clone(), infos));
    (rep.step)(Step::Mod(key.clone(), ModPhase::Downloading));

    let mut paks = Vec::new();
    let total = files.len() as f32;
    for (i, f) in files.iter().enumerate() {
        (rep.log)(tf("log.downloading", &[("name", &f.name)]));
        let file_step = |p: FilePhase| (rep.step)(Step::File(key.clone(), i, p));
        // a chunk arrives every few milliseconds: report at most ~12 times a second
        let last = std::cell::Cell::new(None::<std::time::Instant>);
        let progress = |dl: crate::http::Dl| match dl {
            crate::http::Dl::Bytes(done, size) => {
                let finished = size == Some(done);
                if !finished && last.get().is_some_and(|t| t.elapsed().as_millis() < 80) {
                    return;
                }
                last.set(Some(std::time::Instant::now()));
                let frac = size.map(|s| done as f32 / s.max(1) as f32).unwrap_or(0.5);
                (rep.progress)(Some((i as f32 + frac) / total));
                file_step(FilePhase::Bytes(done, size));
            }
            crate::http::Dl::Retry { attempt, of, error } => {
                (rep.log)(tf(
                    "log.download_retry",
                    &[("name", &f.name), ("attempt", &attempt), ("of", &of), ("error", &error)],
                ));
                file_step(FilePhase::Retry { attempt, of, error });
            }
        };
        let path = match provider.download(f, &dl_dir, &progress) {
            Ok(p) => p,
            Err(e) => {
                file_step(FilePhase::Failed(format!("{e:#}")));
                return Err(e.context(format!("download of {} failed", f.name)));
            }
        };
        file_step(FilePhase::Extracting);
        let extracted = match extract_paks(&path, &store.join(format!("{i:02}"))) {
            Ok(x) if x.is_empty() => {
                file_step(FilePhase::Failed(t("dl.no_pak")));
                bail!("{}: no .pak file inside", f.name);
            }
            Ok(x) => x,
            Err(e) => {
                file_step(FilePhase::Failed(format!("{e:#}")));
                return Err(e.context(f.name.to_string()));
            }
        };
        let found = extracted.len();
        let mut kept = 0;
        for (name, stored) in extracted {
            if !variants::pak_in_variants(&chosen, &f.name, &name) {
                let _ = std::fs::remove_file(&stored);
                continue;
            }
            kept += 1;
            let impact = Impact::from_pak(&stored);
            paks.push(InstalledPak {
                from_file: f.name.clone(),
                name,
                stored,
                enabled: true,
                deployed: None,
                impact,
                excluded: vec![],
                deployed_excluded: vec![],
            });
        }
        file_step(FilePhase::Done { kept, found });
    }
    let _ = std::fs::remove_dir_all(&dl_dir);
    if paks.is_empty() {
        bail!("the selected variants contain no .pak file");
    }
    (rep.progress)(None);
    (rep.step)(Step::Mod(key.clone(), ModPhase::Installing));
    let base = load_base(&game).ok();

    let mut st = lock(shared);
    let replaced = req
        .replaces
        .as_ref()
        .filter(|r| **r != key)
        .and_then(|r| st.get(r).cloned());
    let previous = st.get(&key).cloned().or_else(|| replaced.clone());
    let mut attention = None;
    match &previous {
        Some(prev) => {
            // Keep the user's per-pak choices across versions. When an imported mod is linked
            // to a source that is already installed (one source, several mods), its paks count too.
            let mut prev_paks = prev.paks.clone();
            if let Some(r) = replaced.as_ref().filter(|r| r.key != prev.key) {
                prev_paks.extend(r.paks.iter().cloned());
            }
            let all_enabled = prev_paks.iter().all(|p| p.enabled);
            let mut unmatched = 0;
            for p in &mut paks {
                let fname = game::file_name(Path::new(&p.name));
                let found = variants::find_match(&p.name, &prev_paks, |x| &x.name)
                    .or_else(|| variants::find_match(&fname, &prev_paks, |x| &x.name));
                match found {
                    Some(old) => {
                        p.enabled = old.enabled;
                        // excluded assets the new version still has
                        p.excluded = old
                            .excluded
                            .iter()
                            .filter(|x| p.impact.assets.keys().any(|a| stem_of(a).eq_ignore_ascii_case(x)))
                            .cloned()
                            .collect();
                    }
                    None if !all_enabled => {
                        p.enabled = false;
                        unmatched += 1;
                    }
                    None => {}
                }
            }
            if unmatched > 0 {
                attention = Some(tf("attention.new_paks", &[("n", &unmatched)]));
            }
        }
        None => {
            // Same file name in several folders = alternative versions: enable the first only.
            let mut seen = HashSet::new();
            let mut alternatives = false;
            for p in &mut paks {
                let fname = game::file_name(Path::new(&p.name)).to_lowercase();
                if !seen.insert(fname) {
                    p.enabled = false;
                    alternatives = true;
                }
            }
            if alternatives {
                attention = Some(tf("attention.alternatives", &[]));
            }
        }
    }
    if let Some(base) = &base {
        paks.iter_mut().for_each(|p| p.impact.snapshot(base));
    }

    let installed = InstalledMod {
        key: key.clone(),
        name: req.release.title.clone().filter(|_| req.entry.name.is_empty()).unwrap_or(req.entry.name.clone()),
        source: req.entry.source.clone(),
        version: req.release.version.clone(),
        installed_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        enabled: previous.as_ref().map(|p| p.enabled).unwrap_or(true),
        variants: req.variants.clone(),
        variant_defs: req.entry.variants.clone(),
        files: files
            .iter()
            .map(|f| TrackedFile {
                id: f.id.clone(),
                name: f.name.clone(),
                fingerprint: f.fingerprint.clone(),
            })
            .collect(),
        paks,
        update: None,
        attention,
        seen_files: None,
        seen_variants: None,
        news: News::default(),
    };
    let mut installed = installed;
    let all_files: Vec<SeenFile> = req.release.files.iter().map(seen_file).collect();
    let all_variants: Vec<String> = req.entry.variants.iter().map(|v| v.id.clone()).collect();
    match previous.as_ref().filter(|p| !req.mark_seen && p.seen_files.is_some()) {
        Some(prev) => {
            // an update: what the user picked counts as seen, the rest of the news stays
            let mut seen = prev.seen_files.clone().unwrap_or_default();
            for f in &files {
                if !seen.iter().any(|s| s.id == f.id) {
                    seen.push(seen_file(f));
                }
            }
            installed.news = prev.news.clone();
            installed.news.files.retain(|n| !files.iter().any(|f| f.id == n.id));
            installed.seen_files = Some(seen);
            installed.seen_variants = prev.seen_variants.clone().or(Some(all_variants));
        }
        None => {
            installed.seen_files = Some(all_files);
            installed.seen_variants = Some(all_variants);
        }
    }

    // Replace the previous version in place (keeps its load order position).
    let old_files: Vec<PathBuf> = previous
        .iter()
        .chain(replaced.iter())
        .flat_map(|p| p.paks.iter().map(|x| x.stored.clone()))
        .filter(|f| !f.starts_with(&store))
        .collect();
    for prev in previous.iter().chain(replaced.iter()) {
        let dir = game.paks_dir();
        for p in &prev.paks {
            if let Some(d) = &p.deployed {
                remove_if_exists(&dir.join(d))?;
            }
        }
    }
    let position = st
        .mods
        .iter()
        .position(|m| m.key == key)
        .or_else(|| replaced.as_ref().and_then(|r| st.mods.iter().position(|m| m.key == r.key)));
    match position {
        Some(i) => st.mods[i] = installed,
        None => st.mods.insert(0, installed),
    }
    if let Some(r) = &replaced {
        // the replaced mod was overwritten in place, unless the new key already existed
        st.mods.retain(|m| m.key != r.key);
    }

    // A manually installed copy of the same mod would conflict: park it (reversible).
    let new_keys: HashSet<String> = st
        .get(&key)
        .map(|m| m.paks.iter().map(|p| variants::strict_key(&game::file_name(Path::new(&p.name)))).collect())
        .unwrap_or_default();
    let dupes: Vec<String> = st
        .manual
        .iter()
        .filter(|(name, mp)| !mp.parked && new_keys.contains(&variants::strict_key(name)))
        .map(|(n, _)| n.clone())
        .collect();
    for name in dupes {
        if park_locked(ctx, &mut st, &name).is_ok() {
            (rep.log)(tf("log.parked_duplicate", &[("name", &name)]));
        }
    }

    let r = deploy(ctx, &mut st);
    ctx.save(&st)?;
    r?;
    drop(st);
    remove_stored(ctx, &old_files);
    Ok(())
}

/// Delete stored pak copies, then the folders they leave empty. Never touches anything
/// outside the app's `mods` folder.
fn remove_stored(ctx: &Ctx, files: &[PathBuf]) {
    let root = ctx.paths.data_dir.join("mods");
    for f in files {
        if !f.starts_with(&root) {
            continue;
        }
        let _ = std::fs::remove_file(f);
        let mut dir = f.parent();
        while let Some(d) = dir {
            if d == root || !d.starts_with(&root) || std::fs::remove_dir(d).is_err() {
                break; // not empty, or reached the root
            }
            dir = d.parent();
        }
    }
}

/// Extract the `.pak` files of a download into `out`.
/// Returns (path inside the archive, extracted file).
pub fn extract_paks(file: &Path, out: &Path) -> Result<Vec<(String, PathBuf)>> {
    std::fs::create_dir_all(out)?;
    let mut magic = [0u8; 6];
    let n = std::fs::File::open(file)?.read(&mut magic)?;
    let magic = &magic[..n];
    let mut result = Vec::new();
    if magic.starts_with(b"PK\x03\x04") {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(file)?).context("invalid zip")?;
        let mut used = HashSet::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let Some(inner) = entry.enclosed_name() else {
                continue;
            };
            let label = inner.to_string_lossy().replace('\\', "/");
            if !providers::is_pak_name(&label) || label.starts_with("__MACOSX/") {
                continue;
            }
            let fname = sanitize(&game::file_name(&inner));
            let mut dest_name = fname.clone();
            let mut k = 2;
            while !used.insert(dest_name.to_lowercase()) {
                dest_name = format!("{k}_{fname}");
                k += 1;
            }
            let dest = out.join(&dest_name);
            let mut w = std::fs::File::create(&dest)?;
            std::io::copy(&mut entry, &mut w)?;
            result.push((label, dest));
        }
        if result.is_empty() {
            bail!("the archive contains no Foxhole mod (.pak file)");
        }
        return Ok(result);
    }
    if magic.starts_with(b"7z\xBC\xAF") || magic.starts_with(b"Rar!") {
        bail!("unsupported archive format (7z/rar): extract it and add the .pak as a local file");
    }
    if pak::read_index(file).is_ok() {
        let mut name = game::file_name(file);
        if !name.to_lowercase().ends_with(".pak") {
            name.push_str(".pak");
        }
        let dest = out.join(sanitize(&name));
        if std::fs::rename(file, &dest).is_err() {
            std::fs::copy(file, &dest)?;
        }
        result.push((name, dest));
        return Ok(result);
    }
    bail!("unknown file format (expected .pak or .zip)")
}

fn remove_if_exists(p: &Path) -> Result<()> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("cannot remove {} (is Foxhole running?)", p.display())),
    }
}

// ---------------------------------------------------------------- deploy / load order

/// Path in a pak without its extension: `War/Content/UI/Foo.uexp` -> `War/Content/UI/Foo`.
pub fn stem_of(path: &str) -> &str {
    match path.rfind('.') {
        Some(i) if !path[i..].contains('/') => &path[..i],
        _ => path,
    }
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.iter().any(|y| y.eq_ignore_ascii_case(x)))
}

/// File name in the game folder: `War-WindowsNoEditor_<NNN>_<name>.pak`.
/// Paks load in alphabetical order and later ones win, so the highest priority mod
/// (index 0) gets the highest number.
fn deployed_name(num: usize, pak_name: &str) -> String {
    let fname = game::file_name(Path::new(pak_name));
    let stem = fname
        .strip_suffix(".pak")
        .or_else(|| fname.strip_suffix(".PAK"))
        .unwrap_or(&fname);
    let lower = stem.to_lowercase();
    let stem = if lower.starts_with(&MOD_PREFIX.to_lowercase()) {
        &stem[MOD_PREFIX.len()..]
    } else {
        stem
    };
    format!("{MOD_PREFIX}{num:03}_{stem}.pak")
}

/// Make the game folder match the state: copy enabled paks with their load order
/// prefix, rename on reorder, remove disabled ones.
pub fn deploy(ctx: &Ctx, st: &mut State) -> Result<()> {
    deploy_to(&ctx.game()?.paks_dir(), st)
}

fn deploy_to(dir: &Path, st: &mut State) -> Result<()> {
    let n = st.mods.len();
    let mut used = HashSet::new();
    let mut plan: Vec<(usize, usize, Option<String>)> = Vec::new();
    for (i, m) in st.mods.iter().enumerate() {
        for (j, p) in m.paks.iter().enumerate() {
            let desired = (m.enabled && p.enabled).then(|| {
                let mut name = deployed_name(n - 1 - i, &p.name);
                let mut k = 2;
                while !used.insert(name.to_lowercase()) {
                    name = deployed_name(n - 1 - i, &format!("{}_{k}", p.name.trim_end_matches(".pak")));
                    k += 1;
                }
                name
            });
            plan.push((i, j, desired));
        }
    }

    // Phase 1: move away what changes, delete what is disabled.
    let mut temps: HashMap<(usize, usize), PathBuf> = HashMap::new();
    for (i, j, desired) in &plan {
        let p = &mut st.mods[*i].paks[*j];
        let Some(cur) = p.deployed.clone() else {
            continue;
        };
        let src = dir.join(&cur);
        if !same_set(&p.excluded, &p.deployed_excluded) {
            // excluded assets changed: write the copy again
            remove_if_exists(&src)?;
            p.deployed = None;
            continue;
        }
        if desired.as_ref() == Some(&cur) {
            if !src.exists() {
                p.deployed = None; // removed by someone else: copy again
            }
            continue;
        }
        if src.exists() {
            if desired.is_some() {
                let tmp = dir.join(format!("{cur}.fmm-tmp"));
                std::fs::rename(&src, &tmp)
                    .with_context(|| format!("cannot rename {cur} (is Foxhole running?)"))?;
                temps.insert((*i, *j), tmp);
            } else {
                remove_if_exists(&src)?;
            }
        }
        p.deployed = None;
    }

    // Phase 2: put everything in place.
    for (i, j, desired) in &plan {
        let Some(name) = desired else { continue };
        let p = &mut st.mods[*i].paks[*j];
        if p.deployed.as_ref() == Some(name) {
            continue;
        }
        let dest = dir.join(name);
        if let Some(tmp) = temps.remove(&(*i, *j)) {
            std::fs::rename(&tmp, &dest)?;
        } else {
            if dest.exists() {
                bail!("{name} already exists in the game folder and was not installed by this app");
            }
            let tmp = dir.join(format!("{name}.fmm-tmp"));
            if p.excluded.is_empty() {
                std::fs::copy(&p.stored, &tmp).with_context(|| {
                    format!("cannot copy {} (missing file? reinstall the mod)", p.stored.display())
                })?;
            } else {
                let excluded = &p.excluded;
                pak::write_filtered(&p.stored, &tmp, |e| !excluded.iter().any(|x| x.eq_ignore_ascii_case(stem_of(&e.path))))
                    .with_context(|| format!("cannot write {name} without its disabled assets"))?;
            }
            std::fs::rename(&tmp, &dest)?;
            p.deployed_excluded = p.excluded.clone();
        }
        p.deployed = Some(name.clone());
    }
    Ok(())
}

pub fn apply(ctx: &Ctx, shared: &Shared, f: impl FnOnce(&mut State)) -> Result<()> {
    let mut st = lock(shared);
    f(&mut st);
    let r = deploy(ctx, &mut st);
    ctx.save(&st)?;
    r
}

pub fn uninstall(ctx: &Ctx, shared: &Shared, key: &str) -> Result<()> {
    let dir = ctx.game()?.paks_dir();
    let mut st = lock(shared);
    let stored: Vec<PathBuf> = st
        .get(key)
        .map(|m| m.paks.iter().map(|p| p.stored.clone()).collect())
        .unwrap_or_default();
    if let Some(m) = st.get(key) {
        for p in &m.paks {
            if let Some(d) = &p.deployed {
                remove_if_exists(&dir.join(d))?;
            }
        }
    }
    st.mods.retain(|m| m.key != key);
    let r = deploy(ctx, &mut st);
    ctx.save(&st)?;
    remove_stored(ctx, &stored);
    r
}

// ---------------------------------------------------------------- updates

/// Check the sources of the given mods. Returns the number of mods with an update and
/// the number of mods whose source offers new files or variants.
pub fn check_updates(
    ctx: &Ctx,
    shared: &Shared,
    keys: &[String],
    catalog: &[ModEntry],
    rep: &Report,
) -> (usize, usize) {
    let mut found = 0;
    let mut with_news = 0;
    for (i, key) in keys.iter().enumerate() {
        (rep.progress)(Some(i as f32 / keys.len().max(1) as f32));
        let Some(m) = lock(shared).get(key).cloned() else {
            continue;
        };
        let entry = entry_for(&m, catalog);
        let release = match fetch_release(ctx, &entry) {
            Ok(r) => r,
            Err(e) => {
                (rep.log)(tf("log.check_failed", &[("name", &m.name), ("error", &format!("{e:#}"))]));
                continue;
            }
        };
        let (wanted, missing) = files_for_update(&m, &entry, &release);
        let changed: Vec<String> = wanted
            .iter()
            .filter(|f| !m.files.iter().any(|t| t.id == f.id && t.fingerprint == f.fingerprint))
            .map(|f| f.name.clone())
            .collect();
        let mut st = lock(shared);
        let Some(mm) = st.get_mut(key) else { continue };
        if !missing.is_empty() {
            mm.attention = Some(tf("attention.missing_files", &[("files", &missing.join(", "))]));
        } else {
            // the files are available again: drop an earlier "missing files" warning
            let template = tf("attention.missing_files", &[("files", &"\u{1}")]);
            let head = template.split('\u{1}').next().unwrap_or_default();
            if !head.is_empty() && mm.attention.as_deref().is_some_and(|a| a.starts_with(head)) {
                mm.attention = None;
            }
        }
        let file_set_changed = wanted.len() != m.files.len();
        if !changed.is_empty() || !missing.is_empty() || file_set_changed {
            found += 1;
            mm.update = Some(UpdateInfo {
                version: release.version.clone(),
                release: release.clone(),
                changed_files: changed,
            });
        } else {
            mm.update = None;
        }
        mm.variant_defs = entry.variants.clone();
        record_news(mm, &entry, &release, &wanted);
        if !mm.news.is_empty() {
            with_news += 1;
        }
        let _ = ctx.save(&st);
    }
    (rep.progress)(None);
    (found, with_news)
}

fn seen_file(f: &RemoteFile) -> SeenFile {
    SeenFile {
        id: f.id.clone(),
        name: f.name.clone(),
    }
}

/// Compare what the source offers with what the user has seen, and store the news.
/// Files are matched by id, then by name without version (`COMPASS v1.3` is not new
/// after `COMPASS v1.2`, and GitHub gives each release's assets new ids).
pub fn record_news(m: &mut InstalledMod, entry: &ModEntry, release: &Release, wanted: &[&RemoteFile]) {
    let Some(seen) = &m.seen_files else {
        // first check since this was introduced: remember the current state silently
        m.seen_files = Some(release.files.iter().map(seen_file).collect());
        m.seen_variants.get_or_insert_with(|| entry.variants.iter().map(|v| v.id.clone()).collect());
        m.news = News::default();
        return;
    };
    let seen_keys: HashSet<String> = seen
        .iter()
        .map(|s| variants::strict_key(&s.name))
        .chain(m.files.iter().map(|t| variants::strict_key(&t.name)))
        .filter(|k| !k.is_empty())
        .collect();
    let is_seen = |f: &RemoteFile| {
        seen.iter().any(|s| s.id == f.id)
            || m.files.iter().any(|t| t.id == f.id)
            || seen_keys.contains(&variants::strict_key(&f.name))
            || wanted.iter().any(|w| w.id == f.id)
    };
    // with declared variants, only files outside every variant are reported as files
    let in_a_variant =
        |f: &RemoteFile| entry.variants.iter().any(|v| !variants::variant_files(v, std::slice::from_ref(f)).is_empty());
    m.news.files = release
        .files
        .iter()
        .filter(|f| !is_seen(f) && !in_a_variant(f))
        .map(seen_file)
        .collect();
    let seen_variants = m.seen_variants.get_or_insert_with(|| entry.variants.iter().map(|v| v.id.clone()).collect());
    m.news.variants = entry
        .variants
        .iter()
        .filter(|v| !seen_variants.contains(&v.id))
        .map(|v| SeenFile {
            id: v.id.clone(),
            name: if v.name.is_empty() { v.id.clone() } else { v.name.clone() },
        })
        .collect();
}

/// The user looked at the news of a mod: they are no longer reported.
pub fn dismiss_news(m: &mut InstalledMod) {
    let news = std::mem::take(&mut m.news);
    let seen = m.seen_files.get_or_insert_with(Vec::new);
    for f in news.files {
        if !seen.iter().any(|s| s.id == f.id) {
            seen.push(f);
        }
    }
    let seen_v = m.seen_variants.get_or_insert_with(Vec::new);
    for v in news.variants {
        if !seen_v.contains(&v.id) {
            seen_v.push(v.id);
        }
    }
}

/// The catalog entry for an installed mod (fresh variant definitions), or one rebuilt
/// from what was stored at install time.
pub fn entry_for(m: &InstalledMod, catalog: &[ModEntry]) -> ModEntry {
    catalog
        .iter()
        .find(|e| e.key() == m.key)
        .cloned()
        .unwrap_or_else(|| ModEntry {
            id: String::new(),
            name: m.name.clone(),
            author: String::new(),
            description: String::new(),
            source: m.source.clone(),
            tags: vec![],
            variants: m.variant_defs.clone(),
            user: true,
        })
}

/// Remote files that correspond to what the user has installed, and the names of
/// installed files that could not be found anymore.
pub fn files_for_update<'a>(m: &InstalledMod, entry: &ModEntry, release: &'a Release) -> (Vec<&'a RemoteFile>, Vec<String>) {
    let chosen: Vec<&VariantDef> = entry
        .variants
        .iter()
        .filter(|v| m.variants.contains(&v.id))
        .collect();
    if !chosen.is_empty() {
        let mut v: Vec<&RemoteFile> = Vec::new();
        for def in &chosen {
            for f in variants::variant_files(def, &release.files) {
                if !v.iter().any(|x| x.id == f.id) {
                    v.push(f);
                }
            }
        }
        let missing = if v.is_empty() {
            chosen.iter().map(|d| d.name.clone()).collect()
        } else {
            vec![]
        };
        return (v, missing);
    }
    let mut wanted = Vec::new();
    let mut missing = Vec::new();
    for t in &m.files {
        let hit = release
            .files
            .iter()
            .find(|f| f.id == t.id)
            .or_else(|| variants::find_match(&t.name, &release.files, |f| &f.name));
        match hit {
            Some(f) if !wanted.iter().any(|x: &&RemoteFile| x.id == f.id) => wanted.push(f),
            Some(_) => {}
            None => missing.push(t.name.clone()),
        }
    }
    (wanted, missing)
}

/// Install the latest version of an installed mod, keeping the user's variants.
/// Fails (and flags the mod) when a chosen variant cannot be found anymore.
pub fn update(ctx: &Ctx, shared: &Shared, key: &str, catalog: &[ModEntry], rep: &Report) -> Result<()> {
    let m = lock(shared).get(key).cloned().context("mod not installed")?;
    (rep.step)(Step::Mod(key.to_string(), ModPhase::Fetching));
    let entry = entry_for(&m, catalog);
    let release = fetch_release(ctx, &entry)?;
    let (wanted, missing) = files_for_update(&m, &entry, &release);
    if !missing.is_empty() || wanted.is_empty() {
        let msg = tf("attention.missing_files", &[("files", &missing.join(", "))]);
        if let Some(mm) = lock(shared).get_mut(key) {
            mm.attention = Some(msg.clone());
        }
        bail!(msg);
    }
    let files = wanted.iter().map(|f| f.id.clone()).collect();
    install(
        ctx,
        shared,
        InstallRequest {
            entry,
            release: release.clone(),
            files,
            variants: m.variants.clone(),
            replaces: None,
            mark_seen: false,
        },
        rep,
    )
}

// ---------------------------------------------------------------- manual paks

/// Register paks found in the game folder that we did not install.
pub fn scan_manual(ctx: &Ctx, st: &mut State, base: Option<&BaseIndex>) {
    let Ok(game) = ctx.game() else { return };
    let ours: HashSet<String> = st
        .mods
        .iter()
        .flat_map(|m| m.paks.iter().filter_map(|p| p.deployed.clone()))
        .map(|n| n.to_lowercase())
        .collect();
    let present: Vec<PathBuf> = game.mod_paks();
    let present_names: HashSet<String> = present.iter().map(|p| game::file_name(p)).collect();
    for p in &present {
        let name = game::file_name(p);
        if ours.contains(&name.to_lowercase()) {
            continue;
        }
        let entry = st.manual.entry(name).or_insert_with(|| ManualPak {
            parked: false,
            impact: Impact::from_pak(p),
        });
        entry.parked = false;
        if entry.impact.base_version.is_empty()
            && let Some(b) = base {
                entry.impact.snapshot(b);
            }
    }
    let parked_dir = ctx.paths.parked_dir();
    st.manual.retain(|name, mp| {
        if ours.contains(&name.to_lowercase()) {
            return false;
        }
        if mp.parked {
            parked_dir.join(name).exists()
        } else {
            present_names.contains(name)
        }
    });
}

fn park_locked(ctx: &Ctx, st: &mut State, name: &str) -> Result<()> {
    let src = ctx.game()?.paks_dir().join(name);
    let dir = ctx.paths.parked_dir();
    std::fs::create_dir_all(&dir)?;
    move_file(&src, &dir.join(name)).with_context(|| format!("cannot move {name} (is Foxhole running?)"))?;
    if let Some(mp) = st.manual.get_mut(name) {
        mp.parked = true;
    }
    Ok(())
}

pub fn set_manual_enabled(ctx: &Ctx, shared: &Shared, name: &str, enabled: bool) -> Result<()> {
    let mut st = lock(shared);
    if enabled {
        let dest = ctx.game()?.paks_dir().join(name);
        if dest.exists() {
            bail!("{name} already exists in the game folder");
        }
        move_file(&ctx.paths.parked_dir().join(name), &dest)?;
        if let Some(mp) = st.manual.get_mut(name) {
            mp.parked = false;
        }
    } else {
        park_locked(ctx, &mut st, name)?;
    }
    ctx.save(&st)
}

pub fn delete_manual(ctx: &Ctx, shared: &Shared, name: &str) -> Result<()> {
    let mut st = lock(shared);
    let parked = st.manual.get(name).map(|m| m.parked).unwrap_or(false);
    let path = if parked {
        ctx.paths.parked_dir().join(name)
    } else {
        ctx.game()?.paks_dir().join(name)
    };
    remove_if_exists(&path)?;
    st.manual.remove(name);
    ctx.save(&st)
}

/// Take over manually installed paks: each one becomes a managed mod (local source, no
/// updates until it is linked to its real source). The game-update snapshot is kept, and
/// the current load order is preserved: manual paks load after the managed ones and in
/// alphabetical order, so they go to the top of the list, last alphabetical first.
/// Returns the number of imported paks.
pub fn import_manual(ctx: &Ctx, shared: &Shared, names: &[String]) -> Result<usize> {
    let game_dir = ctx.game()?.paks_dir();
    let mut st = lock(shared);
    let mut names: Vec<String> = names.iter().filter(|n| st.manual.contains_key(*n)).cloned().collect();
    names.sort_by_key(|n| n.to_lowercase());
    let mut imported = 0;
    let mut errors = Vec::new();
    for name in names {
        let Some(mp) = st.manual.get(&name).cloned() else { continue };
        let from = if mp.parked {
            ctx.paths.parked_dir().join(&name)
        } else {
            game_dir.join(&name)
        };
        let store = ctx.paths.data_dir.join("mods").join("imported");
        std::fs::create_dir_all(&store)?;
        let mut stored = store.join(sanitize(&name));
        let mut k = 2;
        while stored.exists() {
            stored = store.join(format!("{k}_{}", sanitize(&name)));
            k += 1;
        }
        if let Err(e) = move_file(&from, &stored) {
            errors.push(format!("{name}: {e:#} (is Foxhole running?)"));
            continue;
        }
        let source = crate::registry::SourceRef::Local { path: stored.clone() };
        let release = providers::for_source(&source, &ctx.settings, ctx.client.clone())
            .fetch()
            .unwrap_or_default();
        let m = InstalledMod {
            key: source.key(),
            name: pretty_name(&name),
            source,
            version: release.version.clone(),
            installed_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            enabled: !mp.parked,
            variants: vec![],
            variant_defs: vec![],
            files: release
                .files
                .iter()
                .map(|f| TrackedFile {
                    id: f.id.clone(),
                    name: f.name.clone(),
                    fingerprint: f.fingerprint.clone(),
                })
                .collect(),
            seen_files: None,
            seen_variants: None,
            news: News::default(),
            paks: vec![InstalledPak {
                from_file: name.clone(),
                name: name.clone(),
                stored,
                enabled: true,
                deployed: None,
                impact: mp.impact.clone(),
                excluded: vec![],
                deployed_excluded: vec![],
            }],
            update: None,
            attention: None,
        };
        st.manual.remove(&name);
        st.mods.insert(0, m);
        imported += 1;
    }
    let r = deploy(ctx, &mut st);
    ctx.save(&st)?;
    r?;
    if !errors.is_empty() {
        bail!(errors.join("\n"));
    }
    Ok(imported)
}

/// `War-WindowsNoEditor_z_Better_Hex-Colours64.pak` -> `z Better Hex Colours64`
pub fn pretty_name(file: &str) -> String {
    let stem = file.strip_suffix(".pak").or_else(|| file.strip_suffix(".PAK")).unwrap_or(file);
    let stem = if stem.to_lowercase().starts_with(&MOD_PREFIX.to_lowercase()) {
        &stem[MOD_PREFIX.len()..]
    } else {
        stem
    };
    let s = stem.replace(['_', '-'], " ");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() { file.to_string() } else { s }
}

/// Catalog entries most likely to be the source of a mod, best first.
pub fn suggest_sources<'a>(mod_name: &str, pak_names: &[String], catalog: &'a [ModEntry]) -> Vec<&'a ModEntry> {
    fn words(s: &str) -> HashSet<String> {
        // split CamelCase and separators, drop short/common words
        let mut spaced = String::new();
        let mut prev_lower = false;
        for c in s.chars() {
            if c.is_uppercase() && prev_lower {
                spaced.push(' ');
            }
            prev_lower = c.is_lowercase();
            spaced.push(if c.is_alphanumeric() { c } else { ' ' });
        }
        spaced
            .to_lowercase()
            .split_whitespace()
            .filter(|w| w.len() >= 3 && !["foxhole", "mod", "mods", "war", "windowsnoeditor", "pak", "the"].contains(w))
            .map(|w| w.trim_end_matches(char::is_numeric).to_string())
            .filter(|w| w.len() >= 3)
            .collect()
    }
    let mut mine = words(mod_name);
    for p in pak_names {
        mine.extend(words(p));
    }
    let strict: Vec<String> = pak_names.iter().map(|p| variants::strict_key(p)).collect();
    let mut scored: Vec<(usize, &ModEntry)> = catalog
        .iter()
        .map(|e| {
            let theirs = words(&format!("{} {} {}", e.name, e.id, e.source.page_url().unwrap_or_default()));
            let mut score = mine.intersection(&theirs).count() * 10;
            let ek = variants::strict_key(&e.name);
            if strict.iter().any(|k| !k.is_empty() && (ek.contains(k.as_str()) || k.contains(ek.as_str()))) {
                score += 25;
            }
            (score, e)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.into_iter().map(|(_, e)| e).collect()
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_err() {
        // different drives
        std::fs::copy(from, to)?;
        std::fs::remove_file(from)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- conflicts

#[derive(Debug, Clone)]
pub struct Conflict {
    /// File name of the other pak in the game folder.
    pub other: String,
    /// Shared assets, as display paths without extension (`.uasset`/`.uexp`/`.ubulk` merged).
    pub assets: Vec<String>,
    /// This pak loads after the other one, so its version of the assets is used.
    pub wins: bool,
}

/// `War/Content/UI/Foo.uasset` -> `UI/Foo`: one logical asset for its .uasset/.uexp/.ubulk files.
pub fn asset_stem(path: &str) -> String {
    let p = path.trim_start_matches('/');
    let p = p.strip_prefix("War/Content/").unwrap_or(p);
    match p.rfind('.') {
        Some(i) if !p[i..].contains('/') => p[..i].to_string(),
        _ => p.to_string(),
    }
}

/// Conflicts between all paks currently active in the game folder, by file name.
pub fn conflicts(st: &State) -> BTreeMap<String, Vec<Conflict>> {
    // lowercase stem -> (display stem, paks)
    let mut by_asset: HashMap<String, (String, Vec<String>)> = HashMap::new();
    let active = st
        .mods
        .iter()
        .flat_map(|m| m.paks.iter().filter_map(|p| p.deployed.clone().map(|d| (d, &p.impact, p.excluded.as_slice()))))
        .chain(
            st.manual
                .iter()
                .filter(|(_, m)| !m.parked)
                .map(|(n, m)| (n.clone(), &m.impact, &[][..])),
        );
    for (name, impact, excluded) in active {
        for a in impact.assets.keys() {
            if excluded.iter().any(|x| x.eq_ignore_ascii_case(stem_of(a))) {
                continue;
            }
            let stem = asset_stem(a);
            let e = by_asset.entry(stem.to_lowercase()).or_insert_with(|| (stem, vec![]));
            if !e.1.contains(&name) {
                e.1.push(name.clone());
            }
        }
    }
    let mut pairs: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (stem, names) in by_asset.values().filter(|(_, v)| v.len() > 1) {
        for a in names {
            for b in names {
                if a != b {
                    pairs.entry((a.clone(), b.clone())).or_default().push(stem.clone());
                }
            }
        }
    }
    let mut out: BTreeMap<String, Vec<Conflict>> = BTreeMap::new();
    for ((a, b), mut assets) in pairs {
        assets.sort();
        let wins = a.to_lowercase() > b.to_lowercase();
        out.entry(a).or_default().push(Conflict { other: b, assets, wins });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deploy a real mod pak, disable some of its assets, enable them again.
    /// `FMM_TEST_PAKS=<Paks dir> cargo test deploy_with_excluded_assets -- --nocapture`
    #[test]
    fn deploy_with_excluded_assets() {
        let Ok(dir) = std::env::var("FMM_TEST_PAKS") else {
            return;
        };
        // the mod pak with the most assets
        let src = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "pak") && !game::is_base_pak(&game::file_name(p)))
            .max_by_key(|p| pak::read_index(p).map_or(0, |i| i.entries.len()))
            .unwrap();
        let tmp = std::env::temp_dir().join("fmm_deploy_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let game_dir = tmp.join("paks");
        std::fs::create_dir_all(&game_dir).unwrap();
        let stored = tmp.join("stored.pak");
        std::fs::copy(&src, &stored).unwrap();
        let mut m = installed(&[]);
        m.paks.push(InstalledPak {
            from_file: "f".into(),
            name: "Test.pak".into(),
            stored: stored.clone(),
            enabled: true,
            deployed: None,
            impact: Impact::from_pak(&stored),
            excluded: vec![],
            deployed_excluded: vec![],
        });
        let mut st = State { mods: vec![m], ..Default::default() };
        let deployed = |st: &State| game_dir.join(st.mods[0].paks[0].deployed.clone().unwrap());

        deploy_to(&game_dir, &mut st).unwrap();
        assert_eq!(std::fs::read(deployed(&st)).unwrap(), std::fs::read(&stored).unwrap());

        let all: Vec<String> = st.mods[0].paks[0].impact.assets.keys().map(|a| stem_of(a).to_string()).collect();
        let gone = all[0].clone();
        st.mods[0].paks[0].excluded = vec![gone.clone()];
        deploy_to(&game_dir, &mut st).unwrap();
        let idx = pak::read_index(&deployed(&st)).unwrap();
        assert!(idx.entries.iter().all(|e| !stem_of(&e.path).eq_ignore_ascii_case(&gone)));
        assert!(!idx.entries.is_empty() || all.iter().all(|s| s == &gone));
        assert_eq!(st.mods[0].paks[0].deployed_excluded, vec![gone.clone()]);
        println!("{}: {} -> {} entries without {gone}", game::file_name(&src), Impact::from_pak(&stored).assets.len(), idx.entries.len());

        st.mods[0].paks[0].excluded.clear();
        deploy_to(&game_dir, &mut st).unwrap();
        assert_eq!(std::fs::read(deployed(&st)).unwrap(), std::fs::read(&stored).unwrap());
        assert_eq!(std::fs::read_dir(&game_dir).unwrap().count(), 1);

        st.mods[0].enabled = false;
        deploy_to(&game_dir, &mut st).unwrap();
        assert_eq!(std::fs::read_dir(&game_dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deployed_names() {
        assert_eq!(
            deployed_name(3, "War-WindowsNoEditor_ChadBlue_v3.pak"),
            "War-WindowsNoEditor_003_ChadBlue_v3.pak"
        );
        assert_eq!(deployed_name(12, "Variant A/My Mod.pak"), "War-WindowsNoEditor_012_My Mod.pak");
    }

    fn rf(id: &str, name: &str) -> RemoteFile {
        RemoteFile {
            id: id.into(),
            name: name.into(),
            size: None,
            size_text: None,
            updated: None,
            fingerprint: id.into(),
        }
    }

    fn installed(files: &[RemoteFile]) -> InstalledMod {
        InstalledMod {
            key: "k".into(),
            name: "Mod".into(),
            source: crate::registry::SourceRef::Url { url: "https://x".into() },
            version: "1".into(),
            installed_at: String::new(),
            enabled: true,
            variants: vec![],
            variant_defs: vec![],
            files: files
                .iter()
                .map(|f| TrackedFile { id: f.id.clone(), name: f.name.clone(), fingerprint: f.fingerprint.clone() })
                .collect(),
            paks: vec![],
            update: None,
            attention: None,
            seen_files: None,
            seen_variants: None,
            news: News::default(),
        }
    }

    fn entry(variants: Vec<VariantDef>) -> ModEntry {
        ModEntry {
            id: String::new(),
            name: "Mod".into(),
            author: String::new(),
            description: String::new(),
            source: crate::registry::SourceRef::Url { url: "https://x".into() },
            tags: vec![],
            variants,
            user: false,
        }
    }

    fn rel(files: Vec<RemoteFile>) -> Release {
        Release { title: None, version: "2".into(), notes: None, files }
    }

    #[test]
    fn news_new_files_without_variants() {
        let v1 = vec![rf("1", "COMPASS v1.2"), rf("2", "FULLPACKAGE v1.2")];
        let mut m = installed(&v1[..1]);
        let e = entry(vec![]);
        // first check: records silently
        record_news(&mut m, &e, &rel(v1.clone()), &[]);
        assert!(m.news.is_empty());
        // renamed versions are not new; a new component is
        let v2 = vec![rf("10", "COMPASS v1.3"), rf("11", "FULLPACKAGE v1.3"), rf("12", "MINIMAP v1.0")];
        let wanted = [&v2[0]];
        record_news(&mut m, &e, &rel(v2.clone()), &wanted);
        assert_eq!(m.news.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["MINIMAP v1.0"]);
        // still reported until dismissed
        record_news(&mut m, &e, &rel(v2.clone()), &wanted);
        assert_eq!(m.news.len(), 1);
        dismiss_news(&mut m);
        record_news(&mut m, &e, &rel(v2.clone()), &wanted);
        assert!(m.news.is_empty());
    }

    #[test]
    fn news_new_variants() {
        let var = |id: &str, file: &str| VariantDef {
            id: id.into(),
            name: id.to_uppercase(),
            file: Some(file.into()),
            ..Default::default()
        };
        let files = vec![rf("1", "Flags55.pak"), rf("2", "Tanks55.pak")];
        let mut m = installed(&files[..1]);
        record_news(&mut m, &entry(vec![var("flags", "flags")]), &rel(files.clone()), &[]);
        assert!(m.news.is_empty());
        // the source list now declares a "tanks" variant, and the source has a file outside any variant
        let mut files2 = files.clone();
        files2.push(rf("3", "Readme Extras.pak"));
        let e = entry(vec![var("flags", "flags"), var("tanks", "tanks")]);
        record_news(&mut m, &e, &rel(files2), &[&files[0]]);
        assert_eq!(m.news.variants.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["tanks"]);
        assert_eq!(m.news.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Readme Extras.pak"]);
    }

    /// End-to-end flow on a fake game folder built from real mod paks.
    /// `FMM_TEST_PAKS=<Foxhole Paks dir> cargo test lifecycle -- --nocapture`
    #[test]
    fn lifecycle() {
        use crate::registry::SourceRef;
        let Ok(real) = std::env::var("FMM_TEST_PAKS") else { return };
        let real = PathBuf::from(real);
        let a = real.join("War-WindowsNoEditor_ChadBlue_v3.pak");
        let b = real.join("War-WindowsNoEditor_SimpleRed_v3.pak");
        if !a.exists() || !b.exists() {
            return;
        }
        let root = std::env::temp_dir().join(format!("fmm_lifecycle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game_root = root.join("Foxhole");
        let paks = game_root.join("War/Content/Paks");
        std::fs::create_dir_all(&paks).unwrap();
        // "base game" = a copy of mod A, so mod A overrides base assets
        std::fs::copy(&a, paks.join(game::BASE_PAK)).unwrap();
        // a manual mod already present
        std::fs::copy(&b, paks.join("War-WindowsNoEditor_SimpleRed_v3.pak")).unwrap();
        // sources: mod A as a bare pak, mod A again inside a zip (2 variants in folders)
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::copy(&a, src.join("War-WindowsNoEditor_ChadBlue.pak")).unwrap();
        {
            let f = std::fs::File::create(src.join("variants.zip")).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default();
            for dir in ["Light", "Dark"] {
                z.start_file(format!("{dir}/War-WindowsNoEditor_Thing.pak"), opt).unwrap();
                std::io::Write::write_all(&mut z, &std::fs::read(&a).unwrap()).unwrap();
            }
            z.finish().unwrap();
        }

        let ctx = Ctx {
            paths: Paths {
                config_dir: root.join("cfg"),
                data_dir: root.join("data"),
                cache_dir: root.join("cache"),
            },
            settings: Settings::default(),
            game: Some(GameInstall::from_dir(game_root.clone()).unwrap()),
            client: crate::http::client(),
        };
        let shared: Shared = Default::default();
        let rep = Report { log: &|s| println!("log: {s}"), progress: &|_| {}, step: &|_| {} };
        let install_local = |file: &str| {
            let entry = ModEntry {
                id: String::new(),
                name: file.into(),
                author: String::new(),
                description: String::new(),
                source: SourceRef::Local { path: src.join(file) },
                tags: vec![],
                variants: vec![],
                user: true,
            };
            let release = fetch_release(&ctx, &entry).unwrap();
            let files = release.files.iter().map(|f| f.id.clone()).collect();
            install(&ctx, &shared, InstallRequest { entry, release, files, variants: vec![], replaces: None, mark_seen: true }, &rep).unwrap();
        };

        check_game_impact(&ctx, &shared).unwrap();
        assert_eq!(lock(&shared).manual.len(), 1);

        install_local("War-WindowsNoEditor_ChadBlue.pak");
        install_local("variants.zip");
        let names = |dir: &Path| {
            let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| game::file_name(&e.unwrap().path())).collect();
            v.sort();
            v
        };
        println!("{:#?}", names(&paks));
        {
            let st = lock(&shared);
            // newest install on top = highest number
            assert_eq!(st.mods[0].name, "variants.zip");
            assert_eq!(st.mods[0].paks.len(), 2);
            assert!(st.mods[0].paks[0].enabled && !st.mods[0].paks[1].enabled, "alternatives: only first enabled");
            assert!(st.mods[0].attention.is_some());
            assert_eq!(st.mods[0].paks[0].deployed.as_deref(), Some("War-WindowsNoEditor_001_Thing.pak"));
            assert_eq!(st.mods[1].paks[0].deployed.as_deref(), Some("War-WindowsNoEditor_000_ChadBlue.pak"));
            let c = conflicts(&st);
            let thing = &c["War-WindowsNoEditor_001_Thing.pak"];
            assert!(thing.iter().any(|x| x.other == "War-WindowsNoEditor_000_ChadBlue.pak" && x.wins && !x.assets.is_empty()));
        }
        assert!(paks.join("War-WindowsNoEditor_001_Thing.pak").exists());

        // reorder: ChadBlue to the top
        apply(&ctx, &shared, |st| st.mods.swap(0, 1)).unwrap();
        assert!(paks.join("War-WindowsNoEditor_001_ChadBlue.pak").exists());
        assert!(paks.join("War-WindowsNoEditor_000_Thing.pak").exists());
        assert!(!paks.join("War-WindowsNoEditor_001_Thing.pak").exists());

        // switch variant
        apply(&ctx, &shared, |st| {
            st.mods[1].paks[0].enabled = false;
            st.mods[1].paks[1].enabled = true;
        })
        .unwrap();
        assert!(paks.join("War-WindowsNoEditor_000_Thing.pak").exists());
        assert_eq!(lock(&shared).mods[1].paks[1].deployed.as_deref(), Some("War-WindowsNoEditor_000_Thing.pak"));

        // no game update yet: nothing affected
        assert_eq!(check_game_impact(&ctx, &shared).unwrap(), 0);

        // "game update": base pak content changes and the Steam build id is unknown, so the
        // version key falls back to size+mtime
        std::fs::copy(&b, paks.join(game::BASE_PAK)).unwrap();
        let affected = check_game_impact(&ctx, &shared).unwrap();
        println!("affected after game update: {affected}");
        assert!(affected >= 2, "both ChadBlue copies override assets that left the base game");
        assert!(lock(&shared).mods[0].paks[0].impact.changed.len() == 16);
        acknowledge(&ctx, &shared, AckTarget::All).unwrap();
        assert_eq!(check_game_impact(&ctx, &shared).unwrap(), 0);

        // manual mod: disable, re-enable, then uninstall a managed one
        set_manual_enabled(&ctx, &shared, "War-WindowsNoEditor_SimpleRed_v3.pak", false).unwrap();
        assert!(!paks.join("War-WindowsNoEditor_SimpleRed_v3.pak").exists());
        set_manual_enabled(&ctx, &shared, "War-WindowsNoEditor_SimpleRed_v3.pak", true).unwrap();
        assert!(paks.join("War-WindowsNoEditor_SimpleRed_v3.pak").exists());

        let key = lock(&shared).mods[0].key.clone();
        uninstall(&ctx, &shared, &key).unwrap();
        println!("{:#?}", names(&paks));
        assert_eq!(
            names(&paks),
            vec![
                game::BASE_PAK.to_string(),
                "War-WindowsNoEditor_000_Thing.pak".into(),
                "War-WindowsNoEditor_SimpleRed_v3.pak".into()
            ]
        );

        // import the manual pak: it goes to the top (manual paks loaded last) and keeps its snapshot
        let snapshot_before = lock(&shared).manual["War-WindowsNoEditor_SimpleRed_v3.pak"].impact.base_version.clone();
        let n = import_manual(&ctx, &shared, &["War-WindowsNoEditor_SimpleRed_v3.pak".to_string()]).unwrap();
        assert_eq!(n, 1);
        let imported_key = {
            let st = lock(&shared);
            assert!(st.manual.is_empty());
            assert_eq!(st.mods.len(), 2);
            assert_eq!(st.mods[0].name, "SimpleRed v3");
            assert_eq!(st.mods[0].paks[0].impact.base_version, snapshot_before);
            assert!(st.mods[0].paks[0].stored.starts_with(ctx.paths.data_dir.join("mods/imported")));
            st.mods[0].key.clone()
        };
        println!("{:#?}", names(&paks));
        assert!(paks.join("War-WindowsNoEditor_001_SimpleRed_v3.pak").exists());
        assert!(paks.join("War-WindowsNoEditor_000_Thing.pak").exists());
        assert!(!paks.join("War-WindowsNoEditor_SimpleRed_v3.pak").exists());

        // link the imported mod to a "source": replaces it at the same position
        std::fs::copy(&b, src.join("War-WindowsNoEditor_SimpleRedSource.pak")).unwrap();
        let entry = ModEntry {
            id: String::new(),
            name: "Simple Red".into(),
            author: String::new(),
            description: String::new(),
            source: SourceRef::Local { path: src.join("War-WindowsNoEditor_SimpleRedSource.pak") },
            tags: vec![],
            variants: vec![],
            user: true,
        };
        let release = fetch_release(&ctx, &entry).unwrap();
        let files = release.files.iter().map(|f| f.id.clone()).collect();
        install(
            &ctx,
            &shared,
            InstallRequest { entry, release, files, variants: vec![], replaces: Some(imported_key.clone()), mark_seen: true },
            &rep,
        )
        .unwrap();
        {
            let st = lock(&shared);
            assert_eq!(st.mods.len(), 2);
            assert_eq!(st.mods[0].name, "Simple Red");
            assert!(st.get(&imported_key).is_none());
            // the other mod's stored copy is untouched
            assert!(st.mods[1].paks.iter().all(|p| p.stored.exists()));
        }
        assert!(!ctx.paths.data_dir.join("mods/imported").exists(), "imported copy cleaned up");
        println!("{:#?}", names(&paks));
        assert!(paks.join("War-WindowsNoEditor_001_SimpleRedSource.pak").exists());
        assert!(!paks.join("War-WindowsNoEditor_001_SimpleRed_v3.pak").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn suggestions() {
        use crate::registry::SourceRef;
        let e = |name: &str, url: &str| ModEntry {
            id: url.rsplit('/').next().unwrap().into(),
            name: name.into(),
            author: String::new(),
            description: String::new(),
            source: SourceRef::Itch { url: url.into() },
            tags: vec![],
            variants: vec![],
            user: false,
        };
        let cat = vec![
            e("Better Container Colours", "https://danetello.itch.io/foxhole-better-container-colours"),
            e("Better Hex Colours Mod", "https://danetello.itch.io/foxhole-better-hex-colours-mod"),
            e("Relic Flags Mod", "https://danetello.itch.io/foxhole-relic-flags-mod"),
        ];
        let s = suggest_sources(
            "z BetterHexColours64",
            &["War-WindowsNoEditor_z_BetterHexColours64.pak".into()],
            &cat,
        );
        assert_eq!(s[0].name, "Better Hex Colours Mod");
        assert_eq!(pretty_name("War-WindowsNoEditor_z_Better_Hex-Colours64.pak"), "z Better Hex Colours64");
    }
}
