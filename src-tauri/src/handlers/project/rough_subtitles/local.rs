use super::engine::{Engine, RATE};
use super::*;
use crate::audio_utils::{cut_and_merge, rms_energies, silero_vad, SpeechSegment};
use ffmpeg_utils::{decode_local_stereo_timeline, AudioDecodeOptions, AudioRange, AudioSink};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

// Cap both PCM and inference calls: 300 s of stereo i16 is <20 MiB, but many
// tiny speech islands can still take much longer than continuous dialogue.
pub(super) const MAX_CLIP: f64 = 180.;
pub(super) const MAX_TOTAL: f64 = 300.;
const MAX_WINDOWS: usize = 80;
const HANDLE: f64 = 1.;
const LIMIT: &str = "Local recognition budget reached; some audio was not transcribed.";
static LOCAL_JOB: Semaphore = Semaphore::const_new(1);

#[derive(Default)]
struct Stereo(Vec<i16>);

impl AudioSink for Stereo {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        if self.0.len() + samples.len() > (MAX_CLIP + 2. * HANDLE) as usize * RATE as usize * 2 {
            return Err("Unexpected PCM duration".into());
        }
        self.0.extend_from_slice(samples);
        Ok(())
    }
}

struct Audio {
    clip: TimelineClip,
    offset: f64,
    pcm: Stereo,
}

async fn decode(
    state: &State,
    pending: Vec<(TimelineClip, String)>,
    report: &mut Report,
) -> Vec<Audio> {
    let _operation = crate::material::output_operation().await;
    let output = output_dir(state).await;
    let mut remaining = MAX_TOTAL;
    let mut audio = vec![];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    for (clip, file) in pending {
        if tokio::time::Instant::now() >= deadline {
            report.limitations.insert(LIMIT);
            break;
        }
        // Listen on both sides of the trim so the editor can flag a sentence
        // cut in half. Only cues intersecting the selected range are added.
        let start = (clip.start - HANDLE).max(0.);
        let duration = clip.end + HANDLE - start;
        if clip.duration() > MAX_CLIP || duration > remaining {
            report.limitations.insert(LIMIT);
            continue;
        }
        remaining -= duration;
        let Ok(path) = saved_export::local_path(&output, &file) else {
            report.limitations.insert("Local material unavailable.");
            continue;
        };
        let read = decode_local_stereo_timeline(
            &path,
            AudioDecodeOptions { sample_rate: RATE },
            AudioRange { start, duration },
            Stereo::default(),
        );
        match tokio::time::timeout_at(deadline, read).await {
            Ok(Ok(pcm)) if pcm.has_audio => audio.push(Audio {
                clip,
                offset: start,
                pcm: pcm.sink,
            }),
            _ => {
                report
                    .limitations
                    .insert("Missing or unreadable local audio.");
            }
        }
    }
    audio
}

// Binaural recordings can cancel in a mono average. Use the stronger ear
// where the sum nearly vanishes, and lift quiet speech only in this ASR copy.
fn mono(stereo: &[i16]) -> Vec<f32> {
    let mut mono = Vec::with_capacity(stereo.len() / 2);
    for block in stereo.chunks(RATE as usize / 5) {
        let (mut left, mut right, mut mix) = (0., 0., 0.);
        let (frames, _) = block.as_chunks::<2>();
        for &[l, r] in frames {
            let (l, r) = (f64::from(l), f64::from(r));
            left += l * l;
            right += r * r;
            mix += (l + r) * (l + r);
        }
        for frame in frames {
            let sample = if mix <= left.max(right) {
                f32::from(frame[usize::from(right > left)])
            } else {
                (f32::from(frame[0]) + f32::from(frame[1])) * 0.5
            };
            mono.push(sample / 32768.);
        }
    }
    let peak = mono.iter().fold(0f32, |max, s| max.max(s.abs()));
    let gain = (0.35 / peak).clamp(1., 64.);
    for v in &mut mono {
        *v *= gain;
    }
    mono
}

// A single loud reaction can mask quiet speech elsewhere when normalizing
// the whole file. Use short per-ear gains for detection only. Merge matching
// detections before recognition, rather than transcribing the same line twice.
fn stereo_speech(
    stereo: &[i16],
    samples: &[f32],
    vad: &Path,
    cancelled: &impl Fn() -> bool,
) -> Vec<SpeechSegment> {
    let mut spans = silero_vad(samples, RATE, vad, cancelled).unwrap_or_default();
    for ch in 0..2 {
        if cancelled() {
            return vec![];
        }
        let mut ear: Vec<_> = stereo
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| f32::from(pair[ch]) / 32768.)
            .collect();
        for block in ear.chunks_mut(RATE as usize) {
            let peak = block.iter().fold(0f32, |m, s| m.max(s.abs()));
            let gain = (0.25 / peak).clamp(1., 64.);
            for sample in block {
                *sample *= gain;
            }
        }
        spans.extend(silero_vad(&ear, RATE, vad, cancelled).unwrap_or_default());
        if ch == 0 && stereo.as_chunks::<2>().0.iter().all(|[l, r]| l == r) {
            break;
        }
    }
    spans.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
    let mut merged = Vec::<SpeechSegment>::new();
    for span in spans {
        if let Some(last) = merged.last_mut().filter(|s| s.end >= span.start) {
            last.end = last.end.max(span.end);
        } else {
            merged.push(span);
        }
    }
    merged
}

fn windows(
    stereo: &[i16],
    samples: &[f32],
    vad: &Path,
    cancelled: &impl Fn() -> bool,
) -> Vec<SpeechSegment> {
    let (energies, step) = rms_energies(samples, RATE);
    if energies.iter().filter(|e| **e > 0.0005).count() < 15 {
        return vec![];
    }
    let mut speech = if engine::verified(
        vad,
        643_854,
        "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
    ) {
        stereo_speech(stereo, samples, vad, cancelled)
    } else {
        vec![]
    };
    if speech.is_empty() {
        // Silero can miss whispered speech entirely. Fall back to modulated
        // audio, not digital silence or a stationary noise floor.
        let mut sorted = energies.clone();
        let i = sorted.len() / 5;
        let floor = *sorted.select_nth_unstable_by(i, f64::total_cmp).1;
        let threshold = (floor * 2.).max(0.0005);
        for (i, _) in energies.iter().enumerate().filter(|(_, e)| **e > threshold) {
            let start = i as f64 * step;
            let end = start + 0.025;
            if let Some(last) = speech.last_mut().filter(|s| start - s.end < 0.25) {
                last.end = end;
            } else {
                speech.push(SpeechSegment { start, end });
            }
        }
        speech.retain(|s| s.end - s.start >= 0.15);
    }
    cut_and_merge(&speech, &energies, step, 5., 3.)
}

// Guard both engines against common non-speech completions and decoder loops.
fn dialogue_key(text: &str, seconds: f64) -> Option<String> {
    if text.starts_with(['[', '【', '(', '（']) || text.contains("<|") || text.contains("[_") {
        return None;
    }
    let key: String = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let chars: Vec<_> = key.chars().collect();
    let n = chars.len();
    let rate = if key.is_ascii() { 25. } else { 12. };
    if n == 0 || n as f64 > seconds * rate + 3. {
        return None;
    }
    if [
        "字幕由",
        "字幕制作",
        "字幕製作",
        "感谢观看",
        "感謝觀看",
        "感谢收看",
        "感謝收看",
        "谢谢观看",
        "謝謝觀看",
        "点赞订阅",
        "點贊訂閱",
        "amaraorg",
        "thanksforwatching",
        "thankyouforwatching",
        "likeandsubscribe",
    ]
    .iter()
    .any(|phrase| key.contains(phrase))
    {
        return None;
    }
    if n >= 6 && (1..=n / 3).any(|len| chars[len..] == chars[..n - len]) {
        return None;
    }
    Some(key)
}

fn recognize(
    mut engine: Engine,
    vad: PathBuf,
    audio: Vec<Audio>,
    cancelled: impl Fn() -> bool,
) -> (Vec<TimelineSubtitle>, BTreeSet<&'static str>) {
    let mut draft = vec![];
    let mut notes = BTreeSet::new();
    let mut remaining = MAX_WINDOWS;
    for Audio { clip, offset, pcm } in audio {
        if cancelled() || remaining == 0 {
            notes.insert(LIMIT);
            break;
        }
        let samples = mono(&pcm.0);
        let mut last = None;
        let mut cues = vec![];
        for window in windows(&pcm.0, &samples, &vad, &cancelled) {
            if cancelled() || remaining == 0 {
                notes.insert(LIMIT);
                break;
            }
            let index = |s: f64| ((s * f64::from(RATE)).round() as usize).min(samples.len());
            let (a, b) = (index(window.start), index(window.end));
            if b.saturating_sub(a) < RATE as usize / 4 {
                continue;
            }
            remaining -= 1;
            let Ok(segments) = engine.recognize(&samples[a..b]) else {
                notes.insert("Local recognition failed on some audio.");
                continue;
            };
            let origin = offset + a as f64 / f64::from(RATE);
            for (start, end, text) in segments {
                if origin + end <= clip.start || origin + start >= clip.end {
                    continue;
                }
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let Some(key) = dialogue_key(&text, end - start) else {
                    notes.insert("Unreliable local phrases omitted.");
                    continue;
                };
                let repeated = last
                    .as_ref()
                    .is_some_and(|(word, until)| word == &key && origin + start - until < 1.);
                last = Some((key, origin + end));
                if repeated {
                    notes.insert("Repeated local phrases omitted.");
                    continue;
                }
                cues.push((origin + start, origin + end, text));
            }
        }
        if cues.is_empty() {
            notes.insert("No local cues in some clips; this does not imply silence.");
        }
        add(&mut draft, &clip, cues);
    }
    // Mark only newly decoded text, never existing edits or imported SRTs.
    for cue in &mut draft {
        cue.local_asr = Some(engine.evidence());
    }
    (draft, notes)
}

pub(super) async fn transcribe(
    state: &State,
    pending: Vec<(TimelineClip, String)>,
    timeline: &mut Timeline,
    report: &mut Report,
) {
    let permit = LOCAL_JOB.acquire().await.expect("static semaphore");
    let (config, model, language) = {
        let config = state.config.read().await;
        (
            PathBuf::from(&config.config_path),
            PathBuf::from(&config.whisper_model),
            config.whisper_language.clone(),
        )
    };
    let worker =
        tokio::task::spawn_blocking(move || (permit, Engine::load(&config, &model, &language)));
    let Ok((permit, Some(engine))) = worker.await else {
        report.limitations.insert("No usable local Whisper model.");
        return;
    };
    report.engine = Some(engine.name());
    let audio = decode(state, pending, report).await;
    let vad = state.resource_dir.join("silero_vad.onnx");
    let (caller, _alive) = oneshot::channel::<()>();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let started = Instant::now();
        recognize(engine, vad, audio, || {
            caller.is_closed() || started.elapsed() > Duration::from_secs(120)
        })
    })
    .await;
    if let Ok((cues, notes)) = result {
        if !cues.is_empty() {
            report.limitations.insert(match report.engine {
                Some("sherpa-onnx-whisper-small") => {
                    "No word scores; review quiet speech and approximate speech-window timings."
                }
                _ => "Local ASR is approximate; review quiet speech, wording and timing at cuts.",
            });
        }
        report.limitations.extend(notes);
        timeline.subtitles.extend(cues);
    } else {
        report
            .limitations
            .insert("Local recognition worker failed.");
    }
}

#[cfg(test)]
mod tests;
