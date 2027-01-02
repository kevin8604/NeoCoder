//! The internal transcript uses Chat Completions message and tool shapes.
//! Only the wire adapter knows about provider-specific blocks and stream events.
use super::*;
use std::collections::{BTreeMap, HashMap};

pub struct Request<'a> {
    pub system: &'a str,
    pub messages: &'a [Value],
    pub tools: &'a [Value],
    pub temperature: f32,
    pub stream: bool,
}

#[derive(Debug, Serialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}
#[derive(Default, Debug)]
pub struct Turn {
    pub text: String,
    pub calls: Vec<Call>,
    pub input_tokens: u64,
    pub output_tokens: Option<u64>,
    pub cached_tokens: u64,
}
impl Turn {
    pub fn assistant(&self) -> Value {
        let mut msg = json!({"role":"assistant","content":self.text});
        if !self.calls.is_empty() {
            msg["tool_calls"]=Value::Array(self.calls.iter().map(|c|
                json!({"type":"function","id":c.id,"function":{"name":c.name,"arguments":c.arguments.to_string()}})
            ).collect());
        }
        msg
    }
}

fn arguments(v: &Value) -> Result<Value, String> {
    let obj = match v.as_str() {
        Some(s) => serde_json::from_str(s).map_err(|_| "Invalid tool arguments")?,
        None => v.clone(),
    };
    if !obj.is_object() {
        return Err("Expected tool argument object".into());
    }
    Ok(obj)
}

fn convert(
    provider: Provider,
    messages: &[Value],
    system: &mut String,
) -> Result<Vec<Value>, String> {
    let mut out: Vec<Value> = vec![];
    let mut names = HashMap::new();
    let claude = provider == Provider::Anthropic;
    let mut results = false;
    for m in messages {
        if m["role"] == "system" && claude {
            system.push('\n');
            system.push_str(m["content"].as_str().unwrap_or_default());
            continue;
        }
        if !claude && provider != Provider::Ollama {
            out.push(m.clone());
            continue;
        }
        if m["role"] == "tool" {
            let id = m["tool_call_id"].as_str().ok_or("Missing call ID")?;
            let name = names.remove(id).ok_or("Unmatched tool result")?;
            if claude {
                let block = json!({"type":"tool_result","tool_use_id":id,"content":m["content"]});
                if results {
                    out.last_mut().unwrap()["content"]
                        .as_array_mut()
                        .unwrap()
                        .push(block);
                } else {
                    out.push(json!({"role":"user","content":[block]}));
                }
                results = true;
            } else {
                out.push(json!({"role":"tool","content":m["content"],"tool_name":name}));
            }
            continue;
        }
        results = false;
        let mut blocks = vec![];
        let mut text = m["content"].as_str().unwrap_or_default().to_owned();
        let mut images = vec![];
        for p in m["content"].as_array().into_iter().flatten() {
            if let Some(t) = p["text"].as_str() {
                text.push_str(t);
                continue;
            }
            let (mime, data) = p["image_url"]["url"]
                .as_str()
                .and_then(|s| s.strip_prefix("data:"))
                .and_then(|s| s.split_once(";base64,"))
                .ok_or("Expected inline image")?;
            if claude {
                blocks.push(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}))
            } else {
                images.push(data)
            }
        }
        if claude && !text.is_empty() {
            blocks.insert(0, json!({"type":"text","text":text}));
        }
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            let id = c["id"].as_str().ok_or("Missing call ID")?;
            let name = c["function"]["name"].as_str().ok_or("Missing tool name")?;
            names.insert(id, name);
            let args = arguments(&c["function"]["arguments"])?;
            blocks.push(if claude {
                json!({"type":"tool_use","id":id,"name":name,"input":args})
            } else {
                json!({"type":"function","function":{"name":name,"arguments":args}})
            });
        }
        if claude {
            if !blocks.is_empty() {
                out.push(json!({"role":m["role"],"content":blocks}));
            }
        } else {
            let mut msg = json!({"role":m["role"],"content":text});
            if !images.is_empty() {
                msg["images"] = json!(images)
            }
            if !blocks.is_empty() {
                msg["tool_calls"] = json!(blocks)
            }
            out.push(msg);
        }
    }
    Ok(out)
}

impl Model {
    fn payload(&self, r: &Request<'_>) -> Result<Value, String> {
        let mut system = r.system.to_owned();
        let mut messages = convert(self.provider, r.messages, &mut system)?;
        let mut body = json!({"model":self.name,"stream":r.stream});
        if self.provider == Provider::Anthropic {
            body["system"] = json!(system);
            if !r.tools.is_empty() {
                body["tools"]=Value::Array(r.tools.iter().map(|t|{
                    let f=&t["function"];
                    json!({"name":f["name"],"description":f["description"],"input_schema":f["parameters"]})
                }).collect());
            }
        } else {
            messages.insert(0, json!({"role":"system","content":system}));
            if !r.tools.is_empty() {
                body["tools"] = json!(r.tools);
            }
            if r.stream
                && !r.tools.is_empty()
                && matches!(self.provider, Provider::OpenAI | Provider::DeepSeek)
                && self.url.as_str().starts_with(self.provider.base())
            {
                body["stream_options"] = json!({"include_usage":true});
            }
        }
        body["messages"] = Value::Array(messages);
        if self.provider == Provider::Ollama {
            body["options"] = json!({"num_predict":self.max_tokens,"temperature":r.temperature});
        } else {
            body["max_tokens"] = json!(self.max_tokens);
            body["temperature"] = json!(r.temperature);
        }
        Ok(body)
    }

    pub async fn turn(
        &self,
        r: Request<'_>,
        mut delta: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<Turn, String> {
        let mut req = self.client.post(self.url.clone());
        if self.provider == Provider::Anthropic {
            req = req
                .header("x-api-key", &self.key)
                .header("anthropic-version", "2023-06-01");
        } else if !self.key.is_empty() {
            req = req.bearer_auth(&self.key);
        }
        let mut res = req.json(&self.payload(&r)?).send().await.map_err(network)?;
        if !res.status().is_success() {
            return Err(format!("Model HTTP {}", res.status().as_u16()));
        }
        let mut d = Decoder::default();
        let mut buf = Vec::new();
        let mut total = 0;
        while let Some(chunk) = res.chunk().await.map_err(network)? {
            total += chunk.len();
            if total > 16 * 1024 * 1024 {
                return Err("Response limit exceeded".into());
            }
            if !r.stream {
                buf.extend_from_slice(&chunk);
                continue;
            }
            for bytes in chunk.split_inclusive(|b| *b == b'\n') {
                buf.extend_from_slice(bytes);
                if buf.len() > 1024 * 1024 {
                    return Err("Frame limit exceeded".into());
                }
                if buf.last() == Some(&b'\n') {
                    d.frame(&buf, self.provider, true, &mut delta)?;
                    buf.clear();
                    if d.done {
                        return d.finish(r.tools);
                    }
                }
            }
        }
        if !buf.is_empty() {
            d.frame(&buf, self.provider, r.stream, &mut delta)?
        }
        d.finish(r.tools)
    }

    /// Confirm a specific call and its round trip. The probe never runs workspace tools.
    pub async fn probe(&self) -> Result<Value, String> {
        let tools = [
            json!({"type":"function","function":{"name":"probe","description":"Return a test code","parameters":{"type":"object","properties":{"value":{"type":"integer"}},"required":["value"]}}}),
        ];
        let history = vec![
            json!({"role":"user","content":"Call probe with value 17. After receiving the tool result repeat its code exactly."}),
        ];
        let mut profile = json!({"model":self.name,"stream":false,"tool_call":false,"tool_result":false,"text":false});
        let request = |messages| Request {
            system: "Model compatibility check",
            messages,
            tools: &tools,
            temperature: 0.,
            stream: true,
        };
        let turn = match self.turn(request(&history), |_| Ok(())).await {
            Ok(t) => t,
            Err(e) if e == "Model HTTP 400" || e == "Model HTTP 422" => {
                let t = self
                    .turn(
                        Request {
                            tools: &[],
                            ..request(&history)
                        },
                        |_| Ok(()),
                    )
                    .await?;
                profile["text"] = json!(!t.text.is_empty());
                profile["stream"] = json!(true);
                profile["warning"] = json!(e);
                return Ok(profile);
            }
            Err(e) => return Err(e),
        };
        profile["stream"] = json!(true);
        profile["text"] = json!(!turn.text.is_empty());
        if turn.calls.len() == 1
            && turn.calls[0].name == "probe"
            && turn.calls[0].arguments["value"] == 17
        {
            profile["tool_call"] = json!(true);
            let mut follow = history.clone();
            follow.push(turn.assistant());
            follow.push(json!({"role":"tool","tool_call_id":turn.calls[0].id,"content":"ACK-392"}));
            match self.turn(request(&follow), |_| Ok(())).await {
                Ok(t) => {
                    profile["text"] = json!(!t.text.is_empty());
                    profile["tool_result"] =
                        json!(t.calls.is_empty() && t.text.trim() == "ACK-392");
                }
                Err(e) => profile["warning"] = json!(e),
            }
        }
        Ok(profile)
    }
}

#[derive(Default)]
struct Fragment {
    id: String,
    name: String,
    args: String,
    object: Option<Value>,
}
#[derive(Default)]
struct Decoder {
    turn: Turn,
    fragments: BTreeMap<u64, Fragment>,
    done: bool,
}
impl Decoder {
    fn text(
        &mut self,
        v: &Value,
        delta: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(t) = v.as_str().filter(|t| !t.is_empty()) {
            if self.turn.text.len() + t.len() > 1024 * 1024 {
                return Err("Answer limit exceeded".into());
            }
            self.turn.text.push_str(t);
            delta(t)?;
        }
        Ok(())
    }
    fn block(
        &mut self,
        i: u64,
        b: &Value,
        delta: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        if b["type"] == "tool_use" {
            let f = Fragment {
                id: b["id"].as_str().unwrap_or_default().into(),
                name: b["name"].as_str().unwrap_or_default().into(),
                object: b.get("input").cloned(),
                ..Default::default()
            };
            if self.fragments.insert(i, f).is_some() {
                return Err("Duplicate tool block".into());
            }
        } else {
            self.text(&b["text"], delta)?
        }
        Ok(())
    }
    fn frame(
        &mut self,
        bytes: &[u8],
        p: Provider,
        stream: bool,
        delta: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let raw = std::str::from_utf8(bytes)
            .map_err(|_| "Invalid UTF-8 frame")?
            .trim();
        if raw.is_empty() {
            return Ok(());
        }
        let data = if stream && p != Provider::Ollama {
            let Some(data) = raw.strip_prefix("data:") else {
                return Ok(());
            };
            if data.trim() == "[DONE]" && p != Provider::Anthropic {
                self.done = true;
                return Ok(());
            }
            data.trim()
        } else {
            raw
        };
        let v: Value = serde_json::from_str(data).map_err(|_| "Invalid model stream")?;
        if !v["error"].is_null() || v["type"] == "error" {
            return Err("Model stream reported an error".into());
        }
        let choice = &v["choices"][0];
        let stop = match p {
            Provider::Anthropic => v["delta"]["stop_reason"]
                .as_str()
                .or(v["stop_reason"].as_str()),
            Provider::Ollama => v["done_reason"].as_str(),
            _ => choice["finish_reason"].as_str(),
        };
        if matches!(
            stop,
            Some("length" | "max_tokens" | "content_filter" | "model_context_window_exceeded")
        ) {
            return Err("Model output truncated".into());
        }
        self.done = !stream;
        let usage = &v["usage"];
        match p {
            Provider::Anthropic => {
                self.done |= v["type"] == "message_stop";
                for u in [&v["message"]["usage"], usage] {
                    if let Some(n) = u["input_tokens"].as_u64() {
                        self.turn.input_tokens = n
                    }
                    if let Some(n) = u["cache_read_input_tokens"].as_u64() {
                        self.turn.cached_tokens = n
                    }
                    if let Some(n) = u["output_tokens"].as_u64() {
                        self.turn.output_tokens = Some(n)
                    }
                }
                let i = v["index"].as_u64().unwrap_or_default();
                self.block(i, &v["content_block"], delta)?;
                for (idx, b) in v["content"].as_array().into_iter().flatten().enumerate() {
                    self.block(idx as u64, b, delta)?;
                }
                if let Some(s) = v["delta"]["partial_json"].as_str() {
                    self.fragments
                        .get_mut(&i)
                        .ok_or("Unexpected tool fragment")?
                        .args
                        .push_str(s);
                }
                self.text(&v["delta"]["text"], delta)?;
            }
            _ => {
                let ollama = p == Provider::Ollama;
                let msg = if ollama {
                    self.done = v["done"] == true;
                    if let Some(n) = v["prompt_eval_count"].as_u64() {
                        self.turn.input_tokens = n
                    }
                    self.turn.output_tokens = v["eval_count"].as_u64().or(self.turn.output_tokens);
                    &v["message"]
                } else {
                    if let Some(n) = usage["prompt_tokens"].as_u64() {
                        self.turn.input_tokens = n
                    }
                    self.turn.output_tokens = usage["completion_tokens"]
                        .as_u64()
                        .or(self.turn.output_tokens);
                    if let Some(n) = usage["prompt_tokens_details"]["cached_tokens"]
                        .as_u64()
                        .or(usage["prompt_cache_hit_tokens"].as_u64())
                    {
                        self.turn.cached_tokens = n
                    }
                    if stream {
                        &choice["delta"]
                    } else {
                        &choice["message"]
                    }
                };
                self.text(&msg["content"], delta)?;
                for (i, c) in msg["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let index = if ollama {
                        self.fragments.len() as u64
                    } else {
                        c["index"].as_u64().unwrap_or(i as u64)
                    };
                    let f = self.fragments.entry(index).or_default();
                    if ollama {
                        f.id = format!("call_{}", uuid::Uuid::new_v4().simple())
                    } else if let Some(id) = c["id"].as_str() {
                        f.id.push_str(id)
                    }
                    f.name
                        .push_str(c["function"]["name"].as_str().unwrap_or_default());
                    if let Some(a) = c["function"].get("arguments") {
                        if let Some(s) = a.as_str() {
                            f.args.push_str(s)
                        } else {
                            f.object = Some(a.clone())
                        }
                    }
                }
            }
        }
        if self.fragments.len() > 64 {
            return Err("Too many tool calls".into());
        }
        Ok(())
    }
    fn finish(mut self, tools: &[Value]) -> Result<Turn, String> {
        if !self.done || (self.turn.text.trim().is_empty() && self.fragments.is_empty()) {
            return Err("Empty or interrupted model stream".into());
        }
        let mut ids = HashSet::new();
        for f in self.fragments.into_values() {
            if f.id.is_empty()
                || f.id.len() > 256
                || !ids.insert(f.id.clone())
                || !tools.iter().any(|t| t["function"]["name"] == f.name)
            {
                return Err("Invalid tool ID or unadvertised tool".into());
            }
            let args = if f.args.is_empty() {
                f.object.unwrap_or_default()
            } else {
                Value::String(f.args)
            };
            self.turn.calls.push(Call {
                id: f.id,
                name: f.name,
                arguments: arguments(&args)?,
            });
        }
        Ok(self.turn)
    }
}
