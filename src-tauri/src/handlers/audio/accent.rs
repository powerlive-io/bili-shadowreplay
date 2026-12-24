//! Original musical cues. Materialize as ordinary library WAVs
//! so preview, export, migration and deletion need no special audio source.
use super::*;
use crate::handlers::utils::{output_subdir, write_new_asset};
use serde::Deserialize;
use std::f64::consts::TAU;
use std::io::Cursor;

mod music;
const RATE: u32 = 48_000;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Accent {
    Chime,
    Slip,
    Ping,
    Landing,
    Snowfall,
    Pursuit,
}

impl Accent {
    fn details(self) -> (&'static str, &'static str, u32) {
        match self {
            Self::Chime => ("chime", "提示音 · 升起", 1),
            Self::Slip => ("slip", "提示音 · 落空", 1),
            Self::Ping => ("ping", "提示音 · 接通", 1),
            Self::Landing => ("landing", "提示音 · 抵达", 1),
            Self::Snowfall => ("snowfall", "配乐 · 初雪 · 80 BPM", music::SECONDS),
            Self::Pursuit => ("pursuit", "配乐 · 追逐 · 120 BPM", music::SECONDS),
        }
    }

    // (onset seconds, fundamental Hz, amplitude). Leave the release tail
    // inside one second, so a frame-grid trim doesn't end on a loud sample.
    fn notes(self) -> &'static [(f64, f64, f64)] {
        match self {
            Self::Chime => &[(0., 523.25, 0.18), (0.12, 784., 0.17), (0.24, 1046.5, 0.12)],
            Self::Slip => &[(0., 622.25, 0.17), (0.13, 392., 0.16)],
            Self::Ping => &[(0., 659.25, 0.16), (0.106, 987.76, 0.13)],
            Self::Landing => &[
                (0., 784., 0.18),
                (0.144, 523.25, 0.16),
                (0.36, 261.63, 0.14),
            ],
            Self::Snowfall | Self::Pursuit => &[],
        }
    }

    fn wav(self) -> Result<Vec<u8>, hound::Error> {
        let mut bytes = Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(
            &mut bytes,
            hound::WavSpec {
                sample_rate: RATE,
                bits_per_sample: 16,
                channels: 1,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        if matches!(self, Self::Snowfall | Self::Pursuit) {
            for sample in music::render(matches!(self, Self::Pursuit)) {
                writer.write_sample(sample)?;
            }
        } else {
            for i in 0..RATE {
                let mut sample = 0.;
                for &(start, hz, gain) in self.notes() {
                    let t = f64::from(i) / f64::from(RATE) - start;
                    if t >= 0. {
                        let phase = TAU * hz * t;
                        let envelope = (1. - (-320. * t).exp()) * (-8.8 * t).exp();
                        sample += gain
                            * envelope
                            * (phase.sin()
                                + 0.24 * (2.001 * phase).sin()
                                + 0.075 * (3.01 * phase).sin());
                    }
                }
                writer.write_sample((sample * 32767.).round() as i16)?;
            }
        }
        writer.finalize()?;
        Ok(bytes.into_inner())
    }
}

pub(crate) async fn prepare(state: &State, accent: Accent) -> Result<AudioRow, String> {
    // Serialize lookup + creation; a model may issue parallel requests.
    static CREATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = CREATE.lock().await;
    let _operation = crate::material::output_operation().await;
    let output = output_dir(state).await;
    output_subdir(&output, Path::new(AUDIO_DIR), true).map_err(|e| e.to_string())?;
    let bytes = tokio::task::spawn_blocking(move || accent.wav())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let (preset, name, duration) = accent.details();
    let file = format!("{AUDIO_DIR}/bsr-accent-v1-{preset}.wav");
    let path = output.join(&file);
    let existing = state
        .db
        .get_audio_files()
        .await?
        .into_iter()
        .find(|a| a.file == file);
    if let Some(row) = existing {
        // A display name is editable and never identifies the sound. Don't
        // read through links, repair user files, or replace modified audio.
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
            && tokio::fs::read(path)
                .await
                .is_ok_and(|saved| saved == bytes)
        {
            return Ok(row);
        }
        return Err("音效文件已变更或不可用，请检查音频库".into());
    }
    let guard = write_new_asset(&path, &bytes).await?;
    let audio = state
        .db
        .add_audio_file(&AudioRow {
            id: 0,
            name: name.into(),
            file,
            duration: f64::from(duration),
            size: bytes.len() as i64,
            created_at: Local::now().to_rfc3339(),
        })
        .await?;
    guard.keep();
    Ok(audio)
}
