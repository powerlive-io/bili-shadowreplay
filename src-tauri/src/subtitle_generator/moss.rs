use super::{
    transcribe::{cloud_client, send_audio, TimedTranscript},
    GenerateResult, SubtitleGeneratorType, TranscribeService,
};
use crate::{config::TranscribeConfig, progress::progress_reporter::ProgressReporter};
use reqwest::{
    multipart::{Form, Part},
    Client,
};
use std::path::Path;

pub(super) struct Moss {
    client: Client,
    api_key: String,
}

impl Moss {
    pub fn new(config: &TranscribeConfig) -> Result<Self, String> {
        let key = config
            .moss
            .as_ref()
            .map(|c| c.api_key.trim())
            .unwrap_or_default();
        if key.is_empty() {
            return Err("请配置 MOSS API Key".into());
        }
        Ok(Self {
            client: cloud_client()?,
            api_key: key.into(),
        })
    }

    fn request(&self, wav: Vec<u8>) -> reqwest::RequestBuilder {
        let file = Part::bytes(wav)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .unwrap();
        self.client
            .post("https://api.mosi.cn/v1/audio/transcriptions")
            .bearer_auth(&self.api_key)
            .multipart(
                Form::new()
                    .part("file", file)
                    .text("model", "moss-transcribe-diarize-pro")
                    .text("diarize", "true")
                    .text("response_format", "json"),
            )
    }
}

#[async_trait::async_trait]
impl TranscribeService for Moss {
    async fn transcribe(
        &mut self,
        _: Option<&ProgressReporter>,
        audio: &Path,
    ) -> Result<GenerateResult, String> {
        let wav = tokio::fs::read(audio).await.map_err(|e| e.to_string())?;
        send_audio(self.request(wav))
            .await?
            .json::<TimedTranscript>()
            .await
            .map_err(|e| format!("MOSS 响应格式错误：{}", e.without_url()))?
            .into_subtitles(SubtitleGeneratorType::Moss)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        extract::{FromRequest, Multipart},
        http::Request,
    };
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn uploads_only_the_audio_file_and_documented_diarization_fields() {
        let service = Moss::new(&TranscribeConfig {
            moss: Some(crate::config::MossCredentials {
                api_key: "fixture".into(),
            }),
            ..Default::default()
        })
        .unwrap();
        let mut outgoing = service.request(b"wav fixture".to_vec()).build().unwrap();
        assert_eq!(
            outgoing.url().as_str(),
            "https://api.mosi.cn/v1/audio/transcriptions"
        );
        assert_eq!(outgoing.headers()["authorization"], "Bearer fixture");
        let request = Request::builder()
            .header("content-type", outgoing.headers()["content-type"].clone())
            .body(Body::new(outgoing.body_mut().take().unwrap()))
            .unwrap();
        let mut form = Multipart::from_request(request, &()).await.unwrap();
        let mut fields = BTreeMap::new();
        while let Some(field) = form.next_field().await.unwrap() {
            if field.name() == Some("file") {
                assert_eq!(field.content_type(), Some("audio/wav"));
                assert_eq!(field.file_name(), Some("audio.wav"));
            }
            fields.insert(
                field.name().unwrap().to_owned(),
                field.text().await.unwrap(),
            );
        }
        assert_eq!(
            fields,
            [
                ("file", "wav fixture"),
                ("model", "moss-transcribe-diarize-pro"),
                ("diarize", "true"),
                ("response_format", "json")
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into()
        );
    }
}
