//! Remote actions use the selected checkout and its configured push destination.
pub mod accounts;
mod forge;
mod operations;
use super::*;
use reqwest::{Client, Url};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct Remote {
    host: String,
    account: Option<String>,
    name: String,
    destination: String,
    provider: Option<Provider>,
    slug: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Github,
    Gitlab,
    Gitee,
}

impl Provider {
    fn root(self, slug: &str) -> String {
        match self {
            Self::Github => format!("https://api.github.com/repos/{slug}"),
            Self::Gitlab => format!(
                "https://gitlab.com/api/v4/projects/{}",
                urlencoding::encode(slug)
            ),
            Self::Gitee => format!("https://gitee.com/api/v5/repos/{slug}"),
        }
    }
}

fn parse_remote(name: &str, raw: &str) -> Result<Remote, String> {
    if name.starts_with('-') || raw.lines().count() != 1 || raw.chars().any(char::is_control) {
        return Err("不支持多推送地址或无效远端".into());
    }
    let normalized = if let Some(s) = raw.strip_prefix("git@") {
        let (host, path) = s.split_once(':').ok_or("SSH 地址无效")?;
        format!("ssh://git@{host}/{path}")
    } else {
        raw.to_owned()
    };
    let u = Url::parse(&normalized).map_err(|_| "仅支持 HTTPS 或 SSH 远端")?;
    if !matches!(u.scheme(), "https" | "ssh")
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || (u.scheme() == "https" && !u.username().is_empty())
        || u.host_str().is_none()
    {
        return Err("请使用不含令牌的 HTTPS 或 SSH 远端地址".into());
    }
    let path = u.path().trim_matches('/');
    let slug = path.strip_suffix(".git").unwrap_or(path);
    let host = match u.port() {
        Some(port) if !(u.scheme() == "ssh" && port == 22) => {
            format!("{}:{port}", u.host_str().unwrap())
        }
        _ => u.host_str().unwrap().to_owned(),
    };
    let binding = accounts::binding(&host);
    let provider = binding
        .as_ref()
        .map(|b| b.0)
        .or_else(|| match host.as_str() {
            "github.com" => Some(Provider::Github),
            "gitlab.com" => Some(Provider::Gitlab),
            "gitee.com" => Some(Provider::Gitee),
            _ => None,
        });
    let slug = if provider.is_some()
        && slug.contains('/')
        && (provider == Some(Provider::Gitlab) || slug.split('/').count() == 2)
        && slug.split('/').all(|p| {
            !p.is_empty()
                && p != "."
                && p != ".."
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        }) {
        Some(slug.to_owned())
    } else {
        None
    };
    Ok(Remote {
        host,
        account: binding.map(|b| b.1),
        name: name.into(),
        destination: raw.into(),
        provider,
        slug,
    })
}

async fn remote(path: &Path, name: &str) -> Result<Remote, String> {
    if !git(path, &["remote"]).await?.lines().any(|s| s == name) || name.starts_with('-') {
        return Err("远端已变更，请刷新".into());
    }
    let url = git(path, &["remote", "get-url", "--push", "--all", name])
        .await
        .map_err(|_| "无法读取推送地址")?;
    parse_remote(name, &url)
}

#[tauri::command]
pub async fn task_remotes(
    app: tauri::AppHandle,
    session_id: String,
    project: String,
) -> Result<Value, String> {
    let r = repo(&app, &session_id, &project).await?;
    let mut list = Vec::new();
    let mut skipped = Vec::new();
    for name in git(&r.root, &["remote"]).await?.lines() {
        match remote(&r.root, name).await {
            Ok(item) => list.push(item),
            Err(e) => skipped.push(format!("{name} · {e}")),
        }
    }
    Ok(json!({"list":list,"skipped":skipped}))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Issue {
        number: String,
    },
    Push,
    Runs {
        sha: String,
    },
    Jobs {
        sha: String,
        run: u64,
    },
    Log {
        sha: String,
        run: u64,
        job: u64,
    },
    Retry {
        sha: String,
        run: u64,
    },
    Merge {
        number: u64,
        sha: String,
        base: String,
    },
    Overview,
    Checks,
    Create {
        base: String,
        title: String,
        body: String,
        draft: bool,
    },
    Inspect {
        number: u64,
    },
    Files {
        number: u64,
        sha: String,
        page: u32,
    },
    Review {
        number: u64,
        sha: String,
        event: String,
        body: String,
    },
}

#[derive(Deserialize)]
pub struct RequestRemote {
    remote: Remote,
    branch: String,
    commit: String,
    action: Action,
}

async fn validate_head(path: &Path, branch: &str, sha: &str) -> Result<(), String> {
    let dir = git_dir(path).await?;
    if branch.is_empty()
        || operation(&dir)
        || dir.join("MERGE_HEAD").exists()
        || git(path, &["branch", "--show-current"]).await? != branch
        || git(path, &["rev-parse", "--verify", "HEAD"]).await? != sha
    {
        return Err("当前分支或提交已变化，或 Git 操作未完成。请刷新本地变更后重试。".into());
    }
    Ok(())
}

async fn push(path: &Path, name: &str, branch: &str, sha: &str) -> Result<(), String> {
    validate_head(path, branch, sha).await?;
    let spec = format!("{sha}:refs/heads/{branch}");
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let output = timeout(
        Duration::from_secs(90),
        cmd.current_dir(path)
            .kill_on_drop(true)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "--",
                name,
                &spec,
            ])
            .output(),
    )
    .await
    .map_err(|_| "推送超时，请先检查远端状态")?
    .map_err(|_| "无法启动 Git")?;
    if output.status.success() {
        return Ok(());
    }
    let out = String::from_utf8_lossy(&output.stdout);
    if out.contains("rejected") {
        Err("远端拒绝推送，请检查分支保护或先同步远程提交。未强制推送。".into())
    } else {
        Err("推送失败，请检查 Git 凭据、网络、分支保护和远端写入权限。".into())
    }
}

fn validate_issue(provider: Provider, number: &str) -> Result<(), String> {
    let valid = match provider {
        Provider::Gitee => number.bytes().all(|b| b.is_ascii_alphanumeric()),
        _ => !number.starts_with('0') && number.bytes().all(|b| b.is_ascii_digit()),
    };
    if !valid || number.is_empty() || number.len() > 20 {
        return Err("请输入有效的 Issue 编号".into());
    }
    Ok(())
}

fn issue_summary(provider: Provider, number: &str, issue: &Value) -> Result<Value, String> {
    let (id, body) = match provider {
        Provider::Gitlab => ("iid", "description"),
        _ => ("number", "body"),
    };
    let actual = issue[id]
        .as_str()
        .map(str::to_owned)
        .or_else(|| issue[id].as_u64().map(|n| n.to_string()));
    if actual.as_deref() != Some(number) || !issue["pull_request"].is_null() {
        return Err("返回内容不是指定的 Issue".into());
    }
    let title = issue["title"].as_str().ok_or("缺少 Issue 标题")?;
    let clip = |text: &str, limit| text.chars().take(limit).collect::<String>();
    Ok(json!({
        "number": number, "title": clip(title, 300),
        "state": clip(issue["state"].as_str().unwrap_or_default(), 32),
        "body": clip(issue[body].as_str().unwrap_or_default(), 6000)
    }))
}

struct ForgeApi {
    provider: Provider,
    client: Client,
    root: String,
    auth: bool,
}

impl ForgeApi {
    async fn connect(provider: Provider, slug: &str) -> Result<Self, String> {
        let keys: &[&str] = match provider {
            Provider::Github => &["GH_TOKEN", "GITHUB_TOKEN"],
            Provider::Gitlab => &["GITLAB_TOKEN"],
            Provider::Gitee => &["GITEE_TOKEN"],
        };
        let mut token = keys
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|s| !s.trim().is_empty()));
        if provider == Provider::Github && token.is_none() {
            let mut cmd = Command::new("gh");
            #[cfg(windows)]
            cmd.creation_flags(0x08000000);
            if let Ok(Ok(out)) = timeout(
                Duration::from_secs(6),
                cmd.kill_on_drop(true)
                    .args(["auth", "token", "--hostname", "github.com"])
                    .env("GH_PROMPT_DISABLED", "1")
                    .output(),
            )
            .await
            {
                if out.status.success() {
                    token = String::from_utf8(out.stdout).ok();
                }
            }
        }
        Self::with_token(provider, provider.root(slug), token, false)
    }
    fn with_token(
        provider: Provider,
        root: String,
        token: Option<String>,
        oauth: bool,
    ) -> Result<Self, String> {
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(t) = &token {
            let (key, credential) = if provider == Provider::Gitlab && !oauth {
                (
                    reqwest::header::HeaderName::from_static("private-token"),
                    t.trim().to_string(),
                )
            } else {
                (
                    reqwest::header::AUTHORIZATION,
                    format!("Bearer {}", t.trim()),
                )
            };
            let mut value = reqwest::header::HeaderValue::from_str(&credential)
                .map_err(|_| "远端凭据格式无效")?;
            value.set_sensitive(true);
            headers.insert(key, value);
        }
        let client = Client::builder()
            .default_headers(headers)
            .user_agent("NeoCoder")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|_| "无法初始化 远端客户端")?;
        Ok(Self {
            client,
            provider,
            root,
            auth: token.is_some(),
        })
    }

    async fn call(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        let url = format!("{}{path}", self.root);
        let request = match body {
            Some(data) if self.auth => self.client.post(url).json(&data),
            Some(_) => return Err("请先配置对应平台凭据并重启应用".into()),
            None => self.client.get(url),
        };
        let response = request
            .send()
            .await
            .map_err(|_| "远端连接失败或超时，请刷新状态后再试")?;
        let status = response.status();
        if !status.is_success() {
            let msg = match status.as_u16() {
                401 => "登录已失效，请重新授权",
                403 | 429 => "权限不足或超过 远端请求配额",
                404 => "未找到仓库、分支或 PR，请检查登录及访问权限",
                422 => "提交被拒绝，请检查分支差异、重复 PR 或审查权限",
                _ => "远端请求失败，请刷新后核对状态",
            };
            return Err(format!("{:?} {status} · {msg}", self.provider));
        }
        if status.as_u16() == 204 || response.content_length() == Some(0) {
            return Ok(Value::Null);
        }
        response
            .json()
            .await
            .map_err(|_| "远端返回数据格式错误".into())
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        self.call(path, None).await
    }

    async fn pr(&self, number: u64) -> Result<Value, String> {
        let pr = match self.provider {
            Provider::Gitlab => forge::mr(self.get(&format!("/merge_requests/{number}")).await?),
            _ => self.get(&format!("/pulls/{number}")).await?,
        };
        if pr["number"] != number
            || pr["head"]["sha"]
                .as_str()
                .is_none_or(|s| s.len() != 40 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("无效的 PR 响应".into());
        }
        Ok(pr)
    }

    async fn overview(&self, branch: &str, slug: &str) -> Result<Value, String> {
        if self.provider != Provider::Github {
            return self.other_overview(branch).await;
        }
        let owner = slug.split_once('/').ok_or("仓库名称错误")?.0;
        let query = Url::parse_with_params(
            "https://github.com",
            &[("head", format!("{owner}:{branch}"))],
        )
        .map_err(|_| "分支名称错误")?;
        let pulls = format!(
            "/pulls?state=open&per_page=100&{}",
            query.query().unwrap_or("")
        );
        let (info, items) = tokio::try_join!(self.get(""), self.get(&pulls))?;
        Ok(json!({"base":info["default_branch"],"items":items,"auth":self.auth}))
    }

    async fn create(
        &self,
        branch: &str,
        sha: &str,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<Value, String> {
        if title.trim().is_empty() || base.trim().is_empty() || base == branch {
            return Err("请填写标题并选择不同的目标分支".into());
        }
        if self.provider == Provider::Gitlab {
            let head = self
                .get(&format!(
                    "/repository/branches/{}",
                    urlencoding::encode(branch)
                ))
                .await?;
            if head["commit"]["id"] != sha {
                return Err("请先将当前提交推送到远端".into());
            }
            let title = if draft {
                format!("Draft: {title}")
            } else {
                title.to_string()
            };
            return self.call("/merge_requests",Some(json!({"source_branch":branch,"target_branch":base,"title":title,"description":body}))).await.map(forge::mr);
        }
        let mut url = Url::parse("https://github.com/branches").unwrap();
        url.path_segments_mut().unwrap().push(branch);
        let head = self.get(url.path()).await?;
        if head["commit"]["sha"] != sha
            && !(self.provider == Provider::Gitee && head["commit"]["id"] == sha)
        {
            return Err("远端分支与当前提交不同，请先核对推送结果".into());
        }
        self.call(
            "/pulls",
            Some(json!({"head":branch,"base":base,"title":title,"body":body,"draft":draft})),
        )
        .await
    }

    async fn checks(&self, sha: &str) -> Value {
        if self.provider != Provider::Github {
            return self.other_checks(sha).await;
        }
        let runs = format!("/commits/{sha}/check-runs?per_page=100");
        let status = format!("/commits/{sha}/status?per_page=100");
        let (checks, statuses) = tokio::join!(self.get(&runs), self.get(&status));
        let mut warnings = Vec::new();
        let mut part = |name: &str, result: Result<Value, String>| {
            result.unwrap_or_else(|e| {
                warnings.push(format!("{name} · {e}"));
                Value::Null
            })
        };
        let checks = part("检查运行", checks);
        let statuses = part("提交状态", statuses);
        json!({"checks":checks,"statuses":statuses,"warnings":warnings,"auth":self.auth})
    }

    async fn inspect(&self, number: u64) -> Result<Value, String> {
        let pr = self.pr(number).await?;
        let sha = pr["head"]["sha"].as_str().unwrap();
        if self.provider != Provider::Github {
            return self.other_inspect(number, pr).await;
        }
        let reviews = format!("/pulls/{number}/reviews?per_page=100");
        let comments = format!("/pulls/{number}/comments?per_page=100&sort=created&direction=desc");
        let (mut info, reviews, comments) =
            tokio::join!(self.checks(sha), self.get(&reviews), self.get(&comments));
        for (key, result) in [("reviews", reviews), ("comments", comments)] {
            match result {
                Ok(rows) => info[key] = rows,
                Err(e) => info["warnings"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(format!("{key} · {e}"))),
            }
        }
        info["pr"] = pr;
        Ok(info)
    }

    async fn review(
        &self,
        number: u64,
        sha: &str,
        event: &str,
        body: &str,
    ) -> Result<Value, String> {
        if !matches!(event, "COMMENT" | "APPROVE" | "REQUEST_CHANGES")
            || (body.trim().is_empty() && (event != "APPROVE" || self.provider == Provider::Github))
        {
            return Err("请选择审查类型并填写意见".into());
        }
        let pr = self.pr(number).await?;
        if pr["state"] != "open" || pr["head"]["sha"] != sha {
            return Err("PR 已关闭或有新提交，请重新审查".into());
        }
        if self.provider != Provider::Github {
            return self.other_review(number, sha, event, body).await;
        }
        self.call(
            &format!("/pulls/{number}/reviews"),
            Some(json!({"event":event,"commit_id":sha,"body":body})),
        )
        .await
    }

    async fn files(&self, number: u64, sha: &str, page: u32) -> Result<Value, String> {
        if !(1..=100).contains(&page) {
            return Err("无效页码".into());
        }
        let files = match self.provider {
            Provider::Gitlab => forge::diffs(
                self.get(&format!(
                    "/merge_requests/{number}/diffs?per_page=30&page={page}"
                ))
                .await?,
            )?,
            Provider::Gitee => self.get(&format!("/pulls/{number}/files")).await?,
            Provider::Github => {
                self.get(&format!("/pulls/{number}/files?per_page=30&page={page}"))
                    .await?
            }
        };
        if self.pr(number).await?["head"]["sha"] != sha {
            return Err("PR 已更新，请刷新后重新查看文件".into());
        }
        Ok(files)
    }
}

#[tauri::command]
pub async fn task_remote_action(
    app: tauri::AppHandle,
    activity: State<'_, Arc<RunningAgentSessions>>,
    session_id: String,
    project: String,
    request: RequestRemote,
) -> Result<Value, String> {
    let writing = matches!(
        &request.action,
        Action::Retry { .. }
            | Action::Merge { .. }
            | Action::Push
            | Action::Create { .. }
            | Action::Review { .. }
    );
    let _lock = if writing {
        Some(DELIVERY.lock().await)
    } else {
        None
    };
    let _guard = if writing {
        Some(activity.inner().begin_run(&session_id)?)
    } else {
        None
    };
    let r = repo(&app, &session_id, &project).await?;
    let path = &r.root;
    let dest = remote(path, &request.remote.name).await?;
    if dest != request.remote {
        return Err("远端配置已变化，请重新打开面板".into());
    }
    accounts::check(
        &dest,
        writing,
        match &request.action {
            Action::Push => "推送",
            Action::Merge { .. } => "合并",
            Action::Create { .. } => "创建 PR",
            Action::Review { .. } => "审查",
            Action::Retry { .. } => "重跑 CI",
            Action::Log { .. } => "读取日志",
            Action::Issue { .. } => "读取 Issue",
            _ => "读取仓库",
        },
    )?;
    let branch = &request.branch;
    let sha = &request.commit;
    if matches!(request.action, Action::Push) {
        push(path, &dest.name, branch, sha).await?;
        return Ok(json!({"pushed":sha}));
    }
    let slug = dest.slug.clone().ok_or("此远端不支持 PR 和 CI")?;
    let api = accounts::api(&dest).await?;
    match request.action {
        Action::Checks => {
            if git(path, &["rev-parse", "--verify", "HEAD"]).await? != *sha {
                return Err("当前提交已变化，请先刷新本地变更".into());
            }
            Ok(api.checks(sha).await)
        }
        Action::Issue { number } => {
            validate_issue(api.provider, &number)?;
            let issue = api.get(&format!("/issues/{number}")).await?;
            issue_summary(api.provider, &number, &issue)
        }
        Action::Overview => api.overview(branch, &slug).await,
        Action::Create {
            base,
            title,
            body,
            draft,
        } => {
            validate_head(path, branch, sha).await?;
            api.create(branch, sha, &base, &title, &body, draft).await
        }
        Action::Inspect { number } => api.inspect(number).await,
        Action::Files { number, sha, page } => api.files(number, &sha, page).await,
        Action::Review {
            number,
            sha,
            event,
            body,
        } => api.review(number, &sha, &event, &body).await,
        Action::Push => unreachable!(),
        action => api.operations(action).await,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn issue_connector_only_returns_selected_fields_and_checks_identity() {
        for (provider, number, issue) in [
            (Provider::Github, "3", json!({"number":3,"body":"text"})),
            (Provider::Gitlab, "3", json!({"iid":3,"description":"text"})),
            (
                Provider::Gitee,
                "IA1",
                json!({"number":"IA1","body":"text"}),
            ),
        ] {
            let mut data = issue;
            data["title"] = json!("title");
            data["private"] = json!("hidden");
            assert!(validate_issue(provider, number).is_ok());
            assert!(validate_issue(provider, "../1").is_err());
            let result = issue_summary(provider, number, &data).unwrap();
            assert_eq!(result["body"], "text");
            assert!(result.get("private").is_none());
            assert!(issue_summary(provider, "9", &data).is_err());
            data["pull_request"] = json!({});
            assert!(issue_summary(provider, number, &data).is_err());
        }
    }

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn safe_destinations() {
        for url in [
            "git@github.com:org/repo.git",
            "https://github.com/org/repo",
            "ssh://git@github.com/org/repo.git",
        ] {
            assert_eq!(
                parse_remote("origin", url).unwrap().slug.as_deref(),
                Some("org/repo")
            );
        }
        assert!(
            parse_remote("origin", "https://github.com.bad.test/org/repo")
                .unwrap()
                .slug
                .is_none()
        );
        for url in [
            "https://token@github.com/org/repo",
            "https://github.com/org/repo?token=abc",
            "ext::foo",
            "https://git.test/a\nhttps://git.test/b",
        ] {
            assert!(parse_remote("origin", url).is_err());
        }
    }

    #[tokio::test]
    async fn push_only_confirmed_commit_to_bare_repo() {
        let (r, base) = super::super::tests::setup().await;
        let dest = base.join("bare.git");
        git(&base, &["init", "--bare", "bare.git"]).await.unwrap();
        git(
            &r.root,
            &["remote", "add", "origin", dest.to_str().unwrap()],
        )
        .await
        .unwrap();
        let sha = git(&r.root, &["rev-parse", "HEAD"]).await.unwrap();
        let name = git(&r.root, &["branch", "--show-current"]).await.unwrap();
        assert!(push(&r.root, "origin", &name, "abc").await.is_err());
        push(&r.root, "origin", &name, &sha).await.unwrap();
        assert_eq!(git(&dest, &["rev-parse", &name]).await.unwrap(), sha);
        assert_eq!(
            git(&dest, &["for-each-ref", "--format=%(refname)"])
                .await
                .unwrap(),
            format!("refs/heads/{name}")
        );
        git(&r.project, &["commit", "--allow-empty", "-m", "other"])
            .await
            .unwrap();
        git(
            &r.project,
            &["push", "origin", &format!("HEAD:refs/heads/{name}")],
        )
        .await
        .unwrap();
        assert!(push(&r.root, "origin", &name, &sha).await.is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn workflows_with_local_api() {
        for provider in [Provider::Github, Provider::Gitlab, Provider::Gitee] {
            workflow(provider).await;
        }
    }

    #[test]
    fn hosted_destinations_are_scoped() {
        let gitlab = parse_remote("upstream", "git@gitlab.com:org/team/repo.git").unwrap();
        assert_eq!(gitlab.provider, Some(Provider::Gitlab));
        assert_eq!(
            Provider::Gitlab.root(gitlab.slug.as_ref().unwrap()),
            "https://gitlab.com/api/v4/projects/org%2Fteam%2Frepo"
        );
        assert_eq!(
            parse_remote("origin", "https://gitee.com/org/repo.git")
                .unwrap()
                .provider,
            Some(Provider::Gitee)
        );
        assert!(
            parse_remote("origin", "https://gitee.com.bad.test/org/repo")
                .unwrap()
                .provider
                .is_none()
        );
    }

    async fn workflow(provider: Provider) {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = ForgeApi {
            provider,
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()
                .unwrap(),
            root: format!("http://{}", server.local_addr().unwrap()),
            auth: true,
        };
        let sha = "a".repeat(40);
        let test_sha = sha.clone();
        let mock = tokio::spawn(async move {
            let mut writes = Vec::new();
            loop {
                let (mut stream, _) = server.accept().await.unwrap();
                let mut buf = [0; 8192];
                let mut n = 0;
                loop {
                    let count = stream.read(&mut buf[n..]).await.unwrap();
                    assert!(count > 0);
                    n += count;
                    if let Some((headers, body)) = std::str::from_utf8(&buf[..n])
                        .unwrap()
                        .split_once("\r\n\r\n")
                    {
                        let length = headers
                            .to_lowercase()
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("content-length: ")
                                    .and_then(|v| v.parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if body.len() >= length {
                            break;
                        }
                    }
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let path = raw
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .split('?')
                    .next()
                    .unwrap();
                if raw.starts_with("POST ")
                    && !(path.ends_with("/retry") || path.ends_with("/rerun-failed-jobs"))
                {
                    writes.push(
                        serde_json::from_str::<Value>(raw.split_once("\r\n\r\n").unwrap().1)
                            .unwrap(),
                    );
                }
                let body = match path {
                    "/actions/runs"=>json!({"workflow_runs":[{"id":3,"head_sha":test_sha}]}),
                    "/pipelines"=>json!([{"id":3,"sha":test_sha}]),
                    "/actions/runs/3"|"/pipelines/3"=>json!({"id":3,"head_sha":test_sha,"sha":test_sha}),
                    "/actions/runs/3/jobs"=>json!({"jobs":[{"id":6,"name":"job"}]}),
                    "/pipelines/3/jobs"=>json!([{"id":6,"name":"job"}]),
                    "/actions/jobs/6/logs"|"/jobs/6/trace"=>json!("failing tests"),
                    "/actions/runs/3/rerun-failed-jobs"|"/pipelines/3/retry"=>{
                        assert!(raw.starts_with("POST "));
                        json!({})
                    },
                    "/pulls/7/merge"|"/merge_requests/7/merge"=>{
                        assert!(raw.starts_with("PUT "));
                        assert_eq!(serde_json::from_str::<Value>(raw.split_once("\r\n\r\n").unwrap().1).unwrap()["sha"],test_sha);
                        json!({"merged":true})
                    },
                    "/" => json!({"default_branch":"main"}),
                    "/repository/branches/feature%2Fone"=>json!({"commit":{"id":test_sha}}),
                    "/merge_requests" if raw.starts_with("POST ")=>json!({"iid":7}),
                    "/merge_requests/7"=>json!({"iid":7,"sha":test_sha,"state":"opened","changes_count":"1","target_branch":"main"}),
                    "/merge_requests/7/approvals"=>json!({"approved_by":[{"user":{"username":"demo"}}]}),
                    "/merge_requests/7/diffs"=>json!([{"new_path":"x.rs","diff":"+hi"}]),
                    _ if path.ends_with("/statuses")=>json!([{"name":"build","status":"failed"}]),
                    "/branches/feature%2Fone" => json!({"commit":{"sha":test_sha}}),
                    "/pulls" if raw.starts_with("POST ") => json!({"number":7}),
                    "/pulls/7" => json!({"assignees":[{"login":"demo","accept":true},{"login":"other","assignee":true,"accept":false}],"number":7,"head":{"sha":test_sha},"state":"open","base":{"ref":"main"}}),
                    "/pulls/7/files" => json!([{"filename":"x.rs","patch":"+hi"}]),
                    _ if path.ends_with("check-runs") => {
                        json!({"check_runs":[{"name":"build","conclusion":"failure"}]})
                    }
                    _ if path.ends_with("/status") => {
                        json!({"statuses":[{"context":"lint","state":"success"}]})
                    }
                    _ => json!([]),
                }
                .to_string();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                if writes.len() == 2 {
                    return writes;
                }
            }
        });
        assert_eq!(
            api.overview("feature/one", "org/repo").await.unwrap()["base"],
            "main"
        );
        assert!(api
            .create("feature/one", "stale", "main", "title", "", false)
            .await
            .is_err());
        assert_eq!(
            api.create("feature/one", &sha, "main", "title", "body", true)
                .await
                .unwrap()["number"],
            7
        );
        let info = api.inspect(7).await.unwrap();
        assert_eq!(info["checks"]["check_runs"][0]["name"], "build");
        if provider == Provider::Github {
            assert_eq!(
                api.checks(&sha).await["statuses"]["statuses"][0]["context"],
                "lint"
            );
            assert_eq!(info["statuses"]["statuses"][0]["state"], "success");
        } else {
            assert_eq!(info["reviews"].as_array().unwrap().len(), 1);
            assert_eq!(info["reviews"][0]["user"]["login"], "demo");
        }
        assert_eq!(api.files(7, &sha, 1).await.unwrap()[0]["patch"], "+hi");
        assert!(api.review(7, "stale", "APPROVE", "ok").await.is_err());
        if provider != Provider::Gitee {
            assert_eq!(
                api.operations(Action::Runs { sha: sha.clone() })
                    .await
                    .unwrap()[0]["id"],
                3
            );
            assert_eq!(
                api.operations(Action::Jobs {
                    sha: sha.clone(),
                    run: 3
                })
                .await
                .unwrap()[0]["name"],
                "job"
            );
            assert!(api
                .operations(Action::Log {
                    sha: sha.clone(),
                    run: 3,
                    job: 6
                })
                .await
                .unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("failing tests"));
            assert!(api
                .operations(Action::Log {
                    sha: sha.clone(),
                    run: 3,
                    job: 99
                })
                .await
                .is_err());
            assert!(api
                .operations(Action::Retry {
                    sha: "b".repeat(40),
                    run: 3
                })
                .await
                .is_err());
            api.operations(Action::Retry {
                sha: sha.clone(),
                run: 3,
            })
            .await
            .unwrap();
            assert!(api
                .operations(Action::Merge {
                    sha: sha.clone(),
                    number: 7,
                    base: "other".into()
                })
                .await
                .is_err());
            api.operations(Action::Merge {
                sha: sha.clone(),
                number: 7,
                base: "main".into(),
            })
            .await
            .unwrap();
        }
        api.review(7, &sha, "REQUEST_CHANGES", "fix").await.unwrap();
        let writes = mock.await.unwrap();
        if provider == Provider::Gitlab {
            assert_eq!(writes[0]["title"], "Draft: title");
        } else {
            assert_eq!(writes[0]["draft"], true);
        }
        if provider != Provider::Github {
            assert_eq!(writes[1]["body"], "[要求修改] fix");
            return;
        }
        assert_eq!(writes[1]["event"], "REQUEST_CHANGES");
        assert_eq!(writes[1]["commit_id"], sha);
    }
}

/// Only fetch the exact reviewed commit from the already selected, verified push URL.
pub(super) async fn repair_commit(
    path: &Path,
    expected: &Remote,
    number: u64,
    sha: &str,
) -> Result<(), String> {
    let dest = remote(path, &expected.name).await?;
    if dest != *expected {
        return Err("远端配置已变化，请重新审查".into());
    }
    accounts::check(&dest, false, "读取修复基线")?;
    let api = accounts::api(&dest).await?;
    if api.pr(number).await?["head"]["sha"] != sha {
        return Err("PR 已更新，请重新审查".into());
    }
    if git(path, &["cat-file", "-e", &format!("{sha}^{{commit}}")])
        .await
        .is_err()
    {
        let mut cmd = Command::new("git");
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let out = timeout(
            Duration::from_secs(90),
            cmd.current_dir(path)
                .kill_on_drop(true)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env("GIT_TERMINAL_PROMPT", "0")
                .args([
                    "fetch",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--no-recurse-submodules",
                    "--",
                    &dest.destination,
                    sha,
                ])
                .output(),
        )
        .await
        .map_err(|_| "获取审查提交超时")?
        .map_err(|_| "无法启动 Git")?;
        if !out.status.success() {
            return Err("无法取得该 PR 的准确提交，请检查 Git 读取权限或先在本地获取该提交".into());
        }
    }
    Ok(())
}
