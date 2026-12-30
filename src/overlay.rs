use crate::controls::Rect;
use crate::vision::{primary_screen_rect, SomCandidate};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Stroke, Vec2};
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

    pub fn color(self) -> Color32 {
        match self {
            Self::Idle => Color32::from_rgb(130, 145, 170),
            Self::Listening => Color32::from_rgb(56, 189, 248),
            Self::Reading => Color32::from_rgb(129, 140, 248),
            Self::Thinking => Color32::from_rgb(192, 132, 252),
            Self::Acting => Color32::from_rgb(74, 222, 128),
            Self::Watching => Color32::from_rgb(251, 191, 36),
            Self::Verifying => Color32::from_rgb(45, 212, 191),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentCursor {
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
            .unwrap_or((tx, ty));
        self.cursor = Some(AgentCursor {
            target_x: tx,
            target_y: ty,
            cur_x: cx,
            cur_y: cy,
            caption: caption.into(),
            pre_glide,
            updated_at: Instant::now(),
        });
    }

    pub fn add_annotation(&mut self, rect: Rect, label: impl Into<String>, hint: impl Into<String>) {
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

/// Renders the click-through full-screen agent cursor, Set-of-Mark `#1..#48` pills,
/// and glowing screen highlights right on top of the live Windows desktop!
pub fn render_desktop_overlay(ctx: &egui::Context, state: &mut OverlayState, enabled: bool) {
    state.prune_expired();
    if !enabled || !state.has_visuals() {
        return;
    }
    if let Some(c) = &mut state.cursor {
        c.cur_x += (c.target_x - c.cur_x) * 0.35;
        c.cur_y += (c.target_y - c.cur_y) * 0.35;
    }

    let screen = primary_screen_rect();
    let ppp = ctx.pixels_per_point().max(1.0);
    let w = screen.width() as f32 / ppp;
    let h = screen.height() as f32 / ppp;

    let id = egui::ViewportId::from_hash_of("bungie_desktop_overlay");
    let builder = egui::ViewportBuilder::default()
        .with_title("Bungie Jump Overlay")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_mouse_passthrough(true)
        .with_taskbar(false)
        .with_position(Pos2::new(0.0, 0.0))
        .with_inner_size(Vec2::new(w, h));

    ctx.show_viewport_immediate(id, builder, |vctx, _| {
        let frame = egui::Frame::NONE.fill(Color32::TRANSPARENT);
        egui::CentralPanel::default().frame(frame).show(vctx, |ui| {
            let p = ui.painter();
            let vppp = vctx.pixels_per_point().max(1.0);

            // 1. Set-of-Mark `#1..#48` pills
            for c in &state.numbers {
                let r = egui::Rect::from_min_max(
                    Pos2::new(c.rect.left as f32 / vppp, c.rect.top as f32 / vppp),
                    Pos2::new(c.rect.right as f32 / vppp, c.rect.bottom as f32 / vppp),
                );
                p.rect_stroke(
                    r,
                    CornerRadius::same(4),
                    Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(245, 158, 11, 200)),
                    egui::StrokeKind::Outside,
                );
                let pill_pos = Pos2::new(r.left().max(2.0), r.top().max(2.0));
                let badge = format!("#{}", c.index);
                let pill = egui::Rect::from_min_size(pill_pos, Vec2::new(26.0, 16.0));
                p.rect_filled(pill, CornerRadius::same(4), Color32::from_rgba_unmultiplied(15, 23, 42, 235));
                p.rect_stroke(
                    pill,
                    CornerRadius::same(4),
                    Stroke::new(1.2_f32, Color32::from_rgb(250, 204, 21)),
                    egui::StrokeKind::Inside,
                );
                p.text(
                    pill.center(),
                    Align2::CENTER_CENTER,
                    badge,
                    FontId::proportional(10.5),
                    Color32::WHITE,
                );
            }

            // 2. Screen annotations / highlights ("Show me where Save is")
            for a in &state.annotations {
                let r = egui::Rect::from_min_max(
                    Pos2::new(a.rect.left as f32 / vppp, a.rect.top as f32 / vppp),
                    Pos2::new(a.rect.right as f32 / vppp, a.rect.bottom as f32 / vppp),
                )
                .expand(4.0);
                p.rect_filled(
                    r,
                    CornerRadius::same(8),
                    Color32::from_rgba_unmultiplied(56, 189, 248, 32),
                );
                p.rect_stroke(
                    r,
                    CornerRadius::same(8),
                    Stroke::new(2.5_f32, Color32::from_rgb(56, 189, 248)),
                    egui::StrokeKind::Outside,
                );
                let callout_y = if r.bottom() + 42.0 < h {
                    r.bottom() + 8.0
                } else {
                    (r.top() - 36.0).max(8.0)
                };
                let callout = egui::Rect::from_min_size(
                    Pos2::new(r.left().clamp(8.0, (w - 280.0).max(8.0)), callout_y),
                    Vec2::new(270.0, 28.0),
                );
                p.rect_filled(
                    callout,
                    CornerRadius::same(8),
                    Color32::from_rgba_unmultiplied(12, 16, 28, 240),
                );
                p.rect_stroke(
                    callout,
                    CornerRadius::same(8),
                    Stroke::new(1.5_f32, Color32::from_rgb(56, 189, 248)),
                    egui::StrokeKind::Inside,
                );
                let msg = if a.hint.is_empty() {
                    a.label.clone()
                } else {
                    a.hint.clone()
                };
                p.text(
                    callout.left_center() + Vec2::new(10.0, 0.0),
                    Align2::LEFT_CENTER,
                    msg.chars().take(42).collect::<String>(),
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }

            // 3. Smooth animated Bungie Jump Agent Cursor + Action Label
            if let Some(c) = &state.cursor {
                let pt = Pos2::new(c.cur_x / vppp, c.cur_y / vppp);
                let accent = if c.pre_glide {
                    Color32::from_rgb(56, 189, 248)
                } else {
                    Color32::from_rgb(74, 222, 128)
                };
                // Pointer triangle
                let tri = vec![
                    pt,
                    pt + Vec2::new(15.0, 7.0),
                    pt + Vec2::new(7.5, 9.5),
                    pt + Vec2::new(5.0, 17.0),
                ];
                p.add(egui::Shape::convex_polygon(
                    tri,
                    accent,
                    Stroke::new(1.4_f32, Color32::from_rgb(9, 13, 22)),
                ));
                if !c.caption.is_empty() {
                    let text: String = c.caption.chars().take(34).collect();
                    let pill = egui::Rect::from_min_size(
                        pt + Vec2::new(16.0, 8.0),
                        Vec2::new((text.len() as f32 * 6.8 + 18.0).clamp(80.0, 250.0), 22.0),
                    );
                    p.rect_filled(
                        pill,
                        CornerRadius::same(11),
                        Color32::from_rgba_unmultiplied(10, 14, 24, 235),
                    );
                    p.rect_stroke(
                        pill,
                        CornerRadius::same(11),
                        Stroke::new(1.2_f32, accent),
                        egui::StrokeKind::Inside,
                    );
                    p.text(
                        pill.center(),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::proportional(11.0),
                        Color32::WHITE,
                    );
                }
            }
        });
    });
}

pub struct NotchCommand {
    pub toggle_mic: bool,
    pub stop: bool,
    pub submit_text: Option<String>,
    pub dismiss_reply: bool,
    pub focus_studio: bool,
}

/// Renders the BUA Dive-style floating Dynamic Notch pill docked at top-center (or bottom-center).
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

    let has_sub = !partial.is_empty() || !caption.is_empty() || !output.is_empty() || paused_count > 0;
    let nw = 468.0;
    let nh = if !output.is_empty() {
        118.0
    } else if has_sub {
        76.0
    } else {
        48.0
    };
    let nx = ((sw - nw) * 0.5).max(8.0);
    let ny = if bottom { (sh - nh - 54.0).max(8.0) } else { 8.0 };

    let id = egui::ViewportId::from_hash_of("bungie_dynamic_notch");
    let builder = egui::ViewportBuilder::default()
        .with_title("Bungie Jump Notch")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_position(Pos2::new(nx, ny))
        .with_inner_size(Vec2::new(nw, nh));

    ctx.show_viewport_immediate(id, builder, |vctx, _| {
        let frame = egui::Frame::NONE.fill(Color32::TRANSPARENT);
        egui::CentralPanel::default().frame(frame).show(vctx, |ui| {
            let border_col = if listening {
                Color32::from_rgb(56, 189, 248)
            } else {
                activity.color()
            };
            egui::Frame::NONE
                .fill(Color32::from_rgba_unmultiplied(11, 14, 22, 242))
                .stroke(Stroke::new(1.3_f32, border_col))
                .corner_radius(CornerRadius::same(18))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let badge_text = if listening && activity == Activity::Idle {
                            "LISTENING"
                        } else {
                            activity.label()
                        };
                        ui.label(
                            egui::RichText::new(format!("● {badge_text}"))
                                .size(11.0)
                                .strong()
                                .color(border_col),
                        );

                        if listening {
                            let bar = (level * 3.5).clamp(0.08, 1.0);
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(26.0, 10.0), egui::Sense::hover());
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(3),
                                Color32::from_rgb(24, 32, 48),
                            );
                            let fill = egui::Rect::from_min_size(
                                rect.min,
                                Vec2::new(rect.width() * bar, rect.height()),
                            );
                            ui.painter().rect_filled(
                                fill,
                                CornerRadius::same(3),
                                Color32::from_rgb(56, 189, 248),
                            );
                        }

                        let resp = ui.add(
                            egui::TextEdit::singleline(draft)
                                .desired_width(185.0)
                                .hint_text("Speak or steer live…"),
                        );
                        if resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && !draft.trim().is_empty()
                        {
                            cmd.submit_text = Some(std::mem::take(draft));
                        }

                        let mic_lbl = if listening { "Mute" } else { "Mic" };
                        if ui.small_button(mic_lbl).clicked() {
                            cmd.toggle_mic = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("■").color(Color32::from_rgb(252, 165, 165)),
                                )
                                .small(),
                            )
                            .clicked()
                        {
                            cmd.stop = true;
                        }
                        if ui.small_button("↗").clicked() {
                            cmd.focus_studio = true;
                        }
                    });

                    if !partial.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("“{}”", partial.chars().take(68).collect::<String>()))
                                .size(11.5)
                                .color(Color32::from_rgb(125, 211, 252)),
                        );
                    } else if !caption.is_empty() {
                        let extra = if paused_count > 0 {
                            format!("  ·  {paused_count} paused")
                        } else {
                            String::new()
                        };
                        ui.label(
                            egui::RichText::new(format!(
                                "{}{extra}",
                                caption.chars().take(64).collect::<String>()
                            ))
                            .size(11.5)
                            .color(Color32::from_rgb(212, 212, 220)),
                        );
                    }

                    if !output.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(
                                    output.lines().next().unwrap_or("").chars().take(58).collect::<String>(),
                                )
                                .size(11.5)
                                .color(Color32::from_rgb(134, 239, 172)),
                            );
                            if ui.small_button("Hide").clicked() {
                                cmd.dismiss_reply = true;
                            }
                        });
                    }
                });
        });
    });

    cmd
}
