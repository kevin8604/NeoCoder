//! Session-only account vault. Only public metadata and a device user code cross IPC.
use super::*;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex as SyncMutex},
    time::Instant,
};

#[derive(Clone, Serialize)]
struct Identity {
    id: String,
    host: String,
    provider: Provider,
    label: String,
    write: bool,
    oauth: bool,
}
#[derive(Clone)]
struct Account {
    info: Identity,
    token: String,
}
struct Flow {
    info: Identity,
    client: String,
    code: String,
    next: Instant,
    interval: u64,
    expires: Instant,
}
#[derive(Default)]
struct Vault {
    accounts: HashMap<String, Account>,
    active: HashMap<String, String>,
    pending: HashMap<String, Flow>,
    audit: Vec<String>,
}
static VAULT: LazyLock<SyncMutex<Vault>> = LazyLock::new(Default::default);
fn vault() -> std::sync::MutexGuard<'static, Vault> {
    VAULT.lock().unwrap_or_else(|p| p.into_inner())
}
impl Vault {
    fn record(&mut self, host: &str, event: &str) {
        self.audit.insert(
            0,
            format!(
                "{} · {} · {}",
                chrono::Local::now().format("%m-%d %H:%M"),
                host,
                event
            ),
        );
        self.audit.truncate(100);
    }
    fn view(&self) -> Value {
        json!({"items":self.accounts.values().map(|a|&a.info).collect::<Vec<_>>(),"active":self.active,"audit":self.audit})
    }
    fn add(&mut self, info: Identity, token: String) -> Result<Value, String> {
        if token.trim().is_empty() || token.len() > 8192 || token.chars().any(char::is_control) {
            return Err("令牌格式无效".into());
        }
        if self
            .accounts
            .values()
            .any(|a| a.info.host == info.host && a.info.provider != info.provider)
        {
            return Err("同一主机只能选择一种平台".into());
        }
        self.record(&info.host, &format!("添加并启用 {}", info.label));
        self.active.insert(info.host.clone(), info.id.clone());
        self.accounts
            .insert(info.id.clone(), Account { info, token });
        Ok(self.view())
    }
}
fn validate_host(host: &str, provider: Provider) -> Result<(), String> {
    let u = Url::parse(&format!("https://{host}")).map_err(|_| "主机格式错误")?;
    if host.is_empty()
        || u.origin().ascii_serialization() != format!("https://{host}")
        || host.contains(['@', '/', '\\', '?', '#'])
        || host.chars().any(char::is_whitespace)
    {
        return Err("请输入小写主机名，可带非默认 HTTPS 端口".into());
    }
    let expected = match u.host_str() {
        Some("github.com") => Provider::Github,
        Some("gitlab.com") => Provider::Gitlab,
        Some("gitee.com") => Provider::Gitee,
        _ if provider == Provider::Gitee => return Err("Gitee 仅支持公共站点".into()),
        _ => provider,
    };
    if expected != provider || (provider == Provider::Gitee && host != "gitee.com") {
        return Err("平台与主机不匹配".into());
    }
    Ok(())
}
pub(super) fn binding(host: &str) -> Option<(Provider, String)> {
    let v = vault();
    let id = v.active.get(host)?;
    Some((v.accounts.get(id)?.info.provider, id.clone()))
}
pub(super) fn check(remote: &Remote, write: bool, action: &str) -> Result<(), String> {
    let mut v = vault();
    if v.active.get(&remote.host) != remote.account.as_ref() {
        return Err("账号已切换，请刷新远端".into());
    }
    if let Some(account) = remote.account.as_ref().and_then(|id| v.accounts.get(id)) {
        let allowed = !write || account.info.write;
        let label = account.info.label.clone();
        v.record(
            &remote.host,
            &format!("{label} · {action}{}", if allowed { "" } else { " · 拒绝" }),
        );
        if !allowed {
            return Err("当前账号仅允许读取，已阻止写入".into());
        }
    } else {
        v.record(&remote.host, action);
    }
    Ok(())
}
fn api_root(host: &str, provider: Provider, slug: &str) -> String {
    match (host, provider) {
        ("github.com", _) | ("gitlab.com", _) | ("gitee.com", _) => provider.root(slug),
        (_, Provider::Github) => format!("https://{host}/api/v3/repos/{slug}"),
        _ => format!(
            "https://{host}/api/v4/projects/{}",
            urlencoding::encode(slug)
        ),
    }
}
pub(super) async fn api(remote: &Remote) -> Result<ForgeApi, String> {
    let provider = remote.provider.ok_or("平台未配置")?;
    let slug = remote.slug.as_deref().ok_or("无效仓库")?;
    if let Some(id) = &remote.account {
        let a = {
            let v = vault();
            if v.active.get(&remote.host) != Some(id) {
                return Err("账号已切换，请刷新".into());
            }
            v.accounts.get(id).cloned().ok_or("账号已移除")?
        };
        if a.info.host != remote.host || a.info.provider != provider {
            return Err("账号与远端主机不匹配".into());
        }
        return ForgeApi::with_token(
            provider,
            api_root(&remote.host, provider, slug),
            Some(a.token),
            a.info.oauth,
        );
    }
    if !matches!(
        remote.host.as_str(),
        "github.com" | "gitlab.com" | "gitee.com"
    ) {
        return Err("请配置私有主机账号".into());
    }
    ForgeApi::connect(provider, slug).await
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountAction {
    List,
    Select {
        id: String,
    },
    Forget {
        id: String,
    },
    Cancel {
        id: String,
    },
    Poll {
        id: String,
    },
    Add {
        host: String,
        provider: Provider,
        label: String,
        write: bool,
        token: Option<String>,
        client: Option<String>,
    },
}
async fn post(url: String, form: &[(&str, &str)]) -> Result<Value, String> {
    let response = Client::builder()
        .user_agent("NeoCoder")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "授权客户端初始化失败")?
        .post(url)
        .header("accept", "application/json")
        .form(form)
        .send()
        .await
        .map_err(|_| "授权连接失败，请核对主机及证书")?;
    response
        .json()
        .await
        .map_err(|_| "授权接口未返回 JSON，请检查设备授权是否启用".into())
}

#[tauri::command]
pub async fn repository_accounts(action: AccountAction) -> Result<Value, String> {
    let selecting = matches!(&action, AccountAction::Select { .. });
    match action {
        AccountAction::List => Ok(vault().view()),
        AccountAction::Select { id } | AccountAction::Forget { id } => {
            let mut v = vault();
            let info = v.accounts.get(&id).ok_or("账号不存在")?.info.clone();
            if selecting {
                v.active.insert(info.host.clone(), id);
                v.record(&info.host, &format!("切换至 {}", info.label));
            } else {
                v.accounts.remove(&id);
                if v.active.get(&info.host) == Some(&id) {
                    v.active.remove(&info.host);
                }
                v.record(&info.host, &format!("移除 {}", info.label));
            }
            Ok(v.view())
        }
        AccountAction::Cancel { id } => {
            vault().pending.remove(&id);
            Ok(Value::Null)
        }
        AccountAction::Add {
            host,
            provider,
            label,
            write,
            token,
            client,
        } => {
            validate_host(&host, provider)?;
            if label.trim().is_empty() || label.len() > 120 || label.chars().any(char::is_control) {
                return Err("请填写简短的账号备注".into());
            }
            let id = Uuid::new_v4().to_string();
            let info = Identity {
                id: id.clone(),
                host: host.clone(),
                provider,
                label,
                write,
                oauth: token.is_none(),
            };
            if let Some(t) = token {
                return vault().add(info, t);
            }
            let client = client
                .filter(|s| !s.is_empty())
                .ok_or("请输入 OAuth Client ID")?;
            let (endpoint, scope) = match provider {
                Provider::Github => ("login/device/code", "repo"),
                Provider::Gitlab => (
                    "oauth/authorize_device",
                    if write { "api" } else { "read_api" },
                ),
                Provider::Gitee => return Err("Gitee 仅支持令牌".into()),
            };
            let data = post(
                format!("https://{host}/{endpoint}"),
                &[("client_id", &client), ("scope", scope)],
            )
            .await?;
            let code = data["device_code"]
                .as_str()
                .ok_or("无法取得设备码，请确认 OAuth 应用已开启设备授权")?
                .to_owned();
            let user = data["user_code"].as_str().ok_or("未取得用户码")?;
            let url = data["verification_uri"]
                .as_str()
                .or(data["verification_url"].as_str())
                .ok_or("缺少授权地址")?;
            if Url::parse(url)
                .map_err(|_| "授权地址无效")?
                .origin()
                .ascii_serialization()
                != format!("https://{host}")
            {
                return Err("授权地址与主机不符".into());
            }
            let interval = data["interval"].as_u64().unwrap_or(5).clamp(5, 120);
            let now = Instant::now();
            let expires =
                now + Duration::from_secs(data["expires_in"].as_u64().unwrap_or(600).min(1800));
            let mut v = vault();
            v.pending.retain(|_, f| f.expires > now);
            v.pending.insert(
                id.clone(),
                Flow {
                    info,
                    client,
                    code,
                    next: now + Duration::from_secs(interval),
                    interval,
                    expires,
                },
            );
            Ok(json!({"id":id,"user":user,"url":url,"interval":interval}))
        }
        AccountAction::Poll { id } => {
            let (info, code, client) = {
                let mut v = vault();
                v.pending.retain(|_, f| f.expires > Instant::now());
                let f = v.pending.get_mut(&id).ok_or("授权已取消或过期")?;
                if Instant::now() < f.next {
                    return Ok(json!({"interval":f.interval}));
                }
                f.next = Instant::now() + Duration::from_secs(f.interval);
                (f.info.clone(), f.code.clone(), f.client.clone())
            };
            let endpoint = if info.provider == Provider::Github {
                "login/oauth/access_token"
            } else {
                "oauth/token"
            };
            let data = post(
                format!("https://{}/{endpoint}", info.host),
                &[
                    ("client_id", &client),
                    ("device_code", &code),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ],
            )
            .await?;
            let mut v = vault();
            let f = v.pending.get_mut(&id).ok_or("授权已取消")?;
            if let Some(token) = data["access_token"].as_str() {
                v.pending.remove(&id);
                return v.add(info, token.into());
            }
            match data["error"].as_str() {
                Some("authorization_pending") => Ok(json!({"interval":f.interval})),
                Some("slow_down") => {
                    f.interval += 5;
                    Ok(json!({"interval":f.interval}))
                }
                _ => {
                    v.pending.remove(&id);
                    Err("授权未完成，请重新申请".into())
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn switched_account_blocks_stale_remote_and_readonly_writes() {
        let host = "private.neocoder.invalid";
        let add = |label: &str, write| AccountAction::Add {
            host: host.into(),
            provider: Provider::Gitlab,
            label: label.into(),
            write,
            token: Some("example-value".into()),
            client: None,
        };
        let repo =
            || parse_remote("origin", "git@private.neocoder.invalid:group/repo.git").unwrap();
        assert!(repo().provider.is_none());
        let a = repository_accounts(add("read", false)).await.unwrap();
        assert!(!a.to_string().contains("example-value"));
        let first = repo();
        assert!(check(&first, false, "read").is_ok());
        assert!(check(&first, true, "write").is_err());
        assert_eq!(
            api(&first).await.unwrap().root,
            "https://private.neocoder.invalid/api/v4/projects/group%2Frepo"
        );
        repository_accounts(add("write", true)).await.unwrap();
        let second = repo();
        assert!(check(&first, false, "read").is_err());
        assert!(api(&first).await.is_err());
        assert!(check(&second, true, "write").is_ok());
        let id = first.account.clone().unwrap();
        repository_accounts(AccountAction::Select { id: id.clone() })
            .await
            .unwrap();
        assert!(check(&second, true, "write").is_err());
        repository_accounts(AccountAction::Forget { id })
            .await
            .unwrap();
        repository_accounts(AccountAction::Forget {
            id: second.account.unwrap(),
        })
        .await
        .unwrap();
        assert!(repo().provider.is_none());
    }
    #[test]
    fn isolation() {
        for h in [
            "host/path",
            "name@host",
            "host?token",
            "host#x",
            "gitlab.com",
        ] {
            assert!(validate_host(h, Provider::Github).is_err());
        }
        assert!(validate_host("git.example.org:8443", Provider::Gitlab).is_ok());
        assert_eq!(
            api_root("git.example.org", Provider::Gitlab, "org/x"),
            "https://git.example.org/api/v4/projects/org%2Fx"
        );
        let mut v = Vault::default();
        let info = Identity {
            id: "x".into(),
            host: "git.example.org".into(),
            provider: Provider::Gitlab,
            label: "user".into(),
            write: false,
            oauth: false,
        };
        assert!(!v
            .add(info, "sensitive-example".into())
            .unwrap()
            .to_string()
            .contains("sensitive-example"));
    }
}
