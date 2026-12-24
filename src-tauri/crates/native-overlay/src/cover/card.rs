//! One picture (and hence one transform and clock) for a title, an optional
//! detail and a vector mark. Mirror layoutCard in cover-elements.ts.
use super::*;
use std::sync::LazyLock;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CardIcon {
    #[default]
    None,
    Signal,
    Replay,
    Spark,
    Person,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CardDesign {
    Live,
    Story,
    Punch,
}

// All distances are in title ems. Rendering never consults the active theme.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metrics {
    pad_x: f32,
    pad_y: f32,
    radius: f32,
    tracking: f32,
    rule: f32,
    icon_size: f32,
    gutter: f32,
    detail_size: f32,
    detail_height: f32,
}

#[derive(Deserialize)]
struct Designs {
    legacy: Metrics,
    live: Metrics,
    story: Metrics,
    punch: Metrics,
}

static DESIGNS: LazyLock<Designs> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../card-designs.json")).expect("bundled card designs")
});

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub design: Option<CardDesign>,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub icon: CardIcon,
    pub accent: Option<String>,
}

impl Card {
    fn icon(&self) -> Option<skia_safe::Path> {
        static PATHS: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
            serde_json::from_str(include_str!("../card-icons.json")).expect("bundled card icons")
        });
        if self.icon == CardIcon::None {
            return None;
        }
        let key = serde_json::to_value(&self.icon).unwrap();
        Some(skia_safe::Path::from_svg(&PATHS[key.as_str().unwrap()]).expect("bundled path"))
    }

    pub(super) fn draw(
        &self,
        canvas: &Canvas,
        text: &Text,
        fonts: &FontCollection,
    ) -> Result<Bounds> {
        if self.detail.chars().count() > 14
            || self.detail.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        {
            return Err("信息卡说明限单行 14 字".into());
        }
        let em = text.font_size;
        let metrics = match self.design {
            None => &DESIGNS.legacy,
            Some(CardDesign::Live) => &DESIGNS.live,
            Some(CardDesign::Story) => &DESIGNS.story,
            Some(CardDesign::Punch) => &DESIGNS.punch,
        };
        let mark = self.icon();
        let gutter = if mark.is_some() {
            metrics.gutter * em
        } else {
            0.
        };
        let mut title_style = text.style()?;
        let mut detail_style = title_style.clone();
        title_style.set_letter_spacing(metrics.tracking * em);
        detail_style
            .set_font_size(em * metrics.detail_size)
            .set_font_style(FontStyle::normal());
        let bg = text.ink.background.as_deref().map(color).transpose()?;
        let accent = match self.accent.as_deref() {
            Some(rgb) if mark.is_some() || self.design.is_some() => color(rgb)?,
            _ => title_style.color(),
        };
        let punch = self.design == Some(CardDesign::Punch) && bg.is_some();
        if let (Some(bg), Some(design)) = (bg, self.design) {
            detail_style.set_color(if design == CardDesign::Punch {
                bg
            } else {
                accent
            });
        }
        let rows = text
            .content
            .split('\n')
            .map(|s| line(s, &title_style, fonts))
            .collect::<Vec<_>>();
        let detail = (!self.detail.trim().is_empty()).then(|| {
            let copy = if self.design.is_some() {
                self.detail.trim()
            } else {
                &self.detail
            };
            line(copy, &detail_style, fonts)
        });
        let top = metrics.pad_y * em;
        let line_height = 1.25 * em;
        let face_height = line_height * rows.len() as f32 + 2. * top;
        let detail_height = if detail.is_some() {
            metrics.detail_height * em
        } else {
            0.
        };
        let rule = metrics.rule * em;
        let height = face_height
            + if punch && detail.is_none() {
                rule
            } else {
                detail_height
            };
        let width = rows
            .iter()
            .chain(detail.iter())
            .map(|p| p.longest_line())
            .fold(em * 0.5, f32::max)
            + gutter
            + 2. * metrics.pad_x * em;
        let mut pen = Paint::default();
        pen.set_anti_alias(true);
        canvas.save();
        canvas.translate((-width / 2., -height / 2.));
        let radius = metrics.radius * em;
        let mut icon_center = (metrics.pad_x + metrics.icon_size / 2.) * em;
        let mut icon_fill = accent;
        if let Some(bg) = bg {
            let mut plate = |x, y, w, h, r, fill: Color| {
                pen.set_color(fill);
                canvas.draw_round_rect(Rect::from_xywh(x, y, w, h), r, r, &pen);
            };
            match self.design {
                Some(CardDesign::Live) => {
                    let rail = if mark.is_some() { gutter } else { rule };
                    plate(0., 0., width, height, radius, accent);
                    plate(rail, 0., width - rail, height, radius, bg);
                    icon_center = rail / 2.;
                    icon_fill = bg;
                }
                Some(CardDesign::Punch) => {
                    plate(0., 0., width, height, radius, accent);
                    plate(gutter, 0., width - gutter, face_height, radius, bg);
                    icon_center = gutter / 2.;
                    icon_fill = bg;
                }
                Some(CardDesign::Story) => {
                    plate(0., 0., width, height, radius, bg);
                    let length = (1.6 * em).min(width / 2.);
                    plate((width - length) / 2., 0., length, rule, 0., accent);
                    if mark.is_some() {
                        plate(
                            gutter + 0.18 * em,
                            top,
                            rule / 2.,
                            height - 2. * top,
                            0.,
                            accent,
                        );
                    }
                }
                None => plate(0., 0., width, height, radius, bg),
            }
        }
        if let Some(path) = mark {
            let size = metrics.icon_size * em;
            let scale = size / 24.;
            pen.set_color(icon_fill);
            canvas.save();
            canvas.translate((icon_center - size / 2., (height - size) / 2.));
            canvas.scale((scale, scale));
            canvas.draw_path(&path, &pen);
            canvas.restore();
        }
        let mut missing_glyphs = false;
        let x = gutter + metrics.pad_x * em;
        let mut y = top;
        for mut row in rows {
            missing_glyphs |= row.unresolved_glyphs().is_some_and(|count| count > 0);
            row.paint(canvas, (x, y + (line_height - row.height()) / 2.));
            y += line_height;
        }
        if let Some(mut detail) = detail {
            missing_glyphs |= detail.unresolved_glyphs().is_some_and(|count| count > 0);
            if punch {
                y += top;
            }
            detail.paint(canvas, (x, y + (detail_height - detail.height()) / 2.));
        }
        canvas.restore();
        Ok(Bounds {
            width,
            height,
            margin: em * 0.08,
            missing_glyphs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_card_designs_draw_broadcast_plates() {
        let mut text: Text = serde_json::from_value(serde_json::json!({
            "font":"","fontSize":60,"align":"left","bold":true,"fill":"#FFFFFF",
            "background":"#10223A","strokeWidth":0,"shadow":false,"content":"Go",
            "card":{"detail":"Replay","accent":"#98F5D6","icon":"signal"}
        }))
        .unwrap();
        let legacy = serde_json::to_value(&text).unwrap();
        assert!(legacy["card"].get("design").is_none());
        let mut invalid = legacy["card"].clone();
        invalid["design"] = serde_json::json!("unknown");
        assert!(serde_json::from_value::<Card>(invalid).is_err());

        let fonts = fonts();
        let accent = color("#98F5D6").unwrap();
        let base = color("#10223A").unwrap();
        for (design, left, top, foot) in [
            (None, base, base, base),
            (Some("live"), accent, base, base),
            (Some("story"), base, accent, base),
            (Some("punch"), accent, base, accent),
        ] {
            text.card.as_mut().unwrap().design =
                serde_json::from_value(serde_json::json!(design)).unwrap();
            let mut surface = surfaces::raster_n32_premul((1000, 400)).unwrap();
            let canvas = surface.canvas();
            canvas.translate((500., 200.));
            let bounds = draw_text(canvas, &text, &fonts).unwrap();
            let pixels = surface.peek_pixels().unwrap();
            let dx = (bounds.width / 2.).floor() as i32;
            let dy = (bounds.height / 2.).floor() as i32;
            assert_eq!(pixels.get_color((500 - dx + 5, 200)), left);
            assert_eq!(pixels.get_color((500, 200 - dy + 1)), top);
            assert_eq!(pixels.get_color((500, 200 + dy - 4)), foot);
        }
    }

    #[test]
    fn grouped_card_measures_both_lines_and_reclaims_the_icon_column() {
        let mut value = serde_json::json!({
            "kind":"text","id":1,"x":400,"y":300,"rotation":0,"font":"","fontSize":60,
            "align":"left","bold":true,"fill":"#FFFFFE","strokeWidth":0,"shadow":false,
            "background":"#10223A","content":"Go","card":{}
        });
        let size = |value: &serde_json::Value| {
            let e: Element = serde_json::from_value(value.clone()).unwrap();
            let pic = e.render_overlay(|_| unreachable!()).unwrap();
            (400. - pic.x, 300. - pic.y)
        };
        let bare = size(&value);
        value["card"]["detail"] = serde_json::json!("Second attempt");
        let full = size(&value);
        assert!(full.0 > bare.0 && full.1 > bare.1);
        for icon in ["signal", "spark", "replay", "person"] {
            value["card"]["icon"] = serde_json::json!(icon);
            let marked = size(&value);
            assert_eq!(marked.1, full.1);
            assert!((marked.0 - full.0 - 49.5).abs() <= 0.5);
        }
    }
}
