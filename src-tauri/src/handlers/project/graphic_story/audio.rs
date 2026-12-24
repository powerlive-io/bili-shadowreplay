//! Only library metadata is needed here. Ordinary clip-anchored audio items
//! follow the scene through edits and use the same preview/export path as imports.
use super::{Scene, TimelineClip};
use crate::project::{new_id, AudioItem, AudioSource, MAX_VOLUME};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SceneAudio {
    audio_id: i64,
    #[serde(default)]
    source_start: f64,
    #[serde(default)]
    delay: f64,
    volume: Option<f64>,
}

pub(super) fn library_ids(scenes: &[Scene]) -> Vec<i64> {
    scenes
        .iter()
        .filter_map(|s| s.audio.as_ref().map(|a| a.audio_id))
        .collect()
}

impl SceneAudio {
    pub(super) fn place(
        &self,
        clip: &TimelineClip,
        durations: &BTreeMap<i64, f64>,
    ) -> Result<AudioItem, String> {
        let audio_id = self.audio_id;
        let &length = durations
            .get(&audio_id)
            .filter(|d| audio_id > 0 && d.is_finite())
            .ok_or_else(|| format!("音频库中找不到有效的音频 {audio_id}"))?;
        if !(0.0..length).contains(&self.source_start) {
            return Err(format!("音频入点须在 0 到 {length} 秒之间，不含终点"));
        }
        if !(0.0..clip.duration()).contains(&self.delay) {
            return Err("音频延迟不能为负，且须短于本幕".into());
        }
        let volume = self.volume.unwrap_or(1.);
        if !(0.0..=MAX_VOLUME).contains(&volume) {
            return Err(format!("音量须为 0–{MAX_VOLUME}"));
        }
        let duration = (length - self.source_start).min(clip.duration() - self.delay);
        if duration < 0.001 {
            return Err("本幕可用音频不足 1 毫秒".into());
        }
        Ok(AudioItem {
            id: new_id(),
            clip_id: clip.id.clone(),
            start: clip.start + self.delay,
            duration,
            source: AudioSource::File { audio_id },
            source_start: self.source_start,
            volume,
            fade_in: 0.,
            fade_out: 0.,
            duck_db: 0.,
        })
    }
}
