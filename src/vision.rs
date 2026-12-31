use crate::controls::Rect;
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageEncoder, RgbImage};
use std::time::Instant;

pub const CV_W: usize = 96;
pub const CV_H: usize = 54;
pub const TILE_COLS: usize = 8;
pub const TILE_ROWS: usize = 6;
pub const TOTAL_TILES: usize = TILE_COLS * TILE_ROWS; // 48 tiles

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "user32")]
extern "system" {
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetWindowRect(hwnd: isize, rect: *mut WinRect) -> i32;
    fn GetForegroundWindow() -> isize;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateCompatibleBitmap(hdc: isize, cx: i32, cy: i32) -> isize;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn BitBlt(
        dst: isize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        src: isize,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
    fn GetDIBits(
        hdc: isize,
        hbm: isize,
        start: u32,
        lines: u32,
        bits: *mut u8,
        bmi: *mut BitmapInfoHeader,
        usage: u32,
    ) -> i32;
    fn DeleteObject(obj: isize) -> i32;
    fn DeleteDC(hdc: isize) -> i32;
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SomCandidate {
    pub index: usize,
    pub element_id: String,
    pub name: String,
    pub role: String,
    pub rect: Rect,
}

impl SomCandidate {
    #[allow(dead_code)]
    pub fn center(&self) -> (i32, i32) {
        self.rect.center()
    }
}

/// Pure-Rust 96x54 luma + Sobel-edge frame (~10 KB).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct LumaFrame {
    pub hwnd: isize,
    pub bounds: Rect,
    pub luma: Vec<u8>,
    pub edges: Vec<u8>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameDelta {
    pub global_mad: f32,
    pub edge_mad: f32,
    pub changed_tiles: usize,
    pub dirty_mask: u64,
    pub max_tile_mad: f32,
    pub window_switched: bool,
}

impl FrameDelta {
    pub fn is_visual_change(&self) -> bool {
        self.window_switched
            || self.changed_tiles >= 2
            || self.global_mad >= 3.2
            || self.edge_mad >= 4.0
            || self.max_tile_mad >= 14.0
    }

    pub fn is_settled(&self) -> bool {
        !self.window_switched
            && self.changed_tiles == 0
            && self.global_mad < 1.8
            && self.edge_mad < 2.2
    }

    pub fn summary_tag(&self) -> String {
        if self.is_visual_change() {
            let sw = if self.window_switched { ", window switched" } else { "" };
            format!(
                "[CV: screen changed ({}/{} tiles{}, mad={:.1})]",
                self.changed_tiles, TOTAL_TILES, sw, self.global_mad
            )
        } else {
            format!("[CV: unchanged (mad={:.1})]", self.global_mad)
        }
    }
}

impl LumaFrame {
    pub fn from_bgra(hwnd: isize, bounds: Rect, bgra: &[u8], w: usize, h: usize) -> Self {
        let mut luma = vec![0u8; CV_W * CV_H];
        for y in 0..CV_H {
            let sy = (y * h / CV_H).min(h.saturating_sub(1));
            for x in 0..CV_W {
                let sx = (x * w / CV_W).min(w.saturating_sub(1));
                let idx = (sy * w + sx) * 4;
                if idx + 2 < bgra.len() {
                    let b = bgra[idx] as u32;
                    let g = bgra[idx + 1] as u32;
                    let r = bgra[idx + 2] as u32;
                    luma[y * CV_W + x] = ((r * 77 + g * 150 + b * 29) >> 8) as u8;
                }
            }
        }
        let mut edges = vec![0u8; CV_W * CV_H];
        for y in 1..(CV_H - 1) {
            for x in 1..(CV_W - 1) {
                let p = |xx: usize, yy: usize| luma[yy * CV_W + xx] as i32;
                let gx = -p(x - 1, y - 1) + p(x + 1, y - 1)
                    - 2 * p(x - 1, y)
                    + 2 * p(x + 1, y)
                    - p(x - 1, y + 1)
                    + p(x + 1, y + 1);
                let gy = -p(x - 1, y - 1) - 2 * p(x, y - 1) - p(x + 1, y - 1)
                    + p(x - 1, y + 1)
                    + 2 * p(x, y + 1)
                    + p(x + 1, y + 1);
                edges[y * CV_W + x] = ((gx.abs() + gy.abs()) >> 2).min(255) as u8;
            }
        }
        Self {
            hwnd,
            bounds,
            luma,
            edges,
        }
    }

    pub fn diff(&self, next: &LumaFrame) -> FrameDelta {
        let window_switched = self.hwnd != 0 && next.hwnd != 0 && self.hwnd != next.hwnd;
        let mut total_luma = 0u64;
        let mut total_edge = 0u64;
        let mut changed_tiles = 0usize;
        let mut dirty_mask = 0u64;
        let mut max_tile_mad = 0.0f32;

        let tw = CV_W / TILE_COLS; // 12
        let th = CV_H / TILE_ROWS; // 9
        let tile_px = (tw * th) as f32;

        for row in 0..TILE_ROWS {
            for col in 0..TILE_COLS {
                let mut t_luma = 0u32;
                let mut t_edge = 0u32;
                for y in (row * th)..((row + 1) * th) {
                    let base = y * CV_W;
                    for x in (col * tw)..((col + 1) * tw) {
                        let dl = (self.luma[base + x] as i32 - next.luma[base + x] as i32).unsigned_abs();
                        let de = (self.edges[base + x] as i32 - next.edges[base + x] as i32).unsigned_abs();
                        t_luma += dl;
                        t_edge += de;
                    }
                }
                total_luma += t_luma as u64;
                total_edge += t_edge as u64;
                let mad = t_luma as f32 / tile_px;
                let emad = t_edge as f32 / tile_px;
                if mad > max_tile_mad {
                    max_tile_mad = mad;
                }
                if mad >= 6.5 || emad >= 8.0 {
                    changed_tiles += 1;
                    dirty_mask |= 1u64 << (row * TILE_COLS + col);
                }
            }
        }
        let n = (CV_W * CV_H) as f32;
        FrameDelta {
            global_mad: total_luma as f32 / n,
            edge_mad: total_edge as f32 / n,
            changed_tiles,
            dirty_mask,
            max_tile_mad,
            window_switched,
        }
    }
}

#[allow(dead_code)]
pub struct CapturedShot {
    pub data_url: String,
    pub orig_rect: Rect,
    pub img_w: u32,
    pub img_h: u32,
    pub hash: u64,
    pub elapsed_ms: u128,
    pub bytes: usize,
    pub luma: LumaFrame,
}

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn virtual_screen_rect()->Rect{
    unsafe{
        let left=GetSystemMetrics(76);let top=GetSystemMetrics(77);
        Rect{left,top,right:left+GetSystemMetrics(78).max(1),bottom:top+GetSystemMetrics(79).max(1)}
    }
}
pub fn primary_screen_rect() -> Rect {
    unsafe {
        let w = GetSystemMetrics(0).max(1);
        let h = GetSystemMetrics(1).max(1);
        Rect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        }
    }
}

fn capture_region_bgra(hwnd: Option<isize>) -> Result<(isize, Rect, Vec<u8>, usize, usize)> {
    unsafe {
        let screen = primary_screen_rect();
        let fg = hwnd.unwrap_or_else(|| GetForegroundWindow());
        let mut rect = screen;
        if fg != 0 {
            let mut wr = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(fg, &mut wr) != 0 {
                let l = wr.left.max(screen.left);
                let t = wr.top.max(screen.top);
                let r = wr.right.min(screen.right);
                let b = wr.bottom.min(screen.bottom);
                if (r - l) >= 80 && (b - t) >= 80 {
                    rect = Rect { left: l, top: t, right: r, bottom: b };
                }
            }
        }
        let w = rect.width().max(1);
        let h = rect.height().max(1);

        let hdc_screen = GetDC(0);
        ensure!(hdc_screen != 0, "GetDC(0) failed");
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
        if hdc_mem == 0 || hbm == 0 {
            if hbm != 0 { DeleteObject(hbm); }
            if hdc_mem != 0 { DeleteDC(hdc_mem); }
            ReleaseDC(0, hdc_screen);
            anyhow::bail!("Failed to create GDI capture buffer");
        }
        let old = SelectObject(hdc_mem, hbm);
        const SRCCOPY: u32 = 0x00CC0020;
        let ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, rect.left, rect.top, SRCCOPY);
        let mut bmi = BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: w,
            bi_height: -h, // top-down DIB
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: 0,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        };
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        if ok != 0 {
            GetDIBits(hdc_mem, hbm, 0, h as u32, bgra.as_mut_ptr(), &mut bmi, 0);
        }
        SelectObject(hdc_mem, old);
        DeleteObject(hbm);
        DeleteDC(hdc_mem);
        ReleaseDC(0, hdc_screen);
        ensure!(ok != 0, "BitBlt failed");
        Ok((fg, rect, bgra, w as usize, h as usize))
    }
}

pub fn capture_cv_frame(hwnd: Option<isize>) -> Result<LumaFrame> {
    let (fg, rect, bgra, w, h) = capture_region_bgra(hwnd)?;
    Ok(LumaFrame::from_bgra(fg, rect, &bgra, w, h))
}

/// Captures a downscaled PNG screenshot (480p/360p) and optionally stamps `#1..#48` Set-of-Mark badges.
pub fn capture_screenshot_png(
    hwnd: Option<isize>,
    max_width: u32,
    som_candidates: &[SomCandidate],
) -> Result<CapturedShot> {
    let started = Instant::now();
    let (fg, rect, bgra, w, h) = capture_region_bgra(hwnd)?;
    let luma = LumaFrame::from_bgra(fg, rect, &bgra, w, h);

    let scale = if (w as u32) > max_width {
        max_width as f32 / w as f32
    } else {
        1.0
    };
    let out_w = ((w as f32 * scale).round() as u32).max(1);
    let out_h = ((h as f32 * scale).round() as u32).max(1);
    let mut rgb = RgbImage::new(out_w, out_h);

    for y in 0..out_h {
        let sy = ((y as usize) * h / out_h as usize).min(h - 1);
        for x in 0..out_w {
            let sx = ((x as usize) * w / out_w as usize).min(w - 1);
            let idx = (sy * w + sx) * 4;
            rgb.put_pixel(x, y, image::Rgb([bgra[idx + 2], bgra[idx + 1], bgra[idx]]));
        }
    }

    if !som_candidates.is_empty() {
        stamp_som_rgb(&mut rgb, rect, som_candidates);
    }

    let mut png_bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png_bytes).write_image(
        rgb.as_raw(),
        out_w,
        out_h,
        image::ExtendedColorType::Rgb8,
    )?;
    let hash = fnv1a_64(&png_bytes);
    let bytes = png_bytes.len();
    let data_url = format!("data:image/png;base64,{}", STANDARD.encode(&png_bytes));
    Ok(CapturedShot {
        data_url,
        orig_rect: rect,
        img_w: out_w,
        img_h: out_h,
        hash,
        elapsed_ms: started.elapsed().as_millis(),
        bytes,
        luma,
    })
}

const DIGITS_3X5: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111], // 0
    [0b010, 0b110, 0b010, 0b010, 0b111], // 1
    [0b111, 0b001, 0b111, 0b100, 0b111], // 2
    [0b111, 0b001, 0b111, 0b001, 0b111], // 3
    [0b101, 0b101, 0b111, 0b001, 0b001], // 4
    [0b111, 0b100, 0b111, 0b001, 0b111], // 5
    [0b111, 0b100, 0b111, 0b101, 0b111], // 6
    [0b111, 0b001, 0b001, 0b010, 0b010], // 7
    [0b111, 0b101, 0b111, 0b101, 0b111], // 8
    [0b111, 0b101, 0b111, 0b001, 0b111], // 9
];

fn stamp_som_rgb(img: &mut RgbImage, orig: Rect, candidates: &[SomCandidate]) {
    let (iw, ih) = img.dimensions();
    let sx = iw as f32 / orig.width().max(1) as f32;
    let sy = ih as f32 / orig.height().max(1) as f32;

    for c in candidates.iter().take(48) {
        let rx = ((c.rect.left - orig.left) as f32 * sx).round() as i32;
        let ry = ((c.rect.top - orig.top) as f32 * sy).round() as i32;
        let rw = (c.rect.width().max(1) as f32 * sx).round() as i32;
        let rh = (c.rect.height().max(1) as f32 * sy).round() as i32;
        if rx + rw < 0 || ry + rh < 0 || rx >= iw as i32 || ry >= ih as i32 {
            continue;
        }
        // Amber target outline
        stroke_rect(img, rx, ry, rx + rw, ry + rh, [245, 158, 11]);
        // Dark pill + yellow border
        let digits = c.index.to_string();
        let pw = (digits.len() as i32) * 5 + 6;
        let ph = 11;
        let bx = rx.clamp(1, (iw as i32 - pw - 2).max(1));
        let by = ry.clamp(1, (ih as i32 - ph - 2).max(1));
        fill_rect(img, bx, by, bx + pw, by + ph, [15, 23, 42]);
        stroke_rect(img, bx, by, bx + pw, by + ph, [250, 204, 21]);
        // White bitmap digits
        for (di, ch) in digits.bytes().enumerate() {
            if let Some(d) = (ch as char).to_digit(10) {
                let glyph = DIGITS_3X5[d as usize];
                let gx = bx + 3 + (di as i32) * 5;
                let gy = by + 3;
                for (row, bits) in glyph.iter().enumerate() {
                    for col in 0..3 {
                        if (bits & (1 << (2 - col))) != 0 {
                            let px = gx + col;
                            let py = gy + row as i32;
                            if px >= 0 && py >= 0 && (px as u32) < iw && (py as u32) < ih {
                                img.put_pixel(px as u32, py as u32, image::Rgb([255, 255, 255]));
                            }
                        }
                    }
                }
            }
        }
    }
}

fn fill_rect(img: &mut RgbImage, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 3]) {
    let (w, h) = img.dimensions();
    for y in y0.max(0)..=y1.min(h as i32 - 1) {
        for x in x0.max(0)..=x1.min(w as i32 - 1) {
            img.put_pixel(x as u32, y as u32, image::Rgb(c));
        }
    }
}

fn stroke_rect(img: &mut RgbImage, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 3]) {
    let (w, h) = img.dimensions();
    let lx = x0.clamp(0, w as i32 - 1);
    let rx = x1.clamp(0, w as i32 - 1);
    let ty = y0.clamp(0, h as i32 - 1);
    let by = y1.clamp(0, h as i32 - 1);
    for x in lx..=rx {
        img.put_pixel(x as u32, ty as u32, image::Rgb(c));
        img.put_pixel(x as u32, by as u32, image::Rgb(c));
    }
    for y in ty..=by {
        img.put_pixel(lx as u32, y as u32, image::Rgb(c));
        img.put_pixel(rx as u32, y as u32, image::Rgb(c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forty_eight_tile_luma_diff_detects_change_and_settle() {
        let r = Rect { left: 0, top: 0, right: 960, bottom: 540 };
        let f1 = LumaFrame {
            hwnd: 1,
            bounds: r,
            luma: vec![100; CV_W * CV_H],
            edges: vec![0; CV_W * CV_H],
        };
        let mut f2 = f1.clone();
        assert!(!f1.diff(&f2).is_visual_change());
        assert!(f1.diff(&f2).is_settled());
        // Modify 3 tiles cleanly
        for y in 0..18 {
            for x in 0..24 {
                f2.luma[y * CV_W + x] = 220;
            }
        }
        let d = f1.diff(&f2);
        assert!(d.is_visual_change());
        assert!(d.changed_tiles >= 2);
    }
}
