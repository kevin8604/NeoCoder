//! Explicit, bounded live eval. Never invoked by the mock suite or background tuner.
use crate::config::{AppSettings, LlmProvider};
use neocoder_headless::{Message, Model, Provider, SYSTEM, suite};
use serde_json::{Value, json};
use std::sync::Arc;
use tauri::State;
use tokio::sync::{RwLock, Semaphore};
static LIVE: Semaphore = Semaphore::const_new(1);

#[derive(serde::Deserialize)]
pub struct Request {
    confirmed: bool,
    provider: String,
    model: String,
    fixtures: String,
    max_tokens: u32,
    max_calls: u32,
    budget: u32,
}
#[tauri::command]
pub async fn run_live_eval(
    settings: State<'_, Arc<RwLock<AppSettings>>>,
    request: Request,
) -> Result<Value, String> {
    let _permit = LIVE.try_acquire().map_err(|_| "已有真实模型评估正在运行")?;
    if !request.confirmed || request.max_calls > 10 || request.max_tokens > 4096 {
        return Err("请确认评估，最多 10 次请求，每次最多 4096 输出 Token".into());
    }
    let cases = suite(
        &request.fixtures,
        request.max_calls,
        request.max_tokens,
        request.budget,
    )?;
    let config = settings.read().await.clone();
    if json!(config.llm_provider) != request.provider || config.chat_model != request.model {
        return Err("模型配置已改变，请重新确认".into());
    }
    let provider = match config.llm_provider {
        LlmProvider::OpenAI => Provider::OpenAI,
        LlmProvider::DeepSeek => Provider::DeepSeek,
        LlmProvider::Anthropic => Provider::Anthropic,
        LlmProvider::Ollama => Provider::Ollama,
    };
    let local = provider == Provider::Ollama;
    let key = if local { String::new() } else { config.api_key };
    let model = Model::new(
        provider,
        key,
        local.then_some(config.local_model.base_url.as_str()),
        config.chat_model,
        request.max_tokens,
        90,
    )?;
    let mut results = Vec::new();
    for c in cases {
        let input = Message {
            role: "user",
            content: c.prompt.clone(),
        };
        match model.chat(SYSTEM, &[input], 0.0, |_| Ok(())).await {
            Ok(answer) => {
                let failures = c.failures(&answer.text);
                results.push(json!({"id":c.id,"passed":failures.is_empty(),"failures":failures,"answer":answer}));
            }
            Err(error) => {
                results.push(json!({"id":c.id,"passed":false,"error":error}));
                break;
            }
        }
    }
    Ok(json!(results))
}
