use crate::transport::{HttpRequest, deadline, remaining};
use crate::{ModelInfo, Provider, ProviderError, ProviderKind};
use reqwest::Url;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const MODEL_LIST_LIMIT: usize = 16 * 1024 * 1024;

impl Provider {
    pub async fn list_models(&self, timeout: Duration) -> Result<Vec<ModelInfo>, ProviderError> {
        let end = deadline(timeout)?;
        let (path, array, cursor) = match self.kind {
            ProviderKind::Anthropic => ("/v1/models?limit=1000", "data", "after_id"),
            ProviderKind::Gemini => ("/v1beta/models?pageSize=1000", "models", "pageToken"),
            ProviderKind::OpenAiCompatible => ("/models", "data", ""),
        };
        let mut models = Vec::new();
        let mut seen = HashSet::new();
        let mut token: Option<String> = None;
        for _ in 0..10 {
            let mut url = Url::parse(&format!("{}{path}", self.root)).map_err(|_| ProviderError::Config("Invalid model list URL".into()))?;
            if let Some(value) = &token {
                url.query_pairs_mut().append_pair(cursor, value);
            }
            let request = HttpRequest { method: "GET", url: url.into(), headers: self.headers(), body: None, timeout: remaining(end)? };
            let mut response = self.send(request, end).await?;
            if !(200..300).contains(&response.status) {
                return Err(self.rejection(&mut response, end).await.error);
            }
            // A valid JSON prefix followed by more data must not pass as the whole response.
            let mut bytes = Vec::new();
            while let Some(chunk) = self.chunk(response.body.as_mut(), end).await? {
                if chunk.len() > MODEL_LIST_LIMIT - bytes.len() {
                    return Err(ProviderError::WrongService("Model list exceeds 16 MiB".into()));
                }
                bytes.extend_from_slice(&chunk);
            }
            let invalid = || ProviderError::WrongService("Expected a model list".into());
            let json: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            for item in json[array].as_array().ok_or_else(invalid)? {
                if let Some(model) = model_info(self.kind, item)
                    && (self.kind == ProviderKind::Anthropic || chat_model(&model.id))
                    && seen.insert(model.id.clone())
                {
                    models.push(model);
                }
            }
            token = match self.kind {
                ProviderKind::Anthropic if json["has_more"] == true => json["last_id"].as_str(),
                ProviderKind::Gemini => json["nextPageToken"].as_str(),
                _ => None,
            }
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
            if token.is_none() {
                break;
            }
        }
        if self.kind != ProviderKind::Anthropic {
            models.sort_by(|a, b| a.id.cmp(&b.id));
        }
        remaining(end)?;
        Ok(models)
    }
}

fn chat_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    !["embed", "tts", "whisper", "transcribe", "audio", "realtime", "image", "dall-e", "sora", "video", "veo", "moderation", "rerank", "speech"]
        .iter()
        .any(|term| lower.contains(term))
}

fn model_info(kind: ProviderKind, item: &Value) -> Option<ModelInfo> {
    let string = |key: &str| item[key].as_str().map(str::to_owned);
    let number = |key: &str| item[key].as_u64();
    let model = match kind {
        ProviderKind::Anthropic => {
            let lifecycle = item["lifecycle"].as_str();
            if lifecycle == Some("retired") {
                return None;
            }
            ModelInfo {
                id: string("id")?,
                display_name: string("display_name"),
                context_tokens: number("max_input_tokens").filter(|n| *n > 0),
                max_output_tokens: number("max_tokens").filter(|n| *n > 0),
                deprecated: lifecycle.is_some_and(|s| s != "active"),
            }
        }
        ProviderKind::Gemini => {
            if !item["supportedGenerationMethods"].as_array()?.iter().any(|s| s == "generateContent") {
                return None;
            }
            let name = item["name"].as_str()?;
            ModelInfo {
                id: name.strip_prefix("models/").unwrap_or(name).to_owned(),
                display_name: string("displayName"),
                context_tokens: number("inputTokenLimit"),
                max_output_tokens: number("outputTokenLimit"),
                deprecated: false,
            }
        }
        ProviderKind::OpenAiCompatible => ModelInfo {
            id: string("id")?,
            display_name: string("name").or_else(|| string("display_name")),
            context_tokens: number("context_window").or_else(|| number("context_length")),
            max_output_tokens: number("max_output_tokens"),
            deprecated: !item["shutdown_date"].is_null(),
        },
    };
    (!model.id.is_empty()).then_some(model)
}
