//! Preview owns its browser and temporary profile. No WebView, Tauri IPC,
//! user profile, arbitrary JavaScript or arbitrary protocol command is exposed.
use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    net::TcpStream,
    sync::Mutex,
    time::{sleep, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use uuid::Uuid;

#[derive(Default)]
pub struct PreviewState(Mutex<Option<Browser>>);

struct Browser {
    process: Child,
    _profile: tempfile::TempDir,
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    key: String,
    origin: String,
    reads: Vec<String>,
    seq: u64,
    events: Vec<Value>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn local_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "请输入完整的本地开发地址")?;
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.port(), Some(1024..=65535))
        || url.port() == Some(1420)
        || raw.len() > 2048
    {
        return Err("仅支持本地 HTTP 开发服务，需显式端口 ≥ 1024，排除应用端口 1420".into());
    }
    Ok(url)
}

fn executable() -> Result<PathBuf, String> {
    let mut paths = Vec::<PathBuf>::new();
    if cfg!(windows) {
        for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(key) {
                for exe in [
                    "Google/Chrome/Application/chrome.exe",
                    "Microsoft/Edge/Application/msedge.exe",
                ] {
                    paths.push(PathBuf::from(&base).join(exe));
                }
            }
        }
    } else {
        paths.extend(
            [
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                "/Applications/Chromium.app/Contents/MacOS/Chromium",
                "/usr/bin/chromium",
                "/usr/bin/chromium-browser",
                "/usr/bin/google-chrome",
                "/usr/bin/microsoft-edge",
                "/snap/bin/chromium",
            ]
            .map(PathBuf::from),
        );
    }
    paths
        .into_iter()
        .find(|p| p.is_file())
        .ok_or("未找到 Chrome、Edge 或 Chromium，请安装浏览器后重试".into())
}

fn clean_url(raw: &str) -> String {
    Url::parse(raw)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .map(|u| format!("{}{}", u.origin().ascii_serialization(), u.path()))
        .unwrap_or_default()
}

fn diagnostic(method: &str, p: &Value) -> Option<Value> {
    let first = &p["exceptionDetails"];
    let (kind, body, url) = match method {
        "Runtime.exceptionThrown" => (
            "异常",
            first["exception"]["description"]
                .as_str()
                .or(first["text"].as_str())?
                .to_string(),
            first["url"].as_str(),
        ),
        "Runtime.consoleAPICalled" => {
            let kind = match p["type"].as_str()? {
                "error" => "错误",
                "warning" => "警告",
                _ => "日志",
            };
            let text = p["args"]
                .as_array()?
                .iter()
                .take(6)
                .map(|v| {
                    v["value"]
                        .as_str()
                        .or(v["description"].as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| v["value"].to_string())
                })
                .collect::<Vec<_>>()
                .join(" ");
            (kind, text, p["stackTrace"]["callFrames"][0]["url"].as_str())
        }
        "Network.responseReceived" => {
            let r = &p["response"];
            let status = r["status"].as_f64()? as u16;
            if status < 400 {
                return None;
            }
            ("网络", format!("HTTP {status}"), r["url"].as_str())
        }
        "Network.loadingFailed" if p["canceled"] != true => {
            ("网络", p["errorText"].as_str()?.to_string(), None)
        }
        _ => return None,
    };
    Some(
        json!({"kind":kind,"text":body.chars().take(800).collect::<String>(),
        "url":clean_url(url.unwrap_or("")).chars().take(300).collect::<String>()}),
    )
}

impl Browser {
    async fn open(url: Url, width: u32, height: u32) -> Result<Self, String> {
        let profile = tempfile::Builder::new()
            .prefix("neocoder-preview-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        let mut process = Command::new(executable()?)
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
                "--disable-background-networking",
                "--disable-extensions",
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=0",
                "about:blank",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let result = timeout(Duration::from_secs(12), async {
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| e.to_string())?;
            loop {
                sleep(Duration::from_millis(120)).await;
                if process.try_wait().map_err(|e| e.to_string())?.is_some() {
                    return Err("浏览器已退出".to_string());
                }
                let Ok(file) = std::fs::read_to_string(profile.path().join("DevToolsActivePort"))
                else {
                    continue;
                };
                let Some(port) = file.lines().next().and_then(|s| s.parse::<u16>().ok()) else {
                    continue;
                };
                let Ok(r) = client
                    .get(format!("http://127.0.0.1:{port}/json/list"))
                    .send()
                    .await
                else {
                    continue;
                };
                let Ok(list) = r.json::<Vec<Value>>().await else {
                    continue;
                };
                let Some(id) = list
                    .iter()
                    .find(|v| v["type"] == "page" && v["url"] == "about:blank")
                    .and_then(|v| v["id"].as_str())
                    .filter(|id| id.chars().all(|c| c.is_ascii_hexdigit()))
                else {
                    continue;
                };
                let (ws, _) = connect_async(format!("ws://127.0.0.1:{port}/devtools/page/{id}"))
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(ws);
            }
        })
        .await
        .unwrap_or_else(|_| Err("启动预览浏览器超时".into()));
        let socket = match result {
            Ok(ws) => ws,
            Err(e) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(e);
            }
        };
        let mut b = Self {
            process,
            _profile: profile,
            socket,
            key: Uuid::new_v4().to_string(),
            origin: url.origin().ascii_serialization(),
            reads: Vec::new(),
            seq: 0,
            events: vec![],
        };
        for name in ["Page.enable", "Runtime.enable", "Network.enable"] {
            b.rpc(name, json!({})).await?;
        }
        b.rpc("Browser.setDownloadBehavior", json!({"behavior":"deny"}))
            .await?;
        b.rpc(
            "Fetch.enable",
            json!({"patterns":[{"resourceType":"Document","requestStage":"Request"}]}),
        )
        .await?;
        b.size(width, height).await?;
        b.rpc("Page.navigate", json!({"url":url.as_str()})).await?;
        Ok(b)
    }

    async fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.seq += 1;
        self.socket
            .send(Message::Text(
                json!({"id":self.seq,"method":method,"params":params}).to_string(),
            ))
            .await
            .map_err(|_| "浏览器连接已断开")?;
        Ok(self.seq)
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.send(method, params).await?;
        // Reload can acknowledge before Fetch pauses the next document.
        // Keep pumping the protocol until the new top-level DOM is usable.
        let mut reload_ack = false;
        let mut committed = false;
        let start = Instant::now();
        loop {
            let left = Duration::from_secs(8).saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err("预览请求超时".into());
            }
            let msg = timeout(left, self.socket.next())
                .await
                .map_err(|_| "预览请求超时")?
                .and_then(Result::ok)
                .ok_or("浏览器已关闭")?;
            let Message::Text(text) = msg else { continue };
            let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            if v["id"] == id {
                if v.get("error").is_some() {
                    return Err(format!("{method} 执行失败"));
                }
                if method != "Page.reload" {
                    if let Some(reason) = v["result"]["errorText"].as_str() {
                        return Err(format!("无法加载开发页面 · {reason}"));
                    }
                    return Ok(v["result"].clone());
                }
                reload_ack = true;
            }
            let event = v["method"].as_str().unwrap_or("");
            let p = &v["params"];
            if event == "Page.frameNavigated" && p["frame"].get("parentId").is_none() {
                committed = true;
            }
            if reload_ack && committed && event == "Page.domContentEventFired" {
                return Ok(Value::Null);
            }
            if event == "Fetch.requestPaused" {
                let req = &p["requestId"];
                let url = p["request"]["url"].as_str().unwrap_or("");
                if local_url(url).is_ok_and(|u| u.origin().ascii_serialization() == self.origin) {
                    self.send("Fetch.continueRequest", json!({"requestId":req}))
                        .await?;
                } else {
                    self.send(
                        "Fetch.failRequest",
                        json!({"requestId":req,"errorReason":"BlockedByClient"}),
                    )
                    .await?;
                }
            } else if event == "Page.javascriptDialogOpening" {
                self.send("Page.handleJavaScriptDialog", json!({"accept":false}))
                    .await?;
            } else if let Some(entry) = diagnostic(event, p)
                && self.events.len() < 100
            {
                self.events.push(entry);
            }
        }
    }

    async fn size(&mut self, w: u32, h: u32) -> Result<(), String> {
        self.rpc("Emulation.setDeviceMetricsOverride",json!({"width":w.clamp(320,1600),"height":h.clamp(360,1200),"deviceScaleFactor":1,"mobile":false})).await?;
        Ok(())
    }

    async fn act(&mut self, action: Action) -> Result<Value, String> {
        match action {
            Action::Snapshot { confirmed } => {
                let time = chrono::Local::now().format("%H:%M:%S");
                self.reads.insert(
                    0,
                    format!(
                        "{time} · {} · 页面摘要 · {}",
                        self.origin,
                        if confirmed { "授权读取" } else { "拒绝" }
                    ),
                );
                self.reads.truncate(20);
                if !confirmed {
                    return Err("请先授权读取页面摘要".into());
                }
                let res = self
                    .rpc(
                        "Runtime.evaluate",
                        json!({
                            "expression":include_str!("preview_snapshot.js"),
                            "returnByValue":true,
                            "timeout":1500
                        }),
                    )
                    .await?;
                return snapshot(&self.origin, &res["result"]["value"]);
            }
            Action::Frame => {
                let mut result = self
                    .rpc(
                        "Page.captureScreenshot",
                        json!({"format":"jpeg","quality":73,"captureBeyondViewport":false}),
                    )
                    .await?;
                return Ok(
                    json!({"image":result["data"].take(),"reads":self.reads,"events":std::mem::take(&mut self.events)}),
                );
            }
            Action::Resize { width, height } => self.size(width, height).await?,
            Action::Reload => {
                self.events.clear();
                self.rpc("Page.reload", json!({"ignoreCache":true})).await?;
            }
            Action::Pick { x, y } => {
                let expression = format!("({})({x},{y})", include_str!("preview_pick.js"));
                let res = self
                    .rpc(
                        "Runtime.evaluate",
                        json!({"expression":expression,"returnByValue":true}),
                    )
                    .await?;
                let picked = &res["result"]["value"];
                if !picked.is_object() || picked.to_string().len() > 5000 {
                    return Err("未找到可选元素".into());
                }
                return Ok(picked.clone());
            }
            Action::Click { x, y } => {
                for t in ["mousePressed", "mouseReleased"] {
                    self.rpc(
                        "Input.dispatchMouseEvent",
                        json!({"type":t,"button":"left","x":x,"y":y,"clickCount":1}),
                    )
                    .await?;
                }
            }
            Action::Scroll { x, y, delta } => {
                self.rpc("Input.dispatchMouseEvent",json!({"type":"mouseWheel","x":x,"y":y,"deltaX":0,"deltaY":delta.clamp(-800,800)})).await?;
            }
            Action::Text { text } if text.len() <= 2048 => {
                self.rpc("Input.insertText", json!({"text":text})).await?;
            }
            Action::Key { key }
                if matches!(
                    key.as_str(),
                    "Enter"
                        | "Tab"
                        | "Backspace"
                        | "Escape"
                        | "ArrowUp"
                        | "ArrowDown"
                        | "ArrowLeft"
                        | "ArrowRight"
                ) =>
            {
                for t in ["keyDown", "keyUp"] {
                    self.rpc(
                        "Input.dispatchKeyEvent",
                        json!({"type":t,"key":key,"code":key}),
                    )
                    .await?;
                }
            }
            _ => return Err("不支持的预览输入".into()),
        }
        Ok(Value::Null)
    }
}

fn snapshot(origin: &str, value: &Value) -> Result<Value, String> {
    if value["origin"].as_str() != Some(origin) || value.to_string().len() > 24000 {
        return Err("页面来源已变化或摘要过长".into());
    }
    let title = value["title"].as_str().ok_or("无法读取页面标题")?;
    let headings = value["headings"].as_array().ok_or("无法读取页面结构")?;
    if headings.len() > 20 || headings.iter().any(|h| !h.is_string()) {
        return Err("无效的页面结构".into());
    }
    Ok(json!({"origin": origin, "title": title, "headings": headings}))
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Action {
    Snapshot { confirmed: bool },
    Frame,
    Reload,
    Resize { width: u32, height: u32 },
    Pick { x: u16, y: u16 },
    Click { x: u16, y: u16 },
    Scroll { x: u16, y: u16, delta: i32 },
    Text { text: String },
    Key { key: String },
}

#[tauri::command]
pub async fn preview_open(
    state: tauri::State<'_, PreviewState>,
    url: String,
    width: u32,
    height: u32,
) -> Result<String, String> {
    let mut guard = state.0.lock().await;
    let browser = Browser::open(local_url(&url)?, width, height).await?;
    let key = browser.key.clone();
    *guard = Some(browser);
    Ok(key)
}

#[tauri::command]
pub async fn preview_action(
    state: tauri::State<'_, PreviewState>,
    key: String,
    action: Action,
) -> Result<Value, String> {
    let mut guard = state.0.lock().await;
    let browser = guard
        .as_mut()
        .filter(|b| b.key == key)
        .ok_or("预览已关闭")?;
    browser.act(action).await
}

#[tauri::command]
pub async fn preview_close(
    state: tauri::State<'_, PreviewState>,
    key: String,
) -> Result<(), String> {
    let mut guard = state.0.lock().await;
    if guard.as_ref().is_some_and(|b| b.key == key) {
        *guard = None
    }
    Ok(())
}

fn script(root: &std::path::Path) -> Result<String, String> {
    let manifest = root.join("package.json");
    if !manifest.is_file()
        || manifest.is_symlink()
        || manifest.metadata().map_err(|e| e.to_string())?.len() > 1024 * 1024
    {
        return Err("未发现 package.json，可连接已运行的开发服务".into());
    }
    let data: Value = serde_json::from_slice(&std::fs::read(manifest).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    ["dev", "start"]
        .into_iter()
        .find(|key| data["scripts"][key].is_string())
        .map(str::to_owned)
        .ok_or("未检测到 dev 或 start 脚本".into())
}

struct Server {
    key: String,
    child: Child,
    lines: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                if let Some(dir) = std::env::var_os("SystemRoot") {
                    let _ = Command::new(PathBuf::from(dir).join("System32/taskkill.exe"))
                        .args(["/T", "/F", "/PID", &self.child.id().to_string()])
                        .creation_flags(0x08000000)
                        .output();
                }
            }
            #[cfg(unix)]
            {
                let _ = Command::new("/bin/kill")
                    .args(["-TERM", "--", &format!("-{}", self.child.id())])
                    .output();
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[derive(Default)]
pub struct Servers(Mutex<Option<Server>>);

#[tauri::command]
pub async fn preview_server(
    app: tauri::AppHandle,
    servers: tauri::State<'_, Servers>,
    settings: tauri::State<'_, std::sync::Arc<tokio::sync::RwLock<crate::config::AppSettings>>>,
    session: String,
    project: String,
    action: String,
    key: Option<String>,
) -> Result<Value, String> {
    let mut slot = servers.0.lock().await;
    if action == "stop" || action == "logs" {
        let server = slot
            .as_mut()
            .filter(|s| Some(&s.key) == key.as_ref())
            .ok_or("开发服务已关闭")?;
        if action == "stop" {
            *slot = None;
            return Ok(Value::Null);
        }
        let exited = server
            .child
            .try_wait()
            .map_err(|e| e.to_string())?
            .is_some();
        let lines = server
            .lines
            .lock()
            .map_err(|_| "日志不可用")?
            .drain(..)
            .collect::<Vec<_>>();
        return Ok(json!({"exited":exited,"lines":lines}));
    }
    let path = super::worktree::bound_path(&app, &session, Some(project))
        .await?
        .ok_or("未选择项目")?;
    let root = PathBuf::from(&path)
        .canonicalize()
        .map_err(|_| "项目路径无效")?;
    let policy = crate::sandbox::SandboxChecker::new(settings.read().await.sandbox.clone(), None);
    policy.check_path(&root.join("package.json"), Some(&path), false)?;
    let name = script(&root)?;
    let cmd = format!("npm run {name}");
    policy.check_command(&cmd)?;
    if action == "detect" {
        return Ok(json!(cmd));
    }
    if action != "start" || key.as_deref() != Some(&cmd) {
        return Err("请确认最新启动命令".into());
    }
    if slot.is_some() {
        return Err("请先停止已启动的开发服务".into());
    }
    #[cfg(windows)]
    let mut child = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(
            PathBuf::from(std::env::var_os("SystemRoot").ok_or("缺少系统目录")?)
                .join("System32/cmd.exe"),
        );
        c.args(["/D", "/C", "npm", "run", &name])
            .creation_flags(0x08000000);
        c
    };
    #[cfg(unix)]
    let mut child = {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new("npm");
        c.args(["run", &name]).process_group(0);
        c
    };
    for k in [
        "NEOCODER_API_KEY",
        "NEOCODER_ENDPOINT_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "DEEPSEEK_API_KEY",
    ] {
        child.env_remove(k);
    }
    let mut child = child
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env("BROWSER", "none")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let lines = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let streams: [Box<dyn std::io::Read + Send>; 2] = [
        Box::new(child.stdout.take().unwrap()),
        Box::new(child.stderr.take().unwrap()),
    ];
    for mut pipe in streams {
        let sink = lines.clone();
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut list) = sink.lock() {
                    if list.len() >= 60 {
                        list.pop_front();
                    }
                    list.push_back(String::from_utf8_lossy(&buf[..n]).into_owned());
                }
            }
        });
    }
    let key = Uuid::new_v4().to_string();
    *slot = Some(Server {
        key: key.clone(),
        child,
        lines,
    });
    Ok(json!(key))
}

#[derive(serde::Deserialize)]
pub struct Hint {
    source: String,
    text: String,
    id: String,
    classes: Vec<String>,
}

fn locate(root: PathBuf, hint: Hint, policy: crate::sandbox::SandboxChecker) -> Vec<Value> {
    let mut hits = vec![];
    let mut queue = std::collections::VecDeque::from([root.clone()]);
    let mut budget: usize = 32 * 1024 * 1024;
    let mut count = 0;
    let raw = hint.source.replace('\\', "/");
    let mut parts = raw.rsplitn(3, ':');
    let last = parts.next().unwrap_or_default();
    let (hint_path, hint_line) = if let Ok(n) = last.parse::<usize>() {
        let prev = parts.next().unwrap_or_default();
        if let Ok(line) = prev.parse::<usize>() {
            (parts.next().unwrap_or_default(), line)
        } else {
            (raw.rsplit_once(':').map(|(file, _)| file).unwrap_or(""), n)
        }
    } else {
        (raw.as_str(), 0)
    };
    let hint_path = hint_path.trim_start_matches("./").trim_start_matches('/');
    while let Some(dir) = queue.pop_front() {
        let Ok(entries) = dir.read_dir() else {
            continue;
        };
        for entry in entries.flatten() {
            count += 1;
            if count > 20000 || budget == 0 {
                queue.clear();
                break;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "dist" | "vendor" | "build" | "coverage" | "out"
                )
            {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() || !path.canonicalize().is_ok_and(|p| p.starts_with(&root)) {
                continue;
            }
            if kind.is_dir() {
                queue.push_back(path);
                continue;
            }
            if !kind.is_file()
                || !matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some(
                        "html"
                            | "tsx"
                            | "jsx"
                            | "ts"
                            | "js"
                            | "vue"
                            | "svelte"
                            | "astro"
                            | "css"
                            | "scss"
                    )
                )
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() > 512 * 1024
                || policy.check_path(&path, root.to_str(), false).is_err()
                || policy.check_file_size(&path).is_err()
            {
                continue;
            }
            budget = budget.saturating_sub(meta.len() as usize);
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let same = !hint_path.is_empty()
                && (rel == hint_path
                    || hint_path.ends_with(&format!("/{rel}"))
                    || rel.ends_with(&format!("/{hint_path}")));
            let mut best = (0, 0, "");
            for (i, line) in text.lines().enumerate() {
                let mut score = 0;
                if same && i + 1 == hint_line {
                    score += 100
                }
                if !hint.id.is_empty() && line.contains(&hint.id) {
                    score += 6
                }
                if !hint.text.is_empty() && line.contains(&hint.text) {
                    score += 8
                }
                score += hint
                    .classes
                    .iter()
                    .take(4)
                    .filter(|c| c.len() >= 3 && line.contains(c.as_str()))
                    .count()
                    * 2;
                if score > best.0 {
                    best = (score, i + 1, line.trim())
                }
            }
            if best.0 > 0 {
                hits.push((best.0+if same{10}else{0},json!({"file":path,"relative":rel,"line":best.1,"preview":best.2.chars().take(120).collect::<String>()})));
            }
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    hits.into_iter().take(6).map(|(_, v)| v).collect()
}

#[tauri::command]
pub async fn preview_locate(
    app: tauri::AppHandle,
    session: String,
    project: String,
    hint: Hint,
    settings: tauri::State<'_, std::sync::Arc<tokio::sync::RwLock<crate::config::AppSettings>>>,
) -> Result<Vec<Value>, String> {
    let root = super::worktree::bound_path(&app, &session, Some(project))
        .await?
        .ok_or("未选择项目")?;
    let root = PathBuf::from(root).canonicalize().map_err(|_| "项目无效")?;
    let policy = crate::sandbox::SandboxChecker::new(settings.read().await.sandbox.clone(), None);
    tokio::task::spawn_blocking(move || locate(root, hint, policy))
        .await
        .map_err(|e| e.to_string())
}

pub fn shutdown(app: &tauri::AppHandle) {
    use tauri::Manager;
    tauri::async_runtime::block_on(async {
        if let Some(state) = app.try_state::<PreviewState>() {
            state.0.lock().await.take();
        }
        if let Some(state) = app.try_state::<Servers>() {
            state.0.lock().await.take();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_address_and_strip_query() {
        for u in [
            "http://localhost:5173",
            "http://127.0.0.1:3000/a",
            "http://[::1]:8000",
        ] {
            assert!(local_url(u).is_ok())
        }
        for u in [
            "https://example.org",
            "file:///a",
            "http://localhost:1420",
            "http://localhost.evil.test:3000",
            "http://u:p@127.0.0.1:3000",
            "http://localhost:80",
        ] {
            assert!(local_url(u).is_err())
        }
        assert_eq!(
            clean_url("http://localhost:3000/path?secret=token#user"),
            "http://localhost:3000/path"
        );
    }

    #[test]
    fn preview_source_and_server_defaults() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("package.json"),
            r#"{"scripts":{"start":"node server","dev":"vite"}}"#,
        )
        .unwrap();
        assert_eq!(script(d.path()).unwrap(), "dev");
        std::fs::write(
            d.path().join("Page.tsx"),
            "// Hello\n<button>Hello</button>",
        )
        .unwrap();
        std::fs::write(d.path().join(".env.ts"), "Hello").unwrap();
        let hits = locate(
            d.path().canonicalize().unwrap(),
            Hint {
                source: "Page.tsx:2:1".into(),
                text: "Hello".into(),
                id: String::new(),
                classes: vec![],
            },
            crate::sandbox::SandboxChecker::new(Default::default(), None),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["line"], 2);
    }

    #[test]
    fn snapshot_is_scoped_and_filters_fields() {
        let value = json!({"origin":"http://localhost:3000","title":"sample","headings":["H1"],"other":"secret"});
        assert!(snapshot("http://localhost:3001", &value).is_err());
        let data = snapshot("http://localhost:3000", &value).unwrap();
        assert!(data.get("other").is_none());
        assert_eq!(data["headings"][0], "H1");
    }

    #[tokio::test]
    #[ignore = "requires a locally installed Chromium and loopback"]
    async fn browser_smoke() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = local_url(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        let app=axum::Router::new().route("/",axum::routing::get(||async{
            axum::response::Html(r#"<button id="ok" style="width:150px;height:80px" onclick="this.innerText='Done'">Hello</button><h1>Summary</h1><form><h2>Hidden</h2></form><script>console.error('sample error');fetch('/missing')</script>"#)
        }));
        let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
        let mut b = Browser::open(url, 420, 680).await.unwrap();
        sleep(Duration::from_millis(600)).await;
        let frame = b.act(Action::Frame).await.unwrap();
        assert!(frame["image"].as_str().unwrap().len() > 100);
        assert!(frame["events"].to_string().contains("sample error"));
        assert!(frame["events"].to_string().contains("404"));
        assert!(b.act(Action::Snapshot { confirmed: false }).await.is_err());
        let data = b.act(Action::Snapshot { confirmed: true }).await.unwrap();
        assert_eq!(data["headings"], json!(["Summary"]));
        let picked = b.act(Action::Pick { x: 40, y: 25 }).await.unwrap();
        assert_eq!(picked["id"], "ok");
        b.act(Action::Click { x: 40, y: 25 }).await.unwrap();
        assert_eq!(
            b.act(Action::Pick { x: 40, y: 25 }).await.unwrap()["text"],
            "Done"
        );
        b.act(Action::Resize {
            width: 800,
            height: 600,
        })
        .await
        .unwrap();
        b.act(Action::Reload).await.unwrap();
        sleep(Duration::from_millis(500)).await;
        let again = b.act(Action::Frame).await.unwrap();
        assert!(again["events"].to_string().contains("sample error"));
        assert_eq!(
            b.act(Action::Pick { x: 40, y: 25 }).await.unwrap()["text"],
            "Hello"
        );
        let profile = b._profile.path().to_path_buf();
        drop(b);
        assert!(!profile.exists());
        task.abort();
    }
}
