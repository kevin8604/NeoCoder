use super::*;

fn rows(value: &Value) -> Result<&Vec<Value>, String> {
    value.as_array().ok_or_else(|| "平台未返回运行列表".into())
}
fn check_pr(pr: &Value, sha: &str, base: &str) -> Result<(), String> {
    if pr["head"]["sha"] != sha
        || pr["base"]["ref"] != base
        || pr["state"] != "open"
        || pr["merged"] == true
        || pr["draft"] == true
    {
        return Err("PR 版本、目标或状态已变化，请刷新".into());
    }
    Ok(())
}
fn signed_log(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|h| {
            h.ends_with(".blob.core.windows.net")
                || h.ends_with(".actions.githubusercontent.com")
                || h.ends_with(".githubusercontent.com")
        })
}

impl ForgeApi {
    async fn log_tail(&self, path: &str) -> Result<Value, String> {
        let mut res = self
            .client
            .get(format!("{}{path}", self.root))
            .send()
            .await
            .map_err(|_| "读取日志失败")?;
        if self.provider == Provider::Github && res.status().is_redirection() {
            let url = res
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| Url::parse(s).ok())
                .filter(signed_log)
                .ok_or("日志下载地址不受支持")?;
            // Never forward repository credentials to signed storage URLs.
            res = Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(25))
                .build()
                .map_err(|_| "无法初始化日志下载")?
                .get(url)
                .send()
                .await
                .map_err(|_| "日志下载失败")?;
        }
        if !res.status().is_success() {
            return Err(format!("日志不可用，请检查有效期和权限 · {}", res.status()));
        }
        let mut data = Vec::new();
        let mut total = 0;
        while let Some(chunk) = res.chunk().await.map_err(|_| "日志下载中断")? {
            total += chunk.len();
            if total > 32 * 1024 * 1024 {
                return Err("日志超过 32 MB，请手动粘贴失败片段".into());
            }
            data.extend_from_slice(&chunk);
            if data.len() > 256000 {
                data.drain(..data.len() - 160000);
            }
        }
        Ok(
            json!({"text":String::from_utf8_lossy(&data[data.len().saturating_sub(160000)..]),"truncated":total>160000}),
        )
    }

    pub(super) async fn operations(&self, action: Action) -> Result<Value, String> {
        if self.provider == Provider::Gitee {
            return Err("该平台请通过远端页面操作".into());
        }
        let lab = self.provider == Provider::Gitlab;
        let sha = match &action {
            Action::Runs { sha }
            | Action::Jobs { sha, .. }
            | Action::Log { sha, .. }
            | Action::Retry { sha, .. }
            | Action::Merge { sha, .. } => sha,
            _ => return Err("未知操作".into()),
        };
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("无效的提交".into());
        }
        if let Action::Merge { number, base, .. } = &action {
            if !self.auth {
                return Err("请先配置远端凭据".into());
            }
            check_pr(&self.pr(*number).await?, sha, base)?;
            let path = if lab {
                format!("/merge_requests/{number}/merge")
            } else {
                format!("/pulls/{number}/merge")
            };
            let res = self
                .client
                .put(format!("{}{path}", self.root))
                .json(&json!({"sha":sha}))
                .send()
                .await
                .map_err(|_| "合并结果未知，请先刷新 PR")?;
            if !res.status().is_success() {
                return Err(format!(
                    "合并被拒绝，请核对保护规则、冲突和权限 · {}",
                    res.status()
                ));
            }
            let result: Value = res
                .json()
                .await
                .map_err(|_| "无法确认合并结果，请刷新 PR")?;
            if result["merged"] != true && result["state"] != "merged" {
                return Err("平台未确认合并，请刷新 PR".into());
            }
            return Ok(json!(true));
        }
        if matches!(action, Action::Runs { .. }) {
            let data = self
                .get(&if lab {
                    format!("/pipelines?sha={sha}&per_page=20")
                } else {
                    format!("/actions/runs?head_sha={sha}&per_page=20")
                })
                .await?;
            let runs = rows(if lab { &data } else { &data["workflow_runs"] })?;
            return Ok(Value::Array(runs.iter().filter(|v|v[if lab{"sha"}else{"head_sha"}]==*sha).map(|v|
                json!({"id":v["id"],"name":v["name"],"status":v["conclusion"].as_str().or(v["status"].as_str()),"time":v["created_at"]})).collect()));
        }
        let run = match action {
            Action::Retry { run, .. } | Action::Jobs { run, .. } | Action::Log { run, .. } => run,
            _ => unreachable!(),
        };
        let path = if lab {
            format!("/pipelines/{run}")
        } else {
            format!("/actions/runs/{run}")
        };
        let info = self.get(&path).await?;
        if info[if lab { "sha" } else { "head_sha" }] != *sha || info["id"] != run {
            return Err("运行版本不匹配".into());
        }
        if matches!(action, Action::Retry { .. }) {
            if !self.auth {
                return Err("请先配置远端凭据".into());
            }
            let endpoint = if lab { "retry" } else { "rerun-failed-jobs" };
            let res = self
                .client
                .post(format!("{}{path}/{endpoint}", self.root))
                .send()
                .await
                .map_err(|_| "请求结果未知，请刷新运行列表")?;
            return if res.status().is_success() {
                Ok(json!(true))
            } else {
                Err(format!("重跑请求被拒绝 · {}", res.status()))
            };
        }
        let data = self.get(&format!("{path}/jobs?per_page=100")).await?;
        let jobs = rows(if lab { &data } else { &data["jobs"] })?;
        if let Action::Log { job, .. } = action {
            if !jobs.iter().any(|v| v["id"] == job) {
                return Err("作业已变化，请刷新".into());
            }
            return self
                .log_tail(&if lab {
                    format!("/jobs/{job}/trace")
                } else {
                    format!("/actions/jobs/{job}/logs")
                })
                .await;
        }
        Ok(Value::Array(jobs.iter().map(|v|json!({"id":v["id"],"name":v["name"],"status":v["conclusion"].as_str().or(v["status"].as_str())})).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guard_redirect_and_merge() {
        assert!(signed_log(
            &Url::parse("https://log.blob.core.windows.net/a").unwrap()
        ));
        assert!(!signed_log(
            &Url::parse("https://log.blob.core.windows.net.example.com/a").unwrap()
        ));
        let pr = json!({"state":"open","head":{"sha":"a"},"base":{"ref":"main"}});
        assert!(check_pr(&pr, "a", "main").is_ok());
        assert!(check_pr(&pr, "b", "main").is_err());
        assert!(check_pr(&pr, "a", "dev").is_err());
    }
}
