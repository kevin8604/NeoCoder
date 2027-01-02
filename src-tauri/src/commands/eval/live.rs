//! Only explicit, bounded live eval. No calls from the mock suite or tuner.
use crate::config::AppSettings;
use neocoder_headless::{Message, Model, SYSTEM, batch_suite, evaluation_models};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tauri::State;
use tokio::sync::{RwLock, watch};

static RUN: Mutex<Option<(String, watch::Sender<bool>)>> = Mutex::new(None);
struct Active;
impl Active {
    fn start(id: String) -> Result<(Self, watch::Receiver<bool>), String> {
        let mut run = RUN.lock().map_err(|_| "评估状态不可用")?;
        if run.is_some() {
            return Err("已有真实模型评估正在运行".into());
        }
        let (tx, rx) = watch::channel(false);
        *run = Some((id, tx));
        Ok((Self, rx))
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        if let Ok(mut run) = RUN.lock() {
            *run = None;
        }
    }
}

#[tauri::command]
pub fn cancel_live_eval(run_id: String) -> Result<(), String> {
    let run = RUN.lock().map_err(|_| "评估状态不可用")?;
    let (_, tx) = run
        .as_ref()
        .filter(|(id, _)| !id.is_empty() && id == &run_id)
        .ok_or("未找到此评估")?;
    tx.send(true).map_err(|_| "评估已结束".into())
}

#[derive(serde::Deserialize)]
pub struct Request {
    confirmed: bool,
    provider: String,
    model: String,
    candidate: Option<String>,
    endpoint: Option<String>,
    run_id: Option<String>,
    fixtures: String,
    max_tokens: u32,
    max_calls: u32,
    budget: u32,
}

impl Request {
    fn models(&self, config: &AppSettings) -> Result<Vec<String>, String> {
        if !self.confirmed
            || self.max_calls > if self.candidate.is_some() { 20 } else { 10 }
            || self.max_tokens > 4096
            || self.budget > 81920
        {
            return Err("请确认评估，每个模型最多 10 条，每次最多 4096 输出 Token".into());
        }
        if json!(config.llm_provider) != self.provider
            || config.chat_model != self.model
            || config.chat_endpoint().0 != self.endpoint
        {
            return Err("模型或端点配置已改变，请重新确认".into());
        }
        evaluation_models(&self.model, self.candidate.as_deref())
    }
}
#[tauri::command]
pub async fn run_live_eval(
    settings: State<'_, Arc<RwLock<AppSettings>>>,
    request: Request,
) -> Result<Value, String> {
    let config = settings.read().await.clone();
    evaluate(&config, request).await
}

async fn evaluate(config: &AppSettings, request: Request) -> Result<Value, String> {
    let names = request.models(config)?;
    let cases = batch_suite(
        &request.fixtures,
        request.max_calls,
        request.max_tokens,
        request.budget,
        names.len(),
    )?;
    let (base, key) = config.chat_endpoint();
    let models = names
        .iter()
        .map(|name| {
            Model::new(
                config.llm_provider.engine_provider(),
                key.clone(),
                base.as_deref(),
                name.clone(),
                request.max_tokens,
                90,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (_guard, mut cancel) = Active::start(request.run_id.unwrap_or_default())?;
    let mut results = Vec::new();
    'cases: for c in cases {
        for (name, model) in names.iter().zip(&models) {
            let input = [Message {
                role: "user",
                content: c.prompt.clone(),
            }];
            let response = tokio::select! {
                biased;
                _=cancel.changed()=>{
                    results.push(json!({"model":name,"id":c.id,"passed":false,"error":"已取消"}));
                    break 'cases;
                }
                result=model.chat(SYSTEM,&input,0.0,|_|Ok(()))=>result
            };
            match response {
                Ok(answer) => {
                    let failures = c.failures(&answer.text);
                    results.push(json!({"model":name,"id":c.id,"passed":failures.is_empty(),"failures":failures,"answer":answer}));
                }
                Err(error) => {
                    results.push(json!({"model":name,"id":c.id,"passed":false,"error":error}));
                    break 'cases;
                }
            }
        }
    }
    Ok(json!(results))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn paired_budget_and_endpoint_are_checked_before_any_request() {
        let config = AppSettings::default();
        let mut request = Request {
            confirmed: true,
            provider: json!(config.llm_provider).as_str().unwrap().into(),
            endpoint: config.chat_endpoint().0,
            model: config.chat_model.clone(),
            candidate: Some("second".into()),
            run_id: None,
            fixtures: r#"{"id":"test","prompt":"abc","exact":"def"}"#.into(),
            max_calls: 2,
            max_tokens: 100,
            budget: 199,
        };
        assert_eq!(request.models(&config).unwrap().len(), 2);
        request.confirmed = false;
        assert!(request.models(&config).is_err());
        request.confirmed = true;
        request.endpoint = Some("different".into());
        assert!(request.models(&config).is_err());
        request.endpoint = config.chat_endpoint().0;
        assert!(
            evaluate(&config, request)
                .await
                .unwrap_err()
                .to_ascii_lowercase()
                .contains("budget")
        );
    }
    #[test]
    fn cancellation_is_scoped_and_releases_slot() {
        let (guard, rx) = Active::start("first".into()).unwrap();
        assert!(Active::start("second".into()).is_err());
        assert!(cancel_live_eval("second".into()).is_err());
        assert!(!*rx.borrow());
        cancel_live_eval("first".into()).unwrap();
        assert!(*rx.borrow());
        drop(guard);
        assert!(Active::start("second".into()).is_ok());
    }
}
