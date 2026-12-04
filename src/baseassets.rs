//! Where each asset of the base game is stored, to compare a mod's version of an asset
//! with the original one.

use anyhow::{Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::game::GameInstall;
use crate::pak;

/// One file of the base game.
pub struct BaseFile {
    /// Index in [`BaseAssets::paks`].
    pak: usize,
    /// Uncompressed size.
    pub size: u64,
    pub fingerprint: String,
}

pub struct BaseAssets {
    /// Game version the index was read from.
    pub version: String,
    paks: Vec<PathBuf>,
    /// lower-case file path in the pak -> file
    files: HashMap<String, BaseFile>,
}

impl BaseAssets {
    pub fn load(game: &GameInstall) -> Result<Self> {
        let paks = game.base_paks();
        if paks.is_empty() {
            bail!("base game pak not found");
        }
        let mut files = HashMap::new();
        for (i, p) in paks.iter().enumerate() {
            let idx = pak::read_index(p)?;
            for e in &idx.entries {
                files.insert(
                    e.path.to_lowercase(),
                    BaseFile { pak: i, size: e.uncompressed_size, fingerprint: e.fingerprint() },
                );
            }
        }
        Ok(Self { version: game.version_key(), paks, files })
    }

    pub fn paks(&self) -> &[PathBuf] {
        &self.paks
    }

    /// A file of the base game, by its path in the pak (any case).
    pub fn file(&self, path: &str) -> Option<&BaseFile> {
        self.files.get(&path.to_lowercase())
    }

    /// Pak of the base game holding the asset `stem` (path without extension).
    pub fn pak_of(&self, stem: &str) -> Option<&Path> {
        ["uasset", "uexp", "umap"]
            .iter()
            .find_map(|ext| self.file(&format!("{stem}.{ext}")))
            .map(|f| self.paks[f.pak].as_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `FMM_TEST_GAME=<Foxhole folder> cargo test base_assets_of_installed_mods -- --nocapture`
    #[test]
    fn base_assets_of_installed_mods() {
        let Ok(dir) = std::env::var("FMM_TEST_GAME") else {
            return;
        };
        let game = crate::game::validate_dir(Path::new(&dir)).unwrap();
        let t = std::time::Instant::now();
        let base = BaseAssets::load(&game).unwrap();
        println!("base index: {} files in {:?}", base.files.len(), t.elapsed());
        let mut indexes: HashMap<PathBuf, pak::PakIndex> = HashMap::new();
        let (mut new, mut replaced, mut decoded) = (0, 0, 0);
        for p in game.mod_paks() {
            let Ok(idx) = pak::read_index(&p) else { continue };
            for e in idx.entries.iter().filter(|e| e.path.ends_with(".uasset")) {
                let stem = e.path.trim_end_matches(".uasset");
                let Some(bp) = base.pak_of(stem) else {
                    new += 1;
                    continue;
                };
                replaced += 1;
                if decoded < 5 && crate::texture::preview(&p, &idx, stem).is_ok() {
                    let bidx = indexes.entry(bp.to_path_buf()).or_insert_with(|| pak::read_index(bp).unwrap());
                    let t = std::time::Instant::now();
                    match crate::texture::preview_sized(bp, bidx, stem, 1024) {
                        Ok(pv) => {
                            decoded += 1;
                            println!("{stem}: base {} {}x{} in {:?}", pv.format, pv.width, pv.height, t.elapsed());
                        }
                        Err(e) => println!("{stem}: base not decoded: {e:#}"),
                    }
                }
            }
        }
        println!("{replaced} replaced assets, {new} new");
    }
}
