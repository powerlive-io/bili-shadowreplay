//! Compile a small storyboard into ordinary clips and editable overlays. The
//! backing supplies a clock only. No text, illustration or animation is baked in.
#[cfg(test)]
mod asset_tests;
mod audio;
mod brand;
mod direction;
mod insert;
pub(crate) use direction::plan;
pub(crate) use insert::Explainer;

use super::{canvas, output_dir, save_new_project, saved_export, NewProject, ProjectView, State};
use crate::project::{
    new_id, ArtworkAnimation, ArtworkEasing, ArtworkKeyframe, AudioTrack, Overlay, OverlayContent,
    OverlayTrack, RenderResolution, RenderSettings, Timeline, TimelineClip, TrackKind, VideoCodec,
};
use native_overlay::cover::{fit_column, jpeg_url, MotionGroup, MotionSpec, PreviewFrame};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use super::canvas::FPS;
pub(crate) const ART: [&str; 4] = ["orbit", "moon", "pulse", "prism"];
const CATALOG: &str = include_str!("../../../crates/native-overlay/src/graphic-stories.json");

#[derive(Clone, Deserialize)]
struct Palette {
    background: String,
    ink: String,
    accent: String,
    muted: String,
}

static THEMES: LazyLock<BTreeMap<String, Palette>> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct Catalog {
        themes: BTreeMap<String, Palette>,
    }
    serde_json::from_str::<Catalog>(CATALOG)
        .expect("bundled story themes")
        .themes
});

pub(crate) fn themes() -> impl Iterator<Item = &'static str> {
    THEMES.keys().map(String::as_str)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Story {
    theme: String,
    resolution: RenderResolution,
    #[serde(default)]
    brand: brand::Brand,
    scenes: Vec<Scene>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Layout {
    Opening,
    Focus,
    Quote,
    Closing,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    layout: Layout,
    #[serde(default)]
    label: String,
    title: String,
    #[serde(default)]
    body: String,
    seconds: u32,
    art: Option<String>,
    #[serde(default)]
    animate: bool,
    #[serde(default)]
    continue_motion: bool,
    motion_seconds: Option<f64>,
    counter: Option<Counter>,
    group: Option<MotionGroup>,
    highlight: Option<String>,
    audio: Option<audio::SceneAudio>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Counter {
    #[serde(default)]
    from: f64,
    to: f64,
    #[serde(default)]
    decimals: u8,
    #[serde(default)]
    suffix: String,
}

/// Count Unicode scalars like the text tool. Allow explicit breaks; otherwise
/// balance the lines, preferring a phrase or word boundary over a hard wrap.
fn wrap(text: &str, columns: usize, rows: usize) -> Result<String, String> {
    let invalid = || format!("最多 {rows} 行，每行最多 {columns} 字");
    if text.chars().count() > columns * rows + rows - 1
        || text
            .chars()
            .any(|c| c != '\n' && (c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')))
    {
        return Err(invalid());
    }
    let mut lines = vec![];
    for line in text.trim().split('\n') {
        let chars: Vec<_> = line.trim().chars().collect();
        let mut rest = chars.as_slice();
        while rest.len() > columns {
            let count = rest.len().div_ceil(columns);
            let target = rest.len().div_ceil(count);
            let min = rest.len() - (count - 1) * columns;
            let at = (min..=columns)
                .min_by_key(|&i| {
                    let (a, b) = (rest[i - 1], rest[i]);
                    let penalty = if "，。；：、！？）】》”.!?,:".contains(b)
                        || "（【《“".contains(a)
                    {
                        100
                    } else if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() {
                        10
                    } else if "，。；：、！？ ".contains(a) {
                        0
                    } else {
                        3
                    };
                    penalty + i.abs_diff(target)
                })
                .unwrap();
            lines.push(rest[..at].iter().collect::<String>().trim().to_owned());
            rest = &rest[at..];
        }
        lines.push(rest.iter().collect::<String>().trim().to_owned());
    }
    if lines.len() > rows || (lines.len() > 1 && lines.iter().any(String::is_empty)) {
        return Err(invalid());
    }
    Ok(lines.join("\n"))
}

impl Story {
    fn validate(&mut self) -> Result<Palette, String> {
        let mut palette = THEMES.get(&self.theme).ok_or("请选择内置图文主题")?.clone();
        self.brand.validate()?;
        if let Some(accent) = &self.brand.accent {
            palette.accent.clone_from(accent);
        }
        if !matches!(
            self.resolution,
            RenderResolution::FullHd1080p | RenderResolution::Square | RenderResolution::Portrait
        ) {
            return Err("图文视频仅支持横屏 1080p、竖屏或方形".into());
        }
        if !(1..=12).contains(&self.scenes.len()) {
            return Err("需要 1–12 幕图文".into());
        }
        let mut total = 0;
        for (index, scene) in self.scenes.iter_mut().enumerate() {
            let n = index + 1;
            if !(2..=12).contains(&scene.seconds) || scene.title.trim().is_empty() {
                return Err(format!("第 {n} 幕需要标题，时长 2–12 秒"));
            }
            total += scene.seconds;
            if let Some(group) = &scene.group {
                if scene.animate || scene.art.as_deref().is_some_and(|art| art != "none") {
                    return Err(format!("第 {n} 幕：组件组替代插画，请省略 art 和 animate"));
                }
                group.validate().map_err(|e| format!("第 {n} 幕：{e}"))?;
            }
            if scene
                .art
                .as_deref()
                .is_some_and(|art| art != "none" && !ART.contains(&art))
            {
                return Err(format!("第 {n} 幕的插画不在内置图库中"));
            }
            scene.label = wrap(&scene.label, 16, 1).map_err(|e| format!("第 {n} 幕标签：{e}"))?;
            scene.title = wrap(&scene.title, 10, 2).map_err(|e| format!("第 {n} 幕标题：{e}"))?;
            if let Some(phrase) = &scene.highlight {
                if phrase.trim().is_empty()
                    || scene.title.contains('\n')
                    || !scene.title.contains(phrase)
                {
                    return Err(format!("第 {n} 幕的强调词必须是单行标题中的原文"));
                }
            }
            scene.body = wrap(&scene.body, 18, 3).map_err(|e| format!("第 {n} 幕正文：{e}"))?;
        }
        if total > 60 {
            return Err("图文视频总时长不能超过 60 秒".into());
        }
        for (i, scene) in self
            .scenes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.continue_motion)
        {
            let n = i + 1;
            let Some(previous) = i.checked_sub(1).map(|index| &self.scenes[index]) else {
                return Err("第一幕不能延续动画".into());
            };
            if scene.layout == Layout::Quote
                || scene.layout != previous.layout
                || !(previous.continue_motion || previous.group.is_some() || previous.animate)
            {
                return Err(format!("第 {n} 幕须延续相同非引用构图的动态插画或组件组"));
            }
            if previous.motion_seconds.is_some() || scene.motion_seconds.is_some() {
                return Err(format!(
                    "第 {n} 幕：连续动画使用整段时长，请清除首幕和续幕的 motion_seconds"
                ));
            }
            if scene.counter.is_some()
                || scene.group.is_some()
                || scene.animate
                || scene.art.as_deref().is_some_and(|art| art != "none")
            {
                return Err(format!(
                    "第 {n} 幕：连续动画的插画、组件组和计数器只在首幕指定"
                ));
            }
        }
        Ok(palette)
    }
}

struct Column {
    text: String,
    size: u32,
    width: f64,
    height: f64,
    bold: bool,
}

impl Board {
    fn fit(&self, text: String, max_size: u32, width: f64, bold: bool) -> Result<Column, String> {
        let font = self.brand.font.as_deref().unwrap_or_default();
        let (size, measured) = fit_column(&text, font, bold, max_size, width as f32)?;
        let height = text.lines().count() as f64 * 1.25 * f64::from(size);
        Ok(Column {
            text,
            size,
            width: measured.into(),
            height,
            bold,
        })
    }
}

// x is in the normal 1920-wide editor. Lay out y in the same physical
// units and convert back to the editor's normalized vertical axis only once.
struct Board {
    height: f64,
    brand: brand::Brand,
    logo_aspect: f64,
    timeline: Timeline,
    next_id: u32,
}

struct CopyBlock {
    title: Column,
    body: Column,
    label: Column,
}

/// All captions in one take share a grid. Reserving the tallest row prevents
/// a wrap on the next shot from nudging the picture or covering its counter.
#[derive(Default)]
struct Take {
    seconds: u32,
    counter: bool,
    label: f64,
    title: f64,
    body: f64,
}

impl Scene {
    fn artwork(&self) -> &str {
        self.art.as_deref().unwrap_or(match self.layout {
            Layout::Opening => "orbit",
            Layout::Focus => "moon",
            Layout::Quote => "none",
            Layout::Closing => "prism",
        })
    }

    fn has_picture(&self) -> bool {
        self.continue_motion || self.group.is_some() || self.artwork() != "none"
    }
}

// Keep each part on a stable lane across cuts, including scenes that omit it.
#[derive(Clone, Copy)]
enum Part {
    Illustration,
    Rule,
    Label,
    Headline,
    Counter,
    Body,
    Series,
    Logo,
}

fn point(frame: u32, dy: f64, scale: f64, opacity: f64) -> ArtworkKeyframe {
    ArtworkKeyframe {
        frame,
        dx: 0.,
        dy,
        scale,
        opacity,
        easing: ArtworkEasing::Ease,
        ease_range: None,
    }
}

impl Board {
    fn layer(
        &mut self,
        lane: Part,
        mut element: Value,
        delay: u32,
        poses: Vec<ArtworkKeyframe>,
    ) -> &mut Overlay {
        let clip = self.timeline.clips.last().unwrap();
        self.next_id += 1;
        element["id"] = json!(self.next_id);
        element["rotation"] = json!(0);
        element["y"] = json!(element["y"].as_f64().unwrap() * 1080. / self.height);
        let start = f64::from(delay) / f64::from(FPS);
        let content = if element["kind"] == "text" {
            OverlayContent::Text { element }
        } else {
            OverlayContent::Sticker { element }
        };
        let items = &mut self.timeline.tracks[lane as usize].items;
        items.push(Overlay {
            id: new_id(),
            clip_id: clip.id.clone(),
            start,
            duration: clip.end - start,
            animation: ArtworkAnimation::None,
            keyframes: poses,
            graphic_role: None,
            content,
        });
        items.last_mut().unwrap()
    }

    fn type_layer(
        &mut self,
        lane: Part,
        column: Column,
        color: &str,
        left: Option<f64>,
        y: f64,
        layout: &Layout,
    ) {
        let x = left.map_or(960., |l| l + column.width / 2.);
        let first = self.timeline.clips.len() == 1;
        let delay = match lane {
            Part::Headline | Part::Label if first => 0,
            Part::Body => 10,
            Part::Headline => 4,
            Part::Label => 1,
            _ => 0,
        };
        let end = self.frames() - delay - 1;
        let travel = (column.size as f64 * 0.38).min(72.);
        // A figure lands before its explanation. The closing statement
        // settles more slowly and stays on screen through the last frame.
        let mut poses = match (lane, layout) {
            // Opening the editor at frame zero should already show the hook.
            (Part::Headline | Part::Label, _) if first => {
                vec![point(0, travel * 0.25, 1., 1.), point(12, 0., 1., 1.)]
            }
            (Part::Headline, Layout::Focus) => vec![
                point(0, travel, 0.82, 0.),
                point(8, -3., 1.035, 1.),
                point(14, 0., 1., 1.),
            ],
            (Part::Headline, Layout::Closing) => {
                vec![point(0, 0., 1.04, 0.), point(18, 0., 1., 1.)]
            }
            _ => vec![point(0, travel, 1., 0.), point(12, 0., 1., 1.)],
        };
        if !matches!(layout, Layout::Closing) {
            poses.extend([
                point(end - 8, 0., 1., 1.),
                point(end, -travel * 0.45, 1., 0.),
            ]);
        }
        self.layer(
            lane,
            json!({
                "kind":"text","content":column.text,"font":self.brand.font.as_deref().unwrap_or_default(),"fontSize":column.size,
                "x":x,"y":y,"bold":column.bold,"align":if left.is_some() {"left"} else {"center"},
                "fill":color,"background":null,"stroke":null,"strokeWidth":0,"shadow":false
            }),
            delay,
            poses,
        );
    }

    fn frames(&self) -> u32 {
        self.timeline.clips.last().unwrap().end as u32 * FPS
    }

    fn scale(&self) -> f64 {
        if self.height > 2000. {
            1.7
        } else if self.height == 1920. {
            1.35
        } else {
            1.
        }
    }

    fn centered(&self, scene: &Scene) -> bool {
        self.height >= 1920. || scene.layout == Layout::Quote || !scene.has_picture()
    }

    fn measure(&self, scene: &Scene, index: usize, count: usize) -> Result<CopyBlock, String> {
        let scale = self.scale();
        let width = if self.centered(scene) { 1580. } else { 840. };
        let size = match scene.layout {
            Layout::Opening => 132.,
            Layout::Focus => 158.,
            Layout::Quote => 144.,
            Layout::Closing => 124.,
        };
        let title = self.fit(scene.title.clone(), (size * scale) as u32, width, true)?;
        let body = self.fit(scene.body.clone(), (46. * scale) as u32, width, false)?;
        let label = format!("{index:02}  /  {count:02}     {}", scene.label);
        let label = self.fit(
            label.trim_end().into(),
            (38. * scale) as u32,
            width - 122. * scale,
            true,
        )?;
        Ok(CopyBlock { title, body, label })
    }

    fn scene(
        &mut self,
        scene: &Scene,
        theme: &str,
        colors: &Palette,
        copy: CopyBlock,
        take: &Take,
    ) -> Result<(), String> {
        self.timeline.clips.push(TimelineClip {
            id: new_id(),
            material_id: 0,
            start: 0.,
            end: f64::from(scene.seconds),
            volume: 0.,
        });
        let index = self.timeline.clips.len();
        let art = scene.artwork();
        let portrait = self.height > 2000.;
        let square = self.height == 1920.;
        let quote = scene.layout == Layout::Quote;
        let has_picture = scene.has_picture();
        let centered = self.centered(scene);
        let focus = scene.layout == Layout::Focus;
        let left = (!centered).then_some(if focus { 970. } else { 132. });
        let scale = self.scale();
        let margin = self.masthead(scale, &colors.accent)?;
        let available = self.height - margin;
        let CopyBlock { title, body, label } = copy;
        let gap = 42. * scale;
        let counter_width = if centered { 1220. } else { 800. };
        let counter_height = if take.counter {
            counter_width / 4. + gap
        } else {
            0.
        };
        let block = take.label
            + gap
            + take.title
            + counter_height
            + if take.body == 0. { 0. } else { gap + take.body };
        if block > available - 120. {
            return Err("文字与计数器超出安全区，请精简文字、拆幕或更换画幅".into());
        }
        let (x, y, side, top) = if centered {
            let space = if has_picture {
                if portrait {
                    1440.
                } else if square {
                    880.
                } else {
                    320.
                }
            } else if quote {
                115. * scale
            } else {
                0.
            };
            let space = space.min((available - block - gap - 160.).max(0.));
            let lead = if space > 0. { space + gap } else { 0. };
            let top = margin + (available - block - lead) / 2.;
            (960., top + space / 2., space, top + lead)
        } else {
            (
                if focus { 500. } else { 1420. },
                margin + available / 2.,
                865. - margin,
                margin + (available - block) / 2.,
            )
        };
        let end = self.frames() - 1;
        let closing = matches!(scene.layout, Layout::Closing);
        // The illustration and its readout use one clock. Leave time for the
        // headline to settle and at least a short hold on the result.
        let delay = 0.5;
        let seconds = scene.motion_seconds.unwrap_or(f64::from(take.seconds) - 1.);
        if !(0.1..=f64::from(take.seconds) - 0.6).contains(&seconds) {
            return Err("演示时长至少 0.1 秒，且需留出 0.6 秒入场和停留时间".into());
        }
        let clock = MotionSpec {
            theme: theme.into(),
            seconds,
            delay,
            from: None,
            to: None,
            decimals: None,
            suffix: None,
            group: None,
            panel: None,
        };
        if has_picture && side < 96. {
            return Err("插画空间不足，请精简文字或改变构图".into());
        }
        if scene.animate || scene.group.is_some() {
            let preset = match (scene.group.is_some(), art) {
                (true, _) => "group",
                (_, "orbit" | "prism") => art,
                (_, "moon") => "flight",
                _ => return Err("动态插画仅支持星轨、月球和棱镜".into()),
            };
            let spec = MotionSpec {
                group: scene.group.clone(),
                ..clock.clone()
            };
            // A normal overlay can outlive its anchor clip. Keep a single
            // editable clock through all cuts instead of duplicating layers.
            self.layer(
                Part::Illustration,
                json!({
                    "kind":"sticker","src":format!("motion:{preset}"),"x":x,"y":y,
                    "size":side,"aspect":1,"flip":false,"motion":spec
                }),
                0,
                vec![],
            )
            .duration = f64::from(take.seconds);
        } else if !scene.continue_motion && art != "none" {
            self.layer(
                Part::Illustration,
                json!({"kind":"sticker","src":format!("builtin:art-{theme}-{art}"),
                "x":x,"y":y,"size":side,"aspect":1,"flip":false}),
                0,
                vec![
                    point(0, 32., 0.88, if index == 1 { 1. } else { 0. }),
                    point(15, 0., 0.98, 1.),
                    point(end - 9, -8., 1.025, 1.),
                    if closing {
                        point(end, -8., 1.025, 1.)
                    } else {
                        point(end, -18., 1.055, 0.)
                    },
                ],
            );
        } else if quote && side > 60. {
            // The quotation mark has generous blank space below the glyph.
            // Its selection box should still clear the label's hit area.
            let mark = self.fit("“".into(), (side * 1.2) as u32, 400., true)?;
            self.type_layer(
                Part::Illustration,
                mark,
                &colors.accent,
                None,
                y - side * 0.12,
                &scene.layout,
            );
        }
        let label_y = top + label.height / 2.;
        let start = left.unwrap_or((1920. - label.width - 122. * scale) / 2.);
        let rule = 94. * scale;
        let mut rule_motion = vec![
            point(0, 0., 0.25, if index == 1 { 1. } else { 0. }),
            point(10, 0., 1., 1.),
        ];
        if !closing {
            rule_motion.extend([point(end - 8, 0., 1., 1.), point(end, 0., 1., 0.)]);
        }
        self.layer(
            Part::Rule,
            json!({
                "kind":"sticker","src":"shape:rect","x":start+rule/2.,"y":label_y,
                "size":rule,"aspect":rule/(6.*scale),"flip":false,
                "shape":{"fill":colors.accent,"radius":0}
            }),
            0,
            rule_motion,
        );
        let title_y = top + take.label + gap + title.height / 2.;
        let below = top + take.label + gap + take.title + gap;
        if let Some(counter) = &scene.counter {
            let spec = MotionSpec {
                from: Some(counter.from),
                to: Some(counter.to),
                decimals: Some(counter.decimals),
                suffix: Some(counter.suffix.clone()),
                ..clock
            };
            spec.validate("counter")?;
            self.layer(Part::Counter,json!({
                "kind":"sticker","src":"motion:counter","x":left.map_or(960.,|x|x+counter_width/2.),
                "y":below+counter_width/8., "size":counter_width,"aspect":4,"flip":false,"motion":spec
            }),0,vec![]).duration = f64::from(take.seconds);
        }
        let body_y = below + counter_height + body.height / 2.;
        self.type_layer(
            Part::Label,
            label,
            &colors.accent,
            Some(start + 122. * scale),
            label_y,
            &scene.layout,
        );
        self.type_layer(
            Part::Headline,
            title,
            &colors.ink,
            left,
            title_y,
            &scene.layout,
        );
        if let Some(phrase) = &scene.highlight {
            let headline = self.timeline.tracks[Part::Headline as usize]
                .items
                .last_mut()
                .unwrap();
            if index > 1 && !closing {
                headline.keyframes.clear();
                headline.animation = ArtworkAnimation::Reveal;
            }
            if let OverlayContent::Text { element } = &mut headline.content {
                element["emphasis"] = json!({"phrase":phrase,"color":colors.accent});
            }
        }
        if !body.text.is_empty() {
            self.type_layer(Part::Body, body, &colors.muted, left, body_y, &scene.layout);
        }
        Ok(())
    }
}

struct Plan {
    timeline: Timeline,
    size: (u32, u32),
    rgb: [u8; 3],
    cover: String,
}

fn compile_timeline(
    story: Story,
    colors: &Palette,
    logo_aspect: f64,
    durations: &BTreeMap<i64, f64>,
) -> Result<Timeline, String> {
    let size = story.resolution.dimensions(1920, 1080);
    let mut board = Board {
        height: 1920. * f64::from(size.1) / f64::from(size.0),
        brand: story.brand,
        logo_aspect,
        next_id: 0,
        timeline: Timeline {
            tracks: (0..=Part::Logo as usize)
                .map(|_| OverlayTrack {
                    id: new_id(),
                    kind: Some(TrackKind::Sticker),
                    items: vec![],
                })
                .collect(),
            render_settings: RenderSettings {
                resolution: story.resolution,
                codec: VideoCodec::H264,
                ..Default::default()
            },
            ..Default::default()
        },
    };
    let count = story.scenes.len();
    let mut items = Vec::new();
    for scenes in story.scenes.chunk_by(|_, next| next.continue_motion) {
        let mut take = Take {
            counter: scenes[0].counter.is_some(),
            ..Take::default()
        };
        let mut blocks = Vec::with_capacity(scenes.len());
        for (i, scene) in scenes.iter().enumerate() {
            let index = board.timeline.clips.len() + i + 1;
            let block = board
                .measure(scene, index, count)
                .map_err(|e| format!("第 {index} 幕：{e}"))?;
            take.label = take.label.max(block.label.height);
            take.title = take.title.max(block.title.height);
            take.body = take.body.max(block.body.height);
            take.seconds += scene.seconds;
            blocks.push(block);
        }
        for (scene, block) in scenes.iter().zip(blocks) {
            let i = board.timeline.clips.len();
            board
                .scene(scene, &story.theme, colors, block, &take)
                .map_err(|e| format!("第 {} 幕：{e}", i + 1))?;
            if let Some(audio) = &scene.audio {
                items.push(
                    audio
                        .place(&board.timeline.clips[i], durations)
                        .map_err(|e| format!("第 {} 幕：{e}", i + 1))?,
                );
            }
        }
    }
    let mut timeline = board.timeline;
    if !items.is_empty() {
        timeline.audio_tracks.push(AudioTrack {
            id: new_id(),
            items,
        });
    }
    timeline.tracks.retain(|t| !t.items.is_empty());
    timeline.validate_keyframes(f64::from(FPS))?;
    Ok(timeline)
}

fn compose_with_assets(
    story: Story,
    colors: &Palette,
    output: &Path,
    durations: &BTreeMap<i64, f64>,
) -> Result<Plan, String> {
    let size = story.resolution.dimensions(1920, 1080);
    // Built-ins are always square. Custom stickers keep their natural aspect;
    // use the very same checked library bytes for the settled cover.
    let mut logo = story.brand.custom_png(output)?;
    let aspect = logo
        .as_deref()
        .map(brand::aspect)
        .transpose()?
        .unwrap_or(1.);
    let timeline = compile_timeline(story, colors, aspect, durations)?;
    // A linked take must not show a later scene's answer on the cover.
    let cover = direction::picture(&timeline, (size.0 / 2, size.1 / 2), colors, None, &mut logo)?;
    let rgb = [1, 3, 5]
        .map(|i| u8::from_str_radix(&colors.background[i..i + 2], 16).expect("bundled RGB"));
    Ok(Plan {
        timeline,
        size,
        rgb,
        cover: jpeg_url(&cover.jpeg()?),
    })
}

pub(crate) async fn create(
    state: &State,
    title: String,
    mut story: Story,
) -> Result<ProjectView, String> {
    #[cfg(feature = "headless")]
    if state.readonly {
        return Err("只读模式不能创建图文视频".into());
    }
    if title.chars().count() > 128 {
        return Err("工程标题最多 128 字".into());
    }
    let title = if title.trim().is_empty() {
        "未命名图文视频".into()
    } else {
        title
    };
    let colors = story.validate()?;
    let output = output_dir(state).await;
    let custom_logo = story.brand.custom_logo().map(str::to_owned);
    let ids = audio::library_ids(&story.scenes);
    let durations = state
        .db
        .project_audio_files(&ids)
        .await?
        .into_iter()
        .map(|a| (a.id, a.duration))
        .collect();
    let Plan {
        mut timeline,
        size,
        rgb,
        cover,
    } = tokio::task::spawn_blocking(move || {
        compose_with_assets(story, &colors, &output, &durations)
    })
    .await
    .map_err(|e| e.to_string())??;
    let material = canvas::backing(state, size.0, size.1, rgb).await?;
    let _operation = crate::material::output_operation().await;
    let current = state.db.get_video(material.id).await?;
    if current.file != material.file {
        return Err("底片素材已被替换，请重试".into());
    }
    let output = output_dir(state).await;
    saved_export::local_path(&output, &current.file)?;
    // A user may have deleted a referenced asset while the backing was built.
    if let Some(id) = custom_logo {
        saved_export::local_path(
            &output,
            &format!("{}/{id}", crate::handlers::sticker::STICKER_DIR),
        )?;
    }
    if !state.db.missing_project_audio_files(&ids).await.is_empty() {
        return Err("音频已从库中删除，请重新选择".into());
    }
    for clip in &mut timeline.clips {
        clip.material_id = current.id;
    }
    save_new_project(
        state,
        NewProject {
            title,
            room_id: String::new(),
            platform: String::new(),
            materials: &[current],
            cover: Some(&cover),
            timeline: Some(timeline),
        },
        false,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compose(mut story: Story) -> Result<Plan, String> {
        let colors = story.validate()?;
        compose_with_assets(story, &colors, Path::new(""), &BTreeMap::new())
    }

    #[test]
    fn latency_example_compiles_to_editable_groups_and_independent_synchronized_counters() {
        let catalog: Value = serde_json::from_str(CATALOG).unwrap();
        let mut input = catalog["latency"]["story"].clone();
        for resolution in ["1080p", "portrait", "square"] {
            input["resolution"] = json!(resolution);
            let plan = compose(serde_json::from_value(input.clone()).unwrap()).unwrap();
            let saved = Timeline::parse(&plan.timeline.to_json()).unwrap();
            assert_eq!(saved.duration(), 30.);
            for (i, clip) in saved.clips.iter().enumerate() {
                let scene = &input["scenes"][i];
                let layers: Vec<_> = saved
                    .placed_overlays()
                    .into_iter()
                    .filter(|p| p.overlay.clip_id == clip.id)
                    .filter_map(|p| p.overlay.motion_element().unwrap())
                    .collect();
                assert_eq!(
                    layers.len(),
                    1 + usize::from(scene.get("counter").is_some())
                );
                assert_eq!(
                    layers.iter().filter(|l| l.motion.group.is_some()).count(),
                    1
                );
                for layer in layers {
                    assert_eq!(layer.motion.delay, 0.5);
                    assert_eq!(
                        layer.motion.seconds,
                        scene["motion_seconds"].as_f64().unwrap()
                    );
                    if layer.motion.group.is_none() {
                        assert_eq!(layer.motion.to, scene["counter"]["to"].as_f64());
                    }
                }
            }
        }
        input["scenes"][0]["art"] = json!("moon");
        assert!(compose(serde_json::from_value(input).unwrap()).is_err());
    }

    #[test]
    fn wraps_at_phrase_boundaries_without_truncating_or_losing_explicit_breaks() {
        assert_eq!(
            wrap("光从哪里来，花了多久？", 10, 2).unwrap(),
            "光从哪里来，\n花了多久？"
        );
        assert_eq!(wrap("光\n旅途", 10, 2).unwrap(), "光\n旅途");
        assert!(wrap("a\nb\nc", 10, 2).is_err());
        assert!(wrap("a\u{000b}b", 10, 2).is_err());
        assert!(wrap(&"字".repeat(21), 10, 2).is_err());
        assert_eq!(wrap(&"字".repeat(54), 18, 3).unwrap().lines().count(), 3);
    }

    #[test]
    fn story_inputs_are_bounded_and_do_not_accept_asset_paths() {
        let scene = json!({"layout":"opening","title":"Hello","seconds":6});
        let check = |scenes: Value| {
            let mut story: Story = serde_json::from_value(
                json!({"resolution":"1080p","theme":"orbit","scenes":scenes}),
            )
            .unwrap();
            story.validate().is_ok()
        };
        assert!(check(json!(vec![scene.clone(); 10])));
        assert!(!check(json!(vec![scene.clone(); 11])));
        assert!(!check(json!([])));
        for (field, value) in [
            ("title", json!("   ")),
            ("seconds", json!(1)),
            ("seconds", json!(13)),
            ("label", json!("a\nb")),
            ("art", json!("../photo")),
        ] {
            let mut bad = scene.clone();
            bad[field] = value;
            assert!(!check(json!([bad])));
        }
    }

    #[test]
    fn all_editorial_illustrations_render_and_all_canvases_keep_their_artwork_in_bounds() {
        for theme in themes() {
            for art in ART {
                let png = saved_export::builtin_png(&format!("art-{theme}-{art}")).unwrap();
                let image = resvg::tiny_skia::Pixmap::decode_png(&png).unwrap();
                assert_eq!((image.width(), image.height()), (1024, 1024));
                let painted = image.pixels().iter().filter(|p| p.alpha() > 0).count();
                assert!((1000..1024 * 1024).contains(&painted), "{theme} {art}");
            }
        }
        for resolution in ["1080p", "portrait", "square"] {
            let scenes:Vec<_>=["opening","focus","quote","closing"].into_iter().map(|layout|json!({
                "layout":layout,"seconds":2,"label":"ABCDEFGHIJKLMNOP","title":"WWWWWWWWWW\nWWWWWWWWWW",
                "body":"W".repeat(54)
            })).collect();
            let plan = compose(
                serde_json::from_value(
                    json!({"theme":"orbit","resolution":resolution,"scenes":scenes}),
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(plan.timeline.duration(), 8.);
            assert_eq!(plan.timeline.tracks.len(), 5);
            let mut picture =
                PreviewFrame::solid((plan.size.0 / 3, plan.size.1 / 3), "#101834").unwrap();
            for p in plan.timeline.placed_overlays() {
                let element = saved_export::artwork(p.overlay).unwrap().unwrap();
                let [l, t, r, b] = picture
                    .element(&element, 1., (0., 0.), 1., 1., |src| {
                        saved_export::builtin_png(&src[8..])
                    })
                    .unwrap();
                assert!(
                    l >= 0. && t >= 0. && r <= 1. && b <= 1.,
                    "{resolution} {l} {t} {r} {b} {:?}",
                    p.overlay.content
                );
            }
        }
    }
}
