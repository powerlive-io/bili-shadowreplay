//! Project-only, asset-free stickers. Unlike ordinary artwork the entire
//! layer, including the aperture, maps to the output rectangle on both axes.
use super::*;
use skia_safe::{ClipOp, Path};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "src")]
pub enum FrameEffect {
    #[serde(rename = "effect:spotlight")]
    Spotlight { x: f64, y: f64, effect: Aperture },
    #[serde(rename = "effect:backdrop")]
    Backdrop { effect: Backdrop },
    #[serde(rename = "effect:fade-to-black")]
    FadeToBlack,
    #[serde(rename = "effect:flash")]
    Flash,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Aperture {
    width: f64,
    height: f64,
    opacity: f64,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backdrop {
    #[serde(deserialize_with = "backdrop_color")]
    fill: Color,
    opacity: f64,
}

fn backdrop_color<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Color, D::Error> {
    color(&String::deserialize(d)?)
        .map_err(|_| serde::de::Error::custom("Use a #RRGGBB backdrop fill"))
}

impl FrameEffect {
    pub fn is_transition(self) -> bool {
        matches!(self, Self::FadeToBlack | Self::Flash)
    }

    pub fn validate(self) -> Result<()> {
        if let Self::Backdrop { effect } = self {
            if !(0.0..=1.).contains(&effect.opacity) {
                return Err("Backdrop opacity must be between 0 and 1".into());
            }
        }
        if let Self::Spotlight { x, y, effect } = self {
            if !(0.0..=1920.).contains(&x)
                || !(0.0..=1080.).contains(&y)
                || !(16.0..=1920.).contains(&effect.width)
                || !(16.0..=1080.).contains(&effect.height)
                || !(0.0..=1.).contains(&effect.opacity)
            {
                return Err("Invalid spotlight position, width, height or opacity".into());
            }
        }
        Ok(())
    }

    pub(super) fn draw(self, canvas: &Canvas, sx: f32, sy: f32, opacity: f32) -> Result<()> {
        self.validate()?;
        canvas.save();
        let mut paint = Paint::default();
        let (fill, alpha) = match self {
            Self::Backdrop { effect } => (effect.fill, effect.opacity as f32),
            Self::Flash => (Color::WHITE, opacity),
            Self::FadeToBlack => (Color::BLACK, opacity),
            Self::Spotlight { x, y, effect } => {
                let (w, h) = (effect.width as f32, effect.height as f32);
                let rect = Rect::from_xywh(x as f32 - w / 2., y as f32 - h / 2., w, h);
                canvas.scale((sx, sy));
                canvas.clip_path(&Path::oval(rect, None), ClipOp::Difference, true);
                (Color::BLACK, effect.opacity as f32 * opacity)
            }
        };
        paint.set_color(fill).set_alpha_f(alpha);
        canvas.draw_paint(&paint);
        canvas.restore();
        Ok(())
    }

    /// Only the aperture needs spatial detail. Export scales a single
    /// swatch for flat colors, fading it first for transitions only.
    pub fn png(self) -> Result<Vec<u8>> {
        let size = if matches!(self, Self::Spotlight { .. }) {
            (WIDE, HEIGHT as i32)
        } else {
            (2, 2)
        };
        let mut surface = surfaces::raster_n32_premul(size).ok_or("无法分配遮罩画布")?;
        surface.canvas().clear(Color::TRANSPARENT);
        self.draw(surface.canvas(), 1., 1., 1.)?;
        surface
            .image_snapshot()
            .encode(None, EncodedImageFormat::PNG, 100)
            .map(|data| data.as_bytes().to_vec())
            .ok_or_else(|| "遮罩 PNG 编码失败".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_fills_every_corner_and_exports_one_constant_swatch() {
        for opacity in [0., 0.6, 1.] {
            let effect: FrameEffect = serde_json::from_value(serde_json::json!({
                "src":"effect:backdrop","effect":{"fill":"#fF00ff","opacity":opacity}
            }))
            .unwrap();
            assert!(!effect.is_transition());
            let png = decode_image(&effect.png().unwrap(), EncodedImageFormat::PNG, 2).unwrap();
            assert_eq!((png.width(), png.height()), (2, 2));
            let pixel = png.peek_pixels().unwrap().get_color((0, 0));
            assert_eq!(pixel.a(), (opacity * 255.) as u8);
            if opacity > 0. {
                assert_eq!((pixel.r(), pixel.g(), pixel.b()), (255, 0, 255));
            }
            for (w, h) in [(320, 120), (90, 160), (144, 144)] {
                let mut surface = surfaces::raster_n32_premul((w, h)).unwrap();
                surface.canvas().clear(Color::TRANSPARENT);
                effect
                    .draw(surface.canvas(), w as f32 / 1920., h as f32 / 1080., 1.)
                    .unwrap();
                let image = surface.image_snapshot();
                let pixels = image.peek_pixels().unwrap();
                for point in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                    assert_eq!(pixels.get_color(point), pixel);
                }
            }
        }
    }
}
