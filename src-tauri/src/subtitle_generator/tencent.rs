use super::{
    transcribe::{cloud_client, cue, result, send_audio},
    GenerateResult, SubtitleGeneratorType, TranscribeService,
};
use crate::{config::TranscribeConfig, progress::progress_reporter::ProgressReporter};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::hmac;
use serde::Deserialize;
use std::path::Path;

pub(super) struct Tencent {
    client: reqwest::Client,
    app_id: String,
    secret_id: String,
    key: hmac::Key,
}

impl Tencent {
    pub fn new(config: &TranscribeConfig) -> Result<Self, String> {
        let credentials = config
            .tencent
            .as_ref()
            .ok_or("请配置腾讯云 AppID、SecretID 和 SecretKey")?;
        credentials.validate()?;
        Ok(Self {
            client: cloud_client()?,
            app_id: credentials.app_id.clone(),
            secret_id: credentials.secret_id.clone(),
            key: hmac::Key::new(
                hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
                credentials.secret_key.as_bytes(),
            ),
        })
    }

    fn request(&self, wav: Vec<u8>, timestamp: i64) -> reqwest::RequestBuilder {
        // Flash ASR uses its own signature, NOT Tencent Cloud API's TC3.
        // The AppID is in the path, and query keys are signed in lexical order.
        let target = format!("asr.cloud.tencent.com/asr/flash/v1/{}?engine_type=16k_zh&secretid={}&timestamp={timestamp}&voice_format=wav", self.app_id, self.secret_id);
        let signature = hmac::sign(&self.key, format!("POST{target}").as_bytes());
        self.client
            .post(format!("https://{target}"))
            .header("Authorization", STANDARD.encode(signature.as_ref()))
            .header("Content-Type", "application/octet-stream")
            .body(wav)
    }
}

#[derive(Deserialize)]
struct Transcript {
    code: i64,
    flash_result: Option<Vec<Channel>>,
}
#[derive(Deserialize)]
struct Channel {
    text: String,
    sentence_list: Vec<Sentence>,
}
#[derive(Deserialize)]
struct Sentence {
    start_time: u64,
    end_time: u64,
    text: String,
}

impl Transcript {
    fn into_srt(self) -> Result<GenerateResult, String> {
        if self.code != 0 {
            return Err(format!("腾讯云转写失败：错误码 {}", self.code));
        }
        let mut cues = vec![];
        for mut channel in self.flash_result.ok_or("腾讯云响应缺少 flash_result")? {
            channel.sentence_list.retain(|s| !s.text.trim().is_empty());
            if channel.sentence_list.is_empty() && !channel.text.trim().is_empty() {
                return Err("腾讯云返回了文本但没有字幕时间轴".into());
            }
            for s in channel.sentence_list {
                if s.end_time > 7_200_000 {
                    return Err("腾讯云返回了无效的分段时间".into());
                }
                cues.push(cue(s.start_time, s.end_time, &s.text)?);
            }
        }
        Ok(result(SubtitleGeneratorType::Tencent, cues))
    }
}

#[async_trait::async_trait]
impl TranscribeService for Tencent {
    async fn transcribe(
        &mut self,
        _: Option<&ProgressReporter>,
        audio: &Path,
    ) -> Result<GenerateResult, String> {
        let wav = tokio::fs::read(audio).await.map_err(|e| e.to_string())?;
        send_audio(self.request(wav, chrono::Utc::now().timestamp()))
            .await?
            .json::<Transcript>()
            .await
            .map_err(|e| format!("腾讯云响应格式错误：{}", e.without_url()))?
            .into_srt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_the_flash_url_but_uploads_the_raw_wav() {
        let provider = Tencent::new(&TranscribeConfig {
            tencent: Some(crate::config::TencentCredentials {
                app_id: "12345".into(),
                secret_id: "ExampleId".into(),
                secret_key: "fixture".into(),
            }),
            ..Default::default()
        })
        .unwrap();
        let request = provider.request(vec![0, 1, 2], 1700000000).build().unwrap();
        assert_eq!(request.url().as_str(),"https://asr.cloud.tencent.com/asr/flash/v1/12345?engine_type=16k_zh&secretid=ExampleId&timestamp=1700000000&voice_format=wav");
        // Computed independently with the Tencent Python SDK's signing algorithm.
        assert_eq!(
            request.headers()["authorization"],
            "8W6IeNdlG/hovOQ8xgfqzjqHxjQ="
        );
        assert_eq!(
            request.headers()["content-type"],
            "application/octet-stream"
        );
        assert_eq!(request.body().unwrap().as_bytes().unwrap(), &[0, 1, 2]);
    }

    #[test]
    fn reads_millisecond_sentences_and_rejects_application_errors() {
        let parse = |json: &str| serde_json::from_str::<Transcript>(json).unwrap().into_srt();
        let result = parse(r#"{"code":0,"flash_result":[{"text":"你好","sentence_list":[{"start_time":0,"end_time":0,"text":" \n "},{"start_time":42,"end_time":1099,"text":"你好"}]}]}"#).unwrap();
        assert_eq!(
            result.to_srt(),
            "1\n00:00:00,042 --> 00:00:01,099\n你好\n\n"
        );
        assert!(parse(r#"{"code":4001,"message":"error"}"#)
            .unwrap_err()
            .contains("4001"));
        assert!(parse(r#"{"code":0}"#).is_err());
        assert!(parse(
            r#"{"code":0,"flash_result":[{"text":"missing timeline","sentence_list":[]}]}"#
        )
        .is_err());
        let blanks = |text| {
            parse(
                &serde_json::json!({
                    "code": 0, "flash_result": [{
                        "text": text,
                        "sentence_list": [{"start_time": 0, "end_time": 0, "text": " \t "}]
                    }]
                })
                .to_string(),
            )
        };
        assert!(blanks("speech").is_err());
        assert!(blanks("").unwrap().to_srt().is_empty());
    }
}
