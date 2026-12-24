//! Keep layout, contours and timing in sync with motion-sequence.ts.
use super::{fonts, line, palette};
use skia_safe::{
    paint,
    textlayout::{FontCollection, TextStyle},
    Canvas, Color, FontStyle, Paint, Path,
};
use std::f32::consts::PI;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sequence {
    style: String,
    items: Vec<SequenceItem>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SequenceItem {
    label: String,
    detail: String,
}

impl Sequence {
    pub fn validate(&self) -> Result<(), String> {
        let count = match self.style.as_str() {
            "compare" => 2..=2,
            "profile" => 1..=1,
            "timeline" | "steps" | "replay" => 2..=4,
            _ => return Err("未知的图解样式".into()),
        };
        if !count.contains(&self.items.len()) {
            return Err("对比需要 2 项，人物介绍需要 1 项，其他图解需要 2–4 项".into());
        }
        let valid = |s: &str, limit: usize| {
            s.chars().take(limit + 1).count() <= limit
                && !trim(s).is_empty()
                && !s
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        };
        for (i, item) in self.items.iter().enumerate() {
            if !valid(&item.label, 8) || !valid(&item.detail, 16) {
                return Err(format!(
                    "图解第 {} 项需单行标题 1–8 字、说明 1–16 字",
                    i + 1
                ));
            }
        }
        Ok(())
    }

    pub(super) fn draw(&self, canvas: &Canvas, t: f64, theme: &str) -> Result<(), String> {
        self.validate()?;
        if !t.is_finite() {
            return Err("图解进度无效".into());
        }
        let p = palette(theme)?;
        let scene = Scene {
            items: &self.items,
            canvas,
            fonts: fonts(),
            ink: p.ink,
            muted: p.muted,
            accent: p.accent,
            background: p.background,
        };
        let t = t.clamp(0., 1.) as f32;
        match self.style.as_str() {
            "compare" => scene.compare(t),
            "timeline" => scene.timeline(t),
            "steps" => scene.steps(t),
            "profile" => scene.profile(t),
            "replay" => scene.replay(t),
            _ => unreachable!("validated sequence style"),
        }
    }
}

fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

// Count scalars for the wire limits, but never split a grapheme in the artwork.
// As in graphic stories, prefer phrase boundaries over a mathematically even cut.
fn rows(text: &str) -> Vec<&str> {
    let chars: Vec<_> = text.grapheme_indices(true).collect();
    let n = chars.len();
    if n <= 8 {
        return vec![text];
    }
    let at = (n - 8..=8)
        .min_by_key(|&i| {
            let (a, b) = (chars[i - 1].1, chars[i].1);
            let penalty = if "，。；：、！？）】》”.!?,:".contains(b) || "（【《“".contains(a)
            {
                100
            } else if a.bytes().any(|c| c.is_ascii_alphanumeric())
                && b.bytes().any(|c| c.is_ascii_alphanumeric())
            {
                10
            } else if "，。；：、！？ ".contains(a) {
                0
            } else {
                3
            };
            penalty + i.abs_diff(n.div_ceil(2))
        })
        .unwrap();
    let (first, second) = text.split_at(chars[at].0);
    vec![trim(first), trim(second)]
}

fn ease(value: f32) -> f32 {
    let u = value.clamp(0., 1.);
    u * u * (3. - 2. * u)
}

fn paint(color: Color, width: f32, alpha: f32) -> Paint {
    let mut pen = Paint::default();
    pen.set_anti_alias(true).set_color(color).set_alpha_f(alpha);
    if width > 0. {
        pen.set_style(paint::Style::Stroke)
            .set_stroke_width(width)
            .set_stroke_cap(paint::Cap::Round)
            .set_stroke_join(paint::Join::Round);
    }
    pen
}

type Point = (f32, f32);

struct Scene<'a> {
    items: &'a [SequenceItem],
    canvas: &'a Canvas,
    fonts: FontCollection,
    ink: Color,
    muted: Color,
    accent: Color,
    background: Color,
}

impl Scene<'_> {
    fn local(&self, x: f32, y: f32, angle: f32) {
        self.canvas.save();
        self.canvas.translate((x, y));
        if angle != 0. {
            self.canvas.rotate(angle.to_degrees(), None);
        }
    }

    fn mark(&self, d: &'static str, color: Color, width: f32, alpha: f32) {
        let path = Path::from_svg(d).expect("bundled sequence contour");
        self.canvas.draw_path(&path, &paint(color, width, alpha));
    }

    fn circle(&self, center: Point, r: f32, color: Color, width: f32, alpha: f32) {
        self.canvas
            .draw_circle(center, r, &paint(color, width, alpha));
    }

    fn line(&self, a: Point, b: Point, color: Color, width: f32, alpha: f32) {
        self.canvas.draw_line(a, b, &paint(color, width, alpha));
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        value: &str,
        (x, y): Point,
        size: f32,
        width: f32,
        color: Color,
        bold: bool,
        alpha: f32,
        left: bool,
    ) -> Result<(), String> {
        let mut style = TextStyle::new();
        style
            .set_font_families(&[
                "PingFang SC",
                "Microsoft YaHei",
                "Noto Sans CJK SC",
                "sans-serif",
            ])
            .set_font_size(size)
            .set_font_style(if bold {
                FontStyle::bold()
            } else {
                FontStyle::normal()
            })
            .set_color(Color::from_argb(
                (alpha * 255.).round() as u8,
                color.r(),
                color.g(),
                color.b(),
            ));
        let mut row = line(value, &style, &self.fonts);
        if row.unresolved_glyphs().is_some_and(|n| n > 0) {
            return Err("缺少图解所需字形".into());
        }
        let scale = (width / row.longest_line()).min(1.);
        let offset = if left { 0. } else { -row.longest_line() / 2. };
        self.local(x, y, 0.);
        self.canvas.scale((scale, scale));
        row.paint(self.canvas, (offset, -row.height() / 2.));
        self.canvas.restore();
        Ok(())
    }

    fn caption(
        &self,
        i: usize,
        (x, y): Point,
        width: f32,
        (title, detail): Point,
        reveal: f32,
        left: bool,
    ) -> Result<(), String> {
        let alpha = 0.72 + 0.28 * reveal;
        let item = &self.items[i];
        let copy = trim(&item.detail);
        let lines = if width >= 16. * detail {
            vec![copy]
        } else {
            rows(copy)
        };
        self.text(
            trim(&item.label),
            (x, y),
            title,
            width,
            self.ink,
            true,
            alpha,
            left,
        )?;
        for (j, row) in lines.into_iter().enumerate() {
            let baseline = y + title * 0.64 + detail * (0.82 + j as f32 * 1.25);
            self.text(
                row,
                (x, baseline),
                detail,
                width,
                self.muted,
                false,
                alpha,
                left,
            )?;
        }
        Ok(())
    }

    fn compare(&self, t: f32) -> Result<(), String> {
        let close = ease(t / 0.48);
        for i in 0..2 {
            let (sign, color) = if i == 1 {
                (1., self.ink)
            } else {
                (-1., self.accent)
            };
            let x = 500. + sign * (244. + 40. * (1. - close));
            self.local(x, 350., 0.);
            self.circle((0., 0.), 142., color, 0., 1.);
            self.circle((0., 0.), 129., self.background, 4., 1.);
            let letter = if i == 1 {
                "M-50 -78H11C75 -78 80 -19 49 -5C93 12 76 78 12 78H-50ZM-12 -47V-17H9C34 -17 34 -47 9 -47ZM-12 13V47H14C43 47 43 13 14 13Z"
            } else {
                "M-81 75L-24 -75H24L81 75H38L28 44H-28L-38 75ZM-18 12H18L0 -40Z"
            };
            self.mark(letter, self.background, 0., 1.);
            self.canvas
                .rotate((sign * (1. - ease(t / 0.85)) * 1.8).to_degrees(), None);
            self.mark(
                "M-160 0A160 160 0 0 1 0 -160M160 0A160 160 0 0 1 0 160",
                color,
                8.,
                1.,
            );
            self.circle((160., -18.), 5., color, 0., 1.);
            self.circle((-160., 18.), 5., color, 0., 1.);
            self.canvas.restore();
            self.caption(i, (x, 604. - 24. * close), 408., (76., 48.), close, false)?;
        }
        self.local(500., 350., 0.);
        self.canvas
            .scale((1., 0.12 + 0.88 * ease((t - 0.28) / 0.45)));
        self.mark(
            "M48 -176L-60 19H-10L-48 176L60 -28H10Z",
            self.accent,
            0.,
            1.,
        );
        self.canvas.restore();
        Ok(())
    }

    fn timeline(&self, t: f32) -> Result<(), String> {
        let margin = match self.items.len() {
            2 => 256.,
            3 => 200.,
            _ => 140.,
        };
        let head = 60. + 880. * t;
        for k in 0..=44 {
            let x = 60. + 20. * k as f32;
            let r = if k % 5 == 0 { 22. } else { 9. };
            self.line((x, 500. - r), (x, 500. + r), self.muted, 3., 0.5);
        }
        self.line((60., 500.), (940., 500.), self.muted, 4., 1.);
        self.line((60., 500.), (head, 500.), self.accent, 8., 1.);
        self.circle((head, 500.), 12., self.accent, 0., 1.);
        for i in 0..self.items.len() {
            let x = margin + (1000. - 2. * margin) * i as f32 / (self.items.len() - 1) as f32;
            let side = if i % 2 == 1 { 1. } else { -1. };
            let label_x = x.clamp(208., 792.);
            let u = ease((head - x + 110.) / 180.);
            let color = if head >= x { self.accent } else { self.ink };
            let end = 500. + side * 140.;
            self.line((x, 500.), (x, end), self.muted, 3., 1.);
            self.line((x, end), (label_x, end), self.muted, 3., 1.);
            self.circle((label_x, end), 7., color, 0., 1.);
            self.circle((x, 500.), 53., self.background, 0., 1.);
            self.circle((x, 500.), 53., color, 7., 1.);
            self.local(x, 500., PI * (u - 1.));
            self.mark("M0 -33V0L22 13", color, 8., 1.);
            self.circle((0., 0.), 6., color, 0., 1.);
            self.canvas.restore();
            let y = if side < 0. { 180. } else { 704. } - side * (1. - u) * 16.;
            self.caption(i, (label_x, y), 380., (56., 44.), u, false)?;
        }
        Ok(())
    }

    fn steps(&self, t: f32) -> Result<(), String> {
        let n = self.items.len();
        let y = |i: usize| 500. + (i as f32 - (n - 1) as f32 / 2.) * 218.;
        let travel = t * n as f32;
        for i in 0..n - 1 {
            self.local(180., y(i), 0.);
            self.mark(
                "M-112 -50L112 120V268L-112 98Z",
                self.muted,
                0.,
                0.16 + 0.36 * ease(travel - i as f32),
            );
            self.canvas.restore();
        }
        for i in 0..n {
            let u = ease(travel - i as f32);
            let active = i == (travel as usize).min(n - 1);
            self.local(180., y(i), 0.);
            self.mark(
                "M-112 -50L112 -98V50L-112 98Z",
                if active { self.accent } else { self.ink },
                0.,
                1.,
            );
            self.mark("M-96 -30L96 -71M-96 71L96 30", self.background, 3., 0.45);
            self.canvas.restore();
            self.text(
                &format!("0{}", i + 1),
                (180., y(i)),
                76.,
                144.,
                self.background,
                true,
                1.,
                false,
            )?;
            self.caption(
                i,
                (340. + (1. - u) * 32., y(i) - 32.),
                608.,
                (64., 38.),
                u,
                true,
            )?;
        }
        Ok(())
    }

    fn profile(&self, t: f32) -> Result<(), String> {
        self.local(500., 318., 0.);
        self.circle((0., 0.), 224., self.accent, 0., 1.);
        self.circle((0., 0.), 242., self.muted, 3., 1.);
        self.local(0., 0., 1.6 * ease(t) - 1.9);
        self.mark(
            "M-264 0A264 264 0 0 1 0 -264M264 0A264 264 0 0 1 0 264",
            self.accent,
            8.,
            1.,
        );
        for side in [-1., 1.] {
            self.local(264. * side, 0., 0.);
            self.mark(
                "M0 -40Q4 -5 34 0Q4 5 0 40Q-4 5 -34 0Q-4 -5 0 -40Z",
                self.ink,
                0.,
                1.,
            );
            self.canvas.restore();
        }
        self.canvas.restore();
        self.mark("M-159 158Q-147 119 -71 92L-69 41C-156 -31 -106 -160 1 -157Q91 -157 99 -57L126 -13L101 -6L96 41Q93 61 71 60L34 54L34 99Q115 120 136 178A224 224 0 0 1 -159 158Z", self.background, 0., 1.);
        self.mark(
            "M-98 104L-62 86L40 111L67 131L16 122L43 160Z",
            self.ink,
            0.,
            1.,
        );
        self.mark("M-93 -29C-119 -201 54 -206 71 -115", self.ink, 14., 1.);
        self.circle((-72., -12.), 52., self.background, 0., 1.);
        self.circle((-72., -12.), 43., self.ink, 0., 1.);
        self.circle((-72., -12.), 26., self.background, 0., 1.);
        self.circle((-72., -12.), 12., self.accent, 0., 1.);
        self.mark("M-45 12Q-24 85 81 83", self.ink, 7., 1.);
        self.mark("M78 83H108", self.background, 18., 1.);
        self.mark("M60 -47H85", self.accent, 7., 1.);
        self.canvas.restore();
        let u = ease((t - 0.1) / 0.55);
        self.line(
            (500. - 90. * u, 608.),
            (500. + 90. * u, 608.),
            self.accent,
            8.,
            1.,
        );
        self.caption(0, (500., 748. - 32. * u), 872., (104., 54.), u, false)
    }

    fn replay(&self, t: f32) -> Result<(), String> {
        self.mark(
            "M62 348V272H138M862 272H938V348M938 652V728H862M138 728H62V652",
            self.accent,
            8.,
            1.,
        );
        self.mark(
            "M96 404L194 306H806L904 404V596L806 694H194L96 596Z",
            self.muted,
            0.,
            0.09,
        );
        for k in -4..=4 {
            let x = 500. + k as f32 * 76.;
            self.line((x, 338.), (x, 662.), self.muted, 2., 0.18);
        }
        for k in -2..=2 {
            let y = 500. + k as f32 * 50.;
            self.line((112., y), (888., y), self.muted, 2., 0.18);
        }
        self.mark("M148 440L198 390H252V434H200V460H148ZM852 560L802 610H748V566H800V540H852ZM336 606V558H414V606ZM664 394V442H586V394Z", self.muted, 0., 0.42);
        self.circle((500., 500.), 80., self.muted, 3., 0.6);
        self.mark("M500 462L538 500L500 538L462 500Z", self.muted, 4., 1.);
        let points: &[Point] = match self.items.len() {
            2 => &[(264., 372.), (736., 628.)],
            3 => &[(264., 372.), (736., 372.), (500., 628.)],
            _ => &[(264., 372.), (736., 372.), (264., 628.), (736., 628.)],
        };
        let progress = t * (points.len() - 1) as f32;
        let mut target = points[0];
        for i in 1..points.len() {
            let (x, y) = points[i - 1];
            let (dx, dy) = points[i];
            let u = ease(progress - i as f32 + 1.);
            self.line((x, y), (dx, dy), self.muted, 6., 0.45);
            if u > 0. {
                target = (x + (dx - x) * u, y + (dy - y) * u);
                self.line((x, y), target, self.accent, 8., 1.);
            }
        }
        for (i, &(x, y)) in points.iter().enumerate() {
            let color = if progress >= i as f32 {
                self.accent
            } else {
                self.ink
            };
            let end = if y < 500. { 264. } else { 736. };
            self.line((x, y), (x, end), color, 3., 1.);
            self.circle((x, end), 6., color, 0., 1.);
            self.circle((x, y), 38., color, 0., 1.);
            self.text(
                &(i + 1).to_string(),
                (x, y),
                46.,
                58.,
                self.background,
                true,
                1.,
                false,
            )?;
            self.caption(
                i,
                (x, if y < 500. { 80. } else { 812. }),
                416.,
                (56., 44.),
                ease(progress - i as f32 + 1.),
                false,
            )?;
        }
        self.local(target.0, target.1, 0.);
        self.circle((0., 0.), 57., self.accent, 5., 1.);
        self.mark("M0 -76V-48M0 76V48M-76 0H-48M76 0H48", self.accent, 6., 1.);
        self.canvas.restore();
        Ok(())
    }
}
