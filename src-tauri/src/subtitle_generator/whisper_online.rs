use super::transcribe::{send_audio, TimedTranscript};
use async_trait::async_trait;
use reqwest::Client;
use std::path::Path;
use tokio::fs;

use crate::{
    progress::progress_reporter::{ProgressReporter, ProgressReporterTrait},
    subtitle_generator::{GenerateResult, SubtitleGeneratorType, TranscribeService},
};

pub struct WhisperOnline {
    client: Client,
    api_url: String,
    api_key: Option<String>,
    prompt: Option<String>,
    language: String,
}

pub async fn new(
    api_url: Option<&str>,
    api_key: Option<&str>,
    prompt: Option<&str>,
    language: &str,
) -> Result<WhisperOnline, String> {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(300)) // 5 minutes timeout
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {e}"))?;

    let api_url = api_url.unwrap_or("https://api.openai.com/v1");
    let api_url = format!("{}/audio/transcriptions", api_url.trim_end_matches('/'));

    Ok(WhisperOnline {
        client,
        api_url,
        api_key: api_key.map(std::string::ToString::to_string),
        prompt: prompt.map(std::string::ToString::to_string),
        language: language.into(),
    })
}

#[async_trait]
impl TranscribeService for WhisperOnline {
    async fn transcribe(
        &mut self,
        reporter: Option<&ProgressReporter>,
        audio_path: &Path,
    ) -> Result<GenerateResult, String> {
        log::info!("Generating subtitle online for {:?}", audio_path);

        // Read audio file
        if let Some(reporter) = reporter {
            reporter.update("读取音频文件中").await;
        }
        let audio_data = fs::read(audio_path)
            .await
            .map_err(|e| format!("Failed to read audio file: {e}"))?;

        // Get file extension for proper MIME type
        let file_extension = audio_path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("wav");

        let mime_type = match file_extension.to_lowercase().as_str() {
            "wav" => "audio/wav",
            "mp3" => "audio/mpeg",
            "m4a" => "audio/mp4",
            "flac" => "audio/flac",
            _ => "audio/wav",
        };

        // Build form data with proper file part
        let file_part = reqwest::multipart::Part::bytes(audio_data)
            .mime_str(mime_type)
            .map_err(|e| format!("Failed to set MIME type: {e}"))?
            .file_name(
                audio_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string(),
            );

        let mut form = reqwest::multipart::Form::new()
            .part("file", file_part)
            .text("model", "whisper-1")
            .text("response_format", "verbose_json")
            .text("temperature", "0.0");

        if !self.language.is_empty() && self.language != "auto" {
            form = form.text("language", self.language.clone());
        }

        if let Some(prompt) = self.prompt.clone() {
            form = form.text("prompt", prompt);
        }

        // Build HTTP request
        let mut req_builder = self.client.post(&self.api_url);

        if let Some(api_key) = &self.api_key {
            req_builder = req_builder.header("Authorization", format!("Bearer {api_key}"));
        }

        if let Some(reporter) = reporter {
            reporter.update("上传音频中").await;
        }
        send_audio(
            req_builder
                .timeout(std::time::Duration::from_secs(3 * 60)) // 3 minutes timeout
                .multipart(form),
        )
        .await?
        .json::<TimedTranscript>()
        .await
        .map_err(|e| format!("Whisper 响应格式错误：{}", e.without_url()))?
        .into_subtitles(SubtitleGeneratorType::WhisperOnline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Multipart, http::StatusCode, routing::post, Json, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    /// Exercises media preparation, provider selection, offset stitching and
    /// fail-closed semantics without sending the recording to any cloud.
    #[tokio::test]
    async fn transcribes_multiple_audio_chunks_or_fails_the_job() {
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let router = Router::new().route(
            "/v1/audio/transcriptions",
            post(move |mut form: Multipart| {
                let calls = calls.clone();
                async move {
                    let mut audio = false;
                    while let Some(field) = form.next_field().await.unwrap() {
                        match field.name().unwrap() {
                            "file" => {
                                assert!(field.bytes().await.unwrap().starts_with(b"RIFF"));
                                audio = true;
                            }
                            "model" => assert_eq!(field.text().await.unwrap(), "whisper-1"),
                            "response_format" => {
                                assert_eq!(field.text().await.unwrap(), "verbose_json")
                            }
                            "temperature" | "prompt" => (),
                            name => panic!("unexpected field {name}"),
                        }
                    }
                    assert!(audio);
                    if calls.fetch_add(1, Ordering::SeqCst) == 3 {
                        return Err(StatusCode::TOO_MANY_REQUESTS);
                    }
                    Ok(Json(
                        serde_json::json!({"segments":[{"start":0.1,"end":0.5,"text":"你好"}]}),
                    ))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config: crate::config::Config =
            toml::from_str(include_str!("../../config.example.toml")).unwrap();
        config.openai_api_endpoint = format!("http://{}/v1/", listener.local_addr().unwrap());
        config.openai_api_key = "fixture".into();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("speech.wav");
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 16000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..31 * 16000 {
            writer.write_sample(0_i16).unwrap();
        }
        writer.finalize().unwrap();
        let run = || {
            crate::ffmpeg::generate_video_subtitle(
                None,
                &path,
                SubtitleGeneratorType::WhisperOnline,
                dir.path(),
                &config,
                None,
            )
        };
        assert_eq!(
            run().await.unwrap().to_srt(),
            "1\n00:00:00,100 --> 00:00:00,500\n你好\n\n2\n00:00:30,100 --> 00:00:30,500\n你好\n\n"
        );
        assert!(run().await.unwrap_err().contains("429"));
        assert_eq!(count.load(Ordering::SeqCst), 4);
        server.abort();
    }
}
