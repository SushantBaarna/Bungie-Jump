use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin,
    Pos2, Rect, Response, RichText, Sense, Shadow, Shape, Stroke, StrokeKind, TextStyle, Ui, Vec2,
};
use std::{path::PathBuf, sync::Arc};

pub const BG_APP: Color32 = Color32::from_rgb(253, 253, 255);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(241, 241, 247);
pub const BG_SURFACE: Color32 = Color32::from_rgb(255, 255, 255);
pub const BG_SURFACE_ALT: Color32 = Color32::from_rgb(245, 245, 250);
pub const BG_INPUT: Color32 = Color32::from_rgb(241, 242, 247);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(255, 255, 255);
pub const BG_HOVER: Color32 = Color32::from_rgb(233, 233, 243);
pub const BG_ACTIVE: Color32 = Color32::from_rgb(221, 220, 247);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(232, 232, 239);
pub const BORDER_DEFAULT: Color32 = Color32::from_rgb(220, 221, 231);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(196, 196, 212);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(34, 34, 50);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(85, 86, 102);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(114, 115, 132);
pub const ACCENT: Color32 = Color32::from_rgb(98, 80, 218);
pub const ACCENT_TEXT_ON: Color32 = Color32::from_rgb(255, 255, 255);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(235, 233, 255);
pub const ACCENT_BORDER: Color32 = Color32::from_rgb(206, 200, 250);
pub const SUCCESS: Color32 = Color32::from_rgb(8, 121, 92);
pub const SUCCESS_SOFT: Color32 = Color32::from_rgb(230, 247, 239);
pub const SUCCESS_BORDER: Color32 = Color32::from_rgb(189, 228, 210);
pub const WARNING: Color32 = Color32::from_rgb(147, 83, 0);
pub const WARNING_SOFT: Color32 = Color32::from_rgb(255, 245, 222);
pub const WARNING_BORDER: Color32 = Color32::from_rgb(249, 219, 171);
pub const DANGER: Color32 = Color32::from_rgb(197, 53, 70);
pub const DANGER_SOFT: Color32 = Color32::from_rgb(255, 237, 240);
pub const DANGER_BORDER: Color32 = Color32::from_rgb(250, 200, 209);
pub const PURPLE: Color32 = Color32::from_rgb(135, 81, 195);
pub const PURPLE_SOFT: Color32 = Color32::from_rgb(243, 234, 255);

pub fn semibold_family() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn semibold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .family(semibold_family())
        .size(size)
        .color(color)
}

pub fn body(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color)
}

pub fn mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).monospace().size(size).color(color)
}

fn load_system_font(filename: &str) -> Option<Vec<u8>> {
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    std::fs::read(windir.join("Fonts").join(filename)).ok()
}

pub fn apply(ctx: &egui::Context) {
    // Load crisp Windows system typography with seamless fallback to egui defaults.
    let mut fonts = FontDefinitions::default();
    let mut semibold_chain: Vec<String> = Vec::new();

    if let Some(bytes) = load_system_font("segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe_ui".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".into());
    }

    if let Some(bytes) =
        load_system_font("seguisb.ttf").or_else(|| load_system_font("segoeuib.ttf"))
    {
        fonts.font_data.insert(
            "segoe_ui_semibold".into(),
            Arc::new(FontData::from_owned(bytes)),
        );
        semibold_chain.push("segoe_ui_semibold".into());
    }

    if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
        semibold_chain.extend(prop.iter().cloned());
    }
    fonts.families.insert(semibold_family(), semibold_chain);

    if let Some(bytes) = load_system_font("consola.ttf") {
        fonts
            .font_data
            .insert("consolas".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".into());
    }

    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(11.5)),
        (TextStyle::Body, FontId::proportional(13.5)),
        (TextStyle::Button, FontId::new(13.0, semibold_family())),
        (TextStyle::Monospace, FontId::monospace(12.0)),
        (TextStyle::Heading, FontId::new(18.0, semibold_family())),
    ]
    .into();

    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size = Vec2::new(36.0, 28.0);
    style.spacing.combo_height = 280.0;
    style.spacing.slider_width = 160.0;
    let mut scroll = egui::style::ScrollStyle::floating();
    scroll.bar_width = 7.0;
    style.spacing.scroll = scroll;

    let mut v = egui::Visuals::light();
    v.panel_fill = BG_APP;
    v.window_fill = BG_ELEVATED;
    v.window_corner_radius = CornerRadius::same(10);
    v.window_stroke = Stroke::new(1.0_f32, BORDER_DEFAULT);
    v.window_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(38, 32, 68, 35),
    };
    v.popup_shadow = v.window_shadow;
    v.extreme_bg_color = BG_INPUT;
    v.faint_bg_color = BG_SURFACE_ALT;
    v.code_bg_color = BG_INPUT;
    v.override_text_color = Some(TEXT_PRIMARY);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARNING;
    v.error_fg_color = DANGER;
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(100, 85, 230, 45);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.text_cursor.stroke = Stroke::new(1.8_f32, ACCENT);

    let r8 = CornerRadius::same(8);
    v.widgets.noninteractive.bg_fill = BG_SURFACE;
    v.widgets.noninteractive.weak_bg_fill = BG_SURFACE_ALT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    v.widgets.noninteractive.corner_radius = r8;
    v.widgets.noninteractive.expansion = 0.0;

    v.widgets.inactive.bg_fill = BG_ELEVATED;
    v.widgets.inactive.weak_bg_fill = BG_ELEVATED;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_DEFAULT);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.inactive.corner_radius = r8;
    v.widgets.inactive.expansion = 0.0;

    v.widgets.hovered.bg_fill = BG_HOVER;
    v.widgets.hovered.weak_bg_fill = BG_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.hovered.corner_radius = r8;
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = BG_ACTIVE;
    v.widgets.active.weak_bg_fill = BG_ACTIVE;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_BORDER);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.active.corner_radius = r8;
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = BG_HOVER;
    v.widgets.open.weak_bg_fill = BG_HOVER;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_BORDER);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.open.corner_radius = r8;
    v.widgets.open.expansion = 0.0;

    style.visuals = v;
    ctx.set_style(style);
}

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");

fn decode_app_icon_rgba() -> (u32, u32, Vec<u8>) {
    let img = image::load_from_memory_with_format(APP_ICON_PNG, image::ImageFormat::Png)
        .expect("embedded app icon PNG")
        .to_rgba8();
    let (w, h) = img.dimensions();
    (w, h, img.into_raw())
}

/// Embedded 256x256 anti-aliased RGBA app icon for the window titlebar & taskbar.
pub fn app_icon() -> egui::IconData {
    let (width, height, rgba) = decode_app_icon_rgba();
    egui::IconData {
        rgba,
        width,
        height,
    }
}

/// Cached GPU texture of the Bungie Jump brand/hero emblem.
pub fn brand_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::new("bungie_brand_icon_tex");
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return tex;
    }
    let (w, h, rgba) = decode_app_icon_rgba();
    let color_img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    let tex = ctx.load_texture("bungie_brand_icon", color_img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}

/// Paint the Bungie Jump brand icon at the requested logical square size.
pub fn paint_brand_icon(ui: &mut Ui, size: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let tex = brand_texture(ui.ctx());
    ui.painter().image(
        tex.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    rect
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Brand,
    Command,
    Models,
    Sliders,
    Terminal,
    Mic,
    MicOff,
    Send,
    Stop,
    Pause,
    Play,
    Shield,
    Warning,
    Check,
    Close,
    Copy,
    Camera,
    File,
    External,
    ChevronRight,
    ChevronDown,
    Window,
    Sparkles,
    Refresh,
}

pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let stroke = Stroke::new((s * 0.115).clamp(1.2, 2.0), color);
    let p = |nx: f32, ny: f32| Pos2::new(c.x + nx * s * 0.5, c.y + ny * s * 0.5);

    match icon {
        Icon::Brand => {
            let top_s = Stroke::new((s * 0.15).clamp(1.6, 2.6), color);
            let bot_s = Stroke::new((s * 0.14).clamp(1.5, 2.4), color);
            painter.add(Shape::line(
                vec![p(-0.56, -0.02), p(0.0, -0.58), p(0.56, -0.02)],
                top_s,
            ));
            painter.add(Shape::line(
                vec![p(-0.42, 0.54), p(0.0, 0.12), p(0.42, 0.54)],
                bot_s,
            ));
        }
        Icon::Command => {
            let box_r = Rect::from_center_size(c, Vec2::splat(s * 0.84));
            painter.rect_stroke(box_r, CornerRadius::same(4), stroke, StrokeKind::Inside);
            painter.add(Shape::line(
                vec![p(-0.34, -0.24), p(-0.04, 0.0), p(-0.34, 0.24)],
                stroke,
            ));
            painter.line_segment([p(0.08, 0.24), p(0.38, 0.24)], stroke);
        }
        Icon::Models => {
            // Clean 4-point sparkle + mini star
            let pts = vec![
                p(-0.12, -0.78),
                p(0.04, -0.18),
                p(0.62, -0.02),
                p(0.04, 0.14),
                p(-0.12, 0.74),
                p(-0.28, 0.14),
                p(-0.84, -0.02),
                p(-0.28, -0.18),
            ];
            painter.add(Shape::closed_line(pts, stroke));
            painter.line_segment([p(0.52, -0.74), p(0.52, -0.34)], stroke);
            painter.line_segment([p(0.32, -0.54), p(0.72, -0.54)], stroke);
        }
        Icon::Sliders => {
            let thin = Stroke::new((s * 0.105).clamp(1.2, 1.8), color);
            for (ny, kx) in [(-0.54, -0.28), (0.0, 0.30), (0.54, -0.12)] {
                painter.line_segment([p(-0.78, ny), p(kx - 0.24, ny)], thin);
                painter.line_segment([p(kx + 0.24, ny), p(0.78, ny)], thin);
                painter.circle(p(kx, ny), s * 0.135, BG_SIDEBAR, thin);
            }
        }
        Icon::Terminal => {
            painter.add(Shape::line(
                vec![p(-0.55, -0.38), p(-0.08, 0.0), p(-0.55, 0.38)],
                stroke,
            ));
            painter.line_segment([p(0.06, 0.38), p(0.62, 0.38)], stroke);
        }
        Icon::Mic | Icon::MicOff => {
            let cap = Rect::from_min_max(p(-0.26, -0.76), p(0.26, 0.12));
            painter.rect_stroke(cap, CornerRadius::same(10), stroke, StrokeKind::Inside);
            // U-cradle approximated by 5-segment polyline
            let cradle = vec![
                p(-0.52, -0.05),
                p(-0.44, 0.28),
                p(0.0, 0.44),
                p(0.44, 0.28),
                p(0.52, -0.05),
            ];
            painter.add(Shape::line(cradle, stroke));
            painter.line_segment([p(0.0, 0.44), p(0.0, 0.78)], stroke);
            painter.line_segment([p(-0.30, 0.78), p(0.30, 0.78)], stroke);
            if icon == Icon::MicOff {
                painter.line_segment([p(-0.72, -0.68), p(0.72, 0.68)], stroke);
            }
        }
        Icon::Send => {
            painter.line_segment([p(-0.62, 0.0), p(0.58, 0.0)], stroke);
            painter.add(Shape::line(
                vec![p(0.10, -0.48), p(0.58, 0.0), p(0.10, 0.48)],
                stroke,
            ));
        }
        Icon::Stop => {
            let sq = Rect::from_center_size(c, Vec2::splat(s * 0.56));
            painter.rect_filled(sq, CornerRadius::same(2), color);
        }
        Icon::Pause => {
            let w = s * 0.18;
            let h = s * 0.62;
            let r1 = Rect::from_center_size(p(-0.26, 0.0), Vec2::new(w, h));
            let r2 = Rect::from_center_size(p(0.26, 0.0), Vec2::new(w, h));
            painter.rect_filled(r1, CornerRadius::same(1), color);
            painter.rect_filled(r2, CornerRadius::same(1), color);
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![p(-0.35, -0.52), p(0.55, 0.0), p(-0.35, 0.52)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Shield => {
            let pts = vec![
                p(0.0, -0.78),
                p(0.64, -0.48),
                p(0.58, 0.18),
                p(0.0, 0.78),
                p(-0.58, 0.18),
                p(-0.64, -0.48),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        Icon::Warning => {
            let pts = vec![p(0.0, -0.74), p(0.76, 0.64), p(-0.76, 0.64)];
            painter.add(Shape::closed_line(pts, stroke));
            painter.line_segment([p(0.0, -0.22), p(0.0, 0.22)], stroke);
            painter.circle_filled(p(0.0, 0.44), (s * 0.065).max(1.0), color);
        }
        Icon::Check => {
            painter.add(Shape::line(
                vec![p(-0.56, 0.04), p(-0.14, 0.46), p(0.60, -0.42)],
                stroke,
            ));
        }
        Icon::Close => {
            painter.line_segment([p(-0.46, -0.46), p(0.46, 0.46)], stroke);
            painter.line_segment([p(0.46, -0.46), p(-0.46, 0.46)], stroke);
        }
        Icon::Copy => {
            let back = Rect::from_min_max(p(-0.64, -0.64), p(0.24, 0.24));
            let front = Rect::from_min_max(p(-0.22, -0.22), p(0.66, 0.66));
            painter.rect_stroke(back, CornerRadius::same(2), stroke, StrokeKind::Inside);
            painter.rect(
                front,
                CornerRadius::same(2),
                BG_SURFACE,
                stroke,
                StrokeKind::Inside,
            );
        }
        Icon::Camera => {
            let body = Rect::from_min_max(p(-0.76, -0.36), p(0.76, 0.60));
            painter.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Inside);
            painter.line_segment([p(-0.28, -0.36), p(-0.14, -0.62)], stroke);
            painter.line_segment([p(-0.14, -0.62), p(0.14, -0.62)], stroke);
            painter.line_segment([p(0.14, -0.62), p(0.28, -0.36)], stroke);
            painter.circle_stroke(p(0.0, 0.12), s * 0.22, stroke);
        }
        Icon::File => {
            let pts = vec![
                p(-0.52, -0.74),
                p(0.16, -0.74),
                p(0.56, -0.34),
                p(0.56, 0.74),
                p(-0.52, 0.74),
            ];
            painter.add(Shape::closed_line(pts, stroke));
            painter.add(Shape::line(
                vec![p(0.16, -0.74), p(0.16, -0.34), p(0.56, -0.34)],
                stroke,
            ));
        }
        Icon::External => {
            painter.line_segment([p(-0.42, 0.42), p(0.52, -0.52)], stroke);
            painter.add(Shape::line(
                vec![p(-0.04, -0.52), p(0.52, -0.52), p(0.52, 0.04)],
                stroke,
            ));
        }
        Icon::ChevronRight => {
            painter.add(Shape::line(
                vec![p(-0.24, -0.44), p(0.26, 0.0), p(-0.24, 0.44)],
                stroke,
            ));
        }
        Icon::ChevronDown => {
            painter.add(Shape::line(
                vec![p(-0.44, -0.22), p(0.0, 0.26), p(0.44, -0.22)],
                stroke,
            ));
        }
        Icon::Window => {
            let box_r = Rect::from_min_max(p(-0.74, -0.58), p(0.74, 0.58));
            painter.rect_stroke(box_r, CornerRadius::same(3), stroke, StrokeKind::Inside);
            painter.line_segment([p(-0.74, -0.18), p(0.74, -0.18)], stroke);
        }
        Icon::Sparkles => {
            let pts = vec![
                p(0.0, -0.74),
                p(0.18, -0.18),
                p(0.74, 0.0),
                p(0.18, 0.18),
                p(0.0, 0.74),
                p(-0.18, 0.18),
                p(-0.74, 0.0),
                p(-0.18, -0.18),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        Icon::Refresh => {
            let arc = vec![
                p(0.58, -0.22),
                p(0.32, -0.58),
                p(-0.20, -0.62),
                p(-0.60, -0.24),
                p(-0.58, 0.30),
                p(-0.16, 0.62),
                p(0.38, 0.52),
            ];
            painter.add(Shape::line(arc, stroke));
            painter.add(Shape::line(
                vec![p(0.62, -0.62), p(0.58, -0.20), p(0.20, -0.24)],
                stroke,
            ));
        }
    }
}

/// Elevated rounded surface card.
pub fn card<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    card_styled(
        ui,
        BG_SURFACE,
        BORDER_SUBTLE,
        Margin::symmetric(16, 14),
        add_contents,
    )
}

pub fn card_tinted<R>(
    ui: &mut Ui,
    fill: Color32,
    border: Color32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    card_styled(ui, fill, border, Margin::symmetric(14, 12), add_contents)
}

pub fn card_styled<R>(
    ui: &mut Ui,
    fill: Color32,
    border: Color32,
    margin: Margin,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui)
        })
        .inner
}

/// Crisp hairline horizontal divider.
pub fn divider(ui: &mut Ui) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().line_segment(
        [rect.left_center(), rect.right_center()],
        Stroke::new(1.0_f32, BORDER_SUBTLE),
    );
}

/// Clean card section title + optional muted subtitle.
pub fn section_heading(ui: &mut Ui, title: &str, subtitle: Option<&str>) {
    ui.label(semibold(title, 14.5, TEXT_PRIMARY));
    if let Some(sub) = subtitle {
        ui.label(body(sub, 12.0, TEXT_SECONDARY));
    }
}

/// Sidebar navigation button with vector icon and active accent rail.
pub fn nav_item(ui: &mut Ui, icon: Icon, label: &str, selected: bool) -> Response {
    let desired = Vec2::new(ui.available_width(), 36.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = resp.hovered();

    let bg = if selected {
        Color32::from_rgb(222, 221, 247)
    } else if hovered {
        BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 9, bg);
    let fg = if selected {
        Color32::from_rgb(65, 49, 163)
    } else {
        TEXT_PRIMARY
    };
    let icon_col = if selected { ACCENT } else { TEXT_SECONDARY };
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 22.0, rect.center().y),
        Vec2::splat(15.0),
    );
    paint_icon(ui.painter(), icon_rect, icon, icon_col);

    ui.painter().text(
        Pos2::new(rect.left() + 38.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(
            13.5,
            if selected {
                semibold_family()
            } else {
                FontFamily::Proportional
            },
        ),
        fg,
    );

    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Smooth animated pill toggle switch.
pub fn toggle_switch(ui: &mut Ui, on: &mut bool, enabled: bool) -> Response {
    let desired = Vec2::new(38.0, 22.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(desired, sense);
    if enabled && resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }

    let how_on = ui.ctx().animate_bool(resp.id, *on);
    let r = rect.height() * 0.5;
    let alpha = if enabled { 1.0 } else { 0.42 };

    let track_off = Color32::from_rgb(193, 193, 204);
    let track_on = ACCENT;
    let lerp = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * how_on).round() as u8 };
    let track_col = Color32::from_rgba_unmultiplied(
        lerp(track_off.r(), track_on.r()),
        lerp(track_off.g(), track_on.g()),
        lerp(track_off.b(), track_on.b()),
        (255.0 * alpha) as u8,
    );
    let stroke_col = if *on && enabled {
        ACCENT_BORDER
    } else {
        BORDER_DEFAULT
    };

    ui.painter().rect(
        rect,
        CornerRadius::same(r.round() as u8),
        track_col,
        Stroke::new(1.0_f32, stroke_col),
        StrokeKind::Inside,
    );

    let thumb_x = egui::lerp((rect.left() + r)..=(rect.right() - r), how_on);
    let thumb_col = Color32::from_rgba_unmultiplied(248, 250, 252, (255.0 * alpha) as u8);
    ui.painter()
        .circle_filled(Pos2::new(thumb_x, rect.center().y), r - 3.0, thumb_col);

    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Native desktop settings row: title + description on left, toggle switch on right.
pub fn setting_row(ui: &mut Ui, title: &str, desc: &str, value: &mut bool, enabled: bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let avail = ui.available_width();
        ui.allocate_ui_with_layout(
            Vec2::new((avail - 52.0).max(120.0), 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let title_col = if enabled { TEXT_PRIMARY } else { TEXT_MUTED };
                ui.label(semibold(title, 13.5, title_col));
                if !desc.is_empty() {
                    ui.label(body(
                        desc,
                        12.0,
                        if enabled { TEXT_SECONDARY } else { TEXT_MUTED },
                    ));
                }
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if toggle_switch(ui, value, enabled).changed() {
                changed = true;
            }
        });
    });
    changed
}

/// Compact rounded status pill with optional indicator dot (exact 22px height).
pub fn pill_badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, dot: bool) {
    let font = FontId::new(11.5, semibold_family());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let pad_x = 9.0;
    let dot_space = if dot { 11.0 } else { 0.0 };
    let w = pad_x * 2.0 + dot_space + galley.size().x;
    let h = 22.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let border = Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 64);
    ui.painter().rect(
        rect,
        CornerRadius::same(11),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + pad_x;
    if dot {
        ui.painter()
            .circle_filled(Pos2::new(x + 3.0, rect.center().y), 3.0, fg);
        x += dot_space;
    }
    ui.painter().galley(
        Pos2::new(x, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
}

/// Primary action.
pub fn primary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let fill = if enabled {
        ACCENT
    } else {
        Color32::from_rgb(221, 219, 243)
    };
    let text_col = if enabled {
        ACCENT_TEXT_ON
    } else {
        Color32::from_rgb(110, 110, 134)
    };
    let resp = ui.add_enabled(
        enabled,
        egui::Button::new(semibold(label, 13.0, text_col))
            .fill(fill)
            .stroke(if enabled {
                Stroke::NONE
            } else {
                Stroke::new(1.0_f32, BORDER_SUBTLE)
            })
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(0.0, 32.0)),
    );
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Secondary subtle elevated button.
pub fn secondary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let text_col = if enabled {
        TEXT_PRIMARY
    } else {
        Color32::from_rgb(110, 110, 134)
    };
    let resp = ui.add_enabled(
        enabled,
        egui::Button::new(semibold(label, 12.5, text_col))
            .fill(if enabled { BG_ELEVATED } else { BG_SURFACE_ALT })
            .stroke(Stroke::new(
                1.0_f32,
                if enabled {
                    BORDER_DEFAULT
                } else {
                    BORDER_SUBTLE
                },
            ))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(0.0, 32.0)),
    );
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Coral danger/stop button.
pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    let resp = ui.add(
        egui::Button::new(semibold(label, 12.5, DANGER))
            .fill(DANGER_SOFT)
            .stroke(Stroke::new(1.0_f32, DANGER_BORDER))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(0.0, 30.0)),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Compact ghost action button (for copy / dismiss / secondary inline links).
pub fn ghost_button(ui: &mut Ui, label: &str) -> Response {
    let resp = ui.add(
        egui::Button::new(body(label, 12.0, TEXT_SECONDARY))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 26.0)),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Compact toggleable pill chip (used in composer footer for Autopilot / Guide mode).
pub fn mode_pill(ui: &mut Ui, label: &str, active: &mut bool, tooltip: &str) -> bool {
    let fill = if *active { ACCENT_SOFT } else { BG_SURFACE_ALT };
    let border = if *active {
        ACCENT_BORDER
    } else {
        BORDER_SUBTLE
    };
    let fg = if *active { ACCENT } else { TEXT_SECONDARY };
    let resp = ui
        .add(
            egui::Button::new(semibold(label, 11.5, fg))
                .fill(fill)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(14))
                .min_size(Vec2::new(0.0, 26.0)),
        )
        .on_hover_text(tooltip);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        *active = !*active;
        return true;
    }
    false
}

/// Circular vector icon button (used in the Floating Command Bar and compact headers).
pub fn icon_circle_button(
    ui: &mut Ui,
    diameter: f32,
    icon: Icon,
    fg: Color32,
    bg: Color32,
    border: Color32,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click());
    let hovered = resp.hovered();
    let effective_bg = if hovered {
        Color32::from_rgba_unmultiplied(
            bg.r().saturating_add(16),
            bg.g().saturating_add(16),
            bg.b().saturating_add(16),
            bg.a().max(220),
        )
    } else {
        bg
    };
    let r = diameter * 0.5;
    ui.painter().circle(
        rect.center(),
        r,
        effective_bg,
        Stroke::new(1.0_f32, if hovered { BORDER_STRONG } else { border }),
    );
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(diameter * 0.48));
    paint_icon(ui.painter(), icon_rect, icon, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Animated 5-bar live audio equalizer.
pub fn waveform_bars(ui: &mut Ui, size: Vec2, level: f32, active: bool, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let bars = 5;
    let gap = 2.5;
    let bar_w = ((rect.width() - gap * (bars as f32 - 1.0)) / bars as f32).max(2.0);
    let time = ui.ctx().input(|i| i.time) as f32;
    let amp = (level * 4.5).clamp(0.0, 1.0);
    let weights = [0.55_f32, 0.85, 1.0, 0.78, 0.50];

    for i in 0..bars {
        let wave = if active {
            let phase = (time * 8.5 + i as f32 * 1.15).sin() * 0.5 + 0.5;
            (0.22 + (0.28 + 0.72 * amp) * weights[i] * (0.45 + 0.55 * phase)).clamp(0.18, 1.0)
        } else {
            0.22
        };
        let bh = (rect.height() * wave).max(3.0);
        let x = rect.left() + i as f32 * (bar_w + gap);
        let y = rect.center().y - bh * 0.5;
        let bar_r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(bar_w, bh));
        let col = if active { color } else { TEXT_MUTED };
        ui.painter().rect_filled(bar_r, CornerRadius::same(2), col);
    }
}

/// Sleek segmented live microphone dB meter.
pub fn audio_meter(ui: &mut Ui, level: f32, speaking: bool, clipped: bool) {
    let db = 20.0 * level.max(0.0001).log10();
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        let meter_w = (ui.available_width() - 96.0).max(120.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meter_w, 12.0), Sense::hover());
        let segs = 28usize;
        let gap = 2.0;
        let seg_w = ((rect.width() - gap * (segs as f32 - 1.0)) / segs as f32).max(2.0);
        let lit = (frac * segs as f32).round() as usize;

        for i in 0..segs {
            let x = rect.left() + i as f32 * (seg_w + gap);
            let sr = Rect::from_min_size(Pos2::new(x, rect.top() + 2.0), Vec2::new(seg_w, 8.0));
            let col = if i < lit {
                if i >= segs - 4 || clipped {
                    DANGER
                } else if i >= segs - 9 {
                    WARNING
                } else if speaking {
                    ACCENT
                } else {
                    SUCCESS
                }
            } else {
                Color32::from_rgb(223, 223, 234)
            };
            ui.painter().rect_filled(sr, CornerRadius::same(2), col);
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if clipped {
                pill_badge(ui, "Clipping", DANGER, DANGER_SOFT, true);
            } else {
                ui.label(mono(format!("{db:>4.0} dB"), 11.5, TEXT_MUTED));
            }
        });
    });
}

/// Format milliseconds cleanly for end users ("240 ms" or "2.4 s").
pub fn fmt_duration(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

// Sound ribbons follow the input envelope behind the Bungie Jump hero emblem.
pub fn voice_orb(ui: &mut Ui, listening: bool, level: f32) -> Response {
    let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 124.), Sense::hover());
    let c = area.center();
    let hit = Rect::from_center_size(c, Vec2::splat(96.));
    let response = ui
        .interact(hit, ui.id().with("voice_orb"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    let t = if listening {
        ui.input(|i| i.time as f32) * 2.6
    } else {
        0.
    };
    let energy = if listening {
        (level * 6.).clamp(0., 1.)
    } else {
        0.
    };
    let width = (area.width() * 0.48).min(276.);
    for band in 0..3 {
        let (r, g, b) = [(56, 189, 248), (114, 73, 247), (239, 111, 202)][band];
        let k = band as f32;
        for line in 0..15 {
            let f = line as f32 / 14.;
            let points = (0..=168)
                .map(|i| {
                    let x = i as f32 / 84. - 1.;
                    let phase = x * 10.8 + k * 1.32 + t + f * 1.45;
                    let envelope =
                        (1. - x.abs()).powf(1.28) * (0.45 + 1.45 * (x * 3.7).sin().abs());
                    let y = (phase.sin() * 22. + (x * 17. - k + t).cos() * 7. + (f - 0.5) * 12.)
                        * envelope
                        * (1. + energy * 0.42);
                    c + Vec2::new(width * x, y)
                })
                .collect::<Vec<_>>();
            p.add(Shape::line(
                points,
                Stroke::new(
                    1_f32,
                    Color32::from_rgb(r, g, b).lerp_to_gamma(
                        Color32::WHITE,
                        if line == 0 { 0.45 } else { 0.72 + 0.18 * f },
                    ),
                ),
            ));
        }
    }

    let size = if response.hovered() { 92. } else { 88. };
    let icon_rect = Rect::from_center_size(c, Vec2::splat(size));

    // Soft ambient shadow halo behind the hero emblem
    let (sr, sg, sb) = if listening {
        (225, 55, 105)
    } else {
        (36, 98, 182)
    };
    for i in (1..=11).rev() {
        let expand = i as f32 * 1.5;
        let shadow_r = icon_rect.expand(expand).translate(Vec2::new(0., 4.0));
        p.rect_filled(
            shadow_r,
            CornerRadius::same((22.0 + expand * 0.55).round() as u8),
            Color32::from_rgba_unmultiplied(sr, sg, sb, if listening { 7 } else { 5 }),
        );
    }

    // Crisp white cushion separating the dark hero emblem from the sound ribbons
    let frame_rect = icon_rect.expand(3.5);
    p.rect_filled(frame_rect, CornerRadius::same(23), Color32::WHITE);
    if listening {
        let pulse = (t * 1.8).sin() * 0.5 + 0.5;
        p.rect_stroke(
            frame_rect.expand(1.5 + pulse * 3.0),
            CornerRadius::same(25),
            Stroke::new(
                1.8_f32,
                Color32::from_rgba_unmultiplied(231, 77, 136, (150.0 - pulse * 70.0) as u8),
            ),
            StrokeKind::Outside,
        );
        p.rect_stroke(
            frame_rect,
            CornerRadius::same(23),
            Stroke::new(1.8_f32, Color32::from_rgb(231, 77, 136)),
            StrokeKind::Inside,
        );
    } else {
        p.rect_stroke(
            frame_rect,
            CornerRadius::same(23),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(180, 198, 224, 150)),
            StrokeKind::Inside,
        );
    }

    let tex = brand_texture(ui.ctx());
    p.image(
        tex.id(),
        icon_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );

    // Sleek Mic / Stop status badge anchored over the open lower-right corner
    let badge_c = icon_rect.right_bottom() - Vec2::new(5.0, 5.0);
    p.circle_filled(badge_c, 15.0, Color32::WHITE);
    p.circle_filled(
        badge_c,
        12.5,
        if listening {
            Color32::from_rgb(225, 55, 105)
        } else {
            ACCENT
        },
    );
    paint_icon(
        p,
        Rect::from_center_size(badge_c, Vec2::splat(if listening { 11.5 } else { 14.0 })),
        if listening { Icon::Stop } else { Icon::Mic },
        Color32::WHITE,
    );

    response.on_hover_text(if listening {
        "Stop listening"
    } else {
        "Start listening   Alt+Shift+Space"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_app_icon_is_valid_rgba() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        // Rounded squircle corners are transparent; center artwork is opaque.
        assert_eq!(icon.rgba[3], 0);
        let center_a = icon.rgba[((128 * 256 + 128) * 4) + 3];
        assert_eq!(center_a, 255);
    }
}
