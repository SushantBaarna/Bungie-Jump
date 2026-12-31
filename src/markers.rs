//! Each marker has its own small, nonactivating layered HWND. The system
//! composites the BGRA bitmap directly, independently of OpenGL transparency.
use crate::overlay::OverlayState;
use std::{cell::RefCell, mem::size_of, sync::OnceLock};
use windows::{
    core::w,
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
};

const CURSOR_PNG: &[u8] = include_bytes!("../assets/agent-cursor.png");
const CURSOR_WIDTH: i32 = 48;
const CURSOR_HEIGHT: i32 = 52;
const CURSOR_HOTSPOT_X: i32 = 11;
const CURSOR_HOTSPOT_Y: i32 = 8;

struct CursorSprite {
    normal: Vec<u32>,
    pre_glide: Vec<u32>,
}

fn pack_premul_bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let a32 = a as u32;
    let pr = (r as u32 * a32 + 127) / 255;
    let pg = (g as u32 * a32 + 127) / 255;
    let pb = (b as u32 * a32 + 127) / 255;
    (a32 << 24) | (pr << 16) | (pg << 8) | pb
}

fn cursor_sprite() -> &'static CursorSprite {
    static SPRITE: OnceLock<CursorSprite> = OnceLock::new();
    SPRITE.get_or_init(|| {
        let img = image::load_from_memory_with_format(CURSOR_PNG, image::ImageFormat::Png)
            .expect("embedded agent cursor PNG")
            .to_rgba8();
        debug_assert_eq!(img.dimensions(), (CURSOR_WIDTH as u32, CURSOR_HEIGHT as u32));
        let mut normal = Vec::with_capacity((CURSOR_WIDTH * CURSOR_HEIGHT) as usize);
        let mut pre_glide = Vec::with_capacity((CURSOR_WIDTH * CURSOR_HEIGHT) as usize);
        for px in img.pixels() {
            let [r, g, b, a] = px.0;
            normal.push(pack_premul_bgra(r, g, b, a));
            // Speculative pre-glide uses a slightly translucent icy-cyan shimmer.
            let pg_a = ((a as u32 * 218 + 127) / 255) as u8;
            let pg_r = ((r as u32 * 4 + 56) / 5) as u8;
            let pg_g = ((g as u32 * 4 + 189) / 5) as u8;
            let pg_b = ((b as u32 * 4 + 248) / 5) as u8;
            pre_glide.push(pack_premul_bgra(pg_r, pg_g, pg_b, pg_a));
        }
        CursorSprite { normal, pre_glide }
    })
}

#[derive(Clone, PartialEq, Debug)]
enum Shape {
    Arrow(bool),
    Label(String),
    Corner(bool, bool),
}
impl Shape {
    fn size(&self) -> (i32, i32) {
        match self {
            Self::Arrow(_) => (CURSOR_WIDTH, CURSOR_HEIGHT),
            Self::Label(s) => ((s.chars().count() as i32 * 9 + 22).clamp(40, 246), 24),
            Self::Corner(..) => (16, 16),
        }
    }
    fn pixel(&self, x: i32, y: i32) -> u32 {
        match self {
            Self::Arrow(pre) => {
                if !(0..CURSOR_WIDTH).contains(&x) || !(0..CURSOR_HEIGHT).contains(&y) {
                    return 0;
                }
                let sprite = cursor_sprite();
                let idx = (y * CURSOR_WIDTH + x) as usize;
                if *pre {
                    sprite.pre_glide[idx]
                } else {
                    sprite.normal[idx]
                }
            }
            Self::Corner(right, bottom) => {
                if (if *right { x > 12 } else { x < 3 }) || (if *bottom { y > 12 } else { y < 3 }) {
                    0xff38bdf8
                } else {
                    0
                }
            }
            Self::Label(_) => {
                let (w, h) = self.size();
                if x < 3 {
                    0xff34d399
                } else if y == 0 || y == h - 1 || x == w - 1 {
                    0xff28354b
                } else {
                    0xff111622
                }
            }
        }
    }
}
struct Marker {
    hwnd: HWND,
    shape: Shape,
    pos: POINT,
}
impl Drop for Marker {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
impl Marker {
    unsafe fn new(shape: Shape, pos: POINT) -> Option<Self> {
        let (width, height) = shape.size();
        if width > 246 || height > 64 {
            return None;
        }
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            w!("STATIC"),
            w!("BJ marker"),
            WS_POPUP,
            pos.x,
            pos.y,
            width,
            height,
            None,
            None,
            None,
            None,
        );
        if hwnd.0 == 0 {
            return None;
        }
        let marker = Self { hwnd, shape, pos };
        let dc = CreateCompatibleDC(None);
        if dc.0 == 0 {
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old = SelectObject(dc, bitmap);
        let len = (width * height) as usize;
        for (i, p) in std::slice::from_raw_parts_mut(bits.cast::<u32>(), len)
            .iter_mut()
            .enumerate()
        {
            *p = marker.shape.pixel(i as i32 % width, i as i32 / width);
        }
        if let Shape::Label(text) = &marker.shape {
            let font = CreateFontW(
                -13,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                1,
                0,
                0,
                4,
                32,
                w!("Segoe UI"),
            );
            let old_font = if font.0 != 0 {
                Some(SelectObject(dc, font))
            } else {
                None
            };
            let mut text: Vec<u16> = text.encode_utf16().collect();
            let mut rect = RECT {
                left: 10,
                top: 0,
                right: width - 6,
                bottom: height,
            };
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00f9f5f1));
            DrawTextW(
                dc,
                &mut text,
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let _ = GdiFlush();
            if let Some(prev) = old_font {
                SelectObject(dc, prev);
                let _ = DeleteObject(font);
            }
            for p in std::slice::from_raw_parts_mut(bits.cast::<u32>(), len) {
                *p |= 0xff000000
            }
        }
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let blend = BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 1,
        };
        let ok = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&pos),
            Some(&size),
            dc,
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok();
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(dc);
        if !ok {
            return None;
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Some(marker)
    }
}
thread_local! {static WINDOWS:RefCell<Vec<Marker>>=const{RefCell::new(Vec::new())};}
pub fn render(state: &OverlayState, enabled: bool) {
    WINDOWS.with(|pool| {
        let mut windows = pool.borrow_mut();
        if !enabled || !state.has_visuals() {
            windows.clear();
            return;
        }
        let screen = crate::vision::virtual_screen_rect();
        let mut count = 0;
        let mut draw = |mut x: i32, mut y: i32, shape: Shape| {
            let (w, h) = shape.size();
            if matches!(shape, Shape::Label(_)) {
                x = x.clamp(screen.left, (screen.right - w).max(screen.left));
                y = y.clamp(screen.top, (screen.bottom - h).max(screen.top));
            }
            let pos = POINT { x, y };
            if let Some(m) = windows.get_mut(count).filter(|m| m.shape == shape) {
                if m.pos != pos {
                    unsafe {
                        let _ = SetWindowPos(
                            m.hwnd,
                            HWND_TOPMOST,
                            x,
                            y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                    m.pos = pos;
                }
            } else if let Some(m) = unsafe { Marker::new(shape, pos) } {
                if count < windows.len() {
                    windows[count] = m
                } else {
                    windows.push(m)
                }
            } else {
                return;
            }
            count += 1;
        };
        if let Some(c) = &state.cursor {
            let (x, y) = (c.cur_x.round() as i32, c.cur_y.round() as i32);
            draw(
                x - CURSOR_HOTSPOT_X,
                y - CURSOR_HOTSPOT_Y,
                Shape::Arrow(c.pre_glide),
            );
            let tag = Shape::Label(format!(
                "BJ  {}",
                c.caption.chars().take(24).collect::<String>()
            ));
            let w = tag.size().0;
            draw(
                if x + w + 32 > screen.right {
                    x - w - 14
                } else {
                    x + 28
                },
                if y + 60 > screen.bottom {
                    y - 36
                } else {
                    y + 30
                },
                tag,
            );
        }
        for a in &state.annotations {
            for right in [false, true] {
                for bottom in [false, true] {
                    draw(
                        if right {
                            a.rect.right - 12
                        } else {
                            a.rect.left - 4
                        },
                        if bottom {
                            a.rect.bottom - 12
                        } else {
                            a.rect.top - 4
                        },
                        Shape::Corner(right, bottom),
                    );
                }
            }
            draw(
                a.rect.left,
                a.rect.top - 30,
                Shape::Label(if a.hint.is_empty() {
                    a.label.clone()
                } else {
                    a.hint.clone()
                }),
            );
        }
        for n in state.numbers.iter().take(48) {
            draw(
                n.rect.left,
                n.rect.top,
                Shape::Label(format!("#{}", n.index)),
            )
        }
        windows.truncate(count);
    });
}
/// Exercise real Windows composition and positioning in --check-overlay.
pub fn verify_preview() {
    WINDOWS.with(|pool| {
        let markers = pool.borrow();
        assert_eq!(markers.len(), 2, "Pointer or caption failed to render");
        for marker in markers.iter() {
            unsafe {
                let mut rect = RECT::default();
                GetWindowRect(marker.hwnd, &mut rect).expect("Marker bounds unavailable");
                assert!(IsWindowVisible(marker.hwnd).as_bool());
                assert_eq!(
                    (rect.right - rect.left, rect.bottom - rect.top),
                    marker.shape.size()
                );
                assert_eq!((rect.left, rect.top), (marker.pos.x, marker.pos.y));
                let style = GetWindowLongW(marker.hwnd, GWL_EXSTYLE) as u32;
                for flag in [WS_EX_NOACTIVATE, WS_EX_LAYERED, WS_EX_TRANSPARENT] {
                    assert_ne!(style & flag.0, 0);
                }
            }
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_transparent() {
        for shape in [
            Shape::Arrow(false),
            Shape::Arrow(true),
            Shape::Label("x".repeat(1000)),
            Shape::Corner(true, false),
        ] {
            let (w, h) = shape.size();
            assert!(w <= 246 && h <= 64);
        }
        assert_eq!(Shape::Arrow(false).pixel(0, 0), 0);
        assert_eq!(
            Shape::Arrow(false).pixel(CURSOR_WIDTH - 1, CURSOR_HEIGHT - 1),
            0
        );
        let tip = Shape::Arrow(false).pixel(CURSOR_HOTSPOT_X, CURSOR_HOTSPOT_Y);
        assert_eq!(tip >> 24, 0xff);
        let pre = Shape::Arrow(true).pixel(CURSOR_HOTSPOT_X, CURSOR_HOTSPOT_Y);
        let alpha = pre >> 24;
        assert!(alpha > 180 && alpha < 255);
        assert!(((pre >> 16) & 0xff) <= alpha);
        assert!(((pre >> 8) & 0xff) <= alpha);
        assert!((pre & 0xff) <= alpha);
    }
}
