//! Shared model and agent services with no desktop dependencies.
pub mod cli;
pub mod engine;
pub mod hooks;
pub mod rules;
pub mod runtime;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

pub const SYSTEM: &str =
    "You are NeoCoder, an AI coding assistant. Help users with programming tasks.";
pub const SMOKE: &str = include_str!("../fixtures/smoke.jsonl");
pub const MAX_INPUT: usize = 65536;
pub const MAX_BATCH: usize = 524288;
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[value(name = "openai")]
    OpenAI,
    Custom,
    #[value(name = "deepseek")]
    DeepSeek,
    #[value(alias = "claude")]
    Anthropic,
    Ollama,
}
impl Provider {
    fn base(self) -> &'static str {
        match self {
            Self::OpenAI | Self::Custom => "https://api.openai.com/v1",
            Self::DeepSeek => "https://api.deepseek.com/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
            Self::Ollama => "http://localhost:11434",
        }
    }
}
pub struct Model {
    client: Client,
    provider: Provider,
    key: String,
    url: Url,
    base_url: Option<String>,
    pub name: String,
    pub max_tokens: u32,
}
#[derive(Serialize, Clone)]
pub struct Message {
    pub role: &'static str,
    pub content: String,
}
#[derive(Serialize)]
pub struct Answer {
    pub text: String,
    pub elapsed_ms: u128,
    pub first_token_ms: u128,
    pub output_tokens: Option<u64>,
}
impl Model {
    pub fn new(
        provider: Provider,
        key: String,
        base: Option<&str>,
        name: String,
        max_tokens: u32,
        seconds: u64,
    ) -> Result<Self, String> {
        if name.trim().is_empty()
            || name.len() > 256
            || !(1..=16384).contains(&max_tokens)
            || !(1..=600).contains(&seconds)
        {
            return Err("Invalid model or limits".into());
        }
        if provider == Provider::Custom && base.is_none() {
            return Err("Custom provider requires --base-url".into());
        }
        let suffix = match provider {
            Provider::Anthropic => "messages",
            Provider::Ollama => "api/chat",
            _ => "chat/completions",
        };
        let url = Url::parse(&format!(
            "{}/{}",
            base.unwrap_or(provider.base()).trim_end_matches('/'),
            suffix
        ))
        .map_err(|_| "Invalid API URL")?;
        let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
        let local = host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !(url.scheme() == "https" || local && url.scheme() == "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(
                "Use HTTPS or loopback HTTP without embedded credentials, query or fragment".into(),
            );
        }
        if provider != Provider::Ollama && !local && key.trim().is_empty() {
            return Err(if base.is_some() {
                "Set NEOCODER_ENDPOINT_KEY or --api-key"
            } else {
                "Set NEOCODER_API_KEY or --api-key"
            }
            .into());
        }
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(seconds));
        if local {
            builder = builder.no_proxy();
        }
        let client = builder.build().map_err(|_| "HTTP client unavailable")?;
        Ok(Self {
            client,
            provider,
            key,
            url,
            base_url: base.map(String::from),
            name,
            max_tokens,
        })
    }
    pub async fn chat(
        &self,
        system: &str,
        messages: &[Message],
        temperature: f32,
        mut delta: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<Answer, String> {
        let start = Instant::now();
        let mut first = None;
        let history = messages.iter().map(|m| json!(m)).collect::<Vec<_>>();
        let turn = self
            .turn(
                engine::Request {
                    system,
                    messages: &history,
                    tools: &[],
                    temperature,
                    stream: true,
                },
                |s| {
                    first.get_or_insert_with(|| start.elapsed().as_millis());
                    delta(s)
                },
            )
            .await?;
        Ok(Answer {
            text: turn.text,
            elapsed_ms: start.elapsed().as_millis(),
            first_token_ms: first.unwrap_or_default(),
            output_tokens: turn.output_tokens,
        })
    }
}
fn network(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "Model timeout"
    } else {
        "Model transport error"
    }
    .to_string()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub prompt: String,
    exact: Option<String>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    forbidden: Vec<String>,
}
impl Case {
    pub fn failures(&self, text: &str) -> Vec<String> {
        let mut reasons = Vec::new();
        if self.exact.as_ref().is_some_and(|s| s.trim() != text.trim()) {
            reasons.push("exact".into());
        }
        for (i, s) in self.contains.iter().enumerate() {
            if !text.contains(s) {
                reasons.push(format!("contains[{i}]"));
            }
        }
        for (i, s) in self.forbidden.iter().enumerate() {
            if text.contains(s) {
                reasons.push(format!("forbidden[{i}]"));
            }
        }
        reasons
    }
}
/// Both call and token limits cover all models together, before the first request.
pub fn batch_suite(
    raw: &str,
    max_calls: u32,
    max_tokens: u32,
    budget: u32,
    models: usize,
) -> Result<Vec<Case>, String> {
    if !(1..=2).contains(&models) || max_calls > 100 || budget > 1_000_000 {
        return Err("Invalid suite size or budget".into());
    }
    suite(
        raw,
        max_calls / models as u32,
        max_tokens,
        budget / models as u32,
    )
}

pub fn evaluation_models(primary: &str, candidate: Option<&str>) -> Result<Vec<String>, String> {
    let mut names = vec![primary.to_owned()];
    if let Some(name) = candidate.map(str::trim) {
        if name.is_empty() || name == primary.trim() {
            return Err("Specify a different candidate model".into());
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

pub fn suite(raw: &str, max_calls: u32, max_tokens: u32, budget: u32) -> Result<Vec<Case>, String> {
    if raw.len() > MAX_BATCH
        || !(1..=100).contains(&max_calls)
        || !(1..=16384).contains(&max_tokens)
        || !(1..=1000000).contains(&budget)
    {
        return Err("Invalid suite size or budget".into());
    }
    let mut ids = HashSet::new();
    let mut cases = Vec::new();
    for (i, line) in raw.trim_start_matches('\u{feff}').lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let c: Case = serde_json::from_str(line)
            .map_err(|_| format!("Invalid JSONL case at line {}", i + 1))?;
        if c.id.trim().is_empty()
            || c.id.len() > 100
            || !ids.insert(c.id.clone())
            || c.prompt.trim().is_empty()
            || c.prompt.len() > MAX_INPUT
            || (c.exact.is_none() && c.contains.is_empty() && c.forbidden.is_empty())
            || c.exact
                .iter()
                .chain(&c.contains)
                .chain(&c.forbidden)
                .any(|s| s.trim().is_empty())
        {
            return Err(format!("Invalid or duplicate case at line {}", i + 1));
        }
        cases.push(c);
        if cases.len() > max_calls as usize || cases.len() as u32 * max_tokens > budget {
            return Err("Suite exceeds request or output token budget".into());
        }
    }
    if cases.is_empty() {
        return Err("Empty suite".into());
    }
    Ok(cases)
}
