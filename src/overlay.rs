use crate::controls::Rect;
use crate::theme::{self, Icon};
use crate::vision::{primary_screen_rect, SomCandidate};
use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Sense, Stroke, Vec2};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Activity {
    #[default]
    Idle,
    Listening,
    Reading,
    Thinking,
    Acting,
    Watching,
    Verifying,
}

impl Activity {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "READY",
            Self::Listening => "LISTENING",
            Self::Reading => "READING",
            Self::Thinking => "THINKING",
            Self::Acting => "ACTING",
            Self::Watching => "WATCHING",
            Self::Verifying => "VERIFYING",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Idle => "Ready",
            Self::Listening => "Listening",
            Self::Reading => "Reading",
            Self::Thinking => "Thinking",
            Self::Acting => "Acting",
            Self::Watching => "Watching",
            Self::Verifying => "Verifying",
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Idle => theme::TEXT_SECONDARY,
            Self::Listening => theme::ACCENT,
            Self::Reading => Color32::from_rgb(84, 85, 198),
            Self::Thinking => theme::PURPLE,
            Self::Acting => theme::SUCCESS,
            Self::Watching => theme::WARNING,
            Self::Verifying => Color32::from_rgb(7, 123, 119),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentCursor {
    pub from_x: f32,
    pub from_y: f32,
    pub started: Instant,
    pub target_x: f32,
    pub target_y: f32,
    pub cur_x: f32,
    pub cur_y: f32,
    pub caption: String,
    pub pre_glide: bool,
    pub updated_at: Instant,
}

#[derive(Debug, Clone)]
pub struct ScreenAnnotation {
    pub rect: Rect,
    pub label: String,
    pub hint: String,
    pub created_at: Instant,
}

#[derive(Default)]
pub struct OverlayState {
    pub cursor: Option<AgentCursor>,
    pub annotations: Vec<ScreenAnnotation>,
    pub numbers: Vec<SomCandidate>,
}

impl OverlayState {
    pub fn set_cursor(&mut self, x: i32, y: i32, caption: impl Into<String>, pre_glide: bool) {
        let (tx, ty) = (x as f32, y as f32);
        let (cx, cy) = self
            .cursor
            .as_ref()
            .map(|c| (c.cur_x, c.cur_y))
            .unwrap_or_else(|| {
                let (x, y) = crate::desktop::cursor_pos();
                (x as f32, y as f32)
            });
        if let Some(c) = &mut self.cursor {
            if c.target_x == tx && c.target_y == ty {
                c.caption = caption.into();
                c.pre_glide = pre_glide;
                c.updated_at = Instant::now();
                return;
            }
        }
        self.cursor = Some(AgentCursor {
            from_x: cx,
            from_y: cy,
            started: Instant::now(),
            target_x: tx,
            target_y: ty,
            cur_x: cx,
            cur_y: cy,
            caption: caption.into(),
            pre_glide,
            updated_at: Instant::now(),
        });
    }

    pub fn preview_pointer(&mut self) {
        let screen = primary_screen_rect();
        let x = screen.width() / 2;
        let y = screen.height() / 2;
        self.cursor = None;

        self.set_cursor(x, y, "Secondary cursor", false);
    }

    pub fn add_annotation(
        &mut self,
        rect: Rect,
        label: impl Into<String>,
        hint: impl Into<String>,
    ) {
        self.annotations.clear();
        self.annotations.push(ScreenAnnotation {
            rect,
            label: label.into(),
            hint: hint.into(),
            created_at: Instant::now(),
        });
    }

    pub fn set_numbers(&mut self, candidates: Vec<SomCandidate>) {
        self.numbers = candidates;
    }

    pub fn clear(&mut self) {
        self.cursor = None;
        self.annotations.clear();
        self.numbers.clear();
    }

    pub fn prune_expired(&mut self) {
        if let Some(c) = &self.cursor {
            if c.updated_at.elapsed() > Duration::from_secs(4) {
                self.cursor = None;
            }
        }
        self.annotations
            .retain(|a| a.created_at.elapsed() < Duration::from_secs(12));
    }

    pub fn has_visuals(&self) -> bool {
        self.cursor.is_some() || !self.annotations.is_empty() || !self.numbers.is_empty()
    }
}

/// Small independent native windows only. No screen-sized GL surface.
pub fn render_desktop_overlay(ctx: &egui::Context, state: &mut OverlayState, enabled: bool) {
    state.prune_expired();
    if enabled {
        if let Some(c) = &mut state.cursor {
            let t = (c.started.elapsed().as_secs_f32() / 0.32).min(1.);
            let k = t * t * (3. - 2. * t);
            c.cur_x = c.from_x + (c.target_x - c.from_x) * k;
            c.cur_y = c.from_y + (c.target_y - c.from_y) * k;
            if t < 1. {
                ctx.request_repaint_after(Duration::from_millis(15));
            }
        }
    }
    crate::markers::render(state, enabled);
}

// The child OpenGL surface can be opaque on Windows even when alpha is requested.
// Clip the actual HWND so the desktop also receives clicks outside the curve.
mod pill {
    use std::cell::Cell;
    use windows::{
        core::{w, PCWSTR},
        Win32::{
            Foundation::{HWND, RECT},
            Graphics::Gdi::*,
            UI::WindowsAndMessaging::*,
        },
    };
    thread_local! {static LAST:Cell<(isize,i32,i32,i32)>=const{Cell::new((0,0,0,0))};}

    fn own_window() -> Option<HWND> {
        unsafe {
            let mut hwnd = HWND::default();
            loop {
                hwnd = FindWindowExW(
                    HWND::default(),
                    hwnd,
                    PCWSTR::null(),
                    w!("Bungie Jump Command Bar"),
                );
                if hwnd.0 == 0 {
                    return None;
                }
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == std::process::id() {
                    return Some(hwnd);
                }
            }
        }
    }

    pub fn shape(radius: u8, scale: f32) {
        let Some(hwnd) = own_window() else { return };
        unsafe {
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return;
            }
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            if w < 2 || h < 2 {
                return;
            }
            let diameter = ((2. * radius as f32 * scale).round() as i32).min(h).min(w);
            let key = (hwnd.0, w, h, diameter);
            if LAST.get() == key && GetWindowRgnBox(hwnd, &mut rect) == COMPLEXREGION {
                return;
            }
            let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, diameter, diameter);
            if region.0 == 0 {
                return;
            }
            // On success Windows owns the region.
            if SetWindowRgn(hwnd, region, true) == 0 {
                let _ = DeleteObject(region);
            } else {
                LAST.set(key);
            }
        }
    }

    pub fn verify() {
        let hwnd = own_window().expect("Floating command bar was not created");
        unsafe {
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect).unwrap();
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            let region = CreateRectRgn(0, 0, 0, 0);
            assert_eq!(GetWindowRgn(hwnd, region), COMPLEXREGION);
            for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                assert!(
                    !PtInRegion(region, x, y).as_bool(),
                    "Square corner at {x}, {y}"
                );
            }
            for (x, y) in [
                (w / 2, h / 2),
                (0, h / 2),
                (w - 1, h / 2),
                (w / 2, 0),
                (w / 2, h - 1),
            ] {
                assert!(
                    PtInRegion(region, x, y).as_bool(),
                    "Bar clipped at {x}, {y}"
                );
            }
            let _ = DeleteObject(region);
            println!("Verified floating bar region {w} x {h}");
        }
    }
}
pub use pill::verify as verify_pill;

pub struct NotchCommand {
    pub toggle_mic: bool,
    pub stop: bool,
    pub submit_text: Option<String>,
    pub dismiss_reply: bool,
    pub focus_studio: bool,
}

/// Renders the refined always-on-top floating command bar docked at top-center (or bottom-center).
#[allow(clippy::too_many_arguments)]
pub fn render_dynamic_notch(
    ctx: &egui::Context,
    show: bool,
    bottom: bool,
    activity: Activity,
    listening: bool,
    level: f32,
    partial: &str,
    caption: &str,
    output: &str,
    paused_count: usize,
    draft: &mut String,
) -> NotchCommand {
    let mut cmd = NotchCommand {
        toggle_mic: false,
        stop: false,
        submit_text: None,
        dismiss_reply: false,
        focus_studio: false,
    };
    if !show {
        return cmd;
    }

    let screen = primary_screen_rect();
    let ppp = ctx.pixels_per_point().max(1.0);
    let sw = screen.width() as f32 / ppp;
    let sh = screen.height() as f32 / ppp;

    let has_sub =
        !partial.is_empty() || !caption.is_empty() || !output.is_empty() || paused_count > 0;
    let nw = 508.0;
    let nh =
        if !output.is_empty() && (!partial.is_empty() || !caption.is_empty() || paused_count > 0) {
            118.0
        } else if !output.is_empty() {
            92.0
        } else if has_sub {
            82.0
        } else {
            50.0
        };
    let nx = ((sw - nw) * 0.5).max(8.0);
    let ny = if bottom {
        (sh - nh - 56.0).max(8.0)
    } else {
        10.0
    };

    let id = egui::ViewportId::from_hash_of("bungie_dynamic_notch");
    let builder = egui::ViewportBuilder::default()
        .with_title("Bungie Jump Command Bar")
        .with_active(false)
        .with_decorations(false)
        .with_transparent(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_position(Pos2::new(nx, ny))
        .with_inner_size(Vec2::new(nw, nh));

    ctx.show_viewport_immediate(id, builder, |vctx, _| {
        let corner = if has_sub { 18 } else { 25 };
        pill::shape(corner, vctx.pixels_per_point());
        let surface = Color32::from_rgb(252, 252, 255);
        let frame = egui::Frame::NONE.fill(surface);
        egui::CentralPanel::default().frame(frame).show(vctx, |ui| {
            let is_busy = !matches!(activity, Activity::Idle | Activity::Listening);
            let accent = if listening && !is_busy {
                theme::ACCENT
            } else {
                activity.color()
            };
            let border_col = if listening || is_busy {
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 125)
            } else {
                theme::BORDER_STRONG
            };

            egui::Frame::NONE
                .fill(surface)
                .stroke(Stroke::new(1.1_f32, border_col))
                .corner_radius(CornerRadius::same(corner))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.spacing_mut().item_spacing.y = 6.0;

                    // Primary floating pill row (fixed 32px height so pills & icons stay centered)
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 32.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;

                            // Status dot + label pill
                            let badge_label = if listening && activity == Activity::Idle {
                                "Listening"
                            } else {
                                activity.display_label()
                            };
                            let pill_bg = if listening || is_busy {
                                Color32::from_rgba_unmultiplied(
                                    accent.r(),
                                    accent.g(),
                                    accent.b(),
                                    26,
                                )
                            } else {
                                theme::BG_ELEVATED
                            };
                            theme::pill_badge(ui, badge_label, accent, pill_bg, true);

                            // Live animated waveform while mic is open
                            if listening {
                                theme::waveform_bars(
                                    ui,
                                    Vec2::new(24.0, 14.0),
                                    level,
                                    true,
                                    theme::ACCENT,
                                );
                            }

                            // Seamless command input
                            let input_w = (ui.available_width() - 104.0).max(120.0);
                            let resp = ui.add(
                                egui::TextEdit::singleline(draft)
                                    .frame(false)
                                    .font(egui::FontId::proportional(13.0))
                                    .vertical_align(egui::Align::Center)
                                    .desired_width(input_w)
                                    .hint_text(
                                        egui::RichText::new("Speak or type a command…")
                                            .color(theme::TEXT_MUTED),
                                    ),
                            );
                            if resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                && !draft.trim().is_empty()
                            {
                                cmd.submit_text = Some(std::mem::take(draft));
                            }

                            // Right circular vector controls
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;

                                    if theme::icon_circle_button(
                                        ui,
                                        28.0,
                                        Icon::External,
                                        theme::TEXT_SECONDARY,
                                        theme::BG_ELEVATED,
                                        theme::BORDER_SUBTLE,
                                        "Open Bungie Jump",
                                    )
                                    .clicked()
                                    {
                                        cmd.focus_studio = true;
                                    }

                                    if theme::icon_circle_button(
                                        ui,
                                        28.0,
                                        Icon::Stop,
                                        if is_busy {
                                            theme::DANGER
                                        } else {
                                            theme::TEXT_MUTED
                                        },
                                        if is_busy {
                                            theme::DANGER_SOFT
                                        } else {
                                            theme::BG_ELEVATED
                                        },
                                        if is_busy {
                                            theme::DANGER_BORDER
                                        } else {
                                            theme::BORDER_SUBTLE
                                        },
                                        "Stop active task (Esc)",
                                    )
                                    .clicked()
                                    {
                                        cmd.stop = true;
                                    }

                                    if theme::icon_circle_button(
                                        ui,
                                        28.0,
                                        if listening { Icon::MicOff } else { Icon::Mic },
                                        if listening {
                                            theme::ACCENT_TEXT_ON
                                        } else {
                                            theme::TEXT_PRIMARY
                                        },
                                        if listening {
                                            theme::ACCENT
                                        } else {
                                            theme::BG_ELEVATED
                                        },
                                        if listening {
                                            theme::ACCENT_BORDER
                                        } else {
                                            theme::BORDER_DEFAULT
                                        },
                                        if listening {
                                            "Mute microphone"
                                        } else {
                                            "Start listening (Alt+Shift+Space)"
                                        },
                                    )
                                    .clicked()
                                    {
                                        cmd.toggle_mic = true;
                                    }
                                },
                            );
                        },
                    );

                    // Secondary context row (partial speech or step caption)
                    if !partial.is_empty() || !caption.is_empty() || paused_count > 0 {
                        theme::divider(ui);
                        if !partial.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "“{}”",
                                    partial.chars().take(74).collect::<String>()
                                ))
                                .size(12.0)
                                .italics()
                                .color(theme::ACCENT),
                            );
                        } else {
                            let extra = if paused_count > 0 {
                                format!(" · {paused_count} queued")
                            } else {
                                String::new()
                            };
                            ui.label(theme::body(
                                format!("{}{extra}", caption.chars().take(68).collect::<String>()),
                                12.0,
                                theme::TEXT_SECONDARY,
                            ));
                        }
                    }

                    // Assistant reply strip
                    if !output.is_empty() {
                        if partial.is_empty() && caption.is_empty() && paused_count == 0 {
                            theme::divider(ui);
                        }
                        ui.horizontal(|ui| {
                            let (cr, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                            theme::paint_icon(ui.painter(), cr, Icon::Check, theme::SUCCESS);
                            ui.label(theme::body(
                                output
                                    .lines()
                                    .next()
                                    .unwrap_or("")
                                    .chars()
                                    .take(64)
                                    .collect::<String>(),
                                12.0,
                                theme::TEXT_PRIMARY,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::icon_circle_button(
                                        ui,
                                        22.0,
                                        Icon::Close,
                                        theme::TEXT_MUTED,
                                        theme::BG_ELEVATED,
                                        theme::BORDER_SUBTLE,
                                        "Dismiss",
                                    )
                                    .clicked()
                                    {
                                        cmd.dismiss_reply = true;
                                    }
                                },
                            );
                        });
                    }
                });
        });
    });

    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn agent_position_is_independent() {
        let mut o = OverlayState::default();
        o.set_cursor(-50, 75, "First", false);
        let first = o.cursor.as_mut().unwrap();
        first.cur_x = -50.;
        first.cur_y = 75.;
        o.set_cursor(120, 210, "Next", false);
        let c = o.cursor.as_ref().unwrap();
        assert_eq!((c.cur_x, c.cur_y), (-50., 75.));
        assert_eq!((c.target_x, c.target_y), (120., 210.));
        o.clear();
        assert!(!o.has_visuals());
    }
}
