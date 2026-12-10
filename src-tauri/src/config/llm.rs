use serde::{Deserialize, Serialize};

const OPENAI_ENDPOINT: &str = "https://api.openai.com/v1";
const OLLAMA_ENDPOINT: &str = "http://localhost:11434";

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct LlmConfig {
    pub provider: String,
    #[serde(default)]
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            endpoint: String::new(),
            api_key: String::new(),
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
        } else if self.api_key.trim().is_empty() {
            return Err("请配置 API Key".into());
        } else {
            self.api_key.trim()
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
            config.api_key = " test-key ".into();
            let connection = config.model_connection().unwrap();
            assert_eq!(connection.endpoint, endpoint, "{provider}");
            assert_eq!(connection.api_key, "test-key");
        }
    }

    #[test]
    fn llm_legacy_openai_keeps_its_custom_destination_and_credentials() {
        let mut config = LlmConfig {
            endpoint: " https://example.test/compatible/v1/ ".into(),
            api_key: "original-key".into(),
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
        config.api_key = "test-key".into();
        assert_eq!(
            config.connection().unwrap().endpoint,
            "https://api.deepseek.com"
        );
    }
}
