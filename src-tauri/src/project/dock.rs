//! One placement rule for editing and sampled layout advice. Positions use
//! editor units; rotated artwork still scales uniformly on non-wide canvases.
use crate::ffmpeg::subtitle_style;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum MotionDock {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Estimate two lines plus ASS effects. This is a reservation, not evidence
/// of the actual caption mask (which is checked on sampled frames).
pub(crate) fn subtitle_space(
    (width, height): (u32, u32),
    style: Option<&Value>,
    bottom: bool,
) -> Result<(f64, f64), String> {
    let row = subtitle_style::fields(style).or_else(|_| subtitle_style::fields(None))?;
    let number = |index: usize| row[index].parse::<f64>().expect("validated style number");
    let sy = f64::from(height) / 1080.;
    let ratio = (f64::from(width) / 1920.).min(sy) / sy;
    let lines = number(2) * 3. * ratio;
    let effects = (number(16) + number(17)) * ratio;
    let band = number(21) + lines + effects;
    Ok(match number(18) as u8 {
        1..=3 => (0., 1080. - band),
        7..=9 => (band, 1080.),
        _ if bottom => (540. + lines / 2. + effects, 1080.),
        _ => (0., 540. - lines / 2. - effects),
    })
}

impl MotionDock {
    pub(crate) fn resolve(
        self,
        size: (u32, u32),
        (raster_w, raster_h): (u32, u32),
        style: Option<&Value>,
    ) -> Result<(f64, f64), String> {
        let sx = f64::from(size.0) / 1920.;
        let sy = f64::from(size.1) / 1080.;
        let unit = sx.min(sy);
        let w = f64::from(raster_w) * unit / sx;
        let h = f64::from(raster_h) * unit / sy;
        let right = matches!(self, Self::TopRight | Self::BottomRight);
        let bottom = matches!(self, Self::BottomLeft | Self::BottomRight);
        let x_pad = 1920. * 0.04;
        let y_pad = 1080. * 0.04;
        let (top, base) = subtitle_space(size, style, bottom)?;
        if w > 1920. - 2. * x_pad || h > base - top - 2. * y_pad {
            return Err(
                "Motion does not fit this dock's safe area; reduce size or rotation".into(),
            );
        }
        let x = if right {
            1920. - x_pad - w / 2.
        } else {
            x_pad + w / 2.
        };
        let y = if bottom {
            base - y_pad - h / 2.
        } else {
            top + y_pad + h / 2.
        };
        Ok((x, y))
    }
}
