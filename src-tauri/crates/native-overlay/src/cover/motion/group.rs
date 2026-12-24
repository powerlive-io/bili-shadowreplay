//! A group is one seekable sticker, not another timeline. Every child uses
//! the same square coordinates and normalized time, even after a trim.
use super::{chart::Chart, route::Route, sequence::Sequence, *};
use skia_safe::{canvas::SaveLayerRec, ClipOp, Path};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionGroup {
    layers: Vec<Layer>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mask {
    Circle,
    Iris,
    Wipe,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default = "full_size")]
    size: f64,
    #[serde(default)]
    start: f64,
    #[serde(default = "full_time")]
    end: f64,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    mask: Option<Mask>,
    #[serde(default)]
    blur: f64,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    route: Option<Route>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    chart: Option<Chart>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    sequence: Option<Sequence>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    group: Option<MotionGroup>,
}

fn full_size() -> f64 {
    1000.
}
fn full_time() -> f64 {
    1.
}

impl MotionGroup {
    pub fn validate(&self) -> Result<()> {
        self.check(1, &mut 8)
    }

    fn check(&self, depth: usize, budget: &mut usize) -> Result<()> {
        if depth > 3 || self.layers.is_empty() || self.layers.len() > *budget {
            return Err("组件组不能为空，最多嵌套三级，合计最多八层（包括子组）".into());
        }
        *budget -= self.layers.len();
        for (i, layer) in self.layers.iter().enumerate() {
            layer
                .check(depth, budget)
                .map_err(|e| format!("图层 {}：{e}", i + 1))?;
        }
        Ok(())
    }

    pub(super) fn draw(&self, canvas: &Canvas, t: f64, theme: &str, panel: bool) -> Result<()> {
        for layer in &self.layers {
            if t < layer.start {
                continue;
            }
            let local = ((t - layer.start) / (layer.end - layer.start)).min(1.);
            let count = canvas.save();
            let result = layer.draw(canvas, local, theme, panel);
            canvas.restore_to_count(count);
            result?;
        }
        Ok(())
    }
}

impl Layer {
    fn check(&self, depth: usize, budget: &mut usize) -> Result<()> {
        if !(100.0..=1000.).contains(&self.size)
            || !(0.0..=1000. - self.size).contains(&self.x)
            || !(0.0..=1000. - self.size).contains(&self.y)
            || !(0.0..=16.).contains(&self.blur)
            || !(0. <= self.start && self.start < self.end && self.end <= 1.)
        {
            return Err(
                "图层须放入千单位画布，边长 100–1000，模糊 0–16，起止满足 0 ≤ start < end ≤ 1"
                    .into(),
            );
        }
        match (&self.route, &self.chart, &self.sequence, &self.group) {
            (Some(route), None, None, None) => route.validate(),
            (None, Some(chart), None, None) => chart.validate(),
            (None, None, Some(sequence), None) => sequence.validate(),
            (None, None, None, Some(group)) => group.check(depth + 1, budget),
            _ => Err("每层仅可指定一个 route、chart、sequence 或 group".into()),
        }
    }

    fn draw(&self, canvas: &Canvas, t: f64, theme: &str, panel: bool) -> Result<()> {
        canvas.translate((self.x as f32, self.y as f32));
        let scale = (self.size / 1000.) as f32;
        canvas.scale((scale, scale));
        let width = if matches!(self.mask, Some(Mask::Wipe)) {
            1000. * t as f32
        } else {
            1000.
        };
        canvas.clip_rect(Rect::from_wh(width, 1000.), ClipOp::Intersect, true);
        if let Some(mask @ (Mask::Circle | Mask::Iris)) = self.mask {
            let r = if matches!(mask, Mask::Circle) {
                500.
            } else {
                708. * t as f32
            };
            let rect = Rect::from_xywh(500. - r, 500. - r, r * 2., r * 2.);
            canvas.clip_path(&Path::oval(rect, None), ClipOp::Intersect, true);
        }
        if self.blur > 0. {
            let sigma = self.blur as f32;
            let mut paint = Paint::default();
            paint.set_image_filter(image_filters::blur((sigma, sigma), None, None, None));
            canvas.save_layer(&SaveLayerRec::default().paint(&paint));
            canvas.clip_rect(Rect::from_wh(1000., 1000.), ClipOp::Intersect, false);
        }
        if let Some(route) = &self.route {
            route.draw(canvas, t, theme, panel)
        } else if let Some(chart) = &self.chart {
            chart.draw(canvas, t, theme)
        } else if let Some(sequence) = &self.sequence {
            sequence.draw(canvas, t, theme)
        } else {
            self.group
                .as_ref()
                .ok_or("缺少图层")?
                .draw(canvas, t, theme, panel)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn accepts(layers: Value) -> bool {
        serde_json::from_value::<MotionGroup>(json!({"layers":layers}))
            .is_ok_and(|group| group.validate().is_ok())
    }

    #[test]
    fn layers_have_one_source_and_a_single_tree_wide_budget() {
        let route = json!({"points":[{"x":70,"y":150},{"x":800,"y":600}]});
        let leaf = json!({"route":route});
        let branch = |layers: Vec<Value>| json!({"group":{"layers":layers}});
        assert!(accepts(json!([
            branch(vec![leaf.clone(); 4]),
            branch(vec![leaf.clone(); 2])
        ])));
        assert!(!accepts(json!([
            branch(vec![leaf.clone(); 4]),
            branch(vec![leaf.clone(); 3])
        ])));
        let nested = branch(vec![branch(vec![leaf.clone()])]);
        assert!(accepts(json!([nested])));
        assert!(!accepts(json!([branch(vec![nested])])));
        assert!(!accepts(json!([])));
        assert!(!accepts(json!([{}])));
        assert!(!accepts(json!([{"route":route,"group":{"layers":[leaf]}}])));
        for (key, value) in [
            ("x", json!(1)),
            ("y", json!(-1)),
            ("size", json!(99)),
            ("start", json!(1)),
            ("end", json!(0)),
            ("blur", json!(17)),
            ("mask", json!("other")),
            ("chart", Value::Null),
            ("script", json!("anything")),
        ] {
            let mut invalid = leaf.clone();
            invalid[key] = value;
            assert!(!accepts(json!([invalid])), "{key}");
        }
    }

    #[test]
    fn nested_clock_hides_before_start_then_holds_without_leaking_outside_bounds() {
        let element: MotionElement = serde_json::from_value(json!({
            "kind":"sticker","id":1,"x":960,"y":540,"rotation":0,"flip":false,"size":500,
            "src":"motion:group","aspect":1,"motion":{"theme":"paper","seconds":4,
                "group":{"layers":[{"start":0.25,"size":500,"mask":"circle","end":0.75,
                    "group":{"layers":[{"blur":4,"mask":"wipe","start":0.5,
                        "route":{"points":[{"x":100,"y":500},{"x":900,"y":500}]}
                    }]}
                }]}
            }
        }))
        .unwrap();
        assert!(element.bgra(1.9).unwrap().iter().all(|b| *b == 0));
        let end = element.bgra(4.).unwrap();
        assert!(end == element.bgra(3.).unwrap());
        let middle = element.bgra(2.5).unwrap();
        assert!(middle != end && middle == element.bgra(2.5).unwrap());
        let stride = element.dimensions().0 as usize;
        let painted = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|(_, p)| p[3] != 0)
                .map(|(i, _)| (i % stride, i / stride))
                .collect::<Vec<_>>()
        };
        assert!(!painted(&middle).is_empty());
        assert!(painted(&middle).iter().all(|&(x, y)| x <= 126 && y <= 251));
        assert!(painted(&end).iter().any(|&(x, _)| x > 126));
    }
}
