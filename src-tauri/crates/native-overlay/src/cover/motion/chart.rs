//! Single-series artwork in 1000-unit space. Mirror motion-chart.ts: lay out
//! the final data once per frame and reveal the ink, never a synthetic reading.
use super::{fonts, line, palette, present};
use serde::{Deserialize, Serialize};
use skia_safe::{
    paint,
    textlayout::{FontCollection, TextStyle},
    Canvas, Color, FontStyle, Paint, Path, Rect,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Style {
    Bars,
    Rank,
    Line,
    Progress,
    Metrics,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    label: String,
    value: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chart {
    style: Style,
    items: Vec<Item>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    unit: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    max: Option<f64>,
}

fn amount(n: f64) -> bool {
    (0.0..=99999.).contains(&n) && (n * 100.).round() / 100. == n
}

fn single_line(s: &str, limit: usize) -> bool {
    s.chars().count() <= limit
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

impl Chart {
    pub fn validate(&self) -> Result<(), String> {
        let count = match self.style {
            Style::Progress => 1..=1,
            Style::Metrics => 1..=4,
            _ => 2..=6,
        };
        if !count.contains(&self.items.len()) {
            return Err("进度图需要 1 项，指标图 1–4 项，其他图表 2–6 项".into());
        }
        if self.unit.as_deref().is_some_and(|s| !single_line(s, 4))
            || self
                .items
                .iter()
                .any(|v| v.label.trim().is_empty() || !single_line(&v.label, 8))
        {
            return Err("图表标签需要 1–8 个字符，单位最多 4 个字符，不能换行".into());
        }
        if self.items.iter().any(|v| !amount(v.value))
            || self.max.is_some_and(|max| !amount(max) || max == 0.)
        {
            return Err("图表数值范围 0–99999，最多两位小数，指定上限须大于零".into());
        }
        let upper = self.upper();
        if self.items.iter().any(|v| v.value > upper) {
            return Err("图表数值不能超过上限，进度图默认上限为 100".into());
        }
        Ok(())
    }

    fn upper(&self) -> f64 {
        self.max.unwrap_or_else(|| match self.style {
            Style::Progress => 100.,
            _ => self.items.iter().map(|v| v.value).fold(0., f64::max),
        })
    }

    pub(super) fn draw(&self, canvas: &Canvas, t: f64, theme: &str) -> Result<(), String> {
        self.validate()?;
        let p = palette(theme)?;
        let upper = self.upper();
        let art = Art {
            canvas,
            fonts: fonts(),
            ink: p.ink,
            muted: p.muted,
            accent: p.accent,
            background: p.background,
            items: &self.items,
            unit: self.unit.as_deref().unwrap_or("").trim(),
            // Do not display a fabricated upper bound when all values are zero.
            scale: if upper == 0. { 1. } else { upper },
            time: t.clamp(0., 1.) as f32,
        };
        match self.style {
            Style::Bars | Style::Line => art.plot(matches!(self.style, Style::Line), upper),
            Style::Rank => art.rank(),
            Style::Progress => art.progress(),
            Style::Metrics => art.metrics(),
        }
    }
}

struct Art<'a> {
    canvas: &'a Canvas,
    fonts: FontCollection,
    ink: Color,
    muted: Color,
    accent: Color,
    background: Color,
    items: &'a [Item],
    unit: &'a str,
    scale: f64,
    time: f32,
}

enum Align {
    Left,
    Center,
    Right,
}
use Align::*;

fn pen(color: Color, width: f32, alpha: f32) -> Paint {
    let mut p = Paint::default();
    p.set_anti_alias(true).set_color(color).set_alpha_f(alpha);
    if width > 0. {
        p.set_style(paint::Style::Stroke)
            .set_stroke_width(width)
            .set_stroke_join(paint::Join::Round);
    }
    p
}

impl Art<'_> {
    fn reveal(&self, i: usize) -> f32 {
        let n = self.items.len();
        let (delay, duration) = if n == 1 {
            (0., 1.)
        } else {
            (0.32 * i as f32 / (n - 1) as f32, 0.68)
        };
        let u = ((self.time - delay) / duration).clamp(0., 1.);
        u * u * (3. - 2. * u)
    }

    fn text(
        &self,
        s: &str,
        at: (f32, f32),
        size: f32,
        width: f32,
        color: Color,
        align: Align,
    ) -> Result<(), String> {
        let mut style = TextStyle::new();
        style
            .set_font_families(&[
                "PingFang SC",
                "Microsoft YaHei",
                "Noto Sans CJK SC",
                "sans-serif",
            ])
            .set_font_style(FontStyle::bold())
            .set_font_size(size)
            .set_color(color);
        let mut row = line(s, &style, &self.fonts);
        if row.unresolved_glyphs().is_some_and(|n| n > 0) {
            return Err("缺少图表所需字形".into());
        }
        let length = row.longest_line();
        let fit = (width / length.max(1.)).min(1.);
        let x = match align {
            Left => 0.,
            Center => -length / 2.,
            Right => -length,
        };
        self.canvas.save();
        self.canvas.translate(at);
        self.canvas.scale((fit, fit));
        row.paint(self.canvas, (x, -row.height() / 2.));
        self.canvas.restore();
        Ok(())
    }

    fn rule(&self, x: f32, y: f32, w: f32, h: f32, color: Color, alpha: f32) {
        self.canvas
            .draw_rect(Rect::from_xywh(x, y, w, h), &pen(color, 0., alpha));
    }

    // Rotate horizontal bars for columns. No minimum length or rounding at zero.
    fn bar(&self, at: (f32, f32), length: f32, thickness: f32, alpha: f32, column: bool) {
        if length <= 0. {
            return;
        }
        let h = thickness / 2.;
        let r = 12_f32.min(h).min(length);
        let mut d = Path::new();
        d.move_to((0., -h))
            .line_to((length - r, -h))
            .quad_to((length, -h), (length, -h + r))
            .line_to((length, h - r))
            .quad_to((length, h), (length - r, h))
            .line_to((0., h))
            .close();
        self.canvas.save();
        self.canvas.translate(at);
        if column {
            self.canvas.rotate(-90., None);
        }
        self.canvas.draw_path(&d, &pen(self.accent, 0., alpha));
        self.canvas.restore();
    }

    fn plot(&self, is_line: bool, upper: f64) -> Result<(), String> {
        let n = self.items.len();
        let step = 928. / n as f32;
        let x = |i: usize| {
            if is_line && n == 2 {
                200. + 600. * i as f32
            } else {
                36. + step * (i as f32 + 0.5)
            }
        };
        let height = |i: usize| (550. * self.items[i].value / self.scale) as f32;
        let range = if upper > 0. {
            format!("0 – {upper} {}", self.unit)
        } else {
            self.unit.to_owned()
        };
        if !range.is_empty() {
            self.rule(36., 64., 64., 12., self.accent, 1.);
            self.text(range.trim(), (124., 70.), 46., 830., self.muted, Left)?;
        }
        for i in 0..=4 {
            let (h, alpha) = if i == 0 { (5., 0.54) } else { (3., 0.18) };
            self.rule(36., 710. - 137.5 * i as f32, 928., h, self.muted, alpha);
        }
        if is_line {
            let mut d = Path::new();
            d.move_to((x(0), 710. - height(0)));
            for i in 1..n {
                d.line_to((x(i), 710. - height(i)));
            }
            let edge = x(0) + (x(n - 1) - x(0)) * self.time;
            self.canvas.save();
            self.canvas
                .clip_rect(Rect::from_xywh(0., 0., edge, 1000.), None, false);
            self.canvas.draw_path(&d, &pen(self.accent, 13., 1.));
            d.line_to((x(n - 1), 710.)).line_to((x(0), 710.)).close();
            self.canvas.draw_path(&d, &pen(self.accent, 0., 0.12));
            self.canvas.restore();
            for i in 0..n {
                let center = (x(i), 710. - height(i));
                self.canvas
                    .draw_circle(center, 19., &pen(self.background, 16., 1.));
                self.canvas
                    .draw_circle(center, 19., &pen(self.accent, 0., 1.));
            }
        } else {
            let width = (step * 0.6).min(116.);
            for i in 0..n {
                self.bar((x(i), 710.), height(i), width, 0.24, true);
                // One baseline and one clock: even halfway through a long
                // take the relative heights must not suggest a false ranking.
                self.bar((x(i), 710.), height(i) * self.reveal(0), width, 1., true);
            }
        }
        for (i, item) in self.items.iter().enumerate() {
            let width = (step - 16.).min(2. * x(i).min(1000. - x(i)) - 32.);
            self.text(
                &(item.value + 0.).to_string(),
                (x(i), 790.),
                76.,
                width,
                self.ink,
                Center,
            )?;
            let name = item.label.trim();
            let count = name.chars().count();
            if n >= 4 && count >= 5 && name.chars().all(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
            {
                let split = name.char_indices().nth(count.div_ceil(2)).unwrap().0;
                self.text(&name[..split], (x(i), 873.), 44., width, self.muted, Center)?;
                self.text(&name[split..], (x(i), 926.), 44., width, self.muted, Center)?;
            } else {
                self.text(name, (x(i), 873.), 46., width, self.muted, Center)?;
            }
        }
        Ok(())
    }

    fn rank(&self) -> Result<(), String> {
        let mut sorted: Vec<_> = self.items.iter().collect();
        sorted.sort_by(|a, b| b.value.partial_cmp(&a.value).unwrap());
        let n = sorted.len();
        let step = (928. / n as f32).min(320.);
        let mut place = 1;
        for (i, item) in sorted.iter().enumerate() {
            if i > 0 && item.value != sorted[i - 1].value {
                place = i + 1;
            }
            let y = 500. + (i as f32 - (n - 1) as f32 / 2.) * step;
            let h = (step * 0.22).min(62.);
            self.text(
                &format!("0{place}"),
                (36., y - 30.),
                54.,
                94.,
                self.muted,
                Left,
            )?;
            self.text(
                item.label.trim(),
                (158., y - 30.),
                56.,
                390.,
                self.ink,
                Left,
            )?;
            let figure = format!("{} {}", item.value + 0., self.unit);
            self.text(figure.trim(), (964., y - 30.), 64., 388., self.ink, Right)?;
            let length = (928. * item.value / self.scale) as f32;
            let start = (36., y + 34.);
            self.bar(start, 928., h, 0.12, false);
            self.bar(start, length, h, 0.26, false);
            self.bar(start, length * self.reveal(place - 1), h, 1., false);
        }
        Ok(())
    }

    fn progress(&self) -> Result<(), String> {
        let item = &self.items[0];
        let arc = |fraction: f32, alpha| {
            if fraction > 0. {
                self.canvas.draw_arc(
                    Rect::from_xywh(128., 118., 744., 744.),
                    135.,
                    270. * fraction,
                    false,
                    &pen(self.accent, 64., alpha),
                );
            }
        };
        let ratio = (item.value / self.scale) as f32;
        arc(1., 0.14);
        arc(ratio, 0.3);
        arc(ratio * self.reveal(0), 1.);
        for i in 0..=40 {
            let (dy, dx) = (135. + 270. * i as f32 / 40.).to_radians().sin_cos();
            let (end, width, alpha) = if i % 5 == 0 {
                (460., 7., 0.9)
            } else {
                (441., 4., 0.4)
            };
            self.canvas.draw_line(
                (500. + 424. * dx, 490. + 424. * dy),
                (500. + end * dx, 490. + end * dy),
                &pen(self.muted, width, alpha),
            );
        }
        self.text(
            item.label.trim(),
            (500., 324.),
            64.,
            490.,
            self.muted,
            Center,
        )?;
        self.text(
            &(item.value + 0.).to_string(),
            (500., 490.),
            194.,
            620.,
            self.ink,
            Center,
        )?;
        if !self.unit.is_empty() {
            self.text(self.unit, (500., 654.), 66., 400., self.muted, Center)?;
        }
        self.text("0", (238., 858.), 58., 310., self.muted, Center)?;
        self.text(
            &self.scale.to_string(),
            (762., 858.),
            58.,
            310.,
            self.muted,
            Center,
        )
    }

    fn metrics(&self) -> Result<(), String> {
        let n = self.items.len();
        for (i, item) in self.items.iter().enumerate() {
            // The lead in a three-up layout spans both cells of row zero.
            let cell = if n == 3 { i + 1 } else { i };
            let half = n == 4 || (n == 3 && i > 0);
            let row = if half { cell / 2 } else { i };
            let x = if half {
                260. + (cell % 2) as f32 * 480.
            } else {
                500.
            };
            let y = if n == 1 {
                500.
            } else {
                274. + 452. * row as f32
            };
            let w = if half { 400. } else { 872. };
            let size = if n == 1 {
                230.
            } else if half {
                136.
            } else {
                164.
            };
            let label = if self.unit.is_empty() {
                item.label.trim().to_owned()
            } else {
                format!("{} · {}", item.label.trim(), self.unit)
            };
            self.text(&label, (x, y - size * 0.75), 58., w, self.muted, Center)?;
            self.text(
                &(item.value + 0.).to_string(),
                (x, y + 14.),
                size,
                w,
                self.ink,
                Center,
            )?;
            let base = y + size * 0.88;
            let left = x - w / 2.;
            let length = w * (item.value / self.scale) as f32;
            self.rule(left, base, w, 14., self.accent, 0.14);
            self.rule(left, base, length, 14., self.accent, 0.26);
            self.rule(left, base, length * self.reveal(i), 14., self.accent, 1.);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use skia_safe::{surfaces, AlphaType, ColorType, ImageInfo};

    #[test]
    fn validates_the_scale_and_text_before_drawing() {
        let mut chart: Chart = serde_json::from_value(json!({
            "style":"progress", "items":[{"label":"A","value":100.01}]
        }))
        .unwrap();
        assert!(chart.validate().is_err());
        chart.max = Some(100.01);
        assert!(chart.validate().is_ok());
        chart.items[0].value = 0.;
        for bad in [0., -1., 99999.01, 1.001, f64::INFINITY] {
            chart.max = Some(bad);
            assert!(chart.validate().is_err());
        }
        chart.max = None;
        for bad in [-1., 0.001, f64::NAN] {
            chart.items[0].value = bad;
            assert!(chart.validate().is_err());
        }
        chart.items[0].value = 0.29;
        chart.items[0].label = "🌙".repeat(8);
        chart.unit = Some("🌙".repeat(4));
        assert!(chart.validate().is_ok());
        for bad in ["", "   ", "123456789", "A\nB", "A\u{2028}B"] {
            chart.items[0].label = bad.into();
            assert!(chart.validate().is_err());
        }
        for bad in [
            json!({"style":"metrics","items":[], "extra":0}),
            json!({"style":"metrics","items":[{"label":"A","value":0,"extra":0}]}),
            json!({"style":"metrics","items":[], "unit":null}),
            json!({"style":"metrics","items":[], "max":null}),
            json!({"style":"pie","items":[]}),
        ] {
            assert!(serde_json::from_value::<Chart>(bad).is_err());
        }
    }

    fn frame(chart: &Chart, t: f64) -> Vec<u8> {
        let mut surface = surfaces::raster_n32_premul((300, 300)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::TRANSPARENT);
        canvas.scale((0.3, 0.3));
        chart.draw(canvas, t, "orbit").unwrap();
        let info = ImageInfo::new((300, 300), ColorType::Alpha8, AlphaType::Premul, None);
        let mut mask = vec![0; 300 * 300];
        assert!(surface.read_pixels(&info, &mut mask, 300, (0, 0)));
        assert!(mask.iter().any(|a| *a > 0));
        assert!(mask
            .as_chunks::<300>()
            .0
            .iter()
            .all(|row| row[0] == 0 && row[299] == 0));
        assert!(mask[..300]
            .iter()
            .chain(&mask[299 * 300..])
            .all(|a| *a == 0));
        mask
    }

    #[test]
    fn charts_seek_reproducibly_and_accept_all_zero_data() {
        for (style, min, max) in [
            (Style::Bars, 2, 6),
            (Style::Rank, 2, 6),
            (Style::Line, 2, 6),
            (Style::Progress, 1, 1),
            (Style::Metrics, 1, 4),
        ] {
            let mut chart = Chart {
                style,
                items: vec![],
                unit: Some("%".into()),
                max: None,
            };
            for n in 0..=max + 1 {
                chart.items = vec![
                    Item {
                        label: "Data".into(),
                        value: 0.
                    };
                    n
                ];
                assert_eq!(chart.validate().is_ok(), (min..=max).contains(&n));
                if n == max {
                    frame(&chart, 1.);
                    chart.items[0].value = 72.25;
                    let end = frame(&chart, 1.);
                    let mid = frame(&chart, 0.5);
                    assert!(end != mid && mid != frame(&chart, 0.), "{style:?}");
                    assert!(end == frame(&chart, 1.), "{style:?}");
                }
            }
        }
    }
}
