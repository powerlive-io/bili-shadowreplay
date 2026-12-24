//! Reuse the story compiler, not the solid-video project creation path.
//! Only the normal editable overlay tracks leave this module.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Explainer {
    pub from_frame: u32,
    pub frame_ref: Option<u32>,
    theme: String,
    scenes: Vec<Scene>,
}

impl Explainer {
    pub(crate) fn seconds(&self) -> Result<u32, String> {
        if !(1..=6).contains(&self.scenes.len()) {
            return Err("录播图解需要 1–6 幕".into());
        }
        let total = self
            .scenes
            .iter()
            .map(|s| u64::from(s.seconds))
            .sum::<u64>();
        if total > 30 {
            return Err("录播图解总长不能超过 30 秒".into());
        }
        Ok(total as u32)
    }

    pub(crate) fn compile(
        mut self,
        resolution: RenderResolution,
    ) -> Result<(Timeline, String), String> {
        for scene in &mut self.scenes {
            if scene.audio.is_some() {
                return Err("录播图解保留原有音轨，不能指定分镜音频".into());
            }
            if !scene.animate && scene.art.is_none() {
                scene.art = Some("none".into());
            }
        }
        let mut story = Story {
            theme: self.theme,
            resolution,
            scenes: self.scenes,
            brand: Default::default(),
        };
        let colors = story.validate()?;
        let timeline = compile_timeline(story, &colors, 1., &BTreeMap::new())?;
        Ok((timeline, colors.background))
    }
}
