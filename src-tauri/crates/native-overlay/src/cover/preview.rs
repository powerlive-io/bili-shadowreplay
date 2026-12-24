//! Compose a single downsized project picture. Like the export filter graph,
//! map the center on each axis but preserve the aspect ratio of each layer.
use super::*;
use crate::Renderer;

impl Element {
    pub fn is_text(&self) -> bool {
        matches!(self.layer, Layer::Text(_))
    }
}

pub struct PreviewFrame {
    surface: skia_safe::Surface,
    sx: f32,
    sy: f32,
}

impl PreviewFrame {
    pub fn motion(&mut self, element: &MotionElement, elapsed: f64) -> Result<[f32; 4]> {
        let (w, h) = (self.surface.width() as f32, self.surface.height() as f32);
        let canvas = self.surface.canvas();
        let (x, y) = (element.x as f32 * self.sx, element.y as f32 * self.sy);
        let unit = self.sx.min(self.sy);
        canvas.save();
        canvas.translate((x, y));
        canvas.scale((unit, unit));
        let result = element.paint(canvas, elapsed);
        canvas.restore();
        result?;
        let (width, height) = element.dimensions();
        let (dx, dy) = (width as f32 * unit / 2., height as f32 * unit / 2.);
        Ok([(x - dx) / w, (y - dy) / h, (x + dx) / w, (y + dy) / h])
    }

    pub fn solid(size: (u32, u32), background: &str) -> Result<Self> {
        let mut frame = Self::new(size, None)?;
        frame.surface.canvas().clear(color(background)?);
        Ok(frame)
    }

    /// Read a thumbnail before drawing any editor layers. Use explicit RGBA
    /// rather than assuming a platform-dependent native channel order.
    pub fn luma(&mut self) -> Result<Vec<u8>> {
        use skia_safe::{AlphaType, ColorType, ImageInfo};
        let (w, h) = (self.surface.width(), self.surface.height());
        let info = ImageInfo::new((w, h), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut pixels = vec![0; (w * h * 4) as usize];
        if !self
            .surface
            .read_pixels(&info, &mut pixels, w as usize * 4, (0, 0))
        {
            return Err("无法读取预览图像素".into());
        }
        Ok(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|rgba| {
                ((54 * u32::from(rgba[0]) + 183 * u32::from(rgba[1]) + 19 * u32::from(rgba[2]))
                    >> 8) as u8
            })
            .collect())
    }

    /// The main video fits within a black canvas. After it ends, the project
    /// can continue over black with only overlays or sound.
    pub fn new((width, height): (u32, u32), main: Option<&[u8]>) -> Result<Self> {
        if width.min(height) == 0 || width.max(height) > 2048 {
            return Err("无效的预览画布尺寸".into());
        }
        let mut surface =
            surfaces::raster_n32_premul((width as i32, height as i32)).ok_or("无法分配预览画布")?;
        let canvas = surface.canvas();
        canvas.clear(Color::BLACK);
        let (w, h) = (width as f32, height as f32);
        if let Some(main) = main {
            let image = decode_image(main, EncodedImageFormat::JPEG, 2048)?;
            let (iw, ih) = (image.width() as f32, image.height() as f32);
            let k = (w / iw).min(h / ih);
            let rect = Rect::from_xywh((w - iw * k) / 2., (h - ih * k) / 2., iw * k, ih * k);
            draw_image(canvas, &image, rect, &Paint::default());
        }
        Ok(Self {
            surface,
            sx: w / WIDE as f32,
            sy: h / HEIGHT,
        })
    }

    pub fn effect(&mut self, effect: FrameEffect, opacity: f32) -> Result<()> {
        effect.draw(self.surface.canvas(), self.sx, self.sy, opacity)
    }

    pub fn video(
        &mut self,
        jpeg: &[u8],
        (x, y): (f32, f32),
        width: f32,
        rotation: f32,
        opacity: f32,
    ) -> Result<()> {
        self.video_region(jpeg, (x, y), width, rotation, opacity, None)
    }

    /// `crop` is [left, top, right, bottom] on the normalized source image.
    pub fn video_region(
        &mut self,
        jpeg: &[u8],
        (x, y): (f32, f32),
        width: f32,
        rotation: f32,
        opacity: f32,
        crop: Option<[f32; 4]>,
    ) -> Result<()> {
        let [left, top, right, bottom] = crop.unwrap_or([0., 0., 1., 1.]);
        if !(0. <= left && left < right && right <= 1. && 0. <= top && top < bottom && bottom <= 1.)
        {
            return Err("无效的画中画裁剪区域".into());
        }
        if !(-8192.0..=8192.).contains(&x)
            || !(-8192.0..=8192.).contains(&y)
            || !(1.0..=8192.).contains(&width)
            || !(-360.0..=360.).contains(&rotation)
            || !(0.0..=1.).contains(&opacity)
        {
            return Err("无效的画中画位置、宽度、角度或透明度".into());
        }
        let image = decode_image(jpeg, EncodedImageFormat::JPEG, 2048)?;
        let w = width * self.sx.min(self.sy);
        let full_w = w / (right - left);
        let full_h = full_w * image.height() as f32 / image.width() as f32;
        let h = full_h * (bottom - top);
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_alpha_f(opacity);
        let canvas = self.surface.canvas();
        canvas.save();
        canvas.translate((x * self.sx, y * self.sy));
        canvas.rotate(rotation, None);
        if crop.is_some() {
            canvas.clip_rect(Rect::from_xywh(-w / 2., -h / 2., w, h), None, false);
        }
        let rect = Rect::from_xywh(
            -w / 2. - left * full_w,
            -h / 2. - top * full_h,
            full_w,
            full_h,
        );
        draw_image(canvas, &image, rect, &paint);
        canvas.restore();
        Ok(())
    }

    /// Replay the same validated artwork as `render_overlay`, without a
    /// full-size PNG allocation, base64 encoding or a trip through the disk.
    /// Bounds of the rendered artwork (including padding) in normalized
    /// canvas coordinates, before clipping, for sampled layout checks.
    pub fn element(
        &mut self,
        element: &Element,
        zoom: f32,
        (dx, dy): (f32, f32),
        opacity: f32,
        reveal: f32,
        sticker_png: impl FnOnce(&str) -> Result<Vec<u8>>,
    ) -> Result<[f32; 4]> {
        let (picture, rx, ry) = element.overlay_picture(sticker_png)?;
        let canvas = self.surface.canvas();
        canvas.save();
        let unit = self.sx.min(self.sy);
        let x = element.x * self.sx + dx * unit;
        let y = element.y * self.sy + dy * unit;
        canvas.translate((x, y));
        let scale = unit * zoom;
        canvas.scale((scale, scale));
        if reveal < 1. {
            let (rx, ry) = (rx as f32, ry as f32);
            canvas.clip_rect(
                Rect::new(-rx, -ry, rx * (2. * reveal - 1.), ry),
                None,
                false,
            );
        }
        let mut paint = Paint::default();
        paint.set_alpha_f(opacity);
        canvas.draw_picture(picture, None, (opacity < 1.).then_some(&paint));
        canvas.restore();
        let (w, h) = (self.surface.width() as f32, self.surface.height() as f32);
        let (dx, dy) = (rx as f32 * scale, ry as f32 * scale);
        Ok([(x - dx) / w, (y - dy) / h, (x + dx) / w, (y + dy) / h])
    }

    /// Use the actual shaped subtitle pixels (including wrapping, alignment
    /// and outlines), not a fixed lower-third reserve. Keep the mask local.
    pub fn subtitles(
        &mut self,
        renderer: &mut Renderer,
        time: f64,
        measure: bool,
    ) -> Result<Vec<u8>> {
        let image = renderer.snapshot(time)?;
        self.surface.canvas().draw_image(&image, (0., 0.), None);
        if !measure {
            return Ok(Vec::new());
        }
        use skia_safe::{AlphaType, ColorType, ImageInfo};
        let (w, h) = (self.surface.width(), self.surface.height());
        let info = ImageInfo::new((w, h), ColorType::Alpha8, AlphaType::Premul, None);
        let mut mask = vec![0; (w * h) as usize];
        if !image.read_pixels(
            &info,
            &mut mask,
            w as usize,
            (0, 0),
            skia_safe::image::CachingHint::Disallow,
        ) {
            return Err("无法读取字幕遮罩".into());
        }
        Ok(mask)
    }

    /// Copy one finished picture onto a contact sheet without an intermediate
    /// JPEG round trip. Each tile's artwork and subtitles stay clipped to it.
    pub fn tile(&mut self, mut picture: Self, (x, y): (u32, u32)) {
        let image = picture.surface.image_snapshot();
        self.surface
            .canvas()
            .draw_image(&image, (x as f32, y as f32), None);
    }

    pub fn jpeg(mut self) -> Result<Vec<u8>> {
        self.surface
            .image_snapshot()
            .encode(None, EncodedImageFormat::JPEG, 85)
            .map(|data| data.as_bytes().to_vec())
            .ok_or_else(|| "预览图 JPEG 编码失败".into())
    }
}
