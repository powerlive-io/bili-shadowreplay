use serde::{Deserialize, Serialize};

const OPENAI_ENDPOINT: &str = "https://api.openai.com/v1";
const OLLAMA_ENDPOINT: &str = "http://localhost:11434";

#[derive(Deserialize, Serialize, Clone)]
pub struct LlmConfig {
    pub provider: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(flatten)]
    credential: LlmCredential,
    pub model: String,
}

/// Keep the original `api_key` field on disk (even when empty). Client
/// responses carry the status instead, never both the status and the key.
#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "snake_case")]
enum LlmCredential {
    ApiKey(String),
    #[serde(skip_deserializing)]
    ApiKeyConfigured(bool),
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            endpoint: String::new(),
            credential: LlmCredential::ApiKey(String::new()),
            model: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlmProvider {
    Glm,
    Kimi,
    DeepSeek,
    OpenRouter,
    OpenAi,
    Ollama,
    Custom,
}

impl LlmProvider {
    fn preset_endpoint(self) -> Option<&'static str> {
        match self {
            Self::Glm => Some("https://open.bigmodel.cn/api/paas/v4"),
            Self::Kimi => Some("https://api.moonshot.cn/v1"),
            Self::DeepSeek => Some("https://api.deepseek.com"),
            Self::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Self::OpenAi => Some(OPENAI_ENDPOINT),
            Self::Ollama | Self::Custom => None,
        }
    }

    pub fn endpoint(self, configured: &str) -> Result<&str, String> {
        if let Some(preset) = self.preset_endpoint() {
            return Ok(preset);
        }
        let endpoint = clean_endpoint(configured);
        if endpoint.is_empty() {
            return if self == Self::Ollama {
                Ok(OLLAMA_ENDPOINT)
            } else {
                Err("请填写自定义 API 地址".into())
            };
        }
        if !url::Url::parse(endpoint).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.query().is_none()
                && url.fragment().is_none()
        }) {
            return Err("请输入有效的 HTTP 或 HTTPS API 地址".into());
        }
        Ok(endpoint)
    }
}

pub struct LlmConnection<'a> {
    pub provider: LlmProvider,
    pub endpoint: &'a str,
    pub api_key: &'a str,
}

fn clean_endpoint(endpoint: &str) -> &str {
    endpoint.trim().trim_end_matches('/')
}

impl LlmConfig {
    fn api_key(&self) -> &str {
        match &self.credential {
            LlmCredential::ApiKey(key) => key.trim(),
            LlmCredential::ApiKeyConfigured(_) => "",
        }
    }

    pub fn redacted(&self) -> Self {
        Self {
            provider: self.provider.clone(),
            endpoint: self.endpoint.clone(),
            model: self.model.clone(),
            credential: LlmCredential::ApiKeyConfigured(!self.api_key().is_empty()),
        }
    }

    /// Both saving and desktop discovery may reuse a key, but never send it
    /// to a different provider or custom API address. An explicit "" clears it.
    pub fn with_settings(
        &self,
        provider: String,
        endpoint: Option<String>,
        api_key: Option<String>,
        model: String,
    ) -> Result<Self, String> {
        let mut next = Self {
            provider,
            endpoint: endpoint.unwrap_or_default(),
            model: model.trim().to_owned(),
            ..Self::default()
        };
        next.normalize();
        let provider = next.provider()?;
        let endpoint = provider.endpoint(&next.endpoint)?;
        if provider == LlmProvider::Ollama {
            return Ok(next);
        }
        if let Some(key) = api_key {
            next.credential = LlmCredential::ApiKey(key.trim().to_owned());
        } else if !self.api_key().is_empty() {
            if !self
                .connection()
                .is_ok_and(|saved| saved.provider == provider && saved.endpoint == endpoint)
            {
                return Err("更换模型提供商或 API 地址后，请重新填写 API Key".into());
            }
            next.credential = self.credential.clone();
        }
        Ok(next)
    }

    pub fn provider(&self) -> Result<LlmProvider, String> {
        let endpoint = clean_endpoint(&self.endpoint);
        Ok(match self.provider.as_str() {
            "glm" => LlmProvider::Glm,
            "kimi" => LlmProvider::Kimi,
            "deepseek" => LlmProvider::DeepSeek,
            "openrouter" => LlmProvider::OpenRouter,
            "openai" if endpoint.is_empty() || endpoint == OPENAI_ENDPOINT => LlmProvider::OpenAi,
            // Before presets, "openai" meant any compatible API. Keep the same
            // destination for its existing key, including for older API clients.
            "openai" | "custom" => LlmProvider::Custom,
            "ollama" => LlmProvider::Ollama,
            _ => return Err("不支持的 AI 模型提供商".into()),
        })
    }

    pub(super) fn normalize(&mut self) {
        if let Ok(provider) = self.provider() {
            if provider == LlmProvider::Custom {
                self.provider = "custom".into();
            }
            if provider.preset_endpoint().is_some() {
                self.endpoint.clear();
            } else {
                self.endpoint = clean_endpoint(&self.endpoint).to_owned();
            }
        }
    }

    pub fn connection(&self) -> Result<LlmConnection<'_>, String> {
        let provider = self.provider()?;
        let endpoint = provider.endpoint(&self.endpoint)?;
        let api_key = if provider == LlmProvider::Ollama {
            ""
        } else if self.api_key().is_empty() {
            return Err("请配置 API Key".into());
        } else {
            self.api_key()
        };
        Ok(LlmConnection {
            provider,
            endpoint,
            api_key,
        })
    }

    pub fn model_connection(&self) -> Result<LlmConnection<'_>, String> {
        if self.model.trim().is_empty() {
            return Err("请选择模型".into());
        }
        self.connection()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_empty_key_is_persisted_but_only_its_status_is_returned() {
        let config = LlmConfig::default();
        let stored = toml::Value::try_from(&config).unwrap();
        assert_eq!(stored["api_key"].as_str(), Some(""));
        assert!(stored.get("api_key_configured").is_none());
        let public = serde_json::to_value(config.redacted()).unwrap();
        assert_eq!(public["api_key_configured"], false);
        assert!(public.get("api_key").is_none());
    }

    #[test]
    fn llm_key_reuse_is_bound_to_the_provider_and_normalized_endpoint() {
        let saved = LlmConfig {
            endpoint: "https://proxy.test/v1/".into(),
            credential: LlmCredential::ApiKey("fixture".into()),
            ..LlmConfig::default()
        };
        let settings = |provider: &str, endpoint: &str, key: Option<&str>| {
            saved.with_settings(
                provider.into(),
                Some(endpoint.into()),
                key.map(str::to_owned),
                String::new(),
            )
        };
        let same = settings("custom", " https://proxy.test/v1 ", None).unwrap();
        assert_eq!(same.connection().unwrap().api_key, "fixture");
        assert!(settings("openai", "", None).is_err());
        assert!(settings("custom", "https://proxy.test/v2", None).is_err());
        assert!(settings("openai", "https://other.test/v1", None).is_err());
        let changed = settings("kimi", "", Some(" replacement ")).unwrap();
        assert_eq!(changed.connection().unwrap().api_key, "replacement");
        assert!(changed
            .with_settings("deepseek".into(), None, None, String::new())
            .is_err());
        let cleared = settings("custom", "https://proxy.test/v1", Some("")).unwrap();
        assert!(cleared.connection().is_err());
        assert!(cleared.api_key().is_empty());
        assert!(settings("ollama", "", None).unwrap().api_key().is_empty());
    }

    #[test]
    fn llm_presets_resolve_without_an_endpoint_and_require_a_key() {
        for (provider, endpoint) in [
            ("glm", "https://open.bigmodel.cn/api/paas/v4"),
            ("kimi", "https://api.moonshot.cn/v1"),
            ("deepseek", "https://api.deepseek.com"),
            ("openrouter", "https://openrouter.ai/api/v1"),
            ("openai", OPENAI_ENDPOINT),
        ] {
            let mut config: LlmConfig = toml::from_str(&format!(
                "provider = '{provider}'\napi_key = ' '\nmodel = 'test'"
            ))
            .unwrap();
            assert_eq!(config.model_connection().err().unwrap(), "请配置 API Key");
            config.credential = LlmCredential::ApiKey(" test-key ".into());
            let connection = config.model_connection().unwrap();
            assert_eq!(connection.endpoint, endpoint, "{provider}");
            assert_eq!(connection.api_key, "test-key");
        }
    }

    #[test]
    fn llm_legacy_openai_keeps_its_custom_destination_and_credentials() {
        let mut config = LlmConfig {
            endpoint: " https://example.test/compatible/v1/ ".into(),
            credential: LlmCredential::ApiKey("original-key".into()),
            model: "original-model".into(),
            ..LlmConfig::default()
        };
        config.normalize();
        let connection = config.model_connection().unwrap();
        assert_eq!(config.provider, "custom");
        assert_eq!(connection.endpoint, "https://example.test/compatible/v1");
        assert_eq!(connection.api_key, "original-key");
        assert_eq!(config.model, "original-model");

        config.provider = "openai".into();
        config.endpoint = format!("{OPENAI_ENDPOINT}/");
        config.normalize();
        assert_eq!(config.provider, "openai");
        assert!(config.endpoint.is_empty());
        assert_eq!(config.connection().unwrap().endpoint, OPENAI_ENDPOINT);
    }

    #[test]
    fn llm_custom_and_ollama_use_only_their_own_endpoint_rules() {
        let mut config = LlmConfig {
            provider: "ollama".into(),
            ..LlmConfig::default()
        };
        assert_eq!(config.connection().unwrap().endpoint, OLLAMA_ENDPOINT);
        config.endpoint = " http://localhost:8080/ ".into();
        assert_eq!(
            config.connection().unwrap().endpoint,
            "http://localhost:8080"
        );
        config.provider = "custom".into();
        assert_eq!(config.connection().err().unwrap(), "请配置 API Key");
        config.endpoint.clear();
        assert_eq!(config.connection().err().unwrap(), "请填写自定义 API 地址");
        config.endpoint = "file:///not-an-api".into();
        assert!(config.connection().is_err());
        config.provider = "deepseek".into();
        config.credential = LlmCredential::ApiKey("test-key".into());
        assert_eq!(
            config.connection().unwrap().endpoint,
            "https://api.deepseek.com"
        );
    }
}
