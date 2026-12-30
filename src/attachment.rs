use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use eframe::egui;
use image::ImageEncoder;

pub struct Attachment {
    pub preview: egui::TextureHandle,
    pub url: String,
}
impl Attachment {
    pub fn from_clipboard(ctx: &egui::Context) -> Result<Self> {
        let data = arboard::Clipboard::new()?
            .get_image()
            .context("Copy an image first with Win + Shift + S")?;
        ensure!(
            data.width > 0
                && data.height > 0
                && data.width.saturating_mul(data.height) <= 33_554_432,
            "Image too large or empty"
        );
        let raw = image::RgbaImage::from_raw(
            data.width as u32,
            data.height as u32,
            data.bytes.into_owned(),
        )
        .context("Invalid image")?;
        let mut rgba = if data.width.max(data.height) > 1600 {
            image::DynamicImage::ImageRgba8(raw)
                .thumbnail(1600, 1600)
                .into_rgba8()
        } else {
            raw
        };
        for p in rgba.pixels_mut() {
            if p[3] == 0 {
                p.0 = [255; 4]
            }
        }
        let (w, h) = rgba.dimensions();
        let preview = ctx.load_texture(
            "review-image",
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba),
            Default::default(),
        );
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(
            &rgba,
            w,
            h,
            image::ExtendedColorType::Rgba8,
        )?;
        Ok(Self {
            preview,
            url: format!("data:image/png;base64,{}", STANDARD.encode(png)),
        })
    }
}
