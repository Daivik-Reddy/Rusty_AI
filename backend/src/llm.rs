use std::convert::Infallible;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::sse::Event;
use futures_util::stream::BoxStream;
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::io::StreamReader;

use crate::config::AppConfig;
use crate::error::AppError;

/// Metadata describing a free-tier Groq model exposed to the frontend.
#[derive(Debug, Clone, Serialize)]
pub struct ModelInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

pub const SUPPORTED_MODELS: &[ModelInfo] = &[
    ModelInfo {
        id: "openai/gpt-oss-120b",
        label: "GPT-OSS 120B",
        description: "Flagship 120B reasoning, architecture & coding (131K ctx, Default)",
    },
    ModelInfo {
        id: "openai/gpt-oss-20b",
        label: "GPT-OSS 20B",
        description: "Ultra-fast 20B LPU inference (131K ctx)",
    },
    ModelInfo {
        id: "qwen/qwen3.8-27b",
        label: "Qwen 3.8 27B",
        description: "Alibaba Qwen 3.8 27B coding & multilingual (131K ctx)",
    },
    ModelInfo {
        id: "allam-2-7b",
        label: "ALLaM 2 7B",
        description: "Compact fast 7B model (4K ctx)",
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub system_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionResponse {
    pub model: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    pub total_tokens: Option<u32>,
}

#[derive(Serialize)]
struct GroqPayload<'a> {
    model: &'a str,
    messages: Vec<ChatMessage>,
    temperature: f32,
    max_tokens: u32,
    stream: bool,
}

#[derive(Debug, Deserialize)]
struct GroqNonStreamResponse {
    choices: Vec<GroqNonStreamChoice>,
    #[serde(default)]
    usage: Option<TokenUsage>,
}

#[derive(Debug, Deserialize)]
struct GroqNonStreamChoice {
    message: GroqChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct GroqChoiceMessage {
    content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GroqStreamChunk {
    #[serde(default)]
    choices: Vec<GroqStreamChoice>,
    #[serde(default)]
    x_groq: Option<GroqExtension>,
}

#[derive(Debug, Deserialize)]
struct GroqStreamChoice {
    delta: GroqDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GroqDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GroqExtension {
    #[serde(default)]
    usage: Option<TokenUsage>,
}

/// Event emitted to frontend over SSE during streaming chat.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEventPayload {
    Meta { model: String },
    Reasoning { content: String },
    Delta { content: String },
    Done { finish_reason: Option<String> },
    Error { message: String },
}

/// Async client for Groq's OpenAI-compatible free-tier API.
#[derive(Clone)]
pub struct GroqClient {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    default_model: String,
}

impl GroqClient {
    pub fn new(config: &AppConfig) -> Result<Self, AppError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .map_err(|e| AppError::Internal(format!("Failed to initialize HTTP client: {e}")))?;

        Ok(Self {
            http,
            base_url: config.groq_base_url.clone(),
            api_key: config.groq_api_key.clone(),
            default_model: config.default_model.clone(),
        })
    }

    pub fn has_api_key(&self) -> bool {
        self.api_key.as_deref().is_some_and(|k| !k.is_empty())
    }

    pub fn default_model(&self) -> &str {
        &self.default_model
    }

    pub fn prepare_messages(req: &ChatRequest) -> Result<Vec<ChatMessage>, AppError> {
        if req.messages.is_empty() {
            return Err(AppError::BadRequest(
                "messages array must contain at least one message".to_string(),
            ));
        }

        let mut prepared = Vec::with_capacity(req.messages.len() + 1);
        let default_system = "You are Rusty_AI, a sharp, accurate, and helpful AI engineering assistant. Format code cleanly with fenced markdown blocks.";
        let sys_text = req
            .system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_system);

        let has_system = req.messages.iter().any(|m| m.role.trim() == "system");
        if !has_system {
            prepared.push(ChatMessage {
                role: "system".to_string(),
                content: sys_text.to_string(),
            });
        }

        for msg in &req.messages {
            let role = msg.role.trim();
            if !matches!(role, "system" | "user" | "assistant") {
                return Err(AppError::BadRequest(format!(
                    "unsupported message role: '{role}'"
                )));
            }
            if msg.content.trim().is_empty() {
                return Err(AppError::BadRequest(
                    "message content cannot be empty".to_string(),
                ));
            }
            prepared.push(ChatMessage {
                role: role.to_string(),
                content: msg.content.clone(),
            });
        }

        Ok(prepared)
    }

    fn resolve_model(&self, requested: Option<&str>) -> String {
        requested
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.default_model.clone())
    }

    /// Execute a single non-streaming completion call.
    pub async fn chat_complete(&self, req: ChatRequest) -> Result<ChatCompletionResponse, AppError> {
        let api_key = self.api_key.as_deref().ok_or(AppError::MissingApiKey)?;
        let model = self.resolve_model(req.model.as_deref());
        let messages = Self::prepare_messages(&req)?;
        let temperature = req.temperature.unwrap_or(0.6).clamp(0.0, 2.0);
        let max_tokens = req.max_tokens.unwrap_or(4096).clamp(1, 8192);

        let payload = GroqPayload {
            model: &model,
            messages,
            temperature,
            max_tokens,
            stream: false,
        };

        let resp = self
            .http
            .post(&self.base_url)
            .bearer_auth(api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| AppError::Upstream {
                status: StatusCode::BAD_GATEWAY,
                message: format!("Network error reaching Groq: {e}"),
            })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(AppError::Upstream {
                status: map_upstream_status(status),
                message: sanitize_upstream_error(&body),
            });
        }

        let parsed: GroqNonStreamResponse = resp.json().await.map_err(|e| AppError::Upstream {
            status: StatusCode::BAD_GATEWAY,
            message: format!("Failed to parse Groq JSON response: {e}"),
        })?;

        let first = parsed.choices.into_iter().next();
        let content = first
            .as_ref()
            .and_then(|c| c.message.content.clone())
            .unwrap_or_default();
        let reasoning = first.and_then(|c| c.message.reasoning);

        Ok(ChatCompletionResponse {
            model,
            content,
            reasoning,
            usage: parsed.usage,
        })
    }

    /// Open a streaming SSE response from Groq and transform it into typed SSE events.
    pub async fn chat_stream(
        &self,
        req: ChatRequest,
    ) -> Result<BoxStream<'static, Result<Event, Infallible>>, AppError> {
        let api_key = self.api_key.as_deref().ok_or(AppError::MissingApiKey)?;
        let model = self.resolve_model(req.model.as_deref());
        let messages = Self::prepare_messages(&req)?;
        let temperature = req.temperature.unwrap_or(0.6).clamp(0.0, 2.0);
        let max_tokens = req.max_tokens.unwrap_or(4096).clamp(1, 8192);

        let payload = GroqPayload {
            model: &model,
            messages,
            temperature,
            max_tokens,
            stream: true,
        };

        let resp = self
            .http
            .post(&self.base_url)
            .bearer_auth(api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| AppError::Upstream {
                status: StatusCode::BAD_GATEWAY,
                message: format!("Network error reaching Groq: {e}"),
            })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(AppError::Upstream {
                status: map_upstream_status(status),
                message: sanitize_upstream_error(&body),
            });
        }

        let (tx, rx) = mpsc::channel::<Event>(64);
        let byte_stream = resp.bytes_stream().map_err(std::io::Error::other);
        let mut lines = BufReader::new(StreamReader::new(byte_stream)).lines();
        let model_name = model;

        tokio::spawn(async move {
            let meta = to_sse_event(&StreamEventPayload::Meta { model: model_name });
            if tx.send(meta).await.is_err() {
                return;
            }

            let mut sent_done = false;
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Some(payload) = parse_sse_line(&line) {
                            let is_done = matches!(payload, StreamEventPayload::Done { .. });
                            if is_done {
                                sent_done = true;
                            }
                            if tx.send(to_sse_event(&payload)).await.is_err() {
                                return;
                            }
                            if is_done {
                                return;
                            }
                        }
                    }
                    Ok(None) => {
                        if !sent_done {
                            let _ = tx
                                .send(to_sse_event(&StreamEventPayload::Done {
                                    finish_reason: Some("stop".to_string()),
                                }))
                                .await;
                        }
                        return;
                    }
                    Err(err) => {
                        let _ = tx
                            .send(to_sse_event(&StreamEventPayload::Error {
                                message: format!("Stream read error: {err}"),
                            }))
                            .await;
                        return;
                    }
                }
            }
        });

        let event_stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (Ok(event), rx))
        });

        Ok(Box::pin(event_stream))
    }
}

fn map_upstream_status(status: StatusCode) -> StatusCode {
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        StatusCode::BAD_GATEWAY
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        StatusCode::BAD_GATEWAY
    }
}

fn sanitize_upstream_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Empty error response from upstream API".to_string();
    }
    let mut chars = trimmed.chars();
    let truncated: String = chars.by_ref().take(300).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

/// Parse a single SSE line from Groq's streaming response.
pub fn parse_sse_line(line: &str) -> Option<StreamEventPayload> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return None;
    }

    let data = trimmed.strip_prefix("data:")?.trim();
    if data == "[DONE]" {
        return Some(StreamEventPayload::Done {
            finish_reason: Some("stop".to_string()),
        });
    }

    match serde_json::from_str::<GroqStreamChunk>(data) {
        Ok(chunk) => {
            let _ = chunk.x_groq.as_ref().and_then(|x| x.usage.as_ref());
            if let Some(choice) = chunk.choices.into_iter().next() {
                if let Some(reasoning) = choice.delta.reasoning {
                    if !reasoning.is_empty() {
                        return Some(StreamEventPayload::Reasoning { content: reasoning });
                    }
                }
                if let Some(content) = choice.delta.content {
                    if !content.is_empty() {
                        return Some(StreamEventPayload::Delta { content });
                    }
                }
                if let Some(reason) = choice.finish_reason {
                    return Some(StreamEventPayload::Done {
                        finish_reason: Some(reason),
                    });
                }
            }
            None
        }
        Err(err) => Some(StreamEventPayload::Error {
            message: format!("Malformed upstream stream chunk: {err}"),
        }),
    }
}

fn to_sse_event(payload: &StreamEventPayload) -> Event {
    let event_name = match payload {
        StreamEventPayload::Meta { .. } => "meta",
        StreamEventPayload::Reasoning { .. } => "reasoning",
        StreamEventPayload::Delta { .. } => "delta",
        StreamEventPayload::Done { .. } => "done",
        StreamEventPayload::Error { .. } => "error",
    };
    let json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    Event::default().event(event_name).data(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_delta_and_done_sse_lines() {
        assert_eq!(parse_sse_line(""), None);
        assert_eq!(parse_sse_line(": keepalive"), None);
        assert_eq!(
            parse_sse_line(r#"data: {"choices":[{"delta":{"reasoning":"Thinking"}}]}"#),
            Some(StreamEventPayload::Reasoning {
                content: "Thinking".to_string()
            })
        );
        assert_eq!(
            parse_sse_line(r#"data: {"choices":[{"delta":{"content":"Rust"}}]}"#),
            Some(StreamEventPayload::Delta {
                content: "Rust".to_string()
            })
        );
        assert_eq!(
            parse_sse_line("data: [DONE]"),
            Some(StreamEventPayload::Done {
                finish_reason: Some("stop".to_string())
            })
        );
    }

    #[test]
    fn prepare_messages_injects_system_and_validates() {
        let req = ChatRequest {
            messages: vec![ChatMessage {
                role: "user".to_string(),
                content: "Hello!".to_string(),
            }],
            model: None,
            temperature: None,
            max_tokens: None,
            system_prompt: None,
        };
        let msgs = GroqClient::prepare_messages(&req).expect("valid messages");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "system");
        assert_eq!(msgs[1].role, "user");
    }

    #[test]
    fn sanitize_utf8_truncation_never_panics() {
        let input = "🦀".repeat(350);
        let out = sanitize_upstream_error(&input);
        assert!(out.ends_with("..."));
        assert_eq!(out.chars().count(), 303);
    }
}
