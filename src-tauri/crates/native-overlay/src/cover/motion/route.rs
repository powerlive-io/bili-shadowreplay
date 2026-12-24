//! Seekable route in 1000-unit artwork space. Keep the sampling, label placement
//! and paint order in sync with src/lib/components/project/motion-route.ts.
use super::{fonts, line, palette, present, Palette};
use serde::{Deserialize, Serialize};
use skia_safe::{
    gradient_shader, paint, textlayout::TextStyle, Canvas, Color, FontStyle, Paint, Path,
    PathEffect, RRect, Rect, TileMode,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    points: Vec<Node>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    curve: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    marker: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    trail: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    glow: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    x: f64,
    y: f64,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    label: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    at: Option<f64>,
}

impl Route {
    pub fn validate(&self) -> Result<(), String> {
        if !(2..=8).contains(&self.points.len())
            || !matches!(self.curve.as_deref(), None | Some("smooth" | "straight"))
            || !matches!(
                self.marker.as_deref(),
                None | Some("packet" | "dot" | "arrow")
            )
        {
            return Err("路径需要 2–8 个节点、有效的曲线类型和标记".into());
        }
        for p in &self.points {
            if !(40.0..=960.).contains(&p.x) || !(40.0..=960.).contains(&p.y) {
                return Err("路径节点坐标必须在 40–960 之间".into());
            }
            if p.label.as_ref().is_some_and(|s| {
                s.trim().is_empty()
                    || s.chars().count() > 8
                    || s.chars()
                        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            }) {
                return Err("路径节点标签必须为 1–8 个单行字符".into());
            }
        }
        if self.points.iter().any(|p| p.at.is_some())
            && (self.points[0].at != Some(0.)
                || self.points.last().unwrap().at != Some(1.)
                || !self
                    .points
                    .windows(2)
                    .all(|p| matches!((p[0].at, p[1].at), (Some(a), Some(b)) if a < b)))
        {
            return Err("路径节点时刻必须全部省略，或从 0 到 1 严格递增".into());
        }
        Ok(())
    }
}

const STEPS: usize = 48;

#[derive(Clone, Copy)]
struct Sample {
    x: f64,
    y: f64,
    d: f64,
}

impl Sample {
    fn xy(self) -> (f32, f32) {
        (self.x as f32, self.y as f32)
    }
}

impl Route {
    // Bound mirrored cubic handles by the shorter adjacent leg and by the
    // viewport. Coincident nodes have zero handles, allowing timed pauses.
    fn handle(&self, i: usize) -> (f64, f64) {
        let p = &self.points[i];
        let a = &self.points[i.saturating_sub(1)];
        let b = self.points.get(i + 1).unwrap_or(p);
        let left = (p.x - a.x).hypot(p.y - a.y);
        let right = (b.x - p.x).hypot(b.y - p.y);
        let k = if i == 0 || i + 1 == self.points.len() {
            1. / 3.
        } else if left + right > 0. {
            left.min(right) / (3. * (left + right))
        } else {
            0.
        };
        let limit = |v: f64, delta: f64| {
            let room = (v - 40.).min(960. - v);
            (delta * k).clamp(-room, room)
        };
        (limit(p.x, b.x - a.x), limit(p.y, b.y - a.y))
    }

    fn track(&self) -> Vec<Sample> {
        let mut samples = Vec::with_capacity((self.points.len() - 1) * STEPS + 1);
        let first = &self.points[0];
        let mut last = Sample {
            x: first.x,
            y: first.y,
            d: 0.,
        };
        samples.push(last);
        let straight = self.curve.as_deref() == Some("straight") || self.points.len() == 2;
        let mut start = self.handle(0);
        for i in 1..self.points.len() {
            let a = &self.points[i - 1];
            let b = &self.points[i];
            let end = self.handle(i);
            for j in 1..=STEPS {
                let u = j as f64 / STEPS as f64;
                let v = 1. - u;
                let axis = |a: f64, b: f64, h0: f64, h1: f64| {
                    if j == STEPS {
                        b
                    } else if straight {
                        a + u * (b - a)
                    } else {
                        a + u * u * (1. + 2. * v) * (b - a) + 3. * u * v * (v * h0 - u * h1)
                    }
                };
                let x = axis(a.x, b.x, start.0, end.0);
                let y = axis(a.y, b.y, start.1, end.1);
                last = Sample {
                    x,
                    y,
                    d: last.d + (x - last.x).hypot(y - last.y),
                };
                samples.push(last);
            }
            start = end;
        }
        samples
    }

    fn distance_at(&self, samples: &[Sample], t: f64) -> f64 {
        let Some(i) = self
            .points
            .iter()
            .position(|p| p.at.is_some_and(|at| at >= t))
        else {
            return t * samples.last().unwrap().d;
        };
        let end = self.points[i].at.unwrap();
        let b = samples[i * STEPS].d;
        if i == 0 || t == end {
            return b;
        }
        let start = self.points[i - 1].at.unwrap();
        let a = samples[(i - 1) * STEPS].d;
        a + (b - a) * ((t - start) / (end - start))
    }
}

// Position, heading and end of the visible prefix on the same sampled chord.
fn locate(samples: &[Sample], d: f64) -> ((f32, f32), f32, usize) {
    let i = samples.partition_point(|p| p.d == 0. || p.d < d);
    if i == samples.len() {
        return (samples.last().unwrap().xy(), 0., i);
    }
    let (a, b) = (samples[i - 1], samples[i]);
    let u = (d - a.d) / (b.d - a.d);
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    (
        ((a.x + u * dx) as f32, (a.y + u * dy) as f32),
        dy.atan2(dx).to_degrees() as f32,
        i,
    )
}

#[derive(Clone, Copy, Default)]
struct Label {
    x: f64,
    y: f64,
    half: f64,
}

// Penalize other labels and nodes first, then any part of the route (including
// future positions). A label must not jump as the playhead passes it.
fn place_label(p: &Node, half: f64, samples: &[Sample], placed: &[Label], extra: f64) -> Label {
    let mut best = f64::INFINITY;
    let mut label = Label::default();
    let gap = 78. + extra;
    for (dx, dy) in [
        (0., -gap),
        (0., gap),
        (half + 45., 0.),
        (-half - 45., 0.),
        (half + 16., -gap),
        (-half - 16., -gap),
        (half + 16., gap),
        (-half - 16., gap),
        (0., -154.),
        (0., 154.),
    ] {
        let x = (p.x + dx).clamp(half + 10., 990. - half);
        let y = (p.y + dy).clamp(42. + extra, 958. - extra);
        let mut cost = (x - p.x).hypot(y - p.y);
        for q in placed {
            if (x - q.x).abs() < half + q.half + 8. && (y - q.y).abs() < 72. + 2. * extra {
                cost += 10000.;
            }
        }
        for (i, q) in samples.iter().enumerate() {
            if (x - q.x).abs() < half + 38. && (y - q.y).abs() < 70. + extra {
                cost += if i % STEPS == 0 { 10000. } else { 100. };
            }
        }
        if cost < best {
            best = cost;
            label = Label { x, y, half };
        }
    }
    label
}

fn fill(color: Color, alpha: f32) -> Paint {
    let mut pen = Paint::default();
    pen.set_anti_alias(true).set_color(color).set_alpha_f(alpha);
    pen
}

fn stroke(color: Color, width: f32, alpha: f32) -> Paint {
    let mut pen = fill(color, alpha);
    pen.set_style(paint::Style::Stroke)
        .set_stroke_width(width)
        .set_stroke_cap(paint::Cap::Round)
        .set_stroke_join(paint::Join::Round);
    pen
}

impl Route {
    pub(super) fn draw(
        &self,
        canvas: &Canvas,
        t: f64,
        theme: &str,
        panel: bool,
    ) -> Result<(), String> {
        self.validate()?;
        if !t.is_finite() {
            return Err("无效的路径进度".into());
        }
        let t = t.clamp(0., 1.);
        let &Palette {
            background,
            accent,
            muted,
            ink,
        } = palette(theme)?;
        let glow = self.glow.unwrap_or(true);

        let samples = self.track();
        let d = self.distance_at(&samples, t);
        let (head, angle, end) = locate(&samples, d);
        let mut guide = Path::new();
        let mut progress = Path::new();
        guide.move_to(samples[0].xy());
        progress.move_to(samples[0].xy());
        for (i, p) in samples.iter().enumerate().skip(1) {
            guide.line_to(p.xy());
            if i < end {
                progress.line_to(p.xy());
            }
        }
        canvas.draw_path(
            &guide,
            stroke(muted, 5., 0.65).set_path_effect(PathEffect::dash(&[11., 15.], 0.)),
        );
        if d > 0. {
            progress.line_to(head);
            if glow {
                canvas.draw_path(&progress, &stroke(accent, 34., 0.08));
                canvas.draw_path(&progress, &stroke(accent, 22., 0.16));
            }
            canvas.draw_path(&progress, &stroke(background, 15., 1.));
            canvas.draw_path(&progress, &stroke(accent, 10., 1.));
            if self.trail.unwrap_or(true) {
                for i in 1..=4 {
                    let offset = 32. + i as f64 * 23.;
                    if d <= offset {
                        break;
                    }
                    let p = locate(&samples, d - offset).0;
                    let i = i as f32;
                    canvas.draw_circle(p, 13. - i * 1.6, &fill(accent, 1. - i * 0.12));
                    canvas.draw_circle(p, 8. - i, &fill(ink, 1. - i * 0.16));
                }
            }
        }

        let mut placed = Vec::new();
        // In a small recording inset 42 units would be only ~15 px at
        // 1080p. Give short callouts room without squeezing long labels.
        let compact = panel
            && self.points.len() <= 4
            && self
                .points
                .iter()
                .filter_map(|p| p.label.as_ref())
                .all(|s| s.chars().count() <= 4);
        let extra = if compact { 22. } else { 0. };
        let mut style = TextStyle::new();
        style
            .set_font_families(&[
                "PingFang SC",
                "Microsoft YaHei",
                "Noto Sans CJK SC",
                "sans-serif",
            ])
            .set_font_style(FontStyle::bold())
            .set_font_size(if compact { 80. } else { 42. });
        let fonts = std::cell::LazyCell::new(fonts);
        for (i, p) in self.points.iter().enumerate() {
            let node = samples[i * STEPS];
            let reached = p.at.map_or(node.d <= d, |at| at <= t);
            let c = if reached { accent } else { muted };
            let ring = if reached {
                stroke(c, 6., 1.)
            } else {
                stroke(c, 4., 0.8)
            };
            canvas.draw_circle(node.xy(), 24., &fill(background, 1.));
            canvas.draw_circle(node.xy(), 19., &ring);
            canvas.draw_circle(node.xy(), if reached { 10. } else { 5. }, &fill(c, 1.));
            let Some(label) = &p.label else { continue };
            style.set_color(if reached { ink } else { muted });
            let mut text = line(label, &style, &fonts);
            if text.unresolved_glyphs().is_some_and(|n| n > 0) {
                return Err("缺少路径节点标签所需字形".into());
            }
            let width = text.longest_line();
            let half = (width / 2.).min(168.) + 16.;
            let pos = place_label(p, half as f64, &samples, &placed, extra);
            placed.push(pos);
            let (x, y) = (pos.x as f32, pos.y as f32);
            let radius = 32. + extra as f32;
            let plate = Rect::from_xywh(x - half, y - radius, 2. * half, radius * 2.);
            canvas.draw_round_rect(plate, 12., 12., &fill(background, 0.96));
            canvas.save();
            canvas.translate((x, y));
            canvas.scale(((336. / width.max(1.)).min(1.), 1.));
            text.paint(canvas, (-width / 2., -text.height() / 2.));
            canvas.restore();
        }

        canvas.save();
        canvas.translate(head);
        canvas.rotate(angle, None);
        if glow {
            let halo = gradient_shader::radial(
                (0., 0.),
                40.,
                &[accent, accent, accent.with_a(0)][..],
                Some(&[0., 0.375, 1.][..]),
                TileMode::Clamp,
                None,
                None,
            );
            canvas.draw_circle((0., 0.), 40., fill(accent, 0.75).set_shader(halo));
        }
        let gradient = gradient_shader::linear(
            ((0., -20.), (0., 16.)),
            &[ink, accent][..],
            None,
            TileMode::Clamp,
            None,
            None,
        );
        let shape = match self.marker.as_deref() {
            Some("arrow") => Path::from_svg("M34 0L-23 -24L-13 0L-23 24Z").unwrap(),
            Some("dot") => Path::circle((0., 0.), 20., None),
            _ => Path::rrect(
                RRect::new_rect_xy(Rect::from_xywh(-28., -19., 56., 38.), 10., 10.),
                None,
            ),
        };
        canvas.draw_path(&shape, &stroke(background, 9., 1.));
        canvas.draw_path(&shape, fill(accent, 1.).set_shader(gradient));
        if matches!(self.marker.as_deref(), None | Some("packet")) {
            let chevrons = Path::from_svg("M-13 -9L-4 0L-13 9M4 -9L13 0L4 9").unwrap();
            canvas.draw_path(&chevrons, &stroke(background, 5., 1.));
        }
        canvas.restore();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_labels_fields_bounds_and_complete_timing() {
        let valid = json!({"points":[{"x":40,"y":960,"label":"🛰一二三四五六七","at":0},
            {"x":500,"y":500,"at":0.4},{"x":960,"y":40,"at":1}]});
        let route: Route = serde_json::from_value(valid.clone()).unwrap();
        route.validate().unwrap();
        for (key, value) in [
            ("x", json!(39.99)),
            ("y", json!(961)),
            ("label", json!("")),
            ("label", json!("123456789")),
            ("label", json!("a\u{2028}b")),
            ("at", json!(0)),
            ("at", json!(1)),
        ] {
            let mut bad = valid.clone();
            bad["points"][1][key] = value;
            assert!(serde_json::from_value::<Route>(bad)
                .unwrap()
                .validate()
                .is_err());
        }
        let mut bad = valid;
        bad["points"][1] = json!({"x":500,"y":500});
        assert!(serde_json::from_value::<Route>(bad.clone())
            .unwrap()
            .validate()
            .is_err());
        bad["points"][1]["extra"] = json!(true);
        assert!(serde_json::from_value::<Route>(bad).is_err());
    }

    #[test]
    fn interpolates_by_arc_length_and_respects_explicit_pauses() {
        let mut route: Route = serde_json::from_value(json!({"curve":"straight","points":[
            {"x":100,"y":100}, {"x":300,"y":100}, {"x":300,"y":100}, {"x":300,"y":700}
        ]}))
        .unwrap();
        let samples = route.track();
        let seek = |r: &Route, t| locate(&samples, r.distance_at(&samples, t)).0;
        assert_eq!(seek(&route, 0.5), (300., 300.));
        for (p, at) in route.points.iter_mut().zip([0., 0.5, 0.75, 1.]) {
            p.at = Some(at);
        }
        route.validate().unwrap();
        assert_eq!(seek(&route, 1.), (300., 700.));
        assert_eq!(seek(&route, 0.6), (300., 100.));
        assert_eq!(seek(&route, 0.25), (200., 100.));
        assert_eq!(seek(&route, 0.), (100., 100.));
    }

    #[test]
    fn curves_and_labels_stay_in_bounds_at_extreme_turns() {
        let route: Route = serde_json::from_value(json!({"points":[
            {"x":40,"y":40}, {"x":960,"y":41}, {"x":959,"y":42}, {"x":40,"y":960}
        ]}))
        .unwrap();
        let samples = route.track();
        assert!(samples
            .iter()
            .all(|s| (40.0..=960.).contains(&s.x) && (40.0..=960.).contains(&s.y)));
        let mut placed = vec![];
        for (i, p) in route.points.iter().enumerate() {
            assert_eq!(samples[i * STEPS].xy(), (p.x as f32, p.y as f32));
            let pos = place_label(p, 184., &samples, &placed, 0.);
            assert!((194.0..=806.).contains(&pos.x) && (42.0..=958.).contains(&pos.y));
            placed.push(pos);
        }
    }
}
