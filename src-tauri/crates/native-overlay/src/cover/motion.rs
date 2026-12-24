//! Procedural sticker layers are sampled on demand. Never write a sprite atlas
//! or cache a mutable playback cursor: seeking must produce the same picture.
use super::*;
use skia_safe::{AlphaType, ColorType, ImageInfo};
use std::sync::LazyLock;

mod chart;
mod group;
mod illustration;
mod route;
mod sequence;
pub use group::MotionGroup;

// Omitted parameters use defaults, but explicit null is not a drawable
// value. Keep saved components readable by the editor's strict validators.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

struct Palette {
    background: Color,
    ink: Color,
    muted: Color,
    accent: Color,
}

fn palette(theme: &str) -> Result<&'static Palette> {
    static COLORS: LazyLock<BTreeMap<String, Palette>> = LazyLock::new(|| {
        let stories: serde_json::Value =
            serde_json::from_str(include_str!("../graphic-stories.json")).expect("story themes");
        stories["themes"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, p)| {
                let swatch = |key: &str| color(p[key].as_str().unwrap()).expect("theme color");
                (
                    name.clone(),
                    Palette {
                        background: swatch("background"),
                        ink: swatch("ink"),
                        muted: swatch("muted"),
                        accent: swatch("accent"),
                    },
                )
            })
            .collect()
    });
    COLORS.get(theme).ok_or_else(|| "未知的图解主题".into())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionSpec {
    pub theme: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub panel: Option<String>,
    pub seconds: f64,
    #[serde(default)]
    pub delay: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub group: Option<MotionGroup>,
}

impl MotionSpec {
    pub fn validate(&self, preset: &str) -> Result<()> {
        if !matches!(self.theme.as_str(), "orbit" | "paper" | "signal")
            || !(0.1..=60.).contains(&self.seconds)
            || !(-86400.0..=60.).contains(&self.delay)
        {
            return Err("动态组件需要内置主题和 0.1–60 秒时长，延迟不超过 60 秒".into());
        }
        if !matches!(self.panel.as_deref(), None | Some("soft" | "solid")) {
            return Err("动态组件底板仅支持 soft 或 solid".into());
        }
        match (&self.group, preset) {
            (Some(group), "group") => group.validate()?,
            (Some(_), _) | (None, "group") => {
                return Err("组件组必须同时指定 group 预设和图层".into())
            }
            _ => (),
        }
        if preset == "counter" {
            if !self.to.is_some_and(|v| (-99999.0..=99999.).contains(&v))
                || !(-99999.0..=99999.).contains(&self.from.unwrap_or_default())
                || self.decimals.unwrap_or_default() > 2
                || self.suffix.as_ref().is_some_and(|s| {
                    s.chars().count() > 4
                        || s.chars()
                            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                })
            {
                return Err("计数器需要目标值，数值范围 ±99999，最多两位小数和四字单位".into());
            }
        } else if !matches!(preset, "orbit" | "flight" | "prism" | "group")
            || self.from.is_some()
            || self.to.is_some()
            || self.decimals.is_some()
            || self.suffix.is_some()
        {
            return Err("仅计数器支持数值参数，其他组件可选 orbit、flight、prism、group".into());
        }
        Ok(())
    }

    fn progress(&self, elapsed: f64) -> f64 {
        ((elapsed - self.delay) / self.seconds).clamp(0., 1.)
    }

    fn number(&self, progress: f64) -> String {
        let digits = self.decimals.unwrap_or_default() as usize;
        let factor = 10f64.powi(digits as i32);
        let start = self.from.unwrap_or_default();
        let end = self.to.unwrap_or_default();
        // Round half away from zero on both Skia and Canvas; never display −0.
        let value = ((start + (end - start) * progress) * factor).round() / factor;
        format!("{:.*}", digits, value + 0.)
    }

    fn counter(&self, canvas: &Canvas, progress: f64) -> Result<()> {
        let palette = palette(&self.theme)?;
        let fonts = fonts();
        let mut style = TextStyle::new();
        style
            .set_font_families(&[
                "PingFang SC",
                "Microsoft YaHei",
                "Noto Sans CJK SC",
                "sans-serif",
            ])
            .set_font_style(FontStyle::bold())
            .set_font_size(205.)
            .set_color(palette.ink);
        let mut number = line(&self.number(progress), &style, &fonts);
        // Reserve the longer endpoint. The digit block must not breathe at 9→10.
        let width = [0., 1.]
            .into_iter()
            .map(|t| {
                let sample = self
                    .number(t)
                    .chars()
                    .map(|c| if c.is_ascii_digit() { '8' } else { c })
                    .collect::<String>();
                line(&sample, &style, &fonts).longest_line()
            })
            .fold(number.longest_line(), f32::max);
        style.set_font_size(106.).set_color(palette.accent);
        let mut suffix = line(self.suffix.as_deref().unwrap_or("").trim(), &style, &fonts);
        if suffix.unresolved_glyphs().is_some_and(|n| n > 0)
            || number.unresolved_glyphs().is_some_and(|n| n > 0)
        {
            return Err("缺少计数器所需字形".into());
        }
        let extra = if suffix.longest_line() > 0. {
            suffix.longest_line() + 24.
        } else {
            0.
        };
        let scale = (960. / (width + extra)).min(1.);
        canvas.save();
        canvas.translate((500., 125.));
        canvas.scale((scale, scale));
        let right = (width - extra) / 2.;
        number.paint(
            canvas,
            (right - number.longest_line(), -number.height() / 2.),
        );
        if extra > 0. {
            suffix.paint(canvas, (right + 24., 36. - suffix.height() / 2.));
        }
        canvas.restore();
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionElement {
    id: u32,
    kind: String,
    src: String,
    pub x: f64,
    pub y: f64,
    rotation: f64,
    size: f64,
    aspect: f64,
    flip: bool,
    pub motion: MotionSpec,
}

impl MotionElement {
    fn preset(&self) -> &str {
        self.src.strip_prefix("motion:").unwrap_or_default()
    }

    pub fn validate(&self) -> Result<()> {
        let aspect = if self.preset() == "counter" { 4. } else { 1. };
        if self.kind != "sticker"
            || self.flip
            || self.aspect != aspect
            || !(64.0..=1600.).contains(&self.size)
            || !(0.0..=1920.).contains(&self.x)
            || !(0.0..=1080.).contains(&self.y)
            || !(-180.0..=180.).contains(&self.rotation)
        {
            return Err("动态组件位置、尺寸、比例或旋转无效".into());
        }
        self.motion.validate(self.preset())
    }

    pub fn dimensions(&self) -> (u32, u32) {
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let extent = |a: f64, b: f64| {
            2 * ((self.size * (a.abs() + b.abs() / self.aspect) / 2.).ceil() as u32 + 1)
        };
        (extent(cos, sin), extent(sin, cos))
    }

    pub(super) fn paint(&self, canvas: &Canvas, elapsed: f64) -> Result<()> {
        self.validate()?;
        let panel = match self.motion.panel.as_deref() {
            Some(kind) => Some((kind, palette(&self.motion.theme)?.background)),
            None => None,
        };
        canvas.save();
        canvas.rotate(self.rotation as f32, None);
        let scale = self.size as f32 / 1000.;
        canvas.scale((scale, scale));
        let height = 1000. / self.aspect as f32;
        canvas.translate((-500., -height / 2.));
        if let Some((kind, background)) = panel {
            // Match drawMotion: inset the artwork once, outside all group masks.
            let mut fill = Paint::default();
            fill.set_anti_alias(true).set_color(background);
            if kind == "soft" {
                fill.set_alpha_f(0.84);
            }
            let radius = if self.preset() == "counter" { 40. } else { 60. };
            canvas.draw_round_rect(Rect::from_wh(1000., height), radius, radius, &fill);
            canvas.translate((50., height * 0.05));
            canvas.scale((0.9, 0.9));
        }
        let progress = self.motion.progress(elapsed);
        let result = if let Some(group) = &self.motion.group {
            group.draw(canvas, progress, &self.motion.theme, panel.is_some())
        } else if self.preset() == "counter" {
            self.motion.counter(canvas, progress)
        } else {
            illustration::draw(canvas, self.preset(), &self.motion.theme, progress);
            Ok(())
        };
        canvas.restore();
        result
    }

    pub fn bgra(&self, elapsed: f64) -> Result<Vec<u8>> {
        self.validate()?;
        let (w, h) = self.dimensions();
        let size = (w as i32, h as i32);
        let mut surface = surfaces::raster_n32_premul(size).ok_or("无法分配动态图层画布")?;
        let canvas = surface.canvas();
        canvas.clear(Color::TRANSPARENT);
        canvas.translate((w as f32 / 2., h as f32 / 2.));
        self.paint(canvas, elapsed)?;
        let info = ImageInfo::new(size, ColorType::BGRA8888, AlphaType::Unpremul, None);
        let mut pixels = vec![0; (w * h * 4) as usize];
        if !surface.read_pixels(&info, &mut pixels, w as usize * 4, (0, 0)) {
            return Err("无法读取动态图层".into());
        }
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rounded_panel_sits_behind_the_artwork_without_changing_bounds() {
        for preset in ["counter", "group", "prism"] {
            let mut spec = json!({"theme":"paper","seconds":1});
            if preset == "counter" {
                spec["to"] = json!(9);
            } else if preset == "group" {
                spec["group"] = json!({"layers":[{"start":0.5,"route":{
                    "points":[{"x":150,"y":800},{"x":840,"y":210}]
                }}]});
            }
            let mut element: MotionElement = serde_json::from_value(json!({
                "kind":"sticker","id":1,"x":960,"y":540,"rotation":0,"flip":false,"size":400,
                "src":format!("motion:{preset}"),"aspect":if preset=="counter" {4} else {1},"motion":spec
            })).unwrap();
            let (w, h) = element.dimensions();
            let edge = ((h / 2 * w + 5) * 4) as usize;
            let corner = ((w + 1) * 4) as usize;
            assert!(json!(element.motion).get("panel").is_none());
            element.motion.panel = Some("soft".into());
            let soft = element.bgra(0.).unwrap();
            assert_eq!(soft[corner + 3], 0);
            assert!(soft[edge + 3].abs_diff(214) <= 1);
            element.motion.panel = Some("solid".into());
            let solid = element.bgra(0.).unwrap();
            assert_eq!(element.dimensions(), (w, h));
            assert_eq!(&solid[edge..edge + 4], &[0xdd, 0xeb, 0xf2, 255]);
            assert_ne!(solid, element.bgra(1.).unwrap());
        }
    }

    #[test]
    fn motion_replays_in_any_order_and_stays_inside_its_raster() {
        for preset in ["counter", "orbit", "prism", "flight"] {
            let mut spec = json!({"theme":"orbit","delay":0.4,"seconds":1.3});
            if preset == "counter" {
                spec["to"] = json!(1.3);
                spec["decimals"] = json!(1);
            }
            let element:MotionElement=serde_json::from_value(json!({
                "kind":"sticker","id":1,"x":960,"y":540,"rotation":15,"flip":false,"size":480,
                "src":format!("motion:{preset}"),"aspect":if preset=="counter" {4} else {1},"motion":spec
            })).unwrap();
            let last = element.bgra(2.).unwrap();
            let middle = element.bgra(1.05).unwrap();
            assert_ne!(middle, last, "{preset}");
            assert_ne!(middle, element.bgra(0.).unwrap());
            assert_eq!(last, element.bgra(1.7).unwrap());
            let (w, h) = element.dimensions();
            assert_eq!(last.len(), (w * h * 4) as usize);
            assert!(last.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
            assert_eq!(last[3], 0);
        }
    }
}
