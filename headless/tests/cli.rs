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
    url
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
