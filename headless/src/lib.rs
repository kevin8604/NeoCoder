//! Read-only, tool-free model calls shared by the standalone binary and desktop evals.
pub mod cli;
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
#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum Provider {
    #[value(name = "openai")]
    OpenAI,
    #[value(name = "deepseek")]
    DeepSeek,
    #[value(alias = "claude")]
    Anthropic,
    Ollama,
}
impl Provider {
    fn base(self) -> &'static str {
        match self {
            Self::OpenAI => "https://api.openai.com/v1",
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
        let mut req = self.client.post(self.url.clone());
        let mut body = json!({"messages":messages,"model":self.name,"stream":true});
        if self.provider == Provider::Anthropic {
            req = req
                .header("x-api-key", &self.key)
                .header("anthropic-version", "2023-06-01");
            body["system"] = json!(system);
        } else {
            body["messages"]
                .as_array_mut()
                .unwrap()
                .insert(0, json!({"role":"system","content":system}));
            if !self.key.is_empty() {
                req = req.bearer_auth(&self.key);
            }
        }
        if self.provider == Provider::Ollama {
            body["options"] = json!({"num_predict":self.max_tokens,"temperature":temperature});
        } else {
            body["max_tokens"] = json!(self.max_tokens);
            body["temperature"] = json!(temperature);
        }
        let mut res = req.json(&body).send().await.map_err(network)?;
        if !res.status().is_success() {
            return Err(format!("Model HTTP {}", res.status().as_u16()));
        }
        let mut stream = Stream::default();
        let mut pending = Vec::new();
        let mut total = 0;
        while let Some(chunk) = res.chunk().await.map_err(network)? {
            total += chunk.len();
            if total > 16 * 1024 * 1024 {
                return Err("Response limit exceeded".into());
            }
            for part in chunk.split_inclusive(|b| *b == b'\n') {
                pending.extend_from_slice(part);
                if pending.len() > 1024 * 1024 {
                    return Err("Frame limit exceeded".into());
                }
                if pending.last() == Some(&b'\n') {
                    stream.line(&pending, self.provider, start, &mut delta)?;
                    pending.clear();
                    if stream.done {
                        return stream.finish(start);
                    }
                }
            }
        }
        if !pending.is_empty() {
            stream.line(&pending, self.provider, start, &mut delta)?;
        }
        stream.finish(start)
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
#[derive(Default)]
struct Stream {
    text: String,
    first: Option<u128>,
    tokens: Option<u64>,
    done: bool,
    limited: bool,
}
impl Stream {
    fn line(
        &mut self,
        bytes: &[u8],
        provider: Provider,
        start: Instant,
        delta: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let line = std::str::from_utf8(bytes)
            .map_err(|_| "Invalid UTF-8 frame")?
            .trim();
        if line.is_empty() || line.starts_with(':') {
            return Ok(());
        }
        let data = if provider == Provider::Ollama {
            line
        } else {
            let Some(payload) = line.strip_prefix("data:") else {
                return Ok(());
            };
            payload.trim()
        };
        if provider != Provider::Ollama && data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let v: Value = serde_json::from_str(data).map_err(|_| "Invalid model stream")?;
        if !v["error"].is_null() || v["type"] == "error" {
            return Err("Model stream reported an error".into());
        }
        let (text, usage) = match provider {
            Provider::Ollama => {
                self.done = v["done"] == true;
                self.limited |= v["done_reason"] == "length";
                (&v["message"]["content"], &v["eval_count"])
            }
            Provider::Anthropic => {
                self.done = v["type"] == "message_stop";
                self.limited |= v["delta"]["stop_reason"] == "max_tokens";
                (&v["delta"]["text"], &v["usage"]["output_tokens"])
            }
            _ => {
                let choice = &v["choices"][0];
                self.limited |= choice["finish_reason"] == "length"
                    || choice["finish_reason"] == "content_filter";
                (
                    &choice["delta"]["content"],
                    &v["usage"]["completion_tokens"],
                )
            }
        };
        if let Some(n) = usage.as_u64() {
            self.tokens = Some(n);
        }
        if let Some(token) = text.as_str().filter(|s| !s.is_empty()) {
            if self.text.len() + token.len() > 1024 * 1024 {
                return Err("Answer limit exceeded".into());
            }
            self.first
                .get_or_insert_with(|| start.elapsed().as_millis());
            self.text.push_str(token);
            delta(token)?;
        }
        Ok(())
    }
    fn finish(self, start: Instant) -> Result<Answer, String> {
        if !self.done || self.text.trim().is_empty() {
            return Err("Empty or interrupted model stream".into());
        }
        if self.limited {
            return Err("Model output truncated".into());
        }
        Ok(Answer {
            text: self.text,
            elapsed_ms: start.elapsed().as_millis(),
            first_token_ms: self.first.unwrap_or_default(),
            output_tokens: self.tokens,
        })
    }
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
