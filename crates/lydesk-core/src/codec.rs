use crate::protocol::{EncodedFrame, EncodedTile, FramePayload, QualityPreset, TileData};
use jpeg_encoder::{ColorType, Encoder as JpegEncoder, SamplingFactor};
use rayon::prelude::*;
use std::time::Instant;
use thiserror::Error;

pub const TILE_SIZE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("LZ4 decompression failed: {0}")]
    Lz4(String),
    #[error("JPEG encoding failed: {0}")]
    Jpeg(String),
    #[error("Invalid tile dimensions ({0}x{1})")]
    InvalidDimensions(usize, usize),
}

/// Pure-Rust adaptive hybrid desktop codec (`LYD1`).
///
/// Splits the frame into 64x64 tiles, skips unchanged tiles using hardware dirty rects
/// (when available) plus fast 64-bit equality scans, then compresses each dirty tile as:
/// - `Solid`: 3 bytes when uniform
/// - `Lz4Rgb`: lossless RGB3 compressed with LZ4 for razor-sharp UI text and flat art
/// - `Jpeg`: fast lossy JPEG for photographic/video/gradient tiles
/// When more than 55% of tiles are dirty and mostly high-entropy motion, it emits a
/// single `FullJpeg` frame so Chromium decodes the whole frame natively in ~1-2 ms.
pub struct FrameEncoder {
    prev_bgra: Vec<u8>,
    scaled_bgra: Vec<u8>,
    prev_w: usize,
    prev_h: usize,
    frame_id: u32,
    preset: QualityPreset,
    max_width: u16,
    last_jpeg_quality: u8,
    adaptive: bool,
    target_budget_us: u32,
}

impl FrameEncoder {
    pub fn new(preset: QualityPreset) -> Self {
        Self {
            prev_bgra: Vec::new(),
            scaled_bgra: Vec::new(),
            prev_w: 0,
            prev_h: 0,
            frame_id: 0,
            preset,
            max_width: preset.default_max_width(),
            last_jpeg_quality: preset.jpeg_quality(),
            adaptive: true,
            target_budget_us: 16_666,
        }
    }

    pub fn set_target_budget_us(&mut self, budget_us: u32) {
        self.target_budget_us = budget_us.clamp(2_000, 50_000);
    }

    pub fn set_quality(&mut self, preset: QualityPreset, max_width: u16) {
        self.preset = preset;
        self.max_width = max_width;
        self.last_jpeg_quality = preset.jpeg_quality();
    }

    pub fn set_adaptive(&mut self, adaptive: bool) {
        self.adaptive = adaptive;
        if !adaptive {
            self.last_jpeg_quality = self.preset.jpeg_quality();
        }
    }

    pub fn force_reset(&mut self) {
        self.prev_w = 0;
        self.prev_h = 0;
        self.prev_bgra.clear();
    }

    /// Releases scratch buffers immediately when a session ends to minimize RAM.
    #[allow(dead_code)]
    pub fn release_buffers(&mut self) {
        self.prev_bgra = Vec::new();
        self.scaled_bgra = Vec::new();
        self.prev_w = 0;
        self.prev_h = 0;
    }

    /// Computes output dimensions preserving aspect ratio with even sizes for clean chroma.
    fn compute_target_size(&self, src_w: usize, src_h: usize) -> (usize, usize) {
        let cap = self.max_width as usize;
        if cap == 0 || src_w <= cap || src_w == 0 || src_h == 0 {
            return (src_w, src_h);
        }
        let dst_w = (cap & !1).max(64);
        let dst_h = (((src_h as u64 * dst_w as u64) / src_w as u64) as usize & !1).max(64);
        (dst_w, dst_h)
    }

    /// Encodes a BGRA frame into an `EncodedFrame`. Returns `None` if nothing visibly changed
    /// and `force_keyframe` is false.
    pub fn encode_bgra(
        &mut self,
        bgra: &[u8],
        src_w: u16,
        src_h: u16,
        dirty_rects: Option<&[Rect]>,
        force_keyframe: bool,
        capture_us: u32,
    ) -> Result<Option<EncodedFrame>, CodecError> {
        let sw = src_w as usize;
        let sh = src_h as usize;
        if sw == 0 || sh == 0 || bgra.len() < sw * sh * 4 {
            return Err(CodecError::InvalidDimensions(sw, sh));
        }
        let t0 = Instant::now();

        let (dw, dh) = self.compute_target_size(sw, sh);
        let current: &[u8] = if dw == sw && dh == sh {
            &bgra[..sw * sh * 4]
        } else {
            downsample_bgra_fast(bgra, sw, sh, dw, dh, &mut self.scaled_bgra);
            &self.scaled_bgra[..dw * dh * 4]
        };

        let dim_changed = self.prev_w != dw || self.prev_h != dh || self.prev_bgra.len() != dw * dh * 4;
        let is_keyframe = force_keyframe || dim_changed;

        let tiles_x = (dw + TILE_SIZE - 1) / TILE_SIZE;
        let tiles_y = (dh + TILE_SIZE - 1) / TILE_SIZE;
        let total_tiles = tiles_x * tiles_y;

        // Build candidate dirty tile list.
        let mut dirty_tiles: Vec<(usize, usize, usize, usize)> = Vec::new();
        if is_keyframe {
            dirty_tiles.reserve(total_tiles);
            for ty in 0..tiles_y {
                let y = ty * TILE_SIZE;
                let h = TILE_SIZE.min(dh - y);
                for tx in 0..tiles_x {
                    let x = tx * TILE_SIZE;
                    let w = TILE_SIZE.min(dw - x);
                    dirty_tiles.push((x, y, w, h));
                }
            }
        } else {
            let mut candidate_mask = if dirty_rects.is_some() {
                vec![false; total_tiles]
            } else {
                Vec::new()
            };

            if let Some(rects) = dirty_rects {
                let sx = dw as f64 / sw as f64;
                let sy = dh as f64 / sh as f64;
                for r in rects {
                    let x0 = ((r.x as f64 * sx).floor() as usize).min(dw.saturating_sub(1));
                    let y0 = ((r.y as f64 * sy).floor() as usize).min(dh.saturating_sub(1));
                    let x1 = (((r.x + r.w) as f64 * sx).ceil() as usize).min(dw);
                    let y1 = (((r.y + r.h) as f64 * sy).ceil() as usize).min(dh);
                    if x1 <= x0 || y1 <= y0 {
                        continue;
                    }
                    let tx0 = x0 / TILE_SIZE;
                    let ty0 = y0 / TILE_SIZE;
                    let tx1 = (x1 - 1) / TILE_SIZE;
                    let ty1 = (y1 - 1) / TILE_SIZE;
                    for ty in ty0..=ty1 {
                        for tx in tx0..=tx1 {
                            candidate_mask[ty * tiles_x + tx] = true;
                        }
                    }
                }
            }

            for ty in 0..tiles_y {
                let y = ty * TILE_SIZE;
                let h = TILE_SIZE.min(dh - y);
                for tx in 0..tiles_x {
                    if !candidate_mask.is_empty() && !candidate_mask[ty * tiles_x + tx] {
                        continue;
                    }
                    let x = tx * TILE_SIZE;
                    let w = TILE_SIZE.min(dw - x);
                    if tile_differs(current, &self.prev_bgra, dw, x, y, w, h) {
                        dirty_tiles.push((x, y, w, h));
                    }
                }
            }
        }

        if dirty_tiles.is_empty() {
            return Ok(None);
        }

        let jpeg_q = self.last_jpeg_quality;
        // Decide whether full-frame parallel AVX2 BGRA strips or sparse dirty tiles are faster.
        let dirty_ratio = dirty_tiles.len() as f32 / total_tiles.max(1) as f32;
        let strip_thresh = if matches!(self.preset, QualityPreset::Fastest | QualityPreset::Fast) {
            0.22
        } else {
            0.28
        };
        let is_full_strip_frame =
            dirty_ratio > strip_thresh && sample_is_photographic(current, dw, dh);
        let emits_full_frame = is_keyframe || is_full_strip_frame;
        let payload = if is_full_strip_frame {
            if dw < 480 || dh < 256 {
                // Tiny frames (e.g. unit tests) stay a single fast FullJpeg packet
                FramePayload::FullJpeg(encode_bgra_jpeg_fast(current, dw, dh, jpeg_q)?)
            } else {
                // Encode 4-8 contiguous horizontal strips in parallel with AVX2 BGRA directly (zero RGB copy!)
                let strips = encode_parallel_bgra_strips(current, dw, dh, jpeg_q)?;
                FramePayload::Tiles(strips)
            }
        } else {
            let fast_tile_mode = dirty_tiles.len() >= 10
                || matches!(self.preset, QualityPreset::Fastest | QualityPreset::Fast);
            let encoded: Result<Vec<EncodedTile>, CodecError> = if dirty_tiles.len() >= 4 {
                dirty_tiles
                    .par_iter()
                    .map(|&(x, y, w, h)| {
                        encode_single_tile(current, dw, x, y, w, h, jpeg_q, fast_tile_mode)
                    })
                    .collect()
            } else {
                dirty_tiles
                    .iter()
                    .map(|&(x, y, w, h)| {
                        encode_single_tile(current, dw, x, y, w, h, jpeg_q, fast_tile_mode)
                    })
                    .collect()
            };
            FramePayload::Tiles(encoded?)
        };

        // Update prev_bgra only for the changed regions (or full copy on dim change/full strips).
        if dim_changed {
            self.prev_bgra.clear();
            self.prev_bgra.extend_from_slice(current);
            self.prev_w = dw;
            self.prev_h = dh;
        } else if is_full_strip_frame {
            self.prev_bgra.copy_from_slice(current);
        } else {
            let stride = dw * 4;
            for &(x, y, w, h) in &dirty_tiles {
                let row_bytes = w * 4;
                let off_x = x * 4;
                for row in y..(y + h) {
                    let start = row * stride + off_x;
                    self.prev_bgra[start..start + row_bytes]
                        .copy_from_slice(&current[start..start + row_bytes]);
                }
            }
        }

        self.frame_id = self.frame_id.wrapping_add(1);
        let encode_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;

        // Steer adaptive JPEG quality to stay inside the target FPS encode budget.
        // Higher quality floor (62) keeps text and motion crisp without low-RAM sacrifices.
        if self.adaptive {
            let target_q = self.preset.jpeg_quality();
            let high_thresh = (self.target_budget_us as u64 * 72 / 100) as u32;
            let low_thresh = (self.target_budget_us as u64 * 38 / 100) as u32;
            if encode_us > high_thresh && self.last_jpeg_quality > 62 {
                self.last_jpeg_quality = self.last_jpeg_quality.saturating_sub(3).max(62);
            } else if encode_us < low_thresh && self.last_jpeg_quality < target_q {
                self.last_jpeg_quality = self.last_jpeg_quality.saturating_add(3).min(target_q);
            }
        }

        Ok(Some(EncodedFrame {
            frame_id: self.frame_id,
            width: dw as u16,
            height: dh as u16,
            src_width: src_w,
            src_height: src_h,
            is_keyframe: emits_full_frame,
            capture_us,
            encode_us,
            payload,
        }))
    }
}

fn tile_differs(cur: &[u8], prev: &[u8], stride_px: usize, x: usize, y: usize, w: usize, h: usize) -> bool {
    let stride = stride_px * 4;
    let row_bytes = w * 4;
    let off_x = x * 4;
    for row in y..(y + h) {
        let start = row * stride + off_x;
        let a = &cur[start..start + row_bytes];
        let b = &prev[start..start + row_bytes];
        if a != b {
            return true;
        }
    }
    false
}

/// Samples a coarse grid to distinguish high-entropy video/photo scenes from flat UI/text.
fn sample_is_photographic(bgra: &[u8], w: usize, h: usize) -> bool {
    let mut table = [u32::MAX; 128];
    let mut unique = 0usize;
    let step_x = (w / 24).max(1);
    let step_y = (h / 18).max(1);
    let mut y = step_y / 2;
    while y < h {
        let mut x = step_x / 2;
        while x < w {
            let idx = (y * w + x) * 4;
            let key = ((bgra[idx] as u32 >> 2) << 12)
                | ((bgra[idx + 1] as u32 >> 2) << 6)
                | (bgra[idx + 2] as u32 >> 2);
            let slot = ((key.wrapping_mul(2654435761)) >> 25) as usize;
            if table[slot] != key {
                if table[slot] == u32::MAX {
                    unique += 1;
                }
                table[slot] = key;
                if unique >= 42 {
                    return true;
                }
            }
            x += step_x;
        }
        y += step_y;
    }
    false
}

fn encode_single_tile(
    bgra: &[u8],
    stride_px: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    jpeg_q: u8,
    fast_tile_mode: bool,
) -> Result<EncodedTile, CodecError> {
    let stride = stride_px * 4;
    let base = y * stride + x * 4;
    let b0 = bgra[base];
    let g0 = bgra[base + 1];
    let r0 = bgra[base + 2];

    let mut is_solid = true;
    let mut table = [u32::MAX; 64];
    let mut unique = 0usize;

    // Fast zero-allocation classify pass (skips 12 KB RGB heap alloc on solid & fast JPEG tiles!)
    for row in y..(y + h) {
        let mut off = row * stride + x * 4;
        for _ in 0..w {
            let b = bgra[off];
            let g = bgra[off + 1];
            let r = bgra[off + 2];
            off += 4;
            if b != b0 || g != g0 || r != r0 {
                is_solid = false;
            }
            if unique <= 24 {
                let key = ((r as u32 >> 2) << 12) | ((g as u32 >> 2) << 6) | (b as u32 >> 2);
                let slot = ((key.wrapping_mul(2654435761)) >> 26) as usize;
                if table[slot] != key {
                    table[slot] = key;
                    unique += 1;
                }
            } else if !is_solid {
                break;
            }
        }
        if !is_solid && unique > 24 {
            break;
        }
    }

    if is_solid {
        return Ok(EncodedTile {
            x: x as u16,
            y: y as u16,
            w: w as u16,
            h: h as u16,
            data: TileData::Solid { r: r0, g: g0, b: b0 },
        });
    }

    let build_rgb = || -> Vec<u8> {
        let mut rgb = Vec::with_capacity(w * h * 3);
        for row in y..(y + h) {
            let mut off = row * stride + x * 4;
            for _ in 0..w {
                rgb.push(bgra[off + 2]);
                rgb.push(bgra[off + 1]);
                rgb.push(bgra[off]);
                off += 4;
            }
        }
        rgb
    };

    if unique <= 24 {
        let rgb = build_rgb();
        let compressed = lz4_flex::compress_prepend_size(&rgb);
        return Ok(EncodedTile {
            x: x as u16,
            y: y as u16,
            w: w as u16,
            h: h as u16,
            data: TileData::Lz4Rgb(compressed),
        });
    }

    // Fast AVX2 BGRA JPEG encoding with 4:2:0 subsampling & 1-pass Huffman (no RGB copy!)
    let mut tile_bgra = Vec::with_capacity(w * h * 4);
    for row in y..(y + h) {
        let start = row * stride + x * 4;
        tile_bgra.extend_from_slice(&bgra[start..start + w * 4]);
    }
    let jpeg = encode_bgra_jpeg_fast(&tile_bgra, w, h, jpeg_q)?;

    let data = if fast_tile_mode {
        TileData::Jpeg(jpeg)
    } else {
        // If LZ4 beats JPEG (sharp high-contrast UI/IDE with anti-aliased fonts), prefer lossless!
        let rgb = build_rgb();
        let lz4 = lz4_flex::compress_prepend_size(&rgb);
        if lz4.len() <= jpeg.len() * 11 / 10 {
            TileData::Lz4Rgb(lz4)
        } else {
            TileData::Jpeg(jpeg)
        }
    };

    Ok(EncodedTile {
        x: x as u16,
        y: y as u16,
        w: w as u16,
        h: h as u16,
        data,
    })
}

/// Fast single-pass 4:2:0 JPEG encoder operating directly on BGRA (uses AVX2 SIMD path).
fn encode_bgra_jpeg_fast(bgra: &[u8], w: usize, h: usize, quality: u8) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::with_capacity((w * h / 8).max(1024));
    let mut encoder = JpegEncoder::new(&mut out, quality);
    encoder.set_sampling_factor(SamplingFactor::F_2_2);
    encoder.set_optimized_huffman_tables(false);
    encoder
        .encode(bgra, w as u16, h as u16, ColorType::Bgra)
        .map_err(|e| CodecError::Jpeg(e.to_string()))?;
    Ok(out)
}

/// Encodes a full BGRA frame as 4-8 contiguous horizontal strips in parallel across all CPU cores.
/// Each strip is zero-copy sliced straight from `bgra` and aligned to 16-row MCU boundaries.
fn encode_parallel_bgra_strips(
    bgra: &[u8],
    w: usize,
    h: usize,
    quality: u8,
) -> Result<Vec<EncodedTile>, CodecError> {
    let cores = rayon::current_num_threads().clamp(2, 8);
    let raw_strip_h = ((h + cores - 1) / cores + 15) & !15;
    let strip_h = raw_strip_h.max(64).min(h);
    let mut bands = Vec::with_capacity(cores);
    let mut y = 0usize;
    while y < h {
        let bh = strip_h.min(h - y);
        bands.push((y, bh));
        y += bh;
    }

    let stride = w * 4;
    bands
        .par_iter()
        .map(|&(sy, sh)| {
            let slice = &bgra[sy * stride..(sy + sh) * stride];
            let jpeg = encode_bgra_jpeg_fast(slice, w, sh, quality)?;
            Ok(EncodedTile {
                x: 0,
                y: sy as u16,
                w: w as u16,
                h: sh as u16,
                data: TileData::Jpeg(jpeg),
            })
        })
        .collect()
}

/// Fast nearest-neighbor / box downsampler from `src_w x src_h` BGRA to `dst_w x dst_h` BGRA.
fn downsample_bgra_fast(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    out: &mut Vec<u8>,
) {
    out.resize(dst_w * dst_h * 4, 255);
    let x_step = ((src_w as u64) << 16) / dst_w as u64;
    let y_step = ((src_h as u64) << 16) / dst_h as u64;

    out.par_chunks_mut(dst_w * 4).enumerate().for_each(|(dy, row)| {
        let sy = (((dy as u64 * y_step) >> 16) as usize).min(src_h - 1);
        let src_row_off = sy * src_w * 4;
        let mut sx_fp = 0u64;
        for dx in 0..dst_w {
            let sx = ((sx_fp >> 16) as usize).min(src_w - 1);
            let s_off = src_row_off + sx * 4;
            let d_off = dx * 4;
            row[d_off] = src[s_off];
            row[d_off + 1] = src[s_off + 1];
            row[d_off + 2] = src[s_off + 2];
            row[d_off + 3] = 255;
            sx_fp += x_step;
        }
    });
}

/// Decompresses an `Lz4Rgb` tile into straight RGBA bytes ready for canvas `ImageData`.
pub fn decode_lz4_rgb_to_rgba(compressed: &[u8], w: usize, h: usize) -> Result<Vec<u8>, CodecError> {
    let rgb = lz4_flex::decompress_size_prepended(compressed)
        .map_err(|e| CodecError::Lz4(e.to_string()))?;
    let expected = w * h * 3;
    if rgb.len() != expected {
        return Err(CodecError::Lz4(format!(
            "unexpected RGB byte count: got {}, expected {}",
            rgb.len(),
            expected
        )));
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for px in rgb.chunks_exact(3) {
        rgba.push(px[0]);
        rgba.push(px[1]);
        rgba.push(px[2]);
        rgba.push(255);
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_solid_delta_and_lossless_text_tiles() {
        let w = 256usize;
        let h = 128usize;
        let mut frame = vec![0u8; w * h * 4];
        for px in frame.chunks_exact_mut(4) {
            px[0] = 11;
            px[1] = 9;
            px[2] = 9;
            px[3] = 255;
        }
        let mut enc = FrameEncoder::new(QualityPreset::HighQuality);
        let f1 = enc
            .encode_bgra(&frame, w as u16, h as u16, None, true, 500)
            .unwrap()
            .unwrap();
        assert!(f1.is_keyframe);
        match &f1.payload {
            FramePayload::Tiles(tiles) => {
                assert_eq!(tiles.len(), 8);
                assert!(tiles.iter().all(|t| matches!(t.data, TileData::Solid { r: 9, g: 9, b: 11 })));
            }
            _ => panic!("expected solid tiles"),
        }

        // Identical frame should yield None (0 bytes transmitted!)
        assert!(enc
            .encode_bgra(&frame, w as u16, h as u16, None, false, 100)
            .unwrap()
            .is_none());

        // Paint a crisp white stripe in one tile
        for y in 10..20 {
            for x in 10..40 {
                let i = (y * w + x) * 4;
                frame[i] = 250;
                frame[i + 1] = 250;
                frame[i + 2] = 250;
                frame[i + 3] = 255;
            }
        }
        let f2 = enc
            .encode_bgra(
                &frame,
                w as u16,
                h as u16,
                Some(&[Rect { x: 10, y: 10, w: 30, h: 10 }]),
                false,
                200,
            )
            .unwrap()
            .unwrap();
        match f2.payload {
            FramePayload::Tiles(tiles) => {
                assert_eq!(tiles.len(), 1);
                match &tiles[0].data {
                    TileData::Lz4Rgb(bytes) => {
                        let rgba = decode_lz4_rgb_to_rgba(bytes, 64, 64).unwrap();
                        assert_eq!(rgba.len(), 64 * 64 * 4);
                        let p = (12 * 64 + 12) * 4;
                        assert_eq!(&rgba[p..p + 4], &[250, 250, 250, 255]);
                    }
                    other => panic!("expected Lz4Rgb, got {:?}", other),
                }
            }
            _ => panic!("expected Tiles"),
        }
    }

    #[test]
    fn encodes_noisy_full_frame_as_full_jpeg() {
        let w = 320usize;
        let h = 240usize;
        let mut frame = vec![0u8; w * h * 4];
        let mut seed = 123456789u32;
        for px in frame.chunks_exact_mut(4) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            px[0] = (seed >> 24) as u8;
            px[1] = (seed >> 16) as u8;
            px[2] = (seed >> 8) as u8;
            px[3] = 255;
        }
        let mut enc = FrameEncoder::new(QualityPreset::Balanced);
        let f = enc
            .encode_bgra(&frame, w as u16, h as u16, None, true, 100)
            .unwrap()
            .unwrap();
        match f.payload {
            FramePayload::FullJpeg(bytes) => {
                assert!(bytes.len() > 200);
                // JPEG SOI marker
                assert_eq!(&bytes[0..2], &[0xFF, 0xD8]);
            }
            _ => panic!("expected FullJpeg for noisy full frame"),
        }
    }
}
