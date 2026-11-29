use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::Agent;

use crate::config::OllamaConfig;
use crate::decide::ModelAnswer;

pub struct Ollama {
    agent: Agent,
    config: OllamaConfig,
}

impl Ollama {
    pub fn new(config: OllamaConfig) -> Self {
        let agent_config = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(config.timeout_secs)))
            .build();
        Self {
            agent: agent_config.into(),
            config,
        }
    }

    pub fn classify(&self, prompt: &str) -> Result<ModelAnswer> {
        let content = self.chat(prompt, classification_schema())?;
        let parsed: ModelJson = serde_json::from_str(&extract_json(&content))
            .with_context(|| format!("Modellantwort ist kein Klassifikations-JSON: {content}"))?;
        Ok(ModelAnswer {
            category: parsed.category,
            confidence: parsed.confidence,
            reason: truncate_reason(parsed.reason),
        })
    }

    pub fn suggest(&self, prompt: &str) -> Result<Value> {
        let content = self.chat(prompt, suggest_schema())?;
        let parsed: Value = serde_json::from_str(&extract_json(&content))
            .with_context(|| format!("Modellantwort ist kein Vorschlags-JSON: {content}"))?;
        Ok(parsed)
    }

    fn chat(&self, prompt: &str, format: Value) -> Result<String> {
        let url = format!("{}/api/chat", self.config.url.trim_end_matches('/'));
        let body = json!({
            "model": self.config.model,
            "stream": false,
            "messages": [{"role": "user", "content": prompt}],
            "format": format,
            "keep_alive": self.config.keep_alive,
            "options": {
                "temperature": self.config.temperature,
                "num_ctx": self.config.num_ctx,
                "num_predict": self.config.num_predict,
            }
        });
        let payload = serde_json::to_string(&body)?;
        let mut response = self
            .agent
            .post(&url)
            .header("content-type", "application/json")
            .send(&payload)
            .map_err(|err| anyhow!("Ollama ist unter {url} nicht erreichbar: {err}"))?;
        let status = response.status();
        let text = response
            .body_mut()
            .read_to_string()
            .context("Ollama-Antwort konnte nicht gelesen werden")?;
        if !status.is_success() {
            bail!("Ollama antwortet mit {status}: {text}");
        }
        let parsed: Value = serde_json::from_str(&text)
            .with_context(|| format!("Ollama-Hülle ist kein JSON: {text}"))?;
        parsed["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("Ollama-Antwort ohne message.content: {text}"))
    }
}

pub const REASON_MAX_CHARS: usize = 80;

fn truncate_reason(reason: String) -> String {
    if reason.chars().count() <= REASON_MAX_CHARS {
        return reason;
    }
    reason.chars().take(REASON_MAX_CHARS).collect()
}

fn classification_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "category": {"type": "string"},
            "confidence": {"type": "number"},
            "reason": {"type": "string", "maxLength": REASON_MAX_CHARS}
        },
        "required": ["category", "confidence", "reason"]
    })
}

fn suggest_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "categories": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "folder": {"type": "string"},
                        "description": {"type": "string"}
                    },
                    "required": ["id", "folder", "description"]
                }
            },
            "rules": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "category": {"type": "string"},
                        "kind": {"type": "string"},
                        "header": {"type": "string"},
                        "value": {"type": "string"}
                    },
                    "required": ["id", "category", "kind"]
                }
            }
        },
        "required": ["categories", "rules"]
    })
}

#[derive(Deserialize)]
struct ModelJson {
    category: String,
    confidence: f64,
    reason: String,
}

pub fn extract_json(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_fence = if let Some(rest) = trimmed.strip_prefix("```") {
        rest.trim_start_matches("json")
            .trim_start_matches("JSON")
            .trim()
            .trim_end_matches("```")
            .trim()
    } else {
        trimmed
    };
    if let (Some(start), Some(end)) = (without_fence.find('{'), without_fence.rfind('}'))
        && end >= start
    {
        return without_fence[start..=end].to_string();
    }
    without_fence.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_from_fenced_text() {
        let raw = "Hier:\n```json\n{\"category\":\"rechnung\",\"confidence\":0.9,\"reason\":\"klar\"}\n```";
        let value: ModelJson = serde_json::from_str(&extract_json(raw)).unwrap();
        assert_eq!(value.category, "rechnung");
    }

    #[test]
    fn truncates_long_reason() {
        let long = "x".repeat(120);
        let short = truncate_reason(long);
        assert_eq!(short.chars().count(), REASON_MAX_CHARS);
    }
}
