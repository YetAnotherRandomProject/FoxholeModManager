//! Texture previews of pak assets, decoded on a background thread and kept as egui textures.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::pak::{PakIndex, read_index};
use crate::texture::{self, Preview};

/// Assets bigger than this are not read just to find out whether they are textures.
const MAX_ASSET_SIZE: u64 = 64 * 1024 * 1024;

/// (pak, stem, largest side of the preview)
type Key = (PathBuf, String, usize);

pub enum Thumb {
    Pending,
    Ready { tex: egui::TextureHandle, info: String },
    /// Not a texture, or not decodable.
    None,
}

pub struct Thumbs {
    tx: Sender<Key>,
    rx: Receiver<(Key, Result<Preview, String>)>,
    cache: HashMap<Key, Thumb>,
}

impl Thumbs {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, req_rx) = channel::<Key>();
        let (res_tx, rx) = channel();
        std::thread::Builder::new()
            .name("thumbnails".into())
            .spawn(move || {
                let mut indexes: HashMap<PathBuf, (std::time::SystemTime, PakIndex)> = HashMap::new();
                while let Ok((pak, stem, max)) = req_rx.recv() {
                    let r = decode(&mut indexes, &pak, &stem, max);
                    if res_tx.send(((pak, stem, max), r)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("thumbnail thread");
        Self { tx, rx, cache: HashMap::new() }
    }

    /// Turn finished previews into textures. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((key, r)) = self.rx.try_recv() {
            let thumb = match r {
                Ok(p) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    let name = format!("thumb:{}:{}:{}", key.0.display(), key.1, key.2);
                    let tex = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
                    let info = format!("{} · {}×{}", p.format, p.full_size.0, p.full_size.1);
                    Thumb::Ready { tex, info }
                }
                Err(_) => Thumb::None,
            };
            self.cache.insert(key, thumb);
        }
    }

    /// Preview of the asset `stem` (pak path without extension) of a pak; requested on first use.
    pub fn get(&mut self, pak: &Path, stem: &str) -> &Thumb {
        self.get_sized(pak, stem, texture::PREVIEW_MAX)
    }

    /// Same as [`Thumbs::get`], decoded with its largest side at most `max` pixels.
    pub fn get_sized(&mut self, pak: &Path, stem: &str, max: usize) -> &Thumb {
        let key = (pak.to_path_buf(), stem.to_string(), max);
        if !self.cache.contains_key(&key) {
            let _ = self.tx.send(key.clone());
            self.cache.insert(key.clone(), Thumb::Pending);
        }
        &self.cache[&key]
    }

    /// Forget the previews of a pak (its file changed or was removed).
    pub fn forget(&mut self, pak: &Path) {
        self.cache.retain(|(p, _, _), _| p != pak);
    }
}

fn decode(
    indexes: &mut HashMap<PathBuf, (std::time::SystemTime, PakIndex)>,
    pak: &Path,
    stem: &str,
    max: usize,
) -> Result<Preview, String> {
    let modified = std::fs::metadata(pak).and_then(|m| m.modified()).map_err(|e| e.to_string())?;
    if indexes.get(pak).is_none_or(|(t, _)| *t != modified) {
        let idx = read_index(pak).map_err(|e| format!("{e:#}"))?;
        indexes.insert(pak.to_path_buf(), (modified, idx));
    }
    let index = &indexes[pak].1;
    let main = index
        .find(&format!("{stem}.uexp"))
        .or_else(|| index.find(&format!("{stem}.uasset")))
        .ok_or("not found")?;
    if main.uncompressed_size > MAX_ASSET_SIZE {
        return Err("too large".into());
    }
    texture::preview_sized(pak, index, stem, max).map_err(|e| format!("{e:#}"))
}
