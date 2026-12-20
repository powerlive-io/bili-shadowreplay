//! Select an audio-to-SRT backend once per job. Media extraction is the
//! caller's responsibility; no provider needs a publicly hosted recording.
use std::path::Path;

use super::{
    moss::Moss, powerlive, tencent::Tencent, whisper_cpp, whisper_online, GenerateResult,
    SubtitleGeneratorType as Kind, TranscribeService,
};
use crate::config::Config;

pub enum AudioPreparation {
    SpeechSegments,
    WavChunks { seconds: u32 },
    WholeAudio,
}

pub struct Transcriber<'a> {
    pub audio: AudioPreparation,
    pub service: Box<dyn TranscribeService + 'a>,
}

impl<'a> Transcriber<'a> {
    pub async fn new(
        kind: Kind,
        config: &Config,
        powerlive: Option<powerlive::PowerLiveOptions<'a>>,
    ) -> Result<Self, String> {
        let (audio, service): (_, Box<dyn TranscribeService + 'a>) = match kind {
            Kind::Whisper => {
                if config.whisper_model.is_empty() {
                    return Err("Whisper model not configured".into());
                }
                let model = whisper_cpp::new(
                    Path::new(&config.whisper_model),
                    &config.whisper_prompt,
                    &config.whisper_language,
                )
                .await?;
                (AudioPreparation::SpeechSegments, Box::new(model))
            }
            Kind::WhisperOnline => {
                if config.openai_api_key.is_empty() {
                    return Err("API key not configured".into());
                }
                let service = whisper_online::new(
                    Some(&config.openai_api_endpoint),
                    Some(&config.openai_api_key),
                    Some(&config.whisper_prompt),
                    &config.whisper_language,
                )
                .await?;
                (
                    AudioPreparation::WavChunks { seconds: 30 },
                    Box::new(service),
                )
            }
            Kind::PowerLive => {
                let options = powerlive.ok_or("请先在设置中登录 PowerLive 账号")?;
                (
                    AudioPreparation::WholeAudio,
                    Box::new(powerlive::new(options).await?),
                )
            }
            // Ten minutes of mono PCM is ~19 MB, below both providers' upload
            // limits, without turning a normal clip into many HTTP requests.
            Kind::Moss => (
                AudioPreparation::WavChunks { seconds: 600 },
                Box::new(Moss::new(&config.transcribe)?),
            ),
            Kind::Tencent => (
                AudioPreparation::WavChunks { seconds: 600 },
                Box::new(Tencent::new(&config.transcribe)?),
            ),
        };
        Ok(Self { audio, service })
    }
}

pub(super) fn cloud_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())
}

pub(super) async fn send_audio(
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, String> {
    let response = request
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let status = response.status();
    if !status.is_success() {
        let mut message = format!("转写请求失败：HTTP {status}");
        if status == reqwest::StatusCode::PAYMENT_REQUIRED {
            // Never echo raw provider text: it may include request data or
            // credentials. Only distinguish known machine-readable reasons.
            let detail = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                let mut response = response;
                let mut body = Vec::new();
                while let Some(chunk) = response.chunk().await.ok()? {
                    if body.len() + chunk.len() > 8192 {
                        return None;
                    }
                    body.extend_from_slice(&chunk);
                }
                serde_json::from_slice(&body).ok()
            })
            .await
            .ok()
            .flatten();
            message.push_str(payment_hint(detail.as_ref()));
        }
        return Err(message);
    }
    Ok(response)
}

fn payment_hint(detail: Option<&serde_json::Value>) -> &'static str {
    let code = detail.and_then(|v| {
        v.pointer("/error/code")
            .or_else(|| v.get("code"))
            .and_then(|code| code.as_str())
    });
    match code {
        Some("insufficient_balance") => "（服务报告余额不足，请核对账户余额）",
        Some("insufficient_quota" | "quota_exceeded") => "（服务报告可用额度不足，请核对转写额度）",
        _ => "（请核对转写服务的计费状态、可用额度和本次转写时长）",
    }
}

pub(super) fn cue(start_ms: u64, end_ms: u64, text: &str) -> Result<srtparse::Item, String> {
    // SRT uses an empty line to terminate each cue.
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if end_ms <= start_ms || text.is_empty() {
        return Err("转写服务返回了无效的字幕段".into());
    }
    Ok(srtparse::Item {
        pos: 0,
        start_time: super::time_from_millis(start_ms),
        end_time: super::time_from_millis(end_ms),
        text,
    })
}

pub(super) fn result(kind: Kind, mut cues: Vec<srtparse::Item>) -> GenerateResult {
    cues.sort_by_key(|c| c.start_time.into_duration());
    for (i, cue) in cues.iter_mut().enumerate() {
        cue.pos = i + 1;
    }
    GenerateResult {
        generator_type: kind,
        subtitle_id: String::new(),
        subtitle_content: cues,
    }
}

/// Both MOSS JSON and Whisper verbose_json use seconds for segment bounds.
#[derive(serde::Deserialize)]
pub(super) struct TimedTranscript {
    #[serde(default)]
    text: String,
    segments: Vec<TimedSegment>,
}

#[derive(serde::Deserialize)]
struct TimedSegment {
    start: f64,
    end: f64,
    text: String,
}

impl TimedTranscript {
    pub fn into_subtitles(mut self, kind: Kind) -> Result<GenerateResult, String> {
        self.segments.retain(|s| !s.text.trim().is_empty());
        if self.segments.is_empty() && !self.text.trim().is_empty() {
            return Err("转写服务返回了文本但没有字幕时间轴".into());
        }
        let cues = self
            .segments
            .into_iter()
            .map(|s| {
                if !(s.start >= 0.0 && s.end <= (u32::MAX as f64) && s.start < s.end) {
                    return Err("转写服务返回了无效的分段时间".into());
                }
                cue(
                    (s.start * 1000.).round() as u64,
                    (s.end * 1000.).round() as u64,
                    &s.text,
                )
            })
            .collect::<Result<_, _>>()?;
        Ok(result(kind, cues))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payment_errors_do_not_assume_debt_or_echo_provider_payloads() {
        let data = serde_json::json!({"error":{"code":"insufficient_quota","message":"private"}});
        let hint = payment_hint(Some(&data));
        assert!(hint.contains("额度不足") && !hint.contains("private"));
        let unknown = serde_json::json!({"code":"private"});
        assert_eq!(payment_hint(Some(&unknown)), payment_hint(None));
        assert!(!payment_hint(None).contains("余额不足"));
    }

    #[test]
    fn seconds_to_srt_preserves_overlapping_speakers_and_chronological_order() {
        let transcript: TimedTranscript = serde_json::from_str(
            r#"{"segments":[
            {"start":0,"end":0,"text":" \n "},
            {"start":1.75,"end":2,"text":"乙","speaker":"S02"},
            {"start":1.125,"end":1.875,"text":"甲","speaker":"S01"}]}"#,
        )
        .unwrap();
        assert_eq!(
            transcript.into_subtitles(Kind::Moss).unwrap().to_srt(),
            "1\n00:00:01,125 --> 00:00:01,875\n甲\n\n2\n00:00:01,750 --> 00:00:02,000\n乙\n\n"
        );
    }

    #[test]
    fn missing_timeline_is_not_silence() {
        let parse = |json: &str| {
            serde_json::from_str::<TimedTranscript>(json)
                .unwrap()
                .into_subtitles(Kind::Moss)
        };
        assert!(parse(r#"{"text":"speech","segments":[]}"#).is_err());
        let blanks = |text| {
            parse(
                &serde_json::json!({
                    "text": text, "segments": [{"start": 0, "end": 0, "text": " \t "}]
                })
                .to_string(),
            )
        };
        assert!(blanks("speech").is_err());
        assert!(blanks("").unwrap().to_srt().is_empty());
        assert!(parse(r#"{"text":"","segments":[]}"#)
            .unwrap()
            .to_srt()
            .is_empty());
        assert!(parse(r#"{"segments":[{"start":-1,"end":1,"text":"invalid"}]}"#).is_err());
        assert!(parse(r#"{"segments":[{"start":1,"end":1,"text":"invalid"}]}"#).is_err());
    }
}
