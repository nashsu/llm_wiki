use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchProviderModelsRequest {
    pub provider: String,
    #[serde(default)]
    pub api_mode: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub custom_headers: Option<HashMap<String, String>>,
}

fn build_models_url(req: &FetchProviderModelsRequest) -> Result<String, String> {
    let provider = req.provider.trim().to_ascii_lowercase();
    let api_mode = req
        .api_mode
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let raw_base = req.base_url.as_deref().unwrap_or("").trim();

    if provider == "ollama" {
        let base = if raw_base.is_empty() {
            "http://127.0.0.1:11434"
        } else {
            raw_base.trim_end_matches('/')
        };
        let stripped = base.strip_suffix("/v1").unwrap_or(base);
        return Ok(format!("{stripped}/api/tags"));
    }

    if provider == "google" {
        let base = if raw_base.is_empty() {
            "https://generativelanguage.googleapis.com/v1beta"
        } else {
            raw_base.trim_end_matches('/')
        };
        let stripped = base
            .strip_suffix("/models")
            .unwrap_or(base)
            .trim_end_matches('/');
        if stripped.ends_with("/v1beta") || stripped.ends_with("/v1") {
            return Ok(format!("{stripped}/models?pageSize=200"));
        }
        return Ok(format!("{stripped}/v1beta/models?pageSize=200"));
    }

    if provider == "anthropic" || api_mode == "anthropic_messages" {
        let base = if raw_base.is_empty() {
            "https://api.anthropic.com"
        } else {
            raw_base.trim_end_matches('/')
        };
        let stripped = base
            .strip_suffix("/messages")
            .unwrap_or(base)
            .trim_end_matches('/');
        if stripped.ends_with("/v1") {
            return Ok(format!("{stripped}/models"));
        }
        return Ok(format!("{stripped}/v1/models"));
    }

    // Default: OpenAI / OpenAI-compatible providers
    let base = if raw_base.is_empty() {
        match provider.as_str() {
            "openai" => "https://api.openai.com/v1",
            _ => {
                return Err(
                    "Please enter a Base URL before fetching models for this provider.".to_string(),
                )
            }
        }
    } else {
        raw_base.trim_end_matches('/')
    };

    let stripped = base
        .strip_suffix("/chat/completions")
        .or_else(|| base.strip_suffix("/completions"))
        .or_else(|| base.strip_suffix("/responses"))
        .unwrap_or(base)
        .trim_end_matches('/');

    if stripped.ends_with("/models") {
        Ok(stripped.to_string())
    } else {
        Ok(format!("{stripped}/models"))
    }
}

fn parse_models_response(provider: &str, json: &Value) -> Vec<String> {
    let mut ids = BTreeSet::new();
    let lower = provider.trim().to_ascii_lowercase();

    if lower == "ollama" {
        if let Some(arr) = json.get("models").and_then(Value::as_array) {
            for item in arr {
                if let Some(name) = item
                    .get("name")
                    .or_else(|| item.get("model"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ids.insert(name.to_string());
                }
            }
        }
        return ids.into_iter().collect();
    }

    if lower == "google" {
        if let Some(arr) = json.get("models").and_then(Value::as_array) {
            for item in arr {
                let supports_generate = item
                    .get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                    .map(|methods| {
                        methods
                            .iter()
                            .any(|m| m.as_str() == Some("generateContent"))
                    })
                    .unwrap_or(true);
                if !supports_generate {
                    continue;
                }
                if let Some(name) = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let clean = name.strip_prefix("models/").unwrap_or(name);
                    ids.insert(clean.to_string());
                }
            }
        }
        return ids.into_iter().collect();
    }

    // OpenAI / Anthropic / OpenRouter / DeepSeek / SiliconFlow / vLLM / LiteLLM
    let list = json
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| json.get("models").and_then(Value::as_array))
        .or_else(|| json.as_array());

    if let Some(arr) = list {
        for item in arr {
            if let Some(id) = item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ids.insert(id.to_string());
            } else if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                ids.insert(s.to_string());
            }
        }
    }

    ids.into_iter().collect()
}

fn build_model_request_headers(
    provider: &str,
    api_mode: &str,
    api_key: Option<&str>,
    custom_headers: Option<&HashMap<String, String>>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(custom) = custom_headers {
        for (k, v) in custom {
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(k.trim().as_bytes()),
                HeaderValue::from_str(v.trim()),
            ) {
                headers.insert(hn, hv);
            }
        }
    }

    let api_key = api_key.map(str::trim).filter(|s| !s.is_empty());

    if provider == "google" {
        let key_header = HeaderName::from_static("x-goog-api-key");
        if !headers.contains_key(&key_header) {
            if let Some(key) = api_key {
                if let Ok(hv) = HeaderValue::from_str(key) {
                    headers.insert(key_header, hv);
                }
            }
        }
    } else if provider == "anthropic" || api_mode == "anthropic_messages" {
        let version_header = HeaderName::from_static("anthropic-version");
        if !headers.contains_key(&version_header) {
            headers.insert(version_header, HeaderValue::from_static("2023-06-01"));
        }
        let key_header = HeaderName::from_static("x-api-key");
        if !headers.contains_key(&key_header) {
            if let Some(key) = api_key {
                if let Ok(hv) = HeaderValue::from_str(key) {
                    headers.insert(key_header, hv);
                }
            }
        }
    } else if !headers.contains_key(AUTHORIZATION) {
        if let Some(key) = api_key {
            if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {key}")) {
                headers.insert(AUTHORIZATION, hv);
            }
        }
    }

    headers
}

#[tauri::command]
pub async fn fetch_provider_models(
    request: FetchProviderModelsRequest,
) -> Result<Vec<String>, String> {
    let provider = request.provider.trim().to_ascii_lowercase();
    let api_mode = request
        .api_mode
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let url = build_models_url(&request)?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {e}"))?;

    let headers = build_model_request_headers(
        &provider,
        &api_mode,
        request.api_key.as_deref(),
        request.custom_headers.as_ref(),
    );
    let req_builder = client.get(&url).headers(headers);
    let res = req_builder
        .send()
        .await
        .map_err(|e| format!("Failed to fetch models from {url}: {e}"))?;

    if !res.status().is_success() {
        let status = res.status();
        let body = res.text().await.unwrap_or_default();
        let preview: String = body.chars().take(200).collect();
        return Err(format!("HTTP {status} from {url}: {preview}"));
    }

    let json: Value = res
        .json()
        .await
        .map_err(|e| format!("Invalid JSON returned by {url}: {e}"))?;
    let models = parse_models_response(&provider, &json);
    if models.is_empty() {
        return Err("Upstream endpoint returned no models.".to_string());
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_models_urls_for_all_major_providers() {
        let openai = build_models_url(&FetchProviderModelsRequest {
            provider: "openai".into(),
            api_mode: None,
            base_url: Some("https://api.openai.com/v1/chat/completions".into()),
            api_key: None,
            custom_headers: None,
        })
        .unwrap();
        assert_eq!(openai, "https://api.openai.com/v1/models");

        let anthropic = build_models_url(&FetchProviderModelsRequest {
            provider: "anthropic".into(),
            api_mode: None,
            base_url: None,
            api_key: None,
            custom_headers: None,
        })
        .unwrap();
        assert_eq!(anthropic, "https://api.anthropic.com/v1/models");

        let google = build_models_url(&FetchProviderModelsRequest {
            provider: "google".into(),
            api_mode: None,
            base_url: None,
            api_key: None,
            custom_headers: None,
        })
        .unwrap();
        assert_eq!(
            google,
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=200"
        );

        let google_proxy = build_models_url(&FetchProviderModelsRequest {
            provider: "google".into(),
            api_mode: None,
            base_url: Some("https://gemini-proxy.example.com".into()),
            api_key: None,
            custom_headers: None,
        })
        .unwrap();
        assert_eq!(
            google_proxy,
            "https://gemini-proxy.example.com/v1beta/models?pageSize=200"
        );

        let ollama = build_models_url(&FetchProviderModelsRequest {
            provider: "ollama".into(),
            api_mode: None,
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            api_key: None,
            custom_headers: None,
        })
        .unwrap();
        assert_eq!(ollama, "http://127.0.0.1:11434/api/tags");
    }

    #[test]
    fn parses_openai_google_and_ollama_model_payloads() {
        let openai_models = parse_models_response(
            "openai",
            &serde_json::json!({"data": [{"id": "gpt-5.4"}, {"id": "o4-mini"}]}),
        );
        assert_eq!(openai_models, vec!["gpt-5.4", "o4-mini"]);

        let google_models = parse_models_response(
            "google",
            &serde_json::json!({
                "models": [
                    {"name": "models/gemini-2.5-pro", "supportedGenerationMethods": ["generateContent"]},
                    {"name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"]}
                ]
            }),
        );
        assert_eq!(google_models, vec!["gemini-2.5-pro"]);

        let ollama_models = parse_models_response(
            "ollama",
            &serde_json::json!({"models": [{"name": "qwen3:32b"}, {"name": "deepseek-r1:14b"}]}),
        );
        assert_eq!(ollama_models, vec!["deepseek-r1:14b", "qwen3:32b"]);
    }

    #[test]
    fn custom_auth_headers_are_not_overwritten_by_api_key() {
        let mut custom = HashMap::new();
        custom.insert("Authorization".into(), "Token custom-proxy-token".into());
        let headers = build_model_request_headers(
            "openai",
            "",
            Some("fallback-key"),
            Some(&custom),
        );
        assert_eq!(
            headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()),
            Some("Token custom-proxy-token")
        );

        let mut custom_google = HashMap::new();
        custom_google.insert("x-goog-api-key".into(), "custom-google-key".into());
        let g_headers = build_model_request_headers(
            "google",
            "",
            Some("fallback-google"),
            Some(&custom_google),
        );
        assert_eq!(
            g_headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
            Some("custom-google-key")
        );
    }
}
