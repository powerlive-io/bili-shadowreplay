//! Compare one move at a time against the layers as actually sampled.
//! A single conflict vetoes a dock; near-duplicates cannot vote it back in.
use super::super::{Layer, Scene};
use super::{caption_overlap, intersection, Graphic, Grid, Rect, Review};
use crate::project::{MotionDock, VideoCrop, VideoPlacement};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) const GUIDANCE: &str = "Up to 8 motion items on recordings. Sample at least 3 non-dark poses ≥0.5 s apart across the item; repeats don't count. Docks reserve two subtitle lines and avoid sampled detail, subtitle pixels and layer boxes (PiP estimated). If none fit, shrink or retime. Try one move at a time; recheck faces, HUD and action between samples visually.";

struct Candidate {
    dock: MotionDock,
    bounds: Rect,
    worst_detail: f32,
}

struct Observation {
    material: i64,
    time: f64,
    dark: bool,
}

#[derive(Default)]
pub(super) struct Assessment {
    frames: BTreeMap<u64, Observation>,
    non_recording: bool,
    candidates: Vec<Candidate>,
    fits: bool,
}

// The center stretches with each axis, the rotated raster scales uniformly.
fn bounds((w, h): (u32, u32), (x, y): (f64, f64), (rw, rh): (f64, f64)) -> Rect {
    let (w, h) = (f64::from(w), f64::from(h));
    let unit = (w / 1920.).min(h / 1080.);
    let (x, y) = (x / 1920., y / 1080.);
    let (dx, dy) = (rw * unit / w / 2., rh * unit / h / 2.);
    [x - dx, y - dy, x + dx, y + dy].map(|v| v as f32)
}

pub(in super::super) fn video_bounds(
    output: (u32, u32),
    p: &VideoPlacement,
    crop: Option<VideoCrop>,
    (w, h): (u32, u32),
) -> Rect {
    if w == 0 || h == 0 {
        return [0., 0., 1., 1.];
    }
    let (cw, ch) = crop.map_or((1., 1.), VideoCrop::fractions);
    let width = p.width;
    let height = width * f64::from(h) * ch / (f64::from(w) * cw);
    let (sin, cos) = p.rotation.to_radians().sin_cos();
    let extent = |a: f64, b: f64| width * a.abs() + height * b.abs();
    bounds(output, (p.x, p.y), (extent(cos, sin), extent(sin, cos)))
}

impl Assessment {
    fn new(output: (u32, u32), raster: (u32, u32), style: Option<&Value>) -> Self {
        use MotionDock::*;
        let candidates: Vec<_> = [TopLeft, TopRight, BottomLeft, BottomRight]
            .into_iter()
            .filter_map(|dock| {
                let center = dock.resolve(output, raster, style).ok()?;
                Some(Candidate {
                    dock,
                    bounds: bounds(output, center, (raster.0.into(), raster.1.into())),
                    worst_detail: 0.,
                })
            })
            .collect();
        Self {
            fits: !candidates.is_empty(),
            candidates,
            ..Self::default()
        }
    }

    fn independent(&self, fps: f64) -> usize {
        // Sort by project frame, but also compare against *all* previously
        // accepted times on this material: a later cut may replay an old shot.
        let mut accepted: Vec<&Observation> = Vec::new();
        let mut next_frame = 0;
        for (&frame, sample) in &self.frames {
            if sample.dark
                || frame < next_frame
                || accepted.iter().any(|other| {
                    sample.material == other.material
                        && (sample.time - other.time).abs() < 0.5 - 1e-6
                })
            {
                continue;
            }
            next_frame = frame + (fps * 0.5).ceil().max(2.) as u64;
            accepted.push(sample);
        }
        accepted.len()
    }

    fn recommend(
        &self,
        count: usize,
        cells: &BTreeMap<i64, Vec<Rect>>,
    ) -> Result<MotionDock, &'static str> {
        if self.non_recording {
            return Err("mixed_background");
        }
        if count < 3 {
            return Err("insufficient_samples");
        }
        if !self.fits {
            return Err("does_not_fit");
        }
        // Detail can persist outside the item's span, or on just one side
        // of a cut. Use each sampled recording's cells, not project-wide zones.
        self.candidates
            .iter()
            .filter(|candidate| {
                !self.frames.values().any(|s| {
                    cells.get(&s.material).is_some_and(|zones| {
                        zones
                            .iter()
                            .any(|&b| intersection(candidate.bounds, b) > 0.)
                    })
                })
            })
            .min_by(|a, b| a.worst_detail.total_cmp(&b.worst_detail))
            .map(|candidate| candidate.dock)
            .ok_or("no_clear_dock")
    }
}

impl Review<'_> {
    pub(in super::super) fn check_motion(
        &mut self,
        scene: &Scene,
        size: (u32, u32),
        mask: &[u8],
        grid: Option<&Grid>,
        items: &[Graphic],
        obstacles: &[Rect],
    ) {
        for layer in &scene.layers {
            let Layer::Motion(element, _, id) = layer else {
                continue;
            };
            let entry = self.docks.entry(id.clone());
            let (Some(grid), Some(sample)) = (grid, &scene.main) else {
                entry.or_default().non_recording = true;
                continue;
            };
            let item = entry.or_insert_with(|| {
                Assessment::new(self.output, element.dimensions(), self.subtitle_style)
            });
            item.frames.insert(
                scene.frame,
                Observation {
                    material: sample.material,
                    time: sample.time,
                    dark: grid.dark_center,
                },
            );
            item.candidates.retain_mut(|candidate| {
                let rect = candidate.bounds;
                candidate.worst_detail = candidate.worst_detail.max(grid.detail(rect));
                candidate.worst_detail < 0.07
                    && !grid.busy(rect)
                    && !items
                        .iter()
                        .any(|g| g.id != *id && intersection(rect, g.bounds) > 0.)
                    && !obstacles.iter().any(|&b| intersection(rect, b) > 0.)
                    && caption_overlap(size, mask, rect) == 0
            });
        }
    }

    pub(super) fn motion_report(&self, fps: f64, cells: &BTreeMap<i64, Vec<Rect>>) -> Vec<Value> {
        self.docks
            .iter()
            .filter(|(_, item)| !item.frames.is_empty())
            .take(8)
            .map(|(id, item)| {
                let count = item.independent(fps);
                let recommendation = item.recommend(count, cells);
                let mut entry = json!({
                    "id":id.as_ref(),
                    "evaluated_frames":item.frames.keys().collect::<Vec<_>>(),
                    "independent_samples":count,
                    "suggested_dock":recommendation.ok(),
                });
                if let Err(reason) = recommendation {
                    entry["reason"] = json!(reason);
                }
                entry
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::Sample;
    use super::super::{CELLS, COLS};
    use super::*;

    fn scene(frame: u64, material: i64, at: f64) -> Scene {
        let element = serde_json::from_value(json!({
            "id":1,"kind":"sticker","src":"motion:orbit","size":180,
            "x":960,"y":540,"rotation":0,"aspect":1,"flip":false,
            "motion":{"theme":"orbit","seconds":2}
        }))
        .unwrap();
        Scene {
            frame,
            main: Some(Sample::new(material, at)),
            backdrop: false,
            layers: vec![Layer::Motion(
                std::sync::Arc::new(element),
                at,
                "dial".into(),
            )],
        }
    }

    fn clean() -> Grid {
        Grid {
            edges: [0.; CELLS],
            dark_center: false,
        }
    }

    #[test]
    fn transient_conflicts_veto_even_on_a_neighbor_that_adds_no_evidence() {
        for block_last in [false, true] {
            let mut review = Review::new((1920, 1080), None);
            for frame in [30, 15, 0] {
                review.check_motion(
                    &scene(frame, 1, frame as f64 / 30.),
                    (100, 100),
                    &[],
                    Some(&clean()),
                    &[],
                    &[],
                );
            }
            let mut grid = clean();
            for row in 0..3 {
                grid.edges[row * COLS..row * COLS + 4].fill(0.5); // top left
            }
            let mut mask = vec![0; 100 * 100];
            mask[10 * 100 + 90] = 255; // top right
            let other = Graphic {
                id: "badge".into(),
                bounds: [0., 0.4, 0.3, 1.],
                busy: false,
                subtitle: false,
                movable: false,
            };
            let pip = video_bounds(
                (1920, 1080),
                &VideoPlacement {
                    x: 1728.,
                    y: 648.,
                    width: 360.,
                    rotation: 90.,
                },
                None,
                (160, 90),
            );
            let obstacles: Vec<_> = block_last.then_some(pip).into_iter().collect();
            review.check_motion(
                &scene(16, 1, 16. / 30.),
                (100, 100),
                &mask,
                Some(&grid),
                &[other],
                &obstacles,
            );
            let report = review.report(30.);
            let item = &report["motion_docks"][0];
            assert_eq!(item["evaluated_frames"], json!([0, 15, 16, 30]));
            assert_eq!(item["independent_samples"], 3);
            if block_last {
                assert!(item["suggested_dock"].is_null());
                assert_eq!(item["reason"], "no_clear_dock");
            } else {
                assert_eq!(item["suggested_dock"], "bottom-right");
            }
        }
    }

    #[test]
    fn ranks_by_the_worst_sample_not_the_number_of_quiet_neighbors() {
        let mut review = Review::new((1920, 1080), None);
        for frame in [0, 1, 2, 15, 30] {
            let mut grid = clean();
            grid.edges.fill(0.04);
            for row in 0..3 {
                grid.edges[row * COLS..row * COLS + 4].fill(if frame == 1 { 0.05 } else { 0. });
                grid.edges[row * COLS + 20..(row + 1) * COLS].fill(0.02);
            }
            review.check_motion(
                &scene(frame, 1, frame as f64 / 30.),
                (100, 100),
                &[],
                Some(&grid),
                &[],
                &[],
            );
        }
        let report = review.report(30.);
        assert_eq!(report["motion_docks"][0]["suggested_dock"], "top-right");
    }

    #[test]
    fn persistent_cells_protect_only_recordings_under_the_item() {
        for material in [2, 3] {
            let mut review = Review::new((1920, 1080), None);
            for i in 0..4 {
                let mut grid = clean();
                grid.edges[COLS + 1] = 0.08; // isolated, below the busy threshold
                review.sample(material, i as f64 + 4., 120 + i * 30, grid);
            }
            for (frame, source, at) in [(0, 1, 0.), (30, 1, 1.), (60, 2, 0.)] {
                review.check_motion(
                    &scene(frame, source, at),
                    (100, 100),
                    &[],
                    Some(&clean()),
                    &[],
                    &[],
                );
                review.sample(source, at, frame, clean());
            }
            let report = review.report(30.);
            assert_eq!(
                report["motion_docks"][0]["suggested_dock"],
                if material == 2 {
                    "top-right"
                } else {
                    "top-left"
                }
            );
        }
    }

    #[test]
    fn replays_dark_frames_and_adjacent_cuts_do_not_establish_clearance() {
        let mut review = Review::new((1920, 1080), None);
        for (frame, source, at) in [
            (90, 1, 0.99),
            (60, 1, 1.01),
            (30, 2, 8.),
            (29, 1, 0.99),
            (0, 1, 0.),
        ] {
            let mut grid = clean();
            grid.dark_center = frame == 0;
            review.check_motion(
                &scene(frame, source, at),
                (100, 100),
                &[],
                Some(&grid),
                &[],
                &[],
            );
        }
        let report = review.report(30.);
        let item = &report["motion_docks"][0];
        assert_eq!(item["independent_samples"], 1);
        assert_eq!(item["reason"], "insufficient_samples");
        assert!(item["suggested_dock"].is_null());
    }

    #[test]
    fn portrait_raster_reserves_styled_top_band_even_without_caption_pixels() {
        use crate::ffmpeg::subtitle_style;
        let mut fields = subtitle_style::fields(None).unwrap();
        for (i, v) in [(2, "80"), (16, "4"), (17, "2"), (18, "8"), (21, "120")] {
            fields[i] = v.into();
        }
        let style = subtitle_style::editor_style(&fields).unwrap();
        let result = Assessment::new((1080, 1920), (470, 284), Some(&style));
        let [l, t, r, b] = result.candidates[0].bounds;
        let unit = 1080. / 1920.;
        assert!((l - 0.04).abs() < 1e-6);
        assert!((t - (0.04 + 120. / 1080. + (3. * 80. + 4. + 2.) * unit / 1920.)).abs() < 1e-6);
        assert!((r - l - 470. * unit / 1080.).abs() < 1e-6);
        assert!((b - t - 284. * unit / 1920.).abs() < 1e-6);
        let large = Assessment::new((1920, 1080), (1600, 1600), None);
        assert_eq!(large.recommend(3, &BTreeMap::new()), Err("does_not_fit"));
    }
}
