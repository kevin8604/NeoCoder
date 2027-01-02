//! MCP client: spawns a server process and communicates via stdio JSON-RPC 2.0.
//!
//! Uses a response-map pattern:
//!   1. Spawn server process with piped stdin/stdout
//!   2. Spawn a background reader task that reads stdout lines
//!   3. send_request writes to stdin, inserts a oneshot sender into a HashMap<id, sender>
//!   4. The reader task matches responses by id and sends them through the channel
//!   5. send_request awaits the oneshot receiver

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};

use super::{JsonRpcRequest, JsonRpcResponse, McpServerConfig, McpToolDef};

/// Connected MCP client wrapping a server child process.
pub struct McpClient {
    config_name: String,
    /// Stdin writer — wrapped in Mutex for sequential writes.
    stdin: Arc<Mutex<ChildStdin>>,
    /// Monotonic request ID counter.
    next_id: AtomicU64,
    /// Map of pending requests: id → oneshot sender.
    /// The background reader task sends responses through these channels.
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>>,
    /// Server process handle — killed on drop.
    _child: Child,
}

impl McpClient {
    /// Spawn the MCP server process and start the background reader task.
    pub async fn spawn(config: McpServerConfig) -> Result<Self, String> {
        let config_name = config.name.clone();

        let mut cmd = Command::new(&config.command);
        cmd.args(&config.args);
        if let Some(root) = &config.project {
            cmd.current_dir(root);
            for var in [
                "NEOCODER_API_KEY",
                "NEOCODER_ENDPOINT_KEY",
                "GITHUB_TOKEN",
                "GH_TOKEN",
                "GITLAB_TOKEN",
            ] {
                cmd.env_remove(var);
            }
        }
        cmd.stdin(std::process::Stdio::piped());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::inherit());
        cmd.kill_on_drop(true);

        for env_pair in &config.env {
            if let Some((key, value)) = env_pair.split_once('=') {
                cmd.env(key, value);
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn MCP server '{}': {}", config_name, e))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("MCP server '{}' has no stdin", config_name))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("MCP server '{}' has no stdout", config_name))?;

        let stdin = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        // Spawn background reader task
        let pending_clone = pending.clone();
        let config_name_clone = config_name.clone();
        tokio::spawn(async move {
            let reader = BufReader::new(stdout);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<JsonRpcResponse>(trimmed) {
                    Ok(resp) => {
                        if let Some(id) = resp.id {
                            let mut map = pending_clone.lock().await;
                            if let Some(sender) = map.remove(&id) {
                                let _ = sender.send(resp);
                            } else {
                                log::debug!(
                                    "[MCP] Response for unknown id={} from '{}'",
                                    id,
                                    config_name_clone
                                );
                            }
                        } else {
                            // Notification — silently consume
                            log::trace!("[MCP] Notification from '{}'", config_name_clone);
                        }
                    }
                    Err(e) => {
                        log::warn!(
                            "[MCP] Failed to parse response from '{}': {} (line: {})",
                            config_name_clone,
                            e,
                            trimmed.chars().take(200).collect::<String>()
                        );
                    }
                }
            }
            pending_clone.lock().await.clear();
            log::info!("[MCP] Server '{}' stdout closed", config_name_clone);
        });

        Ok(Self {
            config_name,
            stdin,
            next_id: AtomicU64::new(1),
            pending,
            _child: child,
        })
    }

    /// Perform the MCP initialize handshake.
    pub async fn initialize(&self) -> Result<(), String> {
        let params = serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {
                "name": "NeoCoder",
                "version": "0.1.0"
            }
        });

        let response = self.send_request("initialize", Some(params)).await?;

        if let Some(ref err) = response.error {
            return Err(format!(
                "MCP initialize failed for '{}': {}",
                self.config_name, err
            ));
        }

        log::info!(
            "[MCP] Server '{}' initialized: {:?}",
            self.config_name,
            response
                .result
                .as_ref()
                .and_then(|r| r.get("serverInfo").and_then(|i| i.get("name")))
        );

        // Send initialized notification (no id)
        self.send_notification("notifications/initialized", None)
            .await?;

        Ok(())
    }

    /// List all tools exposed by this MCP server.
    pub async fn list_tools(&self) -> Result<Vec<McpToolDef>, String> {
        let response = self.send_request("tools/list", None).await?;

        if let Some(ref err) = response.error {
            return Err(format!(
                "MCP tools/list failed for '{}': {}",
                self.config_name, err
            ));
        }

        let raw = response
            .result
            .as_ref()
            .and_then(|r| r.get("tools"))
            .ok_or("Missing MCP tool list")?;
        let tools: Vec<McpToolDef> =
            serde_json::from_value(raw.clone()).map_err(|_| "Invalid MCP tool list")?;
        log::info!(
            "[MCP] Server '{}' reports {} tools",
            self.config_name,
            tools.len()
        );
        Ok(tools)
    }

    /// Call a specific tool exposed by this MCP server.
    pub async fn call_tool(
        &self,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<String, String> {
        let params = serde_json::json!({
            "name": tool_name,
            "arguments": arguments,
        });

        let response = self.send_request("tools/call", Some(params)).await?;

        if let Some(ref err) = response.error {
            return Err(format!(
                "MCP tool '{}' call failed on '{}': {}",
                tool_name, self.config_name, err
            ));
        }

        let content = response
            .result
            .as_ref()
            .and_then(|r| r.get("content"))
            .and_then(|c| c.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        if item.get("type").and_then(|t| t.as_str()) == Some("text") {
                            item.get("text")
                                .and_then(|t| t.as_str())
                                .map(|s| s.to_string())
                        } else {
                            Some(format!(
                                "[{}]",
                                item.get("type")
                                    .and_then(|t| t.as_str())
                                    .unwrap_or("unknown")
                            ))
                        }
                    })
                    .collect::<Vec<String>>()
                    .join("\n")
            })
            .unwrap_or_else(|| "[MCP] Tool returned empty response".to_string());

        if response
            .result
            .as_ref()
            .is_some_and(|r| r["isError"] == true)
        {
            return Err(content);
        }
        Ok(content)
    }

    /// Send a JSON-RPC request and wait for the response via oneshot channel.
    async fn send_request(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<JsonRpcResponse, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);

        let request = JsonRpcRequest {
            jsonrpc: "2.0",
            id: Some(id),
            method: method.to_string(),
            params,
        };

        let request_json =
            serde_json::to_string(&request).map_err(|e| format!("MCP serialize: {}", e))?;

        // Create oneshot channel BEFORE writing to stdin (prevent race)
        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().await;
            map.insert(id, tx);
        }

        // Write request to stdin
        {
            let mut stdin = self.stdin.lock().await;
            stdin
                .write_all(request_json.as_bytes())
                .await
                .map_err(|e| format!("MCP write to '{}': {}", self.config_name, e))?;
            stdin
                .write_all(b"\n")
                .await
                .map_err(|e| format!("MCP write newline to '{}': {}", self.config_name, e))?;
            stdin
                .flush()
                .await
                .map_err(|e| format!("MCP flush '{}': {}", self.config_name, e))?;
        }

        // Wait for response with timeout
        match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_recv_err)) => {
                // Sender dropped — clean up our pending entry
                let mut map = self.pending.lock().await;
                map.remove(&id);
                Err(format!(
                    "MCP server '{}' closed connection during request '{}'",
                    self.config_name, method
                ))
            }
            Err(_timeout) => {
                // Clean up pending entry
                let mut map = self.pending.lock().await;
                map.remove(&id);
                Err(format!(
                    "MCP request '{}' to '{}' timed out after 30s",
                    method, self.config_name
                ))
            }
        }
    }

    /// Send a notification (no id, no response expected).
    async fn send_notification(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<(), String> {
        let request = JsonRpcRequest {
            jsonrpc: "2.0",
            id: None,
            method: method.to_string(),
            params,
        };

        let request_json =
            serde_json::to_string(&request).map_err(|e| format!("MCP serialize: {}", e))?;

        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(request_json.as_bytes())
            .await
            .map_err(|e| format!("MCP write: {}", e))?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|e| format!("MCP write newline: {}", e))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("MCP flush: {}", e))?;

        Ok(())
    }
}

// ── MCP Registry ────────────────────────────────────────────────────────────

fn canonical(project: Option<&str>) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(project?).ok().filter(|p| p.is_dir())
}
struct Connection {
    project: Option<std::path::PathBuf>,
    client: Arc<McpClient>,
    tools: HashMap<String, McpToolDef>,
    generation: uuid::Uuid,
}
fn visible(owner: Option<&std::path::Path>, request: Option<&std::path::Path>) -> bool {
    owner.is_none() || owner == request
}

/// The tool catalog and its connections change atomically. Never hold the
/// registry lock while waiting for a server to start or answer a request.
#[derive(Default)]
pub struct McpRegistry {
    servers: std::sync::Mutex<HashMap<String, Connection>>,
}
impl McpRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, Connection>> {
        self.servers.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub async fn connect(&self, mut config: McpServerConfig) -> Result<usize, String> {
        if !config.enabled {
            return Ok(0);
        }
        let name = config.name.clone();
        if name.trim().is_empty() || self.entries().contains_key(&name) {
            return Err("MCP 服务名为空或已连接".into());
        }
        let project = canonical(config.project.as_deref());
        if config.project.is_some() && project.is_none() {
            return Err("MCP 项目目录不可用".into());
        }
        let plugin_name = name.strip_prefix("plugin-").is_some_and(|tail| {
            let (digits, size) = tail
                .rsplit_once('-')
                .map(|(_, d)| (d, 8))
                .unwrap_or((tail, 12));
            digits.len() == size && digits.bytes().all(|d| d.is_ascii_hexdigit())
        });
        if plugin_name && project.is_none() {
            return Err("插件 MCP 需要从项目插件面板重新授权".into());
        }
        if let Some(path) = &project {
            config.project = Some(path.to_string_lossy().into_owned())
        }
        let client = McpClient::spawn(config).await?;
        client.initialize().await?;
        let mut tools = HashMap::new();
        for t in client.list_tools().await? {
            let key = format!("mcp_{name}__{}", t.name);
            if t.name.is_empty() || !t.input_schema.is_object() || tools.insert(key, t).is_some() {
                return Err("MCP 工具名称重复或参数定义无效".into());
            }
        }
        let n = tools.len();
        let mut servers = self.entries();
        if servers.contains_key(&name)
            || servers
                .values()
                .any(|s| s.tools.keys().any(|key| tools.contains_key(key)))
        {
            return Err("MCP 服务名称或工具名称冲突".into());
        }
        servers.insert(
            name,
            Connection {
                project,
                client: Arc::new(client),
                tools,
                generation: uuid::Uuid::new_v4(),
            },
        );
        Ok(n)
    }
    pub fn catalog(&self, project: Option<&str>) -> Vec<(String, McpToolDef, uuid::Uuid)> {
        let root = canonical(project);
        self.entries()
            .values()
            .filter(|s| visible(s.project.as_deref(), root.as_deref()))
            .flat_map(|s| {
                s.tools
                    .iter()
                    .map(move |(k, t)| (k.clone(), t.clone(), s.generation))
            })
            .collect()
    }
    pub async fn call_tool(
        &self,
        key: &str,
        args: serde_json::Value,
        project: Option<&str>,
        generation: uuid::Uuid,
    ) -> Result<String, String> {
        let root = canonical(project);
        let (client, tool) = self
            .entries()
            .values()
            .find(|s| s.generation == generation && visible(s.project.as_deref(), root.as_deref()))
            .and_then(|s| s.tools.get(key).map(|t| (s.client.clone(), t.name.clone())))
            .ok_or("MCP 工具不可用，连接或项目已改变")?;
        client.call_tool(&tool, args).await
    }
    pub async fn is_connected(&self, name: &str) -> bool {
        self.entries().contains_key(name)
    }
    pub async fn list_connected_servers(&self) -> Vec<String> {
        self.entries().keys().cloned().collect()
    }
    pub async fn tool_count_for_server(&self, name: &str) -> usize {
        self.entries().get(name).map_or(0, |s| s.tools.len())
    }
    pub async fn disconnect(&self, name: &str) -> Result<usize, String> {
        let connection = self
            .entries()
            .remove(name)
            .ok_or("MCP server not connected")?;
        Ok(connection.tools.len())
    }
}
#[cfg(test)]
mod scope_tests {
    use super::*;
    #[test]
    fn scoped_tools_require_same_project_and_parse_native_schema() {
        let a = std::path::Path::new("a");
        let b = std::path::Path::new("b");
        assert!(visible(None, Some(b)));
        assert!(visible(Some(a), Some(a)));
        assert!(!visible(Some(a), None));
        assert!(!visible(Some(a), Some(b)));
        let t: McpToolDef =
            serde_json::from_str(r#"{"name":"read","inputSchema":{"type":"object"}}"#).unwrap();
        assert_eq!(t.input_schema["type"], "object");
    }

    #[tokio::test]
    async fn stdio_plugin_is_scoped_and_old_handle_is_revoked() {
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let here = project.path().to_str();
        let there = other.path().to_str();
        let script = r#"
            require("node:readline").createInterface({input:process.stdin}).on("line",line=>{
                const req=JSON.parse(line);
                if(req.id===undefined)return;
                let result={};
                if(req.method==="tools/list")result={tools:[{name:"echo",inputSchema:{type:"object"}}]};
                if(req.method==="tools/call")result={content:[{type:"text",text:req.params.arguments.msg}]};
                console.log(JSON.stringify({jsonrpc:"2.0",id:req.id,result}));
            });
        "#;
        let cfg = McpServerConfig {
            name: "plugin-aabbcc001122".into(),
            project: here.map(String::from),
            command: "node".into(),
            args: vec!["-e".into(), script.into()],
            env: vec![],
            enabled: true,
        };
        let reg = McpRegistry::new();
        assert_eq!(reg.connect(cfg.clone()).await.unwrap(), 1);
        let (key, _, generation) = reg.catalog(here).pop().unwrap();
        assert!(reg.catalog(there).is_empty());
        assert!(reg.catalog(None).is_empty());
        let args = serde_json::json!({"msg":"hello"});
        assert!(
            reg.call_tool(&key, args.clone(), there, generation)
                .await
                .is_err()
        );
        assert_eq!(
            reg.call_tool(&key, args.clone(), here, generation)
                .await
                .unwrap(),
            "hello"
        );
        reg.disconnect(&cfg.name).await.unwrap();
        reg.connect(cfg).await.unwrap();
        assert!(reg.call_tool(&key, args, here, generation).await.is_err());
    }
}
