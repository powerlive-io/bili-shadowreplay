//! A shape has the same centered, uniformly scaled bounds as a sticker.
//! Its source is a closed set of primitives, never an asset identifier.
use super::*;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Line,
}

impl ShapeKind {
    pub fn src(self) -> &'static str {
        match self {
            Self::Rect => "shape:rect",
            Self::Ellipse => "shape:ellipse",
            Self::Line => "shape:line",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeStyle {
    fill: String,
    #[serde(default)]
    radius: f32,
}

impl Element {
    /// Also used by timeline validation before accepting editor-supplied PNGs.
    pub fn validate_shape(&self) -> Result<()> {
        self.shape_paint().map(|_| ())
    }

    pub(super) fn shape_paint(&self) -> Result<(ShapeKind, Color, f32)> {
        let Layer::Sticker {
            src,
            size,
            aspect,
            shape: Some(style),
            ..
        } = &self.layer
        else {
            return Err("缺少图形样式".into());
        };
        let kind = [ShapeKind::Rect, ShapeKind::Ellipse, ShapeKind::Line]
            .into_iter()
            .find(|kind| kind.src() == src.as_str())
            .ok_or("无效的图形类型")?;
        // A 2px side can round down by one ulp after decoding size/aspect.
        let short = size * aspect.min(1.) / aspect.max(1.);
        if !(2.0..=1600.).contains(size)
            || !aspect.is_finite()
            || short < 2. - f32::EPSILON * 2.
            || !(0.0..=800.).contains(&style.radius)
        {
            return Err("图形宽高须在 2–1600 之间，圆角须在 0–800 之间".into());
        }
        Ok((kind, color(&style.fill)?, style.radius.min(short / 2.)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bad_geometry_never_falls_back_to_an_asset() {
        for patch in [
            json!({"src":"shape:../../file.svg"}),
            json!({"src":"https://example.org/image.png"}),
            json!({"shape":null}),
            json!({"shape":{"fill":"#ffffff","path":"M0 0"}}),
            json!({"shape":{"fill":"url(bad)"}}),
            json!({"shape":{"fill":"#ffffff","radius":-1}}),
            json!({"aspect":451}),
            json!({"size":1601}),
        ] {
            let mut raw = json!({"id":1,"kind":"sticker","src":"shape:rect",
                "x":960,"y":540,"rotation":0,"flip":false,"size":900,"aspect":450,
                "shape":{"fill":"#85E3FF","radius":0}});
            raw.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            if let Ok(element) = serde_json::from_value::<Element>(raw) {
                assert!(element.validate_shape().is_err(), "{patch}");
                assert!(element.render_overlay(|_| panic!("asset lookup")).is_err());
            }
        }
    }
}
