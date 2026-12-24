use super::{saved_export, Board, Part};
use crate::ffmpeg::project::overlay_png_dimensions;
use crate::handlers::sticker::is_sticker_name;
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Brand {
    name: Option<String>,
    pub(super) font: Option<String>,
    pub(super) accent: Option<String>,
    logo_sticker_id: Option<String>,
}

impl Brand {
    pub(super) fn validate(&mut self) -> Result<(), String> {
        for (value, label, limit) in [
            (&mut self.name, "栏目名", 16),
            (&mut self.font, "字体名", 64),
        ] {
            if let Some(text) = value {
                if text.trim().is_empty()
                    || text.chars().count() > limit
                    || text
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                {
                    return Err(format!("{label}须为 1–{limit} 字的单行文本"));
                }
                *text = text.trim().to_owned();
            }
        }
        if self.accent.as_ref().is_some_and(|color| {
            color.len() != 7
                || !color.starts_with('#')
                || !color[1..].bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            return Err("强调色须为 #RRGGBB".into());
        }
        if let Some(src) = &self.logo_sticker_id {
            let builtin = src.strip_prefix("builtin:").is_some_and(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
            if src.len() > 128 || !(builtin || self.custom_logo().is_some_and(is_sticker_name)) {
                return Err("角标 Logo 只能使用贴纸库中的 builtin: 或 custom: 引用".into());
            }
        }
        Ok(())
    }

    pub(super) fn custom_logo(&self) -> Option<&str> {
        self.logo_sticker_id.as_deref()?.strip_prefix("custom:")
    }

    pub(super) fn custom_png(&self, output: &Path) -> Result<Option<Vec<u8>>, String> {
        self.logo_sticker_id
            .as_deref()
            .filter(|src| src.starts_with("custom:"))
            .map(|src| saved_export::sticker_png(output, src))
            .transpose()
            .map_err(|e| format!("角标 Logo：{e}"))
    }
}

impl Board {
    /// Reserve the same top margin across cuts. No entry/exit poses on the
    /// masthead: it must not flicker when the underlying scene changes.
    pub(super) fn masthead(&mut self, scale: f64, accent: &str) -> Result<f64, String> {
        if self.brand.name.is_none() && self.brand.logo_sticker_id.is_none() {
            return Ok(0.);
        }
        if let Some(name) = &self.brand.name {
            let column = self.fit(name.clone(), (38. * scale) as u32, 1400., true)?;
            self.layer(
                Part::Series,
                json!({
                    "kind":"text","content":name,"font":self.brand.font.as_deref().unwrap_or_default(),
                    "fontSize":column.size,"x":100.+column.width/2.,"y":80.*scale,
                    "bold":true,"align":"left","fill":accent,"background":null,
                    "stroke":null,"strokeWidth":0,"shadow":false
                }),
                0,
                vec![],
            );
        }
        if let Some(src) = &self.brand.logo_sticker_id {
            self.layer(
                Part::Logo,
                json!({
                    "kind":"sticker","src":src,"size":88.*scale,"aspect":self.logo_aspect,
                    "x":1820.-44.*scale,"y":80.*scale,"flip":false
                }),
                0,
                vec![],
            );
        }
        Ok(112. * scale)
    }
}

pub(super) fn aspect(png: &[u8]) -> Result<f64, String> {
    let (w, h) = overlay_png_dimensions(png).ok_or("角标 Logo 不是有效的 PNG 贴纸")?;
    Ok(f64::from(w) / f64::from(h))
}
