//! Only in-memory, local backends. In particular, do not route through the
//! configured Transcriber, which can upload audio or start a paid job.
use super::{Cue, Path};
use crate::project::LocalAsr;
use ring::digest;
use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig, OfflineWhisperModelConfig};
use std::io::Read;
use whisper_cpp_rs::{FullParams, SamplingStrategy, WhisperContext};

pub(super) const RATE: u32 = 16_000;

pub(super) enum Engine {
    Cpp(WhisperContext, FullParams),
    Sherpa(OfflineRecognizer),
}

// The setting is free text; sherpa's Whisper decoder exits the process on
// unknown languages (even "auto" or "zh-CN"). None requests auto-detection.
fn language_hint(value: &str) -> Option<String> {
    const CODES: &str = "en zh de es ru ko fr ja pt tr pl ca nl ar sv it id hi fi vi he uk el \
        ms cs ro da hu ta no th ur hr bg lt la mi ml cy sk te fa lv bn sr az sl kn et mk br eu \
        is hy ne mn bs kk sq sw gl mr pa si km sn yo so af oc ka be tg sd gu am yi lo uz fo ht \
        ps tk nn mt sa lb my bo tl mg as tt haw ln ha ba jw su";
    let code = value.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    CODES
        .split_ascii_whitespace()
        .any(|c| c == code)
        .then_some(code)
}

// A malformed model can abort inside sherpa instead of returning an error.
// Only auto-load the known sherpa-onnx-whisper-small release and bundled VAD.
pub(super) fn verified(path: &Path, size: u64, sha256: &str) -> bool {
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == size)
    {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut input = file.take(size + 1);
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0; 64 * 1024];
    loop {
        match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hash.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    let actual: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    actual == sha256
}

fn cpp_cpu_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    if !(is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("bmi2")
        && is_x86_feature_detected!("f16c")
        && is_x86_feature_detected!("fma"))
    {
        return false;
    }
    true
}

impl Engine {
    pub(super) fn load(config: &Path, model: &Path, language: &str) -> Option<Self> {
        let root = config.parent()?;
        let language = language_hint(language);
        let dir = root.join("models/whisper-small/sherpa-onnx-whisper-small");
        // Prefer the user's configured Whisper model over a bundled fallback.
        Self::cpp(root, model, language.as_deref())
            .or_else(|| Self::sherpa(&dir, language.as_deref()))
    }

    fn cpp(root: &Path, model: &Path, language: Option<&str>) -> Option<Self> {
        let name = model.to_str()?;
        if !cpp_cpu_supported()
            || name.is_empty()
            || name.starts_with("//")
            || name.starts_with(r"\\")
        {
            return None;
        }
        let relative = root.join(model);
        let path = if model.is_file() { model } else { &relative };
        if !path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() >= 25 << 20)
        {
            return None;
        }
        let mut magic = [0; 4];
        std::fs::File::open(path)
            .ok()?
            .read_exact(&mut magic)
            .ok()?;
        if magic != *b"lmgg" {
            return None;
        }
        let context = WhisperContext::new_cpu(path.to_str()?).ok()?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(language);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        Some(Self::Cpp(context, params))
    }

    fn sherpa(dir: &Path, language: Option<&str>) -> Option<Self> {
        let tokens = dir.join("small-tokens.txt");
        if !verified(
            &tokens,
            816_730,
            "b34b360dbb493e781e479794586d661700670d65564001f23024971d1f2fa126",
        ) {
            return None;
        }
        for (suffix, enc_size, enc_hash, dec_size, dec_hash) in [
            (
                "int8.onnx",
                112_442_483,
                "4cbe7b22fa9026b843b60a68640c747de05bafb1a11b57edc0e66c232d9f33a9",
                262_226_114,
                "acad50b5c782696e91b55914cc5ab4f756f1532f76e22aa6fc615f39fb69a8ee",
            ),
            (
                "onnx",
                409_528_992,
                "119bd1e8ba0524baee1687f6b22bf0abd2fe539549cd000734edbca81c66751e",
                559_127_829,
                "a4165cca5c77e381938c0e111032a384901b1e434ae2ad948859035392d21d2c",
            ),
        ] {
            let encoder = dir.join(format!("small-encoder.{suffix}"));
            let decoder = dir.join(format!("small-decoder.{suffix}"));
            if !verified(&encoder, enc_size, enc_hash) || !verified(&decoder, dec_size, dec_hash) {
                continue;
            }
            let mut config = OfflineRecognizerConfig::default();
            config.model_config.whisper = OfflineWhisperModelConfig {
                encoder: Some(encoder.to_str()?.into()),
                decoder: Some(decoder.to_str()?.into()),
                language: language.map(str::to_owned),
                task: Some("transcribe".into()),
                ..Default::default()
            };
            config.model_config.tokens = Some(tokens.to_str()?.into());
            config.model_config.provider = Some("cpu".into());
            config.model_config.num_threads = 4;
            if let Some(recognizer) = OfflineRecognizer::create(&config) {
                return Some(Self::Sherpa(recognizer));
            }
        }
        None
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Cpp(..) => "whisper.cpp",
            Self::Sherpa(_) => "sherpa-onnx-whisper-small",
        }
    }

    pub(super) fn evidence(&self) -> LocalAsr {
        match self {
            Self::Cpp(..) => LocalAsr::TokenFiltered,
            Self::Sherpa(_) => LocalAsr::Unscored,
        }
    }

    /// Times relative to this short, speech-aligned window, not the project.
    pub(super) fn recognize(&mut self, samples: &[f32]) -> Result<Vec<Cue>, String> {
        let duration = samples.len() as f64 / f64::from(RATE);
        match self {
            Self::Sherpa(recognizer) => {
                let stream = recognizer.create_stream();
                stream.accept_waveform(RATE as i32, samples);
                recognizer.decode(&stream);
                // The small decoder has neither token alignment nor scores.
                // Keep the actual speech window; don't invent word timings.
                let result = stream.get_result().ok_or("No local ASR result")?;
                Ok(vec![(0., duration, result.text)])
            }
            Self::Cpp(context, params) => {
                let mut state = context.create_state()?;
                state.full(params, samples)?;
                let mut cues = vec![];
                for index in 0..state.full_n_segments() {
                    let start = (state.get_segment_t0(index) as f64 / 100.).max(0.);
                    let end = (state.get_segment_t1(index) as f64 / 100.).min(duration);
                    let tokens = state.get_segment_tokens(index);
                    let probabilities = tokens
                        .iter()
                        .filter(|t| !t.text.starts_with("[_") && !t.text.starts_with("<|"))
                        .filter(|t| t.text.chars().any(char::is_alphanumeric))
                        .map(|t| t.p);
                    if end > start && confident(probabilities) {
                        if let Some(text) = state.get_segment_text(index) {
                            cues.push((start, end, text));
                        }
                    }
                }
                Ok(cues)
            }
        }
    }
}

// Same acceptance thresholds as subtitle_generator::whisper_cpp, applied
// per segment so a confident neighbour can't hide a very uncertain phrase.
fn confident(probabilities: impl IntoIterator<Item = f32>) -> bool {
    let (mut n, mut low, mut log_sum) = (0., 0., 0.);
    for p in probabilities {
        if !(0.0..=1.0).contains(&p) {
            return false;
        }
        n += 1.;
        low += if p < 0.2 { 1. } else { 0. };
        log_sum += p.clamp(1e-6, 1.).ln();
    }
    n > 0. && low / n <= 0.35 && (log_sum / n).exp() >= 0.35
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pass_whisper_language_codes_to_native_decoders() {
        assert_eq!(language_hint("ZH-cn").as_deref(), Some("zh"));
        assert_eq!(language_hint("ja").as_deref(), Some("ja"));
        assert_eq!(language_hint("auto"), None);
        assert_eq!(language_hint("unsupported"), None);
    }

    #[test]
    fn uncertain_or_empty_speech_is_not_a_cue() {
        assert!(!confident([]));
        assert!(!confident([0.9, f32::NAN]));
        assert!(!confident([0.9, f32::INFINITY]));
        assert!(!confident([0.9, 1.1]));
        assert!(!confident([0.95, 0.05]));
        assert!(confident([0.95, 0.85, 0.45]));
    }
}
