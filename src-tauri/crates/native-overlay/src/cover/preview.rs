//! Compose a single downsized project picture. Like the export filter graph,
//! map the center on each axis but preserve the aspect ratio of each layer.
use super::*;
use crate::Renderer;

pub struct PreviewFrame {
    surface: skia_safe::Surface,
    sx: f32,
    sy: f32,
}

impl PreviewFrame {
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

    pub fn video(
        &mut self,
        jpeg: &[u8],
        (x, y): (f32, f32),
        width: f32,
        rotation: f32,
        opacity: f32,
    ) -> Result<()> {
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
        let h = w * image.height() as f32 / image.width() as f32;
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_alpha_f(opacity);
        let canvas = self.surface.canvas();
        canvas.save();
        canvas.translate((x * self.sx, y * self.sy));
        canvas.rotate(rotation, None);
        let rect = Rect::from_xywh(-w / 2., -h / 2., w, h);
        draw_image(canvas, &image, rect, &paint);
        canvas.restore();
        Ok(())
    }

    /// Replay the same validated artwork as `render_overlay`, without a
    /// full-size PNG allocation, base64 encoding or a trip through the disk.
    pub fn element(
        &mut self,
        element: &Element,
        sticker_png: impl FnOnce(&str) -> Result<Vec<u8>>,
    ) -> Result<()> {
        let (picture, _, _) = element.overlay_picture(sticker_png)?;
        let canvas = self.surface.canvas();
        canvas.save();
        canvas.translate((element.x * self.sx, element.y * self.sy));
        let scale = self.sx.min(self.sy);
        canvas.scale((scale, scale));
        canvas.draw_picture(picture, None, None);
        canvas.restore();
        Ok(())
    }

    fn finish(&mut self, subtitles: Option<&mut Renderer>, time: f64) -> Result<()> {
        if let Some(renderer) = subtitles {
            let image = renderer.snapshot(time)?;
            self.surface.canvas().draw_image(&image, (0., 0.), None);
        }
        Ok(())
    }

    /// Copy one finished picture onto a contact sheet without an intermediate
    /// JPEG round trip. Each tile's artwork and subtitles stay clipped to it.
    pub fn tile(
        &mut self,
        mut picture: Self,
        (x, y): (u32, u32),
        subtitles: Option<&mut Renderer>,
        time: f64,
    ) -> Result<()> {
        picture.finish(subtitles, time)?;
        let image = picture.surface.image_snapshot();
        self.surface
            .canvas()
            .draw_image(&image, (x as f32, y as f32), None);
        Ok(())
    }

    pub fn jpeg(mut self, subtitles: Option<&mut Renderer>, time: f64) -> Result<Vec<u8>> {
        self.finish(subtitles, time)?;
        self.surface
            .image_snapshot()
            .encode(None, EncodedImageFormat::JPEG, 85)
            .map(|data| data.as_bytes().to_vec())
            .ok_or_else(|| "预览图 JPEG 编码失败".into())
    }
}
