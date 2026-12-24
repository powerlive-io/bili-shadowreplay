//! Project SubtitleStyle is the editor's canonical V4+ row plus a legacy
//! 384 × 288 projection. Keep conversion in one place for edits and export.
use super::{
    ass_color, ass_document, normalized_style, number, safe_name, scaled_value, FIELDS,
    LEGACY_ALIGNMENT, SCALE_X, SCALE_Y,
};
use serde_json::{json, Value};

pub(super) fn prefix() -> String {
    format!("[V4+ Styles]\nFormat: {}\nStyle: ", FIELDS.join(", "))
}

// Validate the entire style even when there are no visible cues. The native
// reader checks all 23 fields, including those the basic controls don't edit.
fn validate(values: &[String]) -> Result<(), String> {
    if values.len() != FIELDS.len()
        || values.iter().any(|v| v.contains([',', '\r', '\n', '\0']))
        || values[..2].iter().any(|v| v.encode_utf16().count() > 200)
    {
        return Err("Invalid project subtitle style".into());
    }
    native_overlay::validate_subtitle_ass(&ass_document(values, std::iter::empty()))
}

pub(crate) fn fields(style: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(style) = style else {
        // DEFAULT_SUBTITLE_STYLE, not FFmpeg's SRT or room-specific defaults.
        return normalized_style("FontSize=18,Outline=2,MarginL=20,MarginR=20,MarginV=20");
    };
    if let Some(code) = style.get("assStyle") {
        let row = code
            .as_str()
            .filter(|code| code.encode_utf16().count() <= 16_384)
            .and_then(|code| code.strip_prefix(&prefix()))
            .filter(|row| !row.contains(['\r', '\n', '\0']))
            .ok_or("请在编辑器重新保存标准 V4+ 字幕样式")?;
        let mut values: Vec<_> = row.split(',').map(|v| v.trim().to_owned()).collect();
        validate(&values)?;
        for color in &mut values[3..=6] {
            *color = ass_color(color)?;
        }
        return Ok(values);
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct LegacyStyle {
        font_name: String,
        font_size: f64,
        font_color: String,
        outline_color: String,
        outline_width: f64,
        alignment: u8,
        margin_l: f64,
        margin_r: f64,
        margin_v: f64,
    }
    let style: LegacyStyle = serde_json::from_value(style.clone()).map_err(|e| e.to_string())?;
    let mut values = normalized_style(&format!(
        "Fontname={},Fontsize={},PrimaryColour={},OutlineColour={},Outline={},Alignment={}",
        safe_name(style.font_name.trim())?,
        style.font_size,
        ass_color(&style.font_color)?,
        ass_color(&style.outline_color)?,
        style.outline_width,
        style.alignment
    ))?;
    // Match legacyValues' numberText rounding on fractional font/outline sizes.
    for index in [2, 16] {
        values[index] = ((number(&values[index])? * 1e6).round() / 1e6).to_string();
    }
    // Legacy margin values can be fractional; only ASS margins are integers.
    for (index, margin, factor) in [
        (19, style.margin_l, SCALE_X),
        (20, style.margin_r, SCALE_X),
        (21, style.margin_v, SCALE_Y),
    ] {
        if margin < 0. {
            return Err("Margins cannot be negative".into());
        }
        values[index] = scaled_value(&margin.to_string(), factor, true)?;
    }
    validate(&values)?;
    Ok(values)
}

/// Like subtitle-ass.ts setAssColor, a picker changes RGB, not ASS transparency.
pub(crate) fn set_rgb(color: &mut String, rgb: &str) -> Result<(), String> {
    if !rgb.starts_with('#') || rgb.len() != 7 {
        return Err("Use a #RRGGBB subtitle color".into());
    }
    let replacement = ass_color(rgb)?;
    color.replace_range(4.., &replacement[4..]);
    Ok(())
}

/// The canonical color returned by fields() is &HAABBGGRR.
pub(crate) fn rgb(color: &str) -> String {
    format!("#{}{}{}", &color[8..10], &color[6..8], &color[4..6])
}

/// Rebuild the same dual representation as subtitle-ass.ts styleFromValues.
pub(crate) fn editor_style(values: &[String]) -> Result<Value, String> {
    validate(values)?;
    let code = format!("{}{}", prefix(), values.join(","));
    if code.encode_utf16().count() > 16_384 {
        return Err("Project subtitle style is too long".into());
    }
    Ok(json!({
        "fontName":values[1], "fontSize":number(&values[2])? / SCALE_Y,
        "fontColor":rgb(&values[3]), "outlineColor":rgb(&values[5]),
        "outlineWidth":number(&values[16])? / SCALE_Y,
        "alignment":LEGACY_ALIGNMENT[number(&values[18])? as usize - 1],
        "marginL":number(&values[19])? / SCALE_X,
        "marginR":number(&values[20])? / SCALE_X,
        "marginV":number(&values[21])? / SCALE_Y,
        "assStyle":code
    }))
}
