//! Project-wide controls in the same script units as SubtitleStyleEditor.
//! Never accept a Style row, font name, override tag or path from a tool.
use crate::ffmpeg::subtitle_style as ass;
use serde::Deserialize;
use serde_json::{json, Value};

const FONT_MIN: f64 = 12.;
const FONT_MAX: f64 = 240.;
const EFFECT_MAX: f64 = 32.;
const HORIZONTAL_MAX: u32 = 900;
const VERTICAL_MAX: u32 = 540;
const INVALID_STYLE: &str = "Resave the subtitle style in the editor before changing it";

pub(super) fn schema() -> Value {
    let color = json!({"type":"string","pattern":"^#[0-9A-Fa-f]{6}$","minLength":7,"maxLength":7});
    let effect = json!({"type":"number","minimum":0,"maximum":EFFECT_MAX});
    let horizontal = json!({"type":"integer","minimum":0,"maximum":HORIZONTAL_MAX});
    json!({
        "type":"object","additionalProperties":false,"minProperties":1,
        "description":"Patch all project subtitles (not text overlays). Use 1920×1080 script units and #RRGGBB colors. Preserves alpha and unmentioned advanced fields. No raw ASS.",
        "properties":{
            "font_color":color,"outline_color":color,
            "font_size":{"type":"number","minimum":FONT_MIN,"maximum":FONT_MAX},
            "bold":{"type":"boolean"},"italic":{"type":"boolean"},
            "border_style":{"type":"integer","enum":[1,3],"description":"1: outline; 3: box (outline_color and outline_width become box color and padding)."},
            "outline_width":effect,"shadow":effect,
            "alignment":{"type":"integer","minimum":1,"maximum":9,"description":"ASS keypad: 1–3 bottom, 4–6 middle, 7–9 top, each left to right (2 bottom center, 8 top center)."},
            "margin_l":horizontal,"margin_r":horizontal,
            "margin_v":{"type":"integer","minimum":0,"maximum":VERTICAL_MAX}
        }
    })
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
    font_color: Option<String>,
    outline_color: Option<String>,
    font_size: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    border_style: Option<u8>,
    outline_width: Option<f64>,
    shadow: Option<f64>,
    alignment: Option<u8>,
    margin_l: Option<u32>,
    margin_r: Option<u32>,
    margin_v: Option<u32>,
}

impl Patch {
    pub(super) fn apply(self, saved: Option<&Value>) -> Result<Value, String> {
        if self == Self::default() {
            return Err("Provide at least one subtitle_style field".into());
        }
        let mut values = ass::fields(saved).map_err(|_| INVALID_STYLE)?;
        for (index, rgb) in [(3, self.font_color), (5, self.outline_color)] {
            if let Some(rgb) = rgb {
                ass::set_rgb(&mut values[index], &rgb)?;
            }
        }
        for (index, flag) in [(7, self.bold), (8, self.italic)] {
            if let Some(flag) = flag {
                values[index] = if flag { "-1" } else { "0" }.into();
            }
        }
        if let Some(border) = self.border_style {
            if !matches!(border, 1 | 3) {
                return Err("border_style must be 1 or 3".into());
            }
            values[15] = border.to_string();
        }
        let x_max = f64::from(HORIZONTAL_MAX);
        let y_max = f64::from(VERTICAL_MAX);
        for (index, name, value, min, max) in [
            (2, "font_size", self.font_size, FONT_MIN, FONT_MAX),
            (16, "outline_width", self.outline_width, 0., EFFECT_MAX),
            (17, "shadow", self.shadow, 0., EFFECT_MAX),
            (18, "alignment", self.alignment.map(f64::from), 1., 9.),
            (19, "margin_l", self.margin_l.map(f64::from), 0., x_max),
            (20, "margin_r", self.margin_r.map(f64::from), 0., x_max),
            (21, "margin_v", self.margin_v.map(f64::from), 0., y_max),
        ] {
            if let Some(value) = value {
                if !(min..=max).contains(&value) {
                    return Err(format!(
                        "subtitle_style.{name} must be between {min} and {max}"
                    ));
                }
                values[index] = value.to_string();
            }
        }
        ass::editor_style(&values)
    }
}

pub(super) fn view(saved: Option<&Value>) -> Value {
    // A broken/unknown style should not prevent inspection or unrelated edits.
    // Do not echo invalid raw rows or present defaults as the user's style.
    let Ok(values) = ass::fields(saved) else {
        return json!({"error":INVALID_STYLE});
    };
    let number = |index: usize| {
        values[index]
            .parse::<f64>()
            .expect("validated style number")
    };
    let alpha =
        |index: usize| u8::from_str_radix(&values[index][2..4], 16).expect("validated ASS color");
    json!({
        "source":if saved.is_some() { "project" } else { "default" },
        "font_color":ass::rgb(&values[3]), "font_alpha":alpha(3), "font_size":number(2),
        "bold":number(7) != 0., "italic":number(8) != 0.,
        "outline_color":ass::rgb(&values[5]), "outline_alpha":alpha(5),
        "border_style":number(15) as u8, "outline_width":number(16), "shadow":number(17),
        "alignment":number(18) as u8, "margin_l":number(19) as u32,
        "margin_r":number(20) as u32, "margin_v":number(21) as u32
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ffmpeg::project_subtitle_ass, project::Timeline};

    fn patch(saved: Option<&Value>, args: Value) -> Result<Value, String> {
        Patch::deserialize(args)
            .map_err(|e| e.to_string())?
            .apply(saved)
    }

    #[test]
    fn edits_match_the_editor_projection_and_exported_row() {
        let style = patch(
            None,
            json!({
                "font_color":"#ffe600", "outline_color":"#123456", "font_size":75,
                "bold":true, "italic":true, "outline_width":4.5, "shadow":2,
                "alignment":8, "margin_l":101, "margin_r":99, "margin_v":60
            }),
        )
        .unwrap();
        assert_eq!(style["fontSize"], 20.);
        assert_eq!(style["fontColor"], "#FFE600");
        assert_eq!(style["outlineColor"], "#123456");
        assert_eq!(style["outlineWidth"], 1.2);
        assert_eq!(style["alignment"], 6);
        assert_eq!(style["marginL"], 20.2);
        assert_eq!(style["marginR"], 19.8);
        assert_eq!(style["marginV"], 16.);
        assert!(style["assStyle"].as_str().unwrap().ends_with(
            "Style: Default,Arial,75,&H0000E6FF,&H00FFFFFF,&H00563412,&H00000000,-1,-1,0,0,100,100,0,0,1,4.5,2,8,101,99,60,1"
        ));
        let mut legacy = style.clone();
        legacy.as_object_mut().unwrap().remove("assStyle");
        let restored = view(Some(&legacy));
        assert_eq!(restored["alignment"], 8);
        assert_eq!(restored["margin_l"], 101);
        assert_eq!(restored["margin_r"], 99);
        assert_eq!(restored["outline_width"], 4.5);

        let mut timeline = Timeline::from_materials(&[(1, 3.)]);
        let id = timeline.clips[0].id.clone();
        timeline.set_clip_subtitles(&id, vec![(0., 2., "字幕".into())]);
        timeline.subtitle_style = Some(style.clone());
        let reloaded = Timeline::parse(&timeline.to_json()).unwrap();
        let document = project_subtitle_ass(&reloaded, 30.).unwrap().unwrap();
        assert_eq!(document.split("\n\n").nth(1), style["assStyle"].as_str());
    }

    #[test]
    fn partial_patch_keeps_advanced_fields_and_both_alpha_channels() {
        let mut style = patch(None, json!({"bold":true})).unwrap();
        let prefix = style["assStyle"]
            .as_str()
            .unwrap()
            .split_once("Style: ")
            .unwrap()
            .0;
        // Simulate an advanced editor save with a stale legacy projection.
        let row = "Custom,思源黑体,62.5,&H40112233,&H80775544,&H64000000,&H80FF0000,1,-1,0,-1,95,107,1.5,-3,3,12,2,5,40,30,60,134";
        style["assStyle"] = json!(format!("{prefix}Style: {row}"));
        let before = view(Some(&style));
        assert_eq!(before["font_color"], "#332211");
        assert_eq!(before["font_alpha"], 64);
        assert_eq!(before["outline_alpha"], 100);
        assert_eq!(before["border_style"], 3);
        let result = patch(
            Some(&style),
            json!({"font_color":"#7a8b9c","outline_color":"#345678"}),
        )
        .unwrap();
        assert_eq!(result["fontName"], "思源黑体");
        assert_eq!(result["alignment"], 10);
        assert_eq!(result["fontColor"], "#7A8B9C");
        assert!(result["assStyle"].as_str().unwrap().ends_with(
            &row.replace("40112233", "409C8B7A")
                .replace("64000000", "64785634")
        ));
    }

    #[test]
    fn rejects_untrusted_or_out_of_range_fields_even_without_cues() {
        for invalid in [
            json!({}),
            json!({"ass_style":"Style: x"}),
            json!({"assStyle":"[Events]"}),
            json!({"font_name":"Arial"}),
            json!({"font_color":"&H00FFFFFF"}),
            json!({"font_color":"#11223Z"}),
            json!({"outline_color":"#123456\n[Events]"}),
            json!({"font_size":241}),
            json!({"font_size":0}),
            json!({"outline_width":-1}),
            json!({"shadow":33}),
            json!({"bold":1}),
            json!({"alignment":10}),
            json!({"border_style":2}),
            json!({"margin_v":541}),
            json!({"margin_l":0.5}),
            json!({"margin_r":901}),
        ] {
            assert!(patch(None, invalid.clone()).is_err(), "{invalid}");
        }
        let valid = patch(None, json!({"font_size":72})).unwrap();
        let code = valid["assStyle"].as_str().unwrap();
        for broken in [
            json!({"unexpected":"unrecognized style"}),
            json!({"assStyle":format!("{code}\n[Events]")}),
            json!({"assStyle":code.replace("Arial", "{\\pos(0)}")}),
            json!({"assStyle":code.replace("100,100", "-10,100")}),
            json!({"assStyle":code.replace("72,", "0,")}),
        ] {
            assert!(view(Some(&broken))["error"].is_string());
            assert!(patch(Some(&broken), json!({"font_size":64})).is_err());
        }
    }
}
