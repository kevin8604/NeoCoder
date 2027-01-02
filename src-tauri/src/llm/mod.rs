use crate::config::LlmProvider;
use futures_util::StreamExt;
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub mod health;
pub mod router;

pub use router::{LlmRoute, LlmRouter, TaskType};

/// Shared cancellation flag for streaming requests
pub type CancelFlag = Arc<AtomicBool>;

/// Streaming completion result
#[derive(Debug, Clone, Serialize)]
pub struct LlmStreamEvent {
    pub token: String,
    pub done: bool,
    /// Whether this event contains thinking content (Extended Thinking)
    pub thinking: bool,
}

/// FIM request parameters
pub struct FimRequest {
    pub model: String,
    pub prompt: String,
    pub system_prompt: String,
    pub max_tokens: u32,
    /// Sampling temperature (0.0 = deterministic). Default 0.2.
    pub temperature: f32,
}

/// Chat request parameters
pub struct ChatRequestParams {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub system: String,
    pub max_tokens: u32,
    pub temperature: f32,
    /// Enable Claude Extended Thinking (Anthropic only)
    pub thinking_enabled: bool,
    /// Thinking budget in tokens (1024-10000)
    pub thinking_budget: u32,
}

/// A single chat message for API calls.
///
/// Supports both text-only and multimodal (text + images) content.
/// When `images` is None, `content` serializes as a plain string.
/// When `images` is Some, `content` serializes as an array of content parts.
#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    /// Optional images as base64 data URLs (e.g., "data:image/png;base64,...")
    pub images: Option<Vec<ImageContent>>,
    pub tool_calls: Option<serde_json::Value>,
    pub tool_call_id: Option<String>,
}

/// Image content for vision-capable models.
#[derive(Debug, Clone)]
pub struct ImageContent {
    /// Base64-encoded data URL or HTTP(S) URL
    pub url: String,
    /// Detail level: "low", "high", or "auto" (default)
    pub detail: Option<String>,
}

impl Serialize for ChatMessage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let has_images = self.images.as_ref().map(|v| !v.is_empty()).unwrap_or(false);
        let field_count =
            2usize + self.tool_calls.is_some() as usize + self.tool_call_id.is_some() as usize;
        let mut s = serializer.serialize_struct("ChatMessage", field_count)?;
        s.serialize_field("role", &self.role)?;
        if has_images {
            let mut parts: Vec<serde_json::Value> =
                vec![serde_json::json!({"type": "text", "text": self.content})];
            for img in self.images.as_ref().unwrap() {
                let mut image_url = serde_json::json!({"url": img.url});
                if let Some(ref detail) = img.detail {
                    image_url["detail"] = serde_json::Value::String(detail.clone());
                }
                parts.push(serde_json::json!({"type": "image_url", "image_url": image_url}));
            }
            s.serialize_field("content", &parts)?;
        } else {
            s.serialize_field("content", &self.content)?;
        }
        if let Some(ref tc) = self.tool_calls {
            s.serialize_field("tool_calls", tc)?;
        }
        if let Some(ref tci) = self.tool_call_id {
            s.serialize_field("tool_call_id", tci)?;
        }
        s.end()
    }
}

impl ChatMessage {
    /// Create a text-only message (backward-compatible shorthand).
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            images: None,
            tool_calls: None,
            tool_call_id: None,
        }
    }
}

/// Stream a FIM completion from the configured provider
pub async fn stream_fim(
    provider: &LlmProvider,
    api_key: &str,
    base_url: Option<&str>,
    request: FimRequest,
    mut on_token: impl FnMut(String) -> Result<(), String>,
    cancel: Option<CancelFlag>,
) -> Result<(), String> {
    match provider {
        LlmProvider::OpenAI => {
            stream_openai_fim(api_key, base_url, request, &mut on_token, cancel).await
        }
        LlmProvider::DeepSeek => {
            let b = base_url.unwrap_or_else(|| provider.default_base_url());
            stream_openai_fim(api_key, Some(b), request, &mut on_token, cancel).await
        }
        LlmProvider::Anthropic => {
            stream_anthropic_fim(api_key, base_url, request, &mut on_token, cancel).await
        }
        LlmProvider::Ollama => {
            stream_ollama_fim(
                api_key,
                base_url.unwrap_or("http://localhost:11434"),
                request,
                &mut on_token,
                cancel,
            )
            .await
        }
    }
}

/// Stream a chat completion from the configured provider
pub async fn stream_chat(
    provider: &LlmProvider,
    api_key: &str,
    base_url: Option<&str>,
    request: ChatRequestParams,
    mut on_token: impl FnMut(String) -> Result<(), String>,
    cancel: Option<CancelFlag>,
) -> Result<(), String> {
    // Preserve the desktop's separate [THINKING] event channel.
    if matches!(provider, LlmProvider::Anthropic)
        && request.thinking_enabled
        && request.thinking_budget > 0
    {
        return stream_anthropic_chat(api_key, base_url, request, &mut on_token, cancel).await;
    }
    stream_chat_with_tools(provider, api_key, base_url, request, &[], cancel, on_token)
        .await
        .map(|_| ())
}

// ─── OpenAI ─────────────────────────────────────────────────────────────────

async fn stream_openai_fim(
    api_key: &str,
    base_url: Option<&str>,
    request: FimRequest,
    on_token: &mut impl FnMut(String) -> Result<(), String>,
    cancel: Option<CancelFlag>,
) -> Result<(), String> {
    let base = base_url.unwrap_or("https://api.openai.com/v1");
    let url = format!("{}/completions", base);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let body = serde_json::json!({
        "model": request.model,
        "prompt": request.prompt,
        "suffix": "",
        "max_tokens": request.max_tokens,
        "temperature": request.temperature,
        "stream": true,
        "stop": ["\n\n\n"],
    });

    let response = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", api_key))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("API request failed: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(format!("OpenAI API error ({}): {}", status, text));
    }

    let mut stream = response.bytes_stream();
    let mut buffer = String::new();

    while let Some(chunk) = stream.next().await {
        if let Some(ref cancel) = cancel
            && cancel.load(Ordering::Relaxed)
        {
            return Err("Cancelled".to_string());
        }
        let chunk = chunk.map_err(|e| format!("Stream error: {}", e))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));

        // Process SSE lines
        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim().to_string();
            buffer = buffer[pos + 1..].to_string();

            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if line == "data: [DONE]" {
                return Ok(());
            }
            if let Some(data) = line.strip_prefix("data: ")
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data)
                && let Some(text) = parsed["choices"][0]["text"].as_str()
            {
                on_token(text.to_string())?;
            }
        }
    }

    Ok(())
}

// ─── Anthropic ──────────────────────────────────────────────────────────────

async fn stream_anthropic_fim(
    api_key: &str,
    base_url: Option<&str>,
    request: FimRequest,
    on_token: &mut impl FnMut(String) -> Result<(), String>,
    cancel: Option<CancelFlag>,
) -> Result<(), String> {
    // Anthropic doesn't have a dedicated FIM API; use chat with system prompt
    let chat_request = ChatRequestParams {
        model: request.model,
        messages: vec![ChatMessage {
            role: "user".into(),
            content: request.prompt,
            images: None,
            tool_calls: None,
            tool_call_id: None,
        }],
        system: request.system_prompt,
        max_tokens: request.max_tokens,
        temperature: request.temperature,
        thinking_enabled: false,
        thinking_budget: 0,
    };
    stream_anthropic_chat(api_key, base_url, chat_request, on_token, cancel).await
}

async fn stream_anthropic_chat(
    api_key: &str,
    base_url: Option<&str>,
    request: ChatRequestParams,
    on_token: &mut impl FnMut(String) -> Result<(), String>,
    cancel: Option<CancelFlag>,
) -> Result<(), String> {
    let base = base_url.unwrap_or("https://api.anthropic.com/v1");
    let url = format!("{}/messages", base);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let mut api_messages = Vec::new();
    for msg in &request.messages {
        api_messages.push(serde_json::json!({
            "role": msg.role,
            "content": msg.content,
        }));
    }

    // Build request body with optional Extended Thinking support
    let mut body = serde_json::json!({
        "model": request.model,
        "messages": api_messages,
        "system": request.system,
        "max_tokens": request.max_tokens,
        "stream": true,
    });

    // Extended Thinking requires temperature=1 and the thinking parameter
    if request.thinking_enabled && request.thinking_budget > 0 {
        body["thinking"] = serde_json::json!({
            "type": "enabled",
            "budget_tokens": request.thinking_budget,
        });
        body["temperature"] = serde_json::json!(1.0);
    } else {
        body["temperature"] = serde_json::json!(request.temperature);
    }

    let response = client
        .post(&url)
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("API request failed: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(format!("Anthropic API error ({}): {}", status, text));
    }

    let mut stream = response.bytes_stream();
    let mut buffer = String::new();

    while let Some(chunk) = stream.next().await {
        if let Some(ref cancel) = cancel
            && cancel.load(Ordering::Relaxed)
        {
            return Err("Cancelled".to_string());
        }
        let chunk = chunk.map_err(|e| format!("Stream error: {}", e))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));

        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim().to_string();
            buffer = buffer[pos + 1..].to_string();

            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(data) = line.strip_prefix("data: ")
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data)
            {
                let event_type = parsed.get("type").and_then(|t| t.as_str());

                if let Some("content_block_delta") = event_type {
                    // Check delta type: "text_delta" for regular text, "thinking_delta" for thinking
                    let delta_type = parsed["delta"]["type"].as_str().unwrap_or("");
                    match delta_type {
                        "thinking_delta" => {
                            // Thinking content - emit with [THINKING] prefix for frontend to parse
                            if let Some(thinking) = parsed["delta"]["thinking"].as_str() {
                                on_token(format!("[THINKING]{}", thinking))?;
                            }
                        }
                        _ => {
                            // Regular text content
                            if let Some(text) = parsed["delta"]["text"].as_str() {
                                on_token(text.to_string())?;
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

// ─── Ollama ─────────────────────────────────────────────────────────────────

async fn stream_ollama_fim(
    _api_key: &str,
    base_url: &str,
    request: FimRequest,
    on_token: &mut impl FnMut(String) -> Result<(), String>,
    cancel: Option<CancelFlag>,
) -> Result<(), String> {
    let url = format!("{}/api/generate", base_url);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let body = serde_json::json!({
        "model": request.model,
        "prompt": request.prompt,
        "system": request.system_prompt,
        "stream": true,
        "options": {
            "temperature": request.temperature,
            "num_predict": request.max_tokens,
        }
    });

    let response = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Ollama request failed: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(format!("Ollama error ({}): {}", status, text));
    }

    let mut stream = response.bytes_stream();
    let mut buffer = String::new();

    while let Some(chunk) = stream.next().await {
        if let Some(ref cancel) = cancel
            && cancel.load(Ordering::Relaxed)
        {
            return Err("Cancelled".to_string());
        }
        let chunk = chunk.map_err(|e| format!("Stream error: {}", e))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));

        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim().to_string();
            buffer = buffer[pos + 1..].to_string();

            if line.is_empty() {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&line) {
                if parsed
                    .get("done")
                    .and_then(|d| d.as_bool())
                    .unwrap_or(false)
                {
                    return Ok(());
                }
                if let Some(text) = parsed["response"].as_str() {
                    on_token(text.to_string())?;
                }
            }
        }
    }

    Ok(())
}

// ─── Embeddings ──────────────────────────────────────────────────────────────

/// Generate embeddings for a batch of texts using the configured provider.
pub async fn embed_texts(
    provider: &LlmProvider,
    api_key: &str,
    base_url: Option<&str>,
    model: &str,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    match provider {
        LlmProvider::OpenAI => embed_openai(api_key, base_url, model, texts).await,
        LlmProvider::Ollama => {
            embed_ollama(
                api_key,
                base_url.unwrap_or("http://localhost:11434"),
                model,
                texts,
            )
            .await
        }
        LlmProvider::Anthropic => Err("Anthropic does not provide embeddings".to_string()),
        LlmProvider::DeepSeek => Err("DeepSeek does not provide embeddings".to_string()),
    }
}

async fn embed_openai(
    api_key: &str,
    base_url: Option<&str>,
    model: &str,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    let base = base_url.unwrap_or("https://api.openai.com/v1");
    let url = format!("{}/embeddings", base);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let body = serde_json::json!({
        "model": model,
        "input": texts,
    });

    let response = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", api_key))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Embedding request failed: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(format!("OpenAI embedding error ({}): {}", status, text));
    }

    let data: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse embedding response: {}", e))?;

    let mut embeddings = Vec::new();
    if let Some(arr) = data["data"].as_array() {
        for item in arr {
            if let Some(vec) = item["embedding"].as_array() {
                let emb: Vec<f32> = vec
                    .iter()
                    .filter_map(|v| v.as_f64().map(|f| f as f32))
                    .collect();
                embeddings.push(emb);
            }
        }
    }

    Ok(embeddings)
}

async fn embed_ollama(
    _api_key: &str,
    base_url: &str,
    model: &str,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    let url = format!("{}/api/embed", base_url);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let body = serde_json::json!({
        "model": model,
        "input": texts,
    });

    let response = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Ollama embedding request failed: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(format!("Ollama embedding error ({}): {}", status, text));
    }

    let data: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse embedding response: {}", e))?;

    let mut embeddings = Vec::new();
    if let Some(arr) = data["embeddings"].as_array() {
        for item in arr {
            let emb: Vec<f32> = item
                .as_array()
                .map(|v| {
                    v.iter()
                        .filter_map(|x| x.as_f64().map(|f| f as f32))
                        .collect()
                })
                .unwrap_or_default();
            embeddings.push(emb);
        }
    }

    Ok(embeddings)
}

pub use neocoder_headless::engine::Call as ToolCallRequest;

/// Token usage statistics from LLM API response
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct TokenUsage {
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: usize,
    /// Prompt tokens served from the provider's cache (OpenAI
    /// `prompt_tokens_details.cached_tokens`, DeepSeek
    /// `prompt_cache_hit_tokens`, Anthropic `cache_read_input_tokens`). 0 when
    /// the provider doesn't report it.
    pub cached_tokens: usize,
}

#[derive(Debug)]
pub enum LlmResponse {
    Text(String),
    ToolCalls {
        calls: Vec<ToolCallRequest>,
        content: Option<String>,
    },
}

impl LlmProvider {
    pub fn engine_provider(&self) -> neocoder_headless::Provider {
        use neocoder_headless::Provider;
        match self {
            Self::OpenAI => Provider::OpenAI,
            Self::Anthropic => Provider::Anthropic,
            Self::DeepSeek => Provider::DeepSeek,
            Self::Ollama => Provider::Ollama,
        }
    }
}

pub async fn chat_with_tools(
    provider: &LlmProvider,
    api_key: &str,
    base_url: Option<&str>,
    request: ChatRequestParams,
    tools: &[serde_json::Value],
    cancel: Option<CancelFlag>,
) -> Result<(LlmResponse, Option<TokenUsage>), String> {
    model_turn(
        provider,
        api_key,
        base_url,
        request,
        tools,
        cancel,
        None::<&mut fn(String) -> Result<(), String>>,
    )
    .await
}

pub async fn stream_chat_with_tools(
    provider: &LlmProvider,
    api_key: &str,
    base_url: Option<&str>,
    request: ChatRequestParams,
    tools: &[serde_json::Value],
    cancel: Option<CancelFlag>,
    mut on_token: impl FnMut(String) -> Result<(), String>,
) -> Result<(LlmResponse, Option<TokenUsage>), String> {
    model_turn(
        provider,
        api_key,
        base_url,
        request,
        tools,
        cancel,
        Some(&mut on_token),
    )
    .await
}

async fn model_turn(
    provider: &LlmProvider,
    api_key: &str,
    base_url: Option<&str>,
    request: ChatRequestParams,
    tools: &[serde_json::Value],
    cancel: Option<CancelFlag>,
    mut token: Option<&mut impl FnMut(String) -> Result<(), String>>,
) -> Result<(LlmResponse, Option<TokenUsage>), String> {
    use neocoder_headless::{Model, engine::Request};
    let model = Model::new(
        provider.engine_provider(),
        api_key.into(),
        base_url,
        request.model,
        request.max_tokens,
        180,
    )?;
    let messages = sanitize_messages(&request.messages)
        .iter()
        .map(|m| serde_json::json!(m))
        .collect::<Vec<_>>();
    let req = Request {
        system: &request.system,
        messages: &messages,
        tools,
        temperature: request.temperature,
        stream: token.is_some(),
    };
    let cancelled = async {
        if let Some(flag) = cancel {
            while !flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(75)).await;
            }
        } else {
            std::future::pending::<()>().await;
        }
    };
    let turn = tokio::select! {
        biased;
        _=cancelled=>return Err("Request cancelled".into()),
        result=model.turn(req,|s|match token.as_mut(){Some(cb)=>cb(s.into()),None=>Ok(())})=>result?,
    };
    let prompt_tokens = turn.input_tokens as usize;
    let completion_tokens = turn.output_tokens.unwrap_or(0) as usize;
    let total_tokens = prompt_tokens.saturating_add(completion_tokens);
    let usage = (total_tokens > 0).then_some(TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
        cached_tokens: turn.cached_tokens as usize,
    });
    let response = if turn.calls.is_empty() {
        LlmResponse::Text(turn.text)
    } else {
        LlmResponse::ToolCalls {
            calls: turn.calls,
            content: (!turn.text.is_empty()).then_some(turn.text),
        }
    };
    Ok((response, usage))
}

/// Sanitize messages for OpenAI/DeepSeek API compatibility.
///
/// Ensures that every `role: "tool"` message is preceded by an `assistant` message
/// with `tool_calls`. Orphaned `tool` messages (caused by context compaction,
/// session restore, etc.) are silently removed.
///
/// Also converts orphaned `assistant(tool_calls)` messages (no following `tool`
/// responses) to plain `assistant` messages.
pub fn sanitize_messages(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut result: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    let mut i = 0;

    while i < messages.len() {
        let msg = &messages[i];

        if msg.role == "assistant" && msg.tool_calls.is_some() {
            // assistant(tool_calls) — check if next message(s) are tool responses
            let mut has_tool_response = false;
            let mut j = i + 1;
            while j < messages.len() && messages[j].role == "tool" {
                has_tool_response = true;
                j += 1;
            }
            if has_tool_response {
                // Keep assistant(tool_calls) + all tool responses
                result.push(msg.clone());
                for m in &messages[(i + 1)..j] {
                    result.push(m.clone());
                }
                i = j;
            } else {
                // Orphaned assistant(tool_calls) — convert to plain assistant
                result.push(ChatMessage {
                    role: "assistant".into(),
                    content: if msg.content.is_empty() {
                        "[Tool call was made but no response received]".to_string()
                    } else {
                        msg.content.clone()
                    },
                    images: msg.images.clone(),
                    tool_calls: None,
                    tool_call_id: None,
                });
                i += 1;
            }
        } else if msg.role == "tool" {
            // Orphaned tool message (no preceding assistant with tool_calls) — skip
            log::debug!(
                "[LLM] sanitize: removing orphaned tool message (tool_call_id={:?})",
                msg.tool_call_id
            );
            i += 1;
        } else {
            // Normal message (user, assistant text, system)
            result.push(msg.clone());
            i += 1;
        }
    }

    if result.len() < messages.len() {
        log::info!(
            "[LLM] sanitize: removed {} orphaned messages ({} -> {})",
            messages.len() - result.len(),
            messages.len(),
            result.len()
        );
    }

    result
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use std::io::{Read, Write};

    #[tokio::test]
    async fn native_tool_turn_preserves_usage_and_arguments() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(&mut socket);
            let mut size = 0;
            loop {
                let mut header = String::new();
                assert!(std::io::BufRead::read_line(&mut reader, &mut header).unwrap() > 0);
                if header.trim().is_empty() {
                    break;
                }
                if let Some(len) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = len.trim().parse::<usize>().unwrap();
                }
            }
            let mut buf = vec![0; size];
            reader.read_exact(&mut buf).unwrap();
            let req: serde_json::Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(req["stream"], false);
            assert_eq!(req["tools"][0]["name"], "inspect");
            let body = r#"{"content":[{"type":"tool_use","id":"t1","name":"inspect","input":{"line":3}}],"usage":{"input_tokens":12,"output_tokens":9,"cache_read_input_tokens":2}}"#;
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let request = ChatRequestParams {
            model: "demo".into(),
            messages: vec![ChatMessage::text("user", "test")],
            system: "Test".into(),
            max_tokens: 256,
            temperature: 0.,
            thinking_enabled: false,
            thinking_budget: 0,
        };
        let tools = [
            serde_json::json!({"type":"function","function":{"name":"inspect","description":"inspect line","parameters":{"type":"object"}}}),
        ];
        let (result, usage) = chat_with_tools(
            &LlmProvider::Anthropic,
            "",
            Some(&url),
            request,
            &tools,
            None,
        )
        .await
        .unwrap();
        server.join().unwrap();
        let LlmResponse::ToolCalls { calls, .. } = result else {
            panic!("missing tool")
        };
        assert_eq!(calls[0].arguments["line"], 3);
        assert_eq!(usage.unwrap().cached_tokens, 2);
    }
}
