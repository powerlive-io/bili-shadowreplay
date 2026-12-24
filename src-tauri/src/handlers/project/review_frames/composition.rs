//! Cheap layout evidence from the pictures already decoded for inspection.
//! A persistent edge is NOT a face, a HUD or even necessarily foreground.
//! Keep the observations separate from the user's saved layout.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

mod motion;
pub(super) use motion::video_bounds;

const COLS: usize = 24;
const ROWS: usize = 14;
const CELLS: usize = ROWS * COLS;
type Rect = [f32; 4];
const CENTERS: [(i32, i32); 6] = [
    (960, 160),
    (560, 160),
    (1360, 160),
    (960, 310),
    (560, 310),
    (1360, 310),
];

pub(super) struct Grid {
    /// Fraction of pixels in each tile that straddle a strong contrast edge.
    edges: [f32; CELLS],
    pub(super) dark_center: bool,
}

impl Grid {
    fn detail(&self, rect: Rect) -> f32 {
        self.edges
            .iter()
            .enumerate()
            .map(|(i, &value)| intersection(rect, cell(i)) * value)
            .sum::<f32>()
            / area(rect)
    }

    /// A newly opened menu or game prompt can be invisible to the
    /// multi-frame persistence test. Look for a cluster of detailed tiles.
    pub(super) fn busy(&self, b: Rect) -> bool {
        let mut dense = 0;
        let mut total = 0.;
        for (i, &strength) in self.edges.iter().enumerate() {
            let c = cell(i);
            let covered = intersection(b, c);
            if covered > area(c) * 0.25 && strength >= 0.10 {
                dense += 1;
                total += covered;
            }
        }
        dense >= 2 && total > area(b) * 0.12
    }

    pub(super) fn measure((width, height): (u32, u32), luma: &[u8]) -> Self {
        let (w, h) = (width as usize, height as usize);
        let mut count = [0_u32; CELLS];
        let mut edges = [0.; CELLS];
        let mut center = 0;
        let mut lit = 0;
        // Compare at roughly the same scale in detail stills and sheets.
        let step = (w.max(h) / 320).max(1);
        for y in (step..h).step_by(step) {
            for x in (step..w).step_by(step) {
                let (col, row) = (x * COLS / w, y * ROWS / h);
                let index = col + row * COLS;
                count[index] += 1;
                let i = y * w + x;
                if luma[i]
                    .abs_diff(luma[i - step])
                    .max(luma[i].abs_diff(luma[i - step * w]))
                    >= 42
                {
                    edges[index] += 1.;
                }
                if (4..20).contains(&col) && (3..11).contains(&row) {
                    center += 1;
                    lit += usize::from(luma[i] > 22);
                }
            }
        }
        for (edge, pixels) in edges.iter_mut().zip(count) {
            *edge /= pixels.max(1) as f32;
        }
        Self {
            edges,
            dark_center: center > 0 && lit * 100 < center,
        }
    }
}

#[derive(Default)]
pub(super) struct Samples {
    pictures: BTreeMap<u64, Grid>,
}

fn cell(index: usize) -> Rect {
    let (x, y) = (index % COLS, index / COLS);
    [
        x as f32 / COLS as f32,
        y as f32 / ROWS as f32,
        (x + 1) as f32 / COLS as f32,
        (y + 1) as f32 / ROWS as f32,
    ]
}

fn intersection(a: Rect, b: Rect) -> f32 {
    (a[2].min(b[2]) - a[0].max(b[0])).max(0.) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.)
}

fn area(b: Rect) -> f32 {
    (b[2] - b[0]) * (b[3] - b[1])
}

impl Samples {
    pub(super) fn add(&mut self, time: f64, grid: Grid) {
        self.pictures
            .entry((time * 1_000_000.).round() as u64)
            .or_insert(grid);
    }

    // Order by source clock, even across repeats and reverse requests.
    // Adjacent frames straddling a second boundary are still neighbors.
    fn spaced(&self) -> Vec<&Grid> {
        let mut next = 0;
        self.pictures
            .iter()
            .filter_map(|(&time, grid)| {
                if time < next {
                    return None;
                }
                next = time.saturating_add(1_000_000);
                Some(grid)
            })
            .collect()
    }

    fn persistent(&self) -> Vec<Rect> {
        let samples = self.spaced();
        let n = samples.len();
        if n < 4 {
            return vec![];
        }
        // Require repeat evidence, not just one flash or a moving subject.
        // Only report edge regions: the center is normally the action.
        (0..CELLS)
            .filter(|&i| {
                let [l, t, r, b] = cell(i);
                (l < 0.20 || r > 0.80 || t < 0.18 || b > 0.82)
                    && samples.iter().filter(|g| g.edges[i] >= 0.07).count() * 3 >= n * 2
            })
            .map(cell)
            .collect()
    }

    /// Score recurring graphics together, not the one-off title card.
    /// A layout that covers a fixed HUD is excluded even if the rest of
    /// its background is quieter. Never infer safety from one still.
    fn recommended_template(&self, zones: &[[f32; 4]]) -> Option<&'static str> {
        let samples = self.spaced();
        if samples.len() < 4 {
            return None;
        }
        crate::project::GRAPHIC_TEMPLATES
            .iter()
            .filter_map(|(id, template)| {
                let mut score = 0.;
                for role in ["heading", "note", "sticker"] {
                    let slot = &template.slots[role];
                    let (x, y) = (slot.x as f32 / 1920., slot.y as f32 / 1080.);
                    let size = slot.size as f32;
                    let (w, h) = match slot.limit {
                        Some(limit) => ((limit as f32 + 0.7) * size, 1.5 * size),
                        None => (size, size),
                    };
                    let (dx, dy) = (w / 3840., h / 2160.);
                    let rect = [x - dx, y - dy, x + dx, y + dy];
                    if zones.iter().any(|&other| intersection(rect, other) > 0.) {
                        return None;
                    }
                    for grid in &samples {
                        score += grid.detail(rect);
                    }
                }
                Some((id.as_str(), score))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    pub(super) fn advice(&self) -> Value {
        let cells = self.persistent();
        // Coalesce into a handful of coarse exclusion zones. Use the
        // actual cells, not these boxes, for overlay collision checks.
        let mut zones = BTreeMap::new();
        for &[l, t, r, b] in &cells {
            let key = ((l * 3.) as u8, (t * 3.) as u8);
            let rect = zones.entry(key).or_insert([l, t, r, b]);
            *rect = [
                rect[0].min(l),
                rect[1].min(t),
                rect[2].max(r),
                rect[3].max(b),
            ];
        }
        // A contrast grid detects strokes rather than their full subject.
        // Pad a cell horizontally and half a cell vertically for thin icons.
        for [l, t, r, b] in zones.values_mut() {
            *l = (*l - 1. / COLS as f32).max(0.);
            *r = (*r + 1. / COLS as f32).min(1.);
            *t = (*t - 0.5 / ROWS as f32).max(0.);
            *b = (*b + 0.5 / ROWS as f32).min(1.);
        }
        let zones: Vec<_> = zones.into_values().collect();
        let avoid: Vec<_> = zones
            .iter()
            .map(|r| r.map(|v| (f64::from(v) * 1000.).round() / 1000.))
            .collect();
        let mut centers = Vec::new();
        let samples = self.spaced();
        // Rank upper title positions for a short, centered line. Don't
        // offer the subtitle band or central action as "safe" by default.
        for (x, y) in CENTERS {
            let rect = [
                (x - 360) as f32 / 1920.,
                (y - 80) as f32 / 1080.,
                (x + 360) as f32 / 1920.,
                (y + 80) as f32 / 1080.,
            ];
            if zones.iter().any(|&c| intersection(rect, c) > 0.) {
                continue;
            }
            let score: f32 = samples
                .iter()
                .flat_map(|g| g.edges.iter().enumerate())
                .map(|(i, &strength)| strength * intersection(rect, cell(i)))
                .sum();
            centers.push((score, [x, y]));
        }
        centers.sort_by(|a, b| a.0.total_cmp(&b.0));
        json!({
            "sampled_seconds_count":samples.len(),
            "persistent_detail":avoid,
            "recommended_graphic_template":self.recommended_template(&zones),
            "title_centers":centers.iter().take(2).map(|(_,p)|p).collect::<Vec<_>>(),
            "guidance":"Heuristic only. Prefer one recommended_graphic_template across the project. title_centers are only for free placement. Check moving subjects and persistent [left,top,right,bottom] detail visually; empty does not mean safe."
        })
    }
}

#[derive(Default)]
pub(super) struct Review<'a> {
    pub(super) output: (u32, u32),
    subtitle_style: Option<&'a Value>,
    docks: BTreeMap<Arc<str>, motion::Assessment>,
    sources: BTreeMap<i64, Samples>,
    positions: BTreeMap<Arc<str>, [bool; CENTERS.len()]>,
    dark: Vec<u64>,
    artwork: Vec<ArtworkFrame>,
}

struct ArtworkFrame {
    frame: u64,
    source: Option<i64>,
    items: Vec<Graphic>,
}

pub(super) struct Graphic {
    pub(super) id: Arc<str>,
    pub(super) bounds: Rect,
    pub(super) busy: bool,
    pub(super) subtitle: bool,
    pub(super) movable: bool,
}

fn caption_overlap((w, h): (u32, u32), mask: &[u8], bounds: Rect) -> usize {
    let [l, t, r, b] = bounds.map(|v| v.clamp(0., 1.));
    let (left, right) = ((l * w as f32) as usize, (r * w as f32).ceil() as usize);
    let (top, bottom) = ((t * h as f32) as usize, (b * h as f32).ceil() as usize);
    mask.chunks_exact(w as usize)
        .take(bottom)
        .skip(top)
        .map(|row| row[left..right].iter().filter(|&&a| a > 96).count())
        .sum()
}

impl<'a> Review<'a> {
    pub(super) fn new(output: (u32, u32), subtitle_style: Option<&'a Value>) -> Self {
        Self {
            output,
            subtitle_style,
            ..Self::default()
        }
    }

    /// Only suggest moving free text. A callout belongs to its subject and
    /// templated graphics must keep their common alignment. Intersect
    /// viable positions across the sampled poses, not just the flagged one.
    pub(super) fn check_layout(
        &mut self,
        size: (u32, u32),
        mask: &[u8],
        grid: Option<&Grid>,
        items: &mut [Graphic],
    ) {
        let ink = mask.iter().filter(|&&a| a > 96).count();
        for item in items.iter_mut() {
            item.subtitle = ink > 0 && caption_overlap(size, mask, item.bounds) * 10 > ink;
        }
        let Some(grid) = grid else {
            return;
        };
        for item in items.iter().filter(|item| item.movable) {
            let available = self
                .positions
                .entry(item.id.clone())
                .or_insert([true; CENTERS.len()]);
            let [l, t, r, b] = item.bounds;
            // Extra breathing room for the part of a rise between samples.
            let (dx, dy) = ((r - l) * 0.5 + 0.015, (b - t) * 0.5 + 0.035);
            for (ok, (x, y)) in available.iter_mut().zip(CENTERS) {
                if !*ok {
                    continue;
                }
                let (x, y) = (x as f32 / 1920., y as f32 / 1080.);
                let rect = [x - dx, y - dy, x + dx, y + dy];
                *ok = rect[0] >= 0.02
                    && rect[1] >= 0.02
                    && rect[2] <= 0.98
                    && rect[3] <= 0.98
                    && !grid.busy(rect)
                    && !items
                        .iter()
                        .any(|g| g.id != item.id && intersection(rect, g.bounds) > 0.)
                    && (ink == 0 || caption_overlap(size, mask, rect) == 0);
            }
        }
    }

    pub(super) fn sample(&mut self, id: i64, at: f64, frame: u64, grid: Grid) {
        if grid.dark_center {
            self.dark.push(frame);
        }
        self.sources.entry(id).or_default().add(at, grid);
    }

    pub(super) fn artwork(&mut self, frame: u64, source: Option<i64>, items: Vec<Graphic>) {
        if !items.is_empty() {
            self.artwork.push(ArtworkFrame {
                frame,
                source,
                items,
            });
        }
    }

    pub(super) fn report(mut self, fps: f64) -> Value {
        // Cut neighbors and animation onsets often sample the same black
        // transition. Don't let them crowd all later warnings off the page.
        self.dark.sort_unstable();
        self.dark
            .dedup_by(|a, b| a.abs_diff(*b) < (fps * 0.75).ceil() as u64);
        self.dark.truncate(8);
        let cells: BTreeMap<_, _> = self
            .sources
            .iter()
            .map(|(&id, s)| (id, s.persistent()))
            .collect();
        let mut flags = vec![];
        let mut seen = std::collections::HashSet::new();
        'samples: for ArtworkFrame {
            frame,
            source,
            items,
        } in &self.artwork
        {
            for (index, graphic) in items.iter().enumerate() {
                let id = &graphic.id;
                let b = graphic.bounds;
                let mut other_id = None;
                let (issue, advice) = if graphic.subtitle {
                    (
                        "overlapping_subtitle",
                        "Check subtitle legibility; move or retime the graphic, not the dialogue.",
                    )
                } else if intersection(b, [0., 0., 1., 1.]) < area(b) * 0.92 {
                    (
                        "outside_canvas",
                        "Check for clipped content; inset or shrink it if the crop is unintended.",
                    )
                } else if let Some(other) = items[..index].iter().find(|other| {
                    intersection(b, other.bounds) > 0.30 * area(b).min(area(other.bounds))
                }) {
                    other_id = Some(other.id.as_ref());
                    (
                        "overlapping_graphics",
                        "Compare both layers; separate or stagger only if one obscures the other.",
                    )
                } else if source.and_then(|s| cells.get(&s)).is_some_and(|cells| {
                    cells.iter().map(|c| intersection(b, *c)).sum::<f32>() > 0.10 * area(b)
                }) {
                    (
                        "over_persistent_detail",
                        "Check for a covered HUD or chat; keep important fixed details clear.",
                    )
                } else if graphic.busy {
                    (
                        "busy_background",
                        "Check contrast and action behind this layer before moving it.",
                    )
                } else {
                    continue;
                };
                if seen.insert((id, issue)) {
                    let mut flag =
                        json!({"id":id.as_ref(),"frame":frame,"issue":issue,"advice":advice});
                    if let Some(other) = other_id {
                        flag["other_id"] = json!(other);
                    }
                    if let Some(options) = self.positions.get(id) {
                        if let Some((x, y)) = CENTERS.iter().zip(options).find_map(|(&p, &ok)| {
                            let dx = ((b[0] + b[2]) * 960. - p.0 as f32).abs();
                            let dy = ((b[1] + b[3]) * 540. - p.1 as f32).abs();
                            (ok && (dx >= 50. || dy >= 60.)).then_some(p)
                        }) {
                            flag["suggested_position"] = json!({"x":x,"y":y});
                        }
                    }
                    flags.push(flag);
                }
                if flags.len() == 8 {
                    break 'samples;
                }
            }
        }
        let docks = self.motion_report(fps, &cells);
        let mut report = json!({"dark_center_frames":self.dark,"artwork_flags":flags,
            "motion_docks":docks,
            "basis":"Artwork flags: sampled main picture detail, subtitle pixels and padded boxes including transparent areas; excludes PiP. No subject tracking. Story: timeline estimates; suggested_frames may not be sampled. Verify visually before editing."});
        if !docks.is_empty() {
            report["motion_guidance"] = json!(motion::GUIDANCE);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(detail: bool) -> Grid {
        let mut data = vec![5; 240 * 140];
        if detail {
            for y in 100..140 {
                for x in 200..240 {
                    data[y * 240 + x] = if (x + y) % 2 == 0 { 200 } else { 0 };
                }
            }
        }
        Grid::measure((240, 140), &data)
    }

    #[test]
    fn recommends_a_whole_layout_only_with_enough_visible_space_and_evidence() {
        let mut samples = Samples::default();
        let left_and_middle = [[0., 0., 0.5, 0.30]];
        assert_eq!(samples.recommended_template(&left_and_middle), None);
        for second in 0..6 {
            samples.add(second as f64, frame(false));
        }
        assert_eq!(samples.recommended_template(&left_and_middle), Some("live"));
        assert_eq!(samples.recommended_template(&[[0., 0., 1., 0.35]]), None);
    }

    #[test]
    fn a_replay_or_several_neighbors_do_not_establish_a_fixed_region() {
        let mut samples = Samples::default();
        for time in [3., 3.01, 3.02, 3., 4., 5.] {
            samples.add(time, frame(true));
        }
        assert!(samples.persistent().is_empty());
        samples.add(6., frame(false));
        let advice = samples.advice();
        assert_eq!(advice["sampled_seconds_count"], 4);
        assert_eq!(advice["persistent_detail"], json!([[0.792, 0.679, 1., 1.]]));
        assert_eq!(advice["title_centers"][0], json!([960, 160]));
        for t in 7..12 {
            samples.add(t as f64, frame(false));
        }
        assert!(samples.persistent().is_empty());
    }

    #[test]
    fn adjacent_pairs_across_second_boundaries_do_not_establish_persistence() {
        let mut samples = Samples::default();
        for time in [3.01, 2.99, 1.01, 0.99] {
            samples.add(time, frame(true));
        }
        assert!(samples.persistent().is_empty());
        assert_eq!(samples.spaced().len(), 2);
    }

    #[test]
    fn checks_shaped_caption_pixels_and_transient_detail_only_in_the_affected_area() {
        let mut mask = vec![0; 200];
        mask[45..49].fill(255);
        let mut items = [
            graphic("top", [0.2, 0.15, 0.7, 0.35]),
            graphic("bottom", [0.2, 0.65, 0.7, 1.]),
        ];
        Review::default().check_layout((20, 10), &mask, None, &mut items);
        assert!(items[0].subtitle);
        assert!(!items[1].subtitle);
        assert!(frame(true).busy([0.82, 0.7, 0.99, 1.]));
        assert!(!frame(true).busy([0.2, 0.15, 0.7, 0.35]));
    }

    fn graphic(id: &str, bounds: Rect) -> Graphic {
        Graphic {
            id: id.into(),
            bounds,
            busy: false,
            subtitle: false,
            movable: false,
        }
    }

    #[test]
    fn text_position_avoids_graphics_seen_on_other_frames_and_never_moves_pointers() {
        let mut review = Review::default();
        for frame_index in [0, 30] {
            let mut title = graphic("title", [-0.08, 0.1, 0.14, 0.2]);
            title.movable = true;
            let mut items = vec![title];
            if frame_index > 0 {
                items.push(graphic("other", [0.45, 0.08, 0.55, 0.24]));
            }
            review.check_layout((240, 140), &[], Some(&frame(false)), &mut items);
            review.artwork(frame_index, Some(1), items);
        }
        let report = review.report(30.);
        assert_eq!(
            report["artwork_flags"][0]["suggested_position"],
            json!({"x":560,"y":160})
        );
    }

    #[test]
    fn report_uses_real_layer_bounds_and_independent_source_clocks() {
        let mut review = Review::default();
        for i in 0..6 {
            review.sample(1, i as f64, i, frame(true));
        }
        review.sample(2, 0., 7, frame(false));
        let corner = [0.86, 0.8, 0.97, 0.98];
        for frame in 0..6 {
            review.artwork(
                frame,
                Some(1),
                vec![
                    graphic("comment", corner),
                    graphic("title", [0.3, 0.1, 0.7, 0.3]),
                    graphic("sticker", [0.4, 0.12, 0.45, 0.2]),
                    graphic("edge", [-0.5, 0.4, 0.1, 0.6]),
                ],
            );
        }
        review.artwork(7, Some(2), vec![graphic("unrelated", corner)]);
        review.sample(1, 15., 450, frame(true));
        let report = review.report(30.);
        assert_eq!(report["dark_center_frames"], json!([0, 450]));
        let flags = report["artwork_flags"].as_array().unwrap();
        assert!(flags.iter().all(|flag| flag["advice"].is_string()));
        assert_eq!(flags[1]["other_id"], "title");
        assert_eq!(
            flags
                .iter()
                .map(|f| json!([f["id"], f["frame"], f["issue"]]))
                .collect::<Vec<_>>(),
            [
                json!(["comment", 0, "over_persistent_detail"]),
                json!(["sticker", 0, "overlapping_graphics"]),
                json!(["edge", 0, "outside_canvas"]),
            ]
        );
    }
}
