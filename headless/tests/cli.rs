use neocoder_headless::{SMOKE, suite};
use serde_json::Value;
use std::{
    io::{Read, Write},
    net::TcpListener,
    process::{Command, Output, Stdio},
    thread,
    time::Duration,
};
fn call(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_neocoder-headless"))
        .env_remove("NEOCODER_API_KEY")
        .env_remove("NEOCODER_ENDPOINT_KEY")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if !input.is_empty() {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}
fn events(output: &Output) -> Vec<Value> {
    let text = std::str::from_utf8(&output.stdout).unwrap();
    assert!(text.ends_with('\n'));
    text.lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
fn server(status: u16, responses: Vec<&'static str>) -> String {
    capture(status, responses).0
}
fn capture(
    status: u16,
    responses: Vec<&'static str>,
) -> (String, std::sync::mpsc::Receiver<Value>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    thread::spawn(move || {
        for response in responses {
            let (mut conn, _) = server.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut req = Vec::new();
            loop {
                let mut buf = [0; 4096];
                let n = conn.read(&mut buf).unwrap();
                assert!(n > 0);
                req.extend_from_slice(&buf[..n]);
                if let Some(end) = req.windows(4).position(|s| s == b"\r\n\r\n") {
                    let len = String::from_utf8_lossy(&req[..end])
                        .to_lowercase()
                        .lines()
                        .find_map(|s| s.strip_prefix("content-length: ")?.parse::<usize>().ok())
                        .unwrap();
                    if req.len() >= end + 4 + len {
                        let _ =
                            tx.send(serde_json::from_slice(&req[end + 4..end + 4 + len]).unwrap());
                        break;
                    }
                }
            }
            write!(
                conn,
                "HTTP/1.1 {status} Response\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            )
            .unwrap();
            let cut = response.find('界').map(|i| i + 1).unwrap_or(0);
            conn.write_all(&response.as_bytes()[..cut]).unwrap();
            if cut > 0 {
                thread::sleep(Duration::from_millis(30));
            }
            conn.write_all(&response.as_bytes()[cut..]).unwrap();
        }
    });
    (url, rx)
}
const SSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"世\"}}]}\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"界\\n\"}}]}\n\ndata: [DONE]\n";
#[test]
fn unicode_jsonl_and_text() {
    let url = server(200, vec![SSE, SSE]);
    let out = call(&["--jsonl", "--base-url", &url], "prompt\nline2");
    assert!(out.status.success(), "{out:?}");
    let data = events(&out);
    assert_eq!(
        data.iter()
            .map(|r| r["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["start", "delta", "delta", "result"]
    );
    assert_eq!(data[3]["answer"]["text"], "世界\n");
    let text = call(
        &["--prompt", "hello", "--base-url", &url, "--stream=false"],
        "",
    );
    assert_eq!(String::from_utf8(text.stdout).unwrap().trim(), "世界");
}
#[test]
fn live_requires_authorization_and_preflights_entire_suite() {
    assert!(suite(SMOKE, 2, 32, 63).is_err());
    assert!(suite(SMOKE, 1, 32, 64).is_err());
    assert!(suite(&format!("{SMOKE}{SMOKE}"), 4, 32, 128).is_err());
    assert!(suite("{\"id\":\"x\",\"prompt\":\"test\"}", 1, 32, 32).is_err());
    let out = call(&["--eval", "-", "--jsonl"], "");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(events(&out)[0]["type"], "error");
}
#[test]
fn ollama_evaluation_reports_mismatch() {
    let url = server(
        200,
        vec![
            "{\"message\":{\"content\":\"42\"},\"done\":true,\"eval_count\":1}",
            "{\"message\":{\"content\":\"def\"},\"done\":true}\n",
        ],
    );
    let result = call(
        &[
            "--provider",
            "ollama",
            "--base-url",
            &url,
            "--jsonl",
            "--eval",
            "-",
            "--live",
            "--max-tokens",
            "32",
            "--max-calls",
            "2",
            "--budget-tokens",
            "64",
        ],
        SMOKE,
    );
    assert_eq!(result.status.code(), Some(3), "{result:?}");
    let data = events(&result);
    assert_eq!(data[2]["answer"]["output_tokens"], 1);
    assert_eq!(data.last().unwrap()["passed"], 1);
}
#[test]
fn incomplete_streams_and_api_errors_fail_without_response_leak() {
    for (code, text) in [
        (
            200,
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n",
        ),
        (401, "secret-value"),
    ] {
        let url = server(code, vec![text]);
        let out = call(&["--prompt", "test", "--jsonl", "--base-url", &url], "");
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(events(&out).last().unwrap()["type"], "error");
        assert!(!format!("{out:?}").contains("secret-value"));
    }
}
#[test]
fn repl_and_anthropic() {
    let url = server(
        200,
        vec![
            "event: content_block_delta\ndata: {\"delta\":{\"text\":\"ok\"}}\n\ndata: {\"type\":\"message_stop\"}\n",
        ],
    );
    let out = call(
        &["--provider", "claude", "--base-url", &url],
        "hello\nhistory\nclear\nexit\n",
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("assistant: ok") && text.contains("history cleared"));
}

#[test]
fn stalled_response_has_a_deadline() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    // Leave the listener idle so a connected client receives no response.
    let out = call(
        &[
            "--prompt",
            "timeout",
            "--jsonl",
            "--timeout",
            "1",
            "--base-url",
            &url,
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(events(&out).last().unwrap()["type"], "error");
}

struct Project(tempfile::TempDir);
impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("repo")).unwrap();
        Self(dir)
    }
    fn path(&self, file: &str) -> std::path::PathBuf {
        self.0.path().join("repo").join(file)
    }
    fn agent(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_neocoder"))
            .args(args)
            .current_dir(self.path(""))
            .env("NEOCODER_HOME", self.0.path().join("state"))
            .env_remove("NEOCODER_API_KEY")
            .env("NEOCODER_ENDPOINT_KEY", "secret-test-key")
            .output()
            .unwrap()
    }
}

#[test]
fn anthropic_parallel_calls_and_grouped_results() {
    let p = Project::new();
    std::fs::write(p.path("example"), "first").unwrap();
    let (base, rx) = capture(
        200,
        vec![
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"x","name":"read_file","input":{}}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"ex"}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"ample\"}"}}
data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"y","name":"list_files","input":{"path":"."}}}
data: {"type":"message_stop"}
"#,
            r#"data: {"type":"content_block_delta","delta":{"text":"ok"}}
data: {"type":"message_stop"}
"#,
        ],
    );
    let out = p.agent(&[
        "exec",
        "read",
        "--provider",
        "anthropic",
        "--base-url",
        &base,
        "--model",
        "test",
        "--jsonl",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(events(&out).last().unwrap()["answer"], "ok");
    let a = rx.recv().unwrap();
    assert!(a["tools"][0]["input_schema"].is_object());
    let b = rx.recv().unwrap();
    assert_eq!(b["messages"][1]["content"][0]["input"]["path"], "example");
    let results = &b["messages"][2]["content"];
    assert_eq!(results[0]["content"], "first");
    assert_eq!(results[1]["tool_use_id"], "y");
    assert_eq!(results[1]["content"], "example");
}

#[test]
fn ollama_probe_round_trip() {
    let (base, rx) = capture(
        200,
        vec![
            r#"{"message":{"content":"","tool_calls":[{"function":{"name":"probe","arguments":{"value":17}}}]},"done":false}
{"message":{"content":""},"done":true}
"#,
            r#"{"message":{"content":"ACK-392"},"done":true}
"#,
        ],
    );
    let out = call(
        &[
            "probe",
            "--base-url",
            &base,
            "-p",
            "ollama",
            "-m",
            "local",
            "--json",
        ],
        "",
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(events(&out)[0]["tool_result"], true);
    rx.recv().unwrap();
    let b = rx.recv().unwrap();
    assert_eq!(
        b["messages"][2]["tool_calls"][0]["function"]["arguments"]["value"],
        17
    );
    assert_eq!(b["messages"][3]["tool_name"], "probe");
}

const CREATE: &str = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"create_file","arguments":"{\"path\":\"new.txt\","}}]}}]}
data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"content\":\"world\"}"}}]}}]}
data: [DONE]
"#;
#[test]
fn resume_after_step_limit_retains_tools_without_replaying_writes() {
    let p = Project::new();
    let (base, rx) = capture(200, vec![CREATE, SSE]);
    let out = p.agent(&[
        "exec",
        "save",
        "--provider",
        "custom",
        "--base-url",
        &base,
        "--max-steps",
        "1",
        "--sandbox",
        "workspace-write",
        "--jsonl",
    ]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let rows = events(&out);
    let id = rows[0]["id"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(p.path("new.txt")).unwrap(), "world");
    let checkpoint = p.0.path().join("state/sessions").join(format!("{id}.json"));
    assert!(
        !std::fs::read_to_string(checkpoint)
            .unwrap()
            .contains("secret-test-key")
    );
    std::fs::write(p.path("new.txt"), "edited manually").unwrap();
    assert!(!p.agent(&["resume", id]).status.success());
    assert!(
        !p.agent(&[
            "resume",
            id,
            "--sandbox",
            "workspace-write",
            "--model",
            "other"
        ])
        .status
        .success()
    );
    let out = p.agent(&["resume", "--last", "--sandbox", "workspace-write", "--json"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(events(&out)[0]["answer"], "世界\n");
    assert_eq!(events(&out)[0]["changed_files"][0], "new.txt");
    assert_eq!(
        std::fs::read_to_string(p.path("new.txt")).unwrap(),
        "edited manually"
    );
    rx.recv().unwrap();
    let b = rx.recv().unwrap();
    assert_eq!(b["messages"][3]["content"], "Saved");
    let replay = p.agent(&["resume", id, "--sandbox", "workspace-write", "--json"]);
    assert_eq!(events(&out), events(&replay));
}
#[test]
fn rejects_readonly_edits_and_incomplete_streams() {
    for (mode, sse) in [
        ("read-only", CREATE),
        (
            "workspace-write",
            CREATE.split("data: [DONE]").next().unwrap(),
        ),
    ] {
        let p = Project::new();
        let url = server(200, vec![sse]);
        let out = p.agent(&["exec", "x", "--base-url", &url, "--sandbox", mode, "--json"]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(!p.path("new.txt").exists());
    }
}
#[test]
fn schema_mismatch_retries_only_on_resume() {
    let p = Project::new();
    std::fs::write(p.path("schema.json"),r#"{"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}},"additionalProperties":false}"#).unwrap();
    let base = server(
        200,
        vec![
            SSE,
            r#"data: {"choices":[{"delta":{"content":"{\"ok\":true}"}}]}
data: [DONE]
"#,
        ],
    );
    let failed = p.agent(&[
        "exec",
        "test",
        "--base-url",
        &base,
        "--output-schema",
        "schema.json",
        "--json",
    ]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    assert!(
        events(&failed)[0]["message"]
            .as_str()
            .unwrap()
            .contains("schema")
    );
    let out = p.agent(&["resume", "--last", "--json"]);
    assert_eq!(events(&out)[0]["answer"]["ok"], true, "{out:?}");
}
#[test]
fn review_reads_real_tracked_diff_and_is_read_only() {
    let p = Project::new();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(p.path(""))
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-b", "main"]);
    std::fs::write(p.path("old.txt"), "before\n").unwrap();
    git(&["add", "old.txt"]);
    git(&[
        "-c",
        "user.email=test@example.org",
        "-c",
        "user.name=Test",
        "commit",
        "--no-gpg-sign",
        "-m",
        "init",
    ]);
    std::fs::write(p.path("old.txt"), "after\n").unwrap();
    let (base, rx) = capture(200, vec![SSE]);
    let out = p.agent(&["review", "--base", "main", "--base-url", &base, "--json"]);
    assert!(out.status.success(), "{out:?}");
    let body = rx.recv().unwrap();
    assert!(
        body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("+after")
    );
    assert!(!body["tools"].to_string().contains("edit_file"));
}

const EDIT: &str = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"edit_file","arguments":"{\"path\":\"file.txt\",\"old_text\":\"zero\",\"new_text\":\"one\"}"}}]}}]}
data: [DONE]
"#;
#[test]
fn rollback_preflight_preserves_external_changes_and_restores_originals() {
    let p = Project::new();
    std::fs::write(p.path("file.txt"), "zero").unwrap();
    let url = server(200, vec![CREATE, EDIT, SSE]);
    let out = p.agent(&[
        "exec",
        "edit",
        "--sandbox",
        "workspace-write",
        "--base-url",
        &url,
        "--json",
    ]);
    assert!(out.status.success(), "{out:?}");
    let args = [
        "rewind",
        "--last",
        "--sandbox",
        "workspace-write",
        "--json",
        "--apply",
    ];
    let preview = p.agent(&args[..5]);
    assert!(preview.status.success(), "{preview:?}");
    assert_eq!(events(&preview)[0]["files"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read_to_string(p.path("file.txt")).unwrap(), "one");
    std::fs::write(p.path("new.txt"), "manual").unwrap();
    assert!(!p.agent(&args).status.success());
    assert_eq!(std::fs::read_to_string(p.path("file.txt")).unwrap(), "one");
    std::fs::write(p.path("new.txt"), "world").unwrap();
    let done = p.agent(&args);
    assert!(done.status.success(), "{done:?}");
    assert!(!p.path("new.txt").exists());
    assert_eq!(std::fs::read_to_string(p.path("file.txt")).unwrap(), "zero");
    let resumed = p.agent(&["resume", "--last", "--sandbox", "workspace-write", "--json"]);
    assert_eq!(events(&resumed)[0]["rewound"], true);
}

#[test]
fn noninteractive_confirmation_is_denied_and_rules_survive_resume() {
    let p = Project::new();
    std::fs::write(
        p.path("hooks.json"),
        r#"[
      {"enabled":true,"event":"before","action":"confirm","tool":"create_file","message":"ask"},
      {"enabled":true,"event":"error","action":"notify","tool":"*","message":"check"}
    ]"#,
    )
    .unwrap();
    let url = server(200, vec![CREATE, CREATE, SSE]);
    let first = p.agent(&[
        "exec",
        "write",
        "--hooks",
        "hooks.json",
        "--sandbox",
        "workspace-write",
        "--base-url",
        &url,
        "--jsonl",
        "--max-steps",
        "1",
    ]);
    assert_eq!(first.status.code(), Some(1), "{first:?}");
    let resumed = p.agent(&[
        "resume",
        "--last",
        "--sandbox",
        "workspace-write",
        "--jsonl",
    ]);
    assert!(resumed.status.success(), "{resumed:?}");
    for out in [first, resumed] {
        let events = events(&out);
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "hook" && e["message"] == "check")
        );
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "tool_result" && e["ok"] == false)
        );
    }
    assert!(!p.path("new.txt").exists());
}

#[test]
fn rules_require_explicit_matching_report() {
    let p = Project::new();
    std::fs::write(p.path("AGENTS.md"), "approved convention").unwrap();
    let scan = p.agent(&["rules"]);
    assert!(scan.status.success(), "{scan:?}");
    std::fs::write(p.path("reviewed.json"), scan.stdout).unwrap();
    let (base, rx) = capture(200, vec![SSE, SSE]);
    for reviewed in [false, true] {
        let mut args = vec!["exec", "hello", "--base-url", &base];
        if reviewed {
            args.extend(["--rules", "reviewed.json"]);
        }
        let out = p.agent(&args);
        assert!(out.status.success(), "{out:?}");
        let req = rx.recv().unwrap();
        assert_eq!(
            req["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("approved convention"),
            reviewed
        );
    }
    std::fs::write(p.path("AGENTS.md"), "new convention").unwrap();
    let out = p.agent(&[
        "exec",
        "check",
        "--rules",
        "reviewed.json",
        "--base-url",
        &base,
    ]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("changed project rule"),
        "{out:?}"
    );
}

#[test]
fn paired_eval_shares_budgets_and_compares_each_case_in_order() {
    let (url, rx) = capture(
        200,
        vec![
            "{\"message\":{\"content\":\"42\"},\"done\":true}\n",
            "{\"message\":{\"content\":\"0\"},\"done\":true}\n",
            "{\"message\":{\"content\":\"def\"},\"done\":true}\n",
            "{\"message\":{\"content\":\"fn\"},\"done\":true}\n",
        ],
    );
    let evaluate = |limit: &str, budget: &str| {
        call(
            &[
                "--provider",
                "ollama",
                "--base-url",
                &url,
                "--model",
                "base",
                "--compare-model",
                "next",
                "--jsonl",
                "--eval",
                "-",
                "--live",
                "--max-tokens",
                "32",
                "--max-calls",
                limit,
                "--budget-tokens",
                budget,
            ],
            SMOKE,
        )
    };
    assert_eq!(evaluate("3", "128").status.code(), Some(2));
    assert_eq!(evaluate("4", "127").status.code(), Some(2));
    assert!(rx.try_recv().is_err());
    let run = evaluate("4", "128");
    assert_eq!(run.status.code(), Some(3), "{run:?}");
    for name in ["base", "next", "base", "next"] {
        assert_eq!(rx.recv().unwrap()["model"], name);
    }
    let rows = events(&run);
    let changes = rows
        .iter()
        .filter(|r| r["type"] == "comparison")
        .map(|r| r["change"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(changes, vec!["regressed", "improved"]);
    assert_eq!(rows.last().unwrap()["reserved_output_tokens"], 128);
}
