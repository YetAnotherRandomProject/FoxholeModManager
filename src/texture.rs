//! Preview of the textures inside a mod pak.
//!
//! Cooked UE4 textures are split in `.uasset` (header), `.uexp` (export data) and
//! sometimes `.ubulk` (large mips). Instead of parsing the whole property system, we
//! find the platform data by its pixel format string (`PF_DXT5`...), which is preceded
//! by the texture size and followed by the mip list:
//!
//! ```text
//! SizeX i32, SizeY i32, Packed i32, PixelFormat FString, FirstMip i32, NumMips i32,
//! NumMips x { bCooked i32, BulkData header [+ inline payload], SizeX i32, SizeY i32, SizeZ i32 }
//! ```

use anyhow::{Context, Result, bail};
use std::path::Path;

use crate::pak::{PakIndex, read_index};

/// Decoded preview, RGBA8.
#[derive(Clone)]
pub struct Preview {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// Full size of the texture and its pixel format, for display.
    pub full_size: (usize, usize),
    pub format: String,
}

// Bulk data flags (UE4)
const PAYLOAD_AT_END: u32 = 0x0001;
const COMPRESSED_ZLIB: u32 = 0x0002;
const UNUSED: u32 = 0x0020;
const SEPARATE_FILE: u32 = 0x0100;
const OPTIONAL_PAYLOAD: u32 = 0x0800;
const SIZE_64BIT: u32 = 0x2000;

/// Largest side of the decoded preview.
pub const PREVIEW_MAX: usize = 256;

/// Preview of the texture `stem` (path without extension, as in the pak) of a pak.
pub fn preview(pak: &Path, index: &PakIndex, stem: &str) -> Result<Preview> {
    preview_sized(pak, index, stem, PREVIEW_MAX)
}

/// Same as [`preview`], with the largest side of the result at most `max`.
pub fn preview_sized(pak: &Path, index: &PakIndex, stem: &str, max: usize) -> Result<Preview> {
    // Split cooks have the export data in .uexp; otherwise everything is in the .uasset.
    let (uexp, uasset_len) = match index.find(&format!("{stem}.uexp")) {
        Some(e) => (
            index.read(pak, e)?,
            index.find(&format!("{stem}.uasset")).map_or(0, |e| e.uncompressed_size as usize),
        ),
        None => {
            let e = index.find(&format!("{stem}.uasset")).with_context(|| format!("{stem}: not found"))?;
            (index.read(pak, e)?, 0)
        }
    };
    let ubulk = match index.find(&format!("{stem}.ubulk")) {
        Some(e) => Some(index.read(pak, e)?),
        None => None,
    };
    decode(&uexp, uasset_len, ubulk.as_deref(), max)
}

/// Same as [`preview`], reading the pak index first.
#[allow(dead_code)]
pub fn preview_file(pak: &Path, stem: &str) -> Result<Preview> {
    preview(pak, &read_index(pak)?, stem)
}

struct Mip {
    w: usize,
    h: usize,
    data: Option<(usize, usize, Source)>,
}

#[derive(Clone, Copy)]
enum Source {
    Uexp,
    Ubulk,
    /// Bulk data area at the end of the export file (offset relative to its start).
    End,
}

fn decode(uexp: &[u8], uasset_len: usize, ubulk: Option<&[u8]>, max: usize) -> Result<Preview> {
    // The format name also appears in the name table: try the occurrences from the end.
    let candidates = find_pixel_formats(uexp);
    if candidates.is_empty() {
        bail!("not a texture");
    }
    let mut last_err = None;
    for (pos, format) in candidates.into_iter().rev() {
        match decode_at(uexp, uasset_len, ubulk, pos, format, max) {
            Ok(p) => return Ok(p),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap())
}

fn decode_at(
    uexp: &[u8],
    uasset_len: usize,
    ubulk: Option<&[u8]>,
    pos: usize,
    format: String,
    max: usize,
) -> Result<Preview> {
    let rd = |p: usize| -> Option<i32> { uexp.get(p..p + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap())) };
    let full_w = rd(pos - 12).unwrap_or(0).max(0) as usize;
    let full_h = rd(pos - 8).unwrap_or(0).max(0) as usize;

    let mut p = pos + 4 + format.len() + 1;
    let _first_mip = rd(p).context("truncated")?;
    p += 4;
    let n = rd(p).context("truncated")?;
    p += 4;
    if !(1..=20).contains(&n) {
        bail!("unexpected mip count {n}");
    }
    let mut mips = Vec::new();
    for _ in 0..n {
        p += 4; // bCooked
        let flags = rd(p).context("truncated")? as u32;
        p += 4;
        let (count, size) = if flags & SIZE_64BIT != 0 {
            let c = i64::from_le_bytes(uexp.get(p..p + 8).context("truncated")?.try_into()?);
            let s = i64::from_le_bytes(uexp.get(p + 8..p + 16).context("truncated")?.try_into()?);
            p += 16;
            (c, s)
        } else {
            let c = rd(p).context("truncated")? as i64;
            let s = rd(p + 4).context("truncated")? as i64;
            p += 8;
            (c, s)
        };
        let offset = i64::from_le_bytes(uexp.get(p..p + 8).context("truncated")?.try_into()?);
        p += 8;
        if !(0..=uexp.len() as i64 + 256 * 1024 * 1024).contains(&size) {
            bail!("bad mip size {size}");
        }
        let size = size as usize;
        let mut data = None;
        let inline = flags & (PAYLOAD_AT_END | SEPARATE_FILE | OPTIONAL_PAYLOAD | UNUSED) == 0;
        if inline {
            if p + size > uexp.len() {
                bail!("inline mip out of bounds");
            }
            if flags & COMPRESSED_ZLIB == 0 && count > 0 {
                data = Some((p, size, Source::Uexp));
            }
            p += size;
        } else if flags & COMPRESSED_ZLIB == 0 && flags & (UNUSED | OPTIONAL_PAYLOAD) == 0 && count > 0 {
            let offset = offset.max(0) as usize;
            if flags & SEPARATE_FILE != 0 {
                if let Some(b) = ubulk {
                    // with or without the "offset fix-up" of older cooks
                    for o in [offset, offset.wrapping_sub(uasset_len + uexp.len())] {
                        if o.checked_add(size).is_some_and(|end| end <= b.len()) {
                            data = Some((o, size, Source::Ubulk));
                            break;
                        }
                    }
                }
            } else {
                // Payload at the end of the export file: the offset is relative to the start of
                // the bulk data area, resolved once all mips are known.
                data = Some((offset, size, Source::End));
            }
        }
        let w = rd(p).context("truncated")?.clamp(0, 16384) as usize;
        let h = rd(p + 4).context("truncated")?.clamp(0, 16384) as usize;
        p += 12;
        mips.push(Mip { w, h, data });
    }

    // The end-of-file bulk area ends right before the package tag (4 bytes).
    let end_total = mips
        .iter()
        .filter_map(|m| m.data.filter(|d| matches!(d.2, Source::End)).map(|d| d.0 + d.1))
        .max();
    if let Some(total) = end_total {
        let base = uexp.len().checked_sub(4 + total);
        for m in &mut mips {
            if let Some((o, size, Source::End)) = m.data {
                m.data = base.map(|b| (b + o, size, Source::Uexp));
            }
        }
    }

    // Smallest mip that is still big enough, else the largest available one.
    let available: Vec<&Mip> = mips.iter().filter(|m| m.data.is_some() && m.w > 0 && m.h > 0).collect();
    let mip = available
        .iter()
        .rev()
        .find(|m| m.w.max(m.h) >= max.min(full_w.max(full_h)))
        .or_else(|| available.first())
        .context("no mip data available")?;
    let (off, size, src) = mip.data.unwrap();
    let bytes = match src {
        Source::Uexp => &uexp[off..off + size],
        Source::Ubulk => &ubulk.unwrap()[off..off + size],
        Source::End => unreachable!("resolved above"),
    };
    let (w, h, rgba) = decode_pixels(&format, bytes, mip.w, mip.h)?;
    let (width, height, rgba) = downscale(w, h, rgba, max);
    Ok(Preview {
        width,
        height,
        rgba,
        full_size: (full_w.max(mip.w), full_h.max(mip.h)),
        format: format.trim_start_matches("PF_").to_string(),
    })
}

/// Positions of the length field of the `PF_xxx` FStrings.
fn find_pixel_formats(b: &[u8]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(k) = b[i..].windows(3).position(|w| w == b"PF_") {
        let s = i + k;
        i = s + 3;
        if s < 16 {
            continue;
        }
        let len = i32::from_le_bytes(b[s - 4..s].try_into().unwrap());
        if !(4..64).contains(&len) {
            continue;
        }
        let end = s + len as usize;
        if end > b.len() || b[end - 1] != 0 {
            continue;
        }
        let name = &b[s..end - 1];
        if name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') {
            found.push((s - 4, String::from_utf8_lossy(name).into_owned()));
        }
    }
    found
}

/// Full-image BCn decoder of `texture2ddecoder`.
type BlockDecoder = fn(&[u8], usize, usize, &mut [u32]) -> Result<(), &'static str>;

fn decode_pixels(format: &str, data: &[u8], w: usize, h: usize) -> Result<(usize, usize, Vec<u8>)> {
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        bail!("bad texture size {w}x{h}");
    }
    let blocks = w.div_ceil(4) * h.div_ceil(4);
    let mut out = vec![0u32; w.div_ceil(4) * 4 * h.div_ceil(4) * 4];
    let (bw, bh) = (w.div_ceil(4) * 4, h.div_ceil(4) * 4);
    let block = |bytes: usize, f: BlockDecoder, out: &mut Vec<u32>| -> Result<()> {
        if data.len() < blocks * bytes {
            bail!("mip data too short");
        }
        f(data, bw, bh, out).map_err(|e| anyhow::anyhow!(e))
    };
    match format {
        "PF_DXT1" => block(8, texture2ddecoder::decode_bc1, &mut out)?,
        "PF_DXT3" => block(16, texture2ddecoder::decode_bc2, &mut out)?,
        "PF_DXT5" => block(16, texture2ddecoder::decode_bc3, &mut out)?,
        "PF_BC4" => block(8, texture2ddecoder::decode_bc4, &mut out)?,
        "PF_BC5" => block(16, texture2ddecoder::decode_bc5, &mut out)?,
        "PF_BC7" => block(16, texture2ddecoder::decode_bc7, &mut out)?,
        "PF_B8G8R8A8" => {
            if data.len() < w * h * 4 {
                bail!("mip data too short");
            }
            let rgba = data[..w * h * 4].chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
            return Ok((w, h, rgba));
        }
        "PF_R8G8B8A8" => {
            if data.len() < w * h * 4 {
                bail!("mip data too short");
            }
            return Ok((w, h, data[..w * h * 4].to_vec()));
        }
        "PF_G8" => {
            if data.len() < w * h {
                bail!("mip data too short");
            }
            return Ok((w, h, data[..w * h].iter().flat_map(|&g| [g, g, g, 255]).collect()));
        }
        other => bail!("pixel format {other} not supported"),
    }
    // decoded blocks are BGRA in a u32 (0xAARRGGBB); crop the padding to w x h
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let [b, g, r, a] = out[y * bw + x].to_le_bytes();
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Ok((w, h, rgba))
}

/// Nearest-neighbour downscale so that the largest side is at most `max`.
fn downscale(w: usize, h: usize, rgba: Vec<u8>, max: usize) -> (usize, usize, Vec<u8>) {
    if w.max(h) <= max {
        return (w, h, rgba);
    }
    let scale = max as f32 / w.max(h) as f32;
    let (nw, nh) = (((w as f32 * scale) as usize).max(1), ((h as f32 * scale) as usize).max(1));
    let mut out = Vec::with_capacity(nw * nh * 4);
    for y in 0..nh {
        let sy = (y * h / nh).min(h - 1);
        for x in 0..nw {
            let sx = (x * w / nw).min(w - 1);
            let i = (sy * w + sx) * 4;
            out.extend_from_slice(&rgba[i..i + 4]);
        }
    }
    (nw, nh, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `FMM_TEST_PAKS=<folder with mod paks> cargo test textures_in_real_paks -- --nocapture`
    #[test]
    fn textures_in_real_paks() {
        let Ok(dir) = std::env::var("FMM_TEST_PAKS") else {
            return;
        };
        let out = std::env::temp_dir().join("fmm_textures");
        let _ = std::fs::create_dir_all(&out);
        let (mut ok, mut failed) = (0, 0);
        let mut errors: std::collections::BTreeMap<String, usize> = Default::default();
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "pak") || p.metadata().unwrap().len() > 300_000_000 {
                continue;
            }
            let Ok(idx) = read_index(&p) else { continue };
            for entry in idx.entries.iter().filter(|e| e.path.ends_with(".uasset")) {
                let stem = entry.path.trim_end_matches(".uasset");
                match preview(&p, &idx, stem) {
                    Ok(pv) => {
                        ok += 1;
                        if ok <= 12 {
                            let name = stem.rsplit('/').next().unwrap();
                            image::save_buffer(
                                out.join(format!("{name}.png")),
                                &pv.rgba,
                                pv.width as u32,
                                pv.height as u32,
                                image::ColorType::Rgba8,
                            )
                            .unwrap();
                            println!("{name}: {} {}x{} -> {}x{}", pv.format, pv.full_size.0, pv.full_size.1, pv.width, pv.height);
                        }
                    }
                    Err(e) => {
                        failed += 1;
                        *errors.entry(format!("{e:#}")).or_default() += 1;
                    }
                }
            }
        }
        println!("decoded {ok}, failed {failed}: {errors:#?}  (pngs in {})", out.display());
    }
}

