//! Minimal reader for Unreal Engine 4 `.pak` indexes (versions 3 to 9, unencrypted index).
//!
//! We only need the list of assets a pak contains and the SHA1 hash stored for each
//! entry in the index. That is enough to:
//! - detect conflicts between mods (two mods overriding the same asset),
//! - detect which mods are affected by a game update (the base game changed an asset
//!   that a mod overrides).

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const PAK_MAGIC: u32 = 0x5A6F_12E1;
const MAX_INDEX_SIZE: u64 = 512 * 1024 * 1024;
const MAX_ENTRY_SIZE: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct PakEntry {
    /// Full virtual path, e.g. `War/Content/Textures/UI/Foo.uasset`.
    pub path: String,
    pub size: u64,
    pub uncompressed_size: u64,
    pub sha1: [u8; 20],
    /// Where the entry record (followed by the data) starts in the pak file.
    pub offset: u64,
    /// 0 = stored, otherwise compression method (see `PakIndex::compression`).
    pub compression: u32,
    /// Compressed blocks: (start, end) offsets, relative to `offset` for pak v5+.
    pub blocks: Vec<(u64, u64)>,
    pub encrypted: bool,
}

impl PakEntry {
    /// A fingerprint for the asset content. Uses the SHA1 stored in the index, falling
    /// back to sizes when the packer left the hash empty.
    pub fn fingerprint(&self) -> String {
        if self.sha1 != [0u8; 20] {
            hex::encode(self.sha1)
        } else {
            format!("size:{}:{}", self.size, self.uncompressed_size)
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct PakIndex {
    pub version: u32,
    pub mount_point: String,
    pub entries: Vec<PakEntry>,
    /// Compression method names of the footer (v8+), method `n` = `compression[n - 1]`.
    pub compression: Vec<String>,
    compression_u8: bool,
}

impl PakIndex {
    pub fn fingerprints(&self) -> BTreeMap<String, String> {
        self.entries
            .iter()
            .map(|e| (e.path.clone(), e.fingerprint()))
            .collect()
    }
}

pub fn read_index(path: &Path) -> Result<PakIndex> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut r = BufReader::new(file);
    let len = r.seek(SeekFrom::End(0))?;

    // Footer: [..] magic u32, version u32, index offset u64, index size u64, hash [20] [, compression names]
    // Its size depends on the version, so look for the magic near the end.
    let tail_len = len.min(512);
    r.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    r.read_exact(&mut tail)?;

    let mut found = None;
    let mut i = tail.len().saturating_sub(44);
    loop {
        if tail.len() >= i + 44 && u32::from_le_bytes(tail[i..i + 4].try_into()?) == PAK_MAGIC {
            let version = u32::from_le_bytes(tail[i + 4..i + 8].try_into()?);
            let after = tail.len() - (i + 44);
            // valid layouts: no names (v<8), 4 or 5 compression names of 32 bytes (v8+)
            if (1..=11).contains(&version) && after.is_multiple_of(32) && after / 32 <= 5 {
                found = Some((i, version, after / 32));
                break;
            }
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    let (pos, version, compression_names) = found.context("not a UE4 pak file (no footer)")?;
    if version >= 10 {
        bail!("pak version {version} is not supported yet");
    }
    // v7+ has an `encrypted index` flag right before the magic
    if version >= 7 && pos >= 1 && tail[pos - 1] != 0 {
        bail!("pak index is encrypted");
    }
    let index_offset = u64::from_le_bytes(tail[pos + 8..pos + 16].try_into()?);
    let index_size = u64::from_le_bytes(tail[pos + 16..pos + 24].try_into()?);
    if index_size > MAX_INDEX_SIZE || index_offset + index_size > len {
        bail!("corrupt pak index location");
    }
    // v8 with 4 compression names stores the compression method as u8 in entries ("v8A").
    let compression_u8 = version == 8 && compression_names == 4;
    let names_start = pos + 44;
    let compression: Vec<String> = (0..compression_names)
        .map(|k| {
            let raw = &tail[names_start + k * 32..names_start + (k + 1) * 32];
            let end = raw.iter().position(|&b| b == 0).unwrap_or(32);
            String::from_utf8_lossy(&raw[..end]).into_owned()
        })
        .collect();

    r.seek(SeekFrom::Start(index_offset))?;
    let mut buf = vec![0u8; index_size as usize];
    r.read_exact(&mut buf)?;
    let mut c = Cursor { b: &buf, p: 0 };

    let mount_point = c.fstring()?;
    let count = c.u32()?;
    if count as usize > buf.len() {
        bail!("corrupt pak entry count");
    }
    let prefix = normalize_mount(&mount_point);
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = c.fstring()?;
        let offset = c.u64()?;
        let size = c.u64()?;
        let uncompressed_size = c.u64()?;
        let compression = if compression_u8 { c.u8()? as u32 } else { c.u32()? };
        if version == 1 {
            c.u64()?; // timestamp
        }
        let mut sha1 = [0u8; 20];
        sha1.copy_from_slice(c.take(20)?);
        let mut blocks = Vec::new();
        let mut encrypted = false;
        if version >= 3 {
            if compression != 0 {
                let n = c.u32()?;
                if n as usize > buf.len() {
                    bail!("corrupt pak block count");
                }
                for _ in 0..n {
                    blocks.push((c.u64()?, c.u64()?));
                }
            }
            encrypted = c.u8()? != 0;
            c.u32()?; // compression block size
        }
        entries.push(PakEntry {
            path: format!("{prefix}{name}"),
            size,
            uncompressed_size,
            sha1,
            offset,
            compression,
            blocks,
            encrypted,
        });
    }
    Ok(PakIndex {
        version,
        mount_point,
        entries,
        compression,
        compression_u8,
    })
}

impl PakIndex {
    pub fn find(&self, path: &str) -> Option<&PakEntry> {
        self.entries.iter().find(|e| e.path.eq_ignore_ascii_case(path))
    }

    /// Size of the entry record written before the data of each entry.
    fn record_size(&self, e: &PakEntry) -> u64 {
        let mut n = 8 + 8 + 8 + if self.compression_u8 { 1 } else { 4 } + 20;
        if self.version == 1 {
            n += 8;
        }
        if self.version >= 3 {
            if e.compression != 0 {
                n += 4 + 16 * e.blocks.len() as u64;
            }
            n += 1 + 4;
        }
        n
    }

    fn method_name(&self, method: u32) -> String {
        if self.version >= 8 {
            self.compression.get(method as usize - 1).cloned().unwrap_or_default()
        } else {
            match method {
                1 => "Zlib".into(),
                2 => "Gzip".into(),
                _ => format!("method {method}"),
            }
        }
    }

    /// Read (and decompress) the content of an entry.
    pub fn read(&self, file: &Path, e: &PakEntry) -> Result<Vec<u8>> {
        if e.encrypted {
            bail!("{} is encrypted", e.path);
        }
        if e.uncompressed_size > MAX_ENTRY_SIZE || e.size > MAX_ENTRY_SIZE {
            bail!("{} is too large", e.path);
        }
        let mut f = BufReader::new(File::open(file)?);
        if e.compression == 0 {
            f.seek(SeekFrom::Start(e.offset + self.record_size(e)))?;
            let mut out = vec![0u8; e.size as usize];
            f.read_exact(&mut out)?;
            return Ok(out);
        }
        let method = self.method_name(e.compression);
        if !method.eq_ignore_ascii_case("zlib") {
            bail!("{}: unsupported compression {method}", e.path);
        }
        let base = if self.version >= 5 { e.offset } else { 0 };
        let mut out = Vec::with_capacity(e.uncompressed_size as usize);
        for &(start, end) in &e.blocks {
            if end < start || end - start > MAX_ENTRY_SIZE {
                bail!("{}: corrupt compressed block", e.path);
            }
            f.seek(SeekFrom::Start(base + start))?;
            let mut block = vec![0u8; (end - start) as usize];
            f.read_exact(&mut block)?;
            flate2::read::ZlibDecoder::new(&block[..]).read_to_end(&mut out)?;
        }
        Ok(out)
    }
}

/// `../../../` is the usual mount point (engine root); strip it so paths compare across paks.
fn normalize_mount(m: &str) -> String {
    let mut s = m.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("../") {
        s = rest.to_string();
    }
    if !s.is_empty() && !s.ends_with('/') {
        s.push('/');
    }
    s
}

struct Cursor<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.p + n > self.b.len() {
            bail!("unexpected end of pak index");
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn fstring(&mut self) -> Result<String> {
        let len = self.i32()?;
        if len == 0 {
            return Ok(String::new());
        }
        if len > 0 {
            let bytes = self.take(len as usize)?;
            let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
            Ok(String::from_utf8_lossy(bytes).into_owned())
        } else {
            let n = (-len) as usize;
            let bytes = self.take(n * 2)?;
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            Ok(String::from_utf16_lossy(&units))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run with `FMM_TEST_PAKS=<Paks dir> cargo test -- --nocapture`.
    #[test]
    fn read_real_paks() {
        let Ok(dir) = std::env::var("FMM_TEST_PAKS") else {
            return;
        };
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "pak") {
                let idx = read_index(&p).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
                let zero = idx.entries.iter().filter(|e| e.sha1 == [0; 20]).count();
                println!(
                    "{} v{} {} entries ({} without hash) first={:?}",
                    p.file_name().unwrap().to_string_lossy(),
                    idx.version,
                    idx.entries.len(),
                    zero,
                    idx.entries.first().map(|e| &e.path)
                );
            }
        }
    }
}
