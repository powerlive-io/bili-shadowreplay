//! A short, continuous project interval sampled on the output frame grid.
use super::{auto, json, Value};

const MAX_SECONDS: u64 = 4;
// The project grid is capped at 60 fps. Check the actual saved/draft rate too.
pub(crate) const MAX_WINDOW_FRAMES: u64 = MAX_SECONDS * 60;
pub(crate) const MAX_WINDOW_SAMPLES: usize = auto::TILES;

fn max_duration(fps: f64) -> u64 {
    (MAX_SECONDS as f64 * fps).round() as u64
}

// A dark frame at an incoming cut might be a single flash or a long
// loading screen. Offer a bounded follow-up request, not a duration claim.
pub(super) fn dark_cut_windows(
    coverage: &Value,
    dark: &Value,
    fps: f64,
    duration: u64,
) -> Vec<Value> {
    let Some(dark) = dark.as_array().filter(|v| !v.is_empty()) else {
        return vec![];
    };
    let reaction = (fps * 0.5).round() as u64;
    let Some(cuts) = coverage["cut_frames"].as_array() else {
        return vec![];
    };
    cuts.iter()
        .enumerate()
        .filter_map(|(i, value)| {
            let cut = value.as_u64()?;
            // On rapid cuts a dark frame belongs to the latest incoming
            // shot, not every cut in the preceding half-second.
            let until = cuts.get(i + 1).and_then(Value::as_u64).unwrap_or(duration);
            if !dark
                .iter()
                .filter_map(Value::as_u64)
                .any(|f| (cut..until).contains(&f) && f - cut <= reaction)
            {
                return None;
            }
            let len = until.saturating_sub(cut).min(max_duration(fps));
            (len >= 2).then(|| {
                json!({
                    "from_frame":cut,"duration_frames":len,"max_frames":8
                })
            })
        })
        .take(3)
        .collect()
}

fn default_samples() -> usize {
    MAX_WINDOW_SAMPLES
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Window {
    from_frame: u64,
    duration_frames: u64,
    #[serde(default = "default_samples")]
    max_frames: usize,
}

impl Window {
    pub(super) fn select(self, fps: f64, duration: u64) -> Result<auto::Selection, String> {
        let limit = max_duration(fps);
        if !(2..=limit).contains(&self.duration_frames) {
            return Err(format!(
                "Expected window.duration_frames between 2 and {limit} at {fps} fps"
            ));
        }
        if !(2..=MAX_WINDOW_SAMPLES).contains(&self.max_frames) {
            return Err(format!(
                "Expected window.max_frames between 2 and {MAX_WINDOW_SAMPLES}"
            ));
        }
        let end = self
            .from_frame
            .checked_add(self.duration_frames)
            .filter(|&end| end <= duration)
            .ok_or_else(|| {
                format!("Expected the entire window within {duration} project frames")
            })?;

        // Round each ideal position independently. The errors never accumulate,
        // and there are no repeats even when sampling every frame.
        let intervals = self.duration_frames.min(self.max_frames as u64) - 1;
        let span = self.duration_frames - 1;
        let frames: Vec<_> = (0..=intervals)
            .map(|i| self.from_frame + (i * span + intervals / 2) / intervals)
            .collect();
        let seconds: Vec<_> = frames
            .iter()
            .map(|&frame| (frame as f64 * 1000. / fps).round() / 1000.)
            .collect();
        Ok(auto::Selection {
            frames,
            metadata: json!({"window":{
                "from_frame":self.from_frame, "duration_frames":self.duration_frames,
                "last_frame":end - 1, "sample_seconds":seconds,
                "order":"Row-major, absolute project seconds in frames order."
            }}),
            warnings: vec![
                "Silent sampled contact sheet, not video. Action between samples may be missed.",
            ],
        })
    }
}

/// Compare the actual composed thumbnails before JPEG encoding. Keep only the
/// previous tile, and don't perform an additional decode or fetch source data.
#[derive(Default)]
pub(super) struct Changes {
    previous: Option<Vec<u8>>,
    deltas: Vec<f64>,
}

impl Changes {
    pub(super) fn add(&mut self, pixels: Vec<u8>) {
        if let Some(previous) = &self.previous {
            let sum: u64 = previous
                .iter()
                .zip(&pixels)
                .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                .sum();
            self.deltas
                .push((sum as f64 * 100. / pixels.len() as f64).round() / 100.);
        }
        self.previous = Some(pixels);
    }

    pub(super) fn report(self) -> Value {
        let near_static = self.deltas.iter().filter(|&&delta| delta < 1.).count();
        json!({
            "mean_abs_luma_delta":self.deltas,
            "near_static_pairs":near_static,
            "guidance":"0–255 per adjacent sample pair in order; <1 suggests little overall change. Cuts and overlays count; small or brief motion can be missed. Check pictures before choosing a replay."
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_window_uses_one_full_sheet_on_the_fractional_project_grid() {
        let window: Window = serde_json::from_value(json!({
            "from_frame":30,"duration_frames":120
        }))
        .unwrap();
        let selection = window.select(29.97, 150).unwrap();
        assert_eq!(selection.frames.len(), 24);
        assert_eq!(selection.frames[0], 30);
        assert_eq!(selection.frames[23], 149);
        let labels = &selection.metadata["window"]["sample_seconds"];
        assert_eq!(labels.as_array().unwrap().len(), 24);
        assert_eq!(labels[0], 1.001);
        assert_eq!(labels[23], 4.972);
    }

    #[test]
    fn samples_are_strictly_ordered_and_intervals_differ_by_at_most_one() {
        for duration_frames in 2..=240 {
            for max_frames in [2, 3, 7, 24] {
                let window = Window {
                    from_frame: 9,
                    duration_frames,
                    max_frames,
                };
                let frames = window.select(60., 9 + duration_frames).unwrap().frames;
                assert_eq!(frames.len(), max_frames.min(duration_frames as usize));
                assert_eq!(frames.first(), Some(&9));
                assert_eq!(frames.last(), Some(&(8 + duration_frames)));
                let steps = frames.windows(2).map(|w| w[1] - w[0]);
                let min = steps.clone().min().unwrap();
                assert!(min > 0 && steps.max().unwrap() <= min + 1);
            }
        }
    }

    #[test]
    fn execution_rejects_overflow_out_of_bounds_and_invalid_limits() {
        for (from_frame, duration_frames, max_frames) in [
            (0, 0, 24),
            (0, 1, 24),
            (0, 121, 24),
            (0, u64::MAX, 24),
            (0, 5, 1),
            (0, 5, 25),
            (199, 2, 2),
            (u64::MAX, 2, 2),
        ] {
            let window = Window {
                from_frame,
                duration_frames,
                max_frames,
            };
            assert!(window.select(29.97, 200).is_err());
        }
    }

    #[test]
    fn changes_are_per_adjacent_pair_and_use_absolute_differences() {
        let mut changes = Changes::default();
        for pixels in [[0, 255], [255, 0], [255, 0], [254, 0]] {
            changes.add(pixels.to_vec());
        }
        let hint = changes.report();
        assert_eq!(hint["mean_abs_luma_delta"], json!([255., 0., 0.5]));
        assert_eq!(hint["near_static_pairs"], 2);
    }
}
