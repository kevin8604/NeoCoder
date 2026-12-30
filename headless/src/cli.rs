use super::*;
use clap::Parser;
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(version, about = "NeoCoder • tool-free chat, CI and live evaluation")]
struct Cli {
    #[arg(short, long, default_value = "openai", value_enum, ignore_case = true)]
    provider: Provider,
    #[arg(short, long, default_value = "gpt-4o")]
    model: String,
    /// Prefer NEOCODER_API_KEY to avoid shell history
    #[arg(short, long)]
    api_key: Option<String>,
    #[arg(long)]
    base_url: Option<String>,
    #[arg(short,long,default_value=SYSTEM)]
    system: String,
    #[arg(long,default_value_t=true,action=clap::ArgAction::Set,num_args=0..=1,default_missing_value="true",require_equals=true)]
    stream: bool,
    /// Non-interactive. Read stdin if no prompt is given
    #[arg(long)]
    headless: bool,
    /// One request, without REPL state
    #[arg(long,conflicts_with_all=["stdin","eval"])]
    prompt: Option<String>,
    #[arg(long, conflicts_with = "eval")]
    stdin: bool,
    /// Emit one JSON event per line (implies headless)
    #[arg(long, alias = "stream-json")]
    jsonl: bool,
    /// Evaluate a JSONL suite, or '-' for stdin
    #[arg(long,requires_all=["live","budget_tokens","max_calls"])]
    eval: Option<PathBuf>,
    /// Authorize real model calls for evaluation
    #[arg(long, requires = "eval")]
    live: bool,
    #[arg(long, requires = "eval")]
    max_calls: Option<u32>,
    /// Maximum reserved output tokens for the entire suite
    #[arg(long, requires = "eval")]
    budget_tokens: Option<u32>,
    #[arg(long, default_value_t = 4096)]
    max_tokens: u32,
    #[arg(long, default_value_t = 180)]
    timeout: u64,
}
fn output(value: Value) -> Result<(), String> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")
        .and_then(|_| out.flush())
        .map_err(|_| "Output closed".into())
}
fn plain(s: &str) -> Result<(), String> {
    let mut out = io::stdout().lock();
    out.write_all(s.as_bytes())
        .and_then(|_| out.flush())
        .map_err(|_| "Output closed".into())
}
fn read(reader: impl Read, limit: usize) -> Result<String, String> {
    let mut text = String::new();
    reader
        .take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "Cannot read UTF-8 input")?;
    if text.len() > limit {
        return Err("Input too large".into());
    }
    Ok(text)
}
async fn repl(cli: &Cli, model: &Model) -> Result<(), String> {
    plain("NeoCoder CLI • help for commands, exit to quit\n")?;
    let mut history = Vec::<Message>::new();
    loop {
        plain("> ")?;
        let mut line = String::new();
        if io::stdin()
            .read_line(&mut line)
            .map_err(|_| "Input failed")?
            == 0
        {
            return Ok(());
        }
        let input = line.trim();
        match input.to_lowercase().as_str() {
            "" => continue,
            "exit" | "quit" | "q" => return Ok(()),
            "clear" => {
                history.clear();
                plain("Conversation history cleared.\n")?;
                continue;
            }
            "help" | "h" | "?" => {
                plain("exit / quit / clear / history / help\n")?;
                continue;
            }
            "history" => {
                for (i, m) in history.iter().enumerate() {
                    plain(&format!(
                        "[{i}] {}: {}\n",
                        m.role,
                        m.content.chars().take(100).collect::<String>()
                    ))?;
                }
                continue;
            }
            _ => {}
        }
        if input.len() > MAX_INPUT {
            eprintln!("Input too large");
            continue;
        }
        history.push(Message {
            role: "user",
            content: input.into(),
        });
        plain("Assistant: ")?;
        match model
            .chat(&cli.system, &history, 0.7, |s| {
                if cli.stream { plain(s) } else { Ok(()) }
            })
            .await
        {
            Ok(a) => {
                if !cli.stream {
                    plain(&a.text)?;
                }
                history.push(Message {
                    role: "assistant",
                    content: a.text,
                });
                while history.len() > 2
                    && (history.len() > 80
                        || history.iter().map(|m| m.content.len()).sum::<usize>() > 512 * 1024)
                {
                    history.drain(..2);
                }
            }
            Err(e) => {
                history.pop();
                eprintln!("Error: {e}");
            }
        }
        plain("\n")?;
    }
}
async fn run(cli: &Cli) -> Result<u8, String> {
    if cli.system.len() > MAX_INPUT {
        return Err("System prompt too large".into());
    }
    let key = cli
        .api_key
        .clone()
        .or_else(|| {
            cli.base_url
                .as_ref()
                .and_then(|_| std::env::var("NEOCODER_ENDPOINT_KEY").ok())
        })
        .or_else(|| {
            (cli.base_url.is_none() && cli.provider != Provider::Ollama)
                .then(|| std::env::var("NEOCODER_API_KEY").ok())
                .flatten()
        })
        .unwrap_or_default();
    let model = Model::new(
        cli.provider,
        key,
        cli.base_url.as_deref(),
        cli.model.clone(),
        cli.max_tokens,
        cli.timeout,
    )?;
    let eval = cli.eval.is_some();
    let cases = if let Some(path) = &cli.eval {
        let text = if path.as_os_str() == "-" {
            read(io::stdin(), MAX_BATCH)?
        } else {
            read(
                std::fs::File::open(path).map_err(|_| "Cannot open suite")?,
                MAX_BATCH,
            )?
        };
        suite(
            &text,
            cli.max_calls.unwrap_or_default(),
            cli.max_tokens,
            cli.budget_tokens.unwrap_or_default(),
        )?
    } else if cli.prompt.is_some() || cli.headless || cli.stdin || cli.jsonl {
        let prompt = match &cli.prompt {
            Some(s) => s.clone(),
            None => read(io::stdin(), MAX_INPUT)?,
        };
        if prompt.trim().is_empty() || prompt.len() > MAX_INPUT {
            return Err("Invalid prompt".into());
        }
        vec![Case {
            id: "request".into(),
            prompt,
            contains: vec![],
            forbidden: vec![],
            exact: None,
        }]
    } else {
        return repl(cli, &model).await.map(|_| 0);
    };
    let count = cases.len();
    let mut passed = 0;
    for c in cases {
        if cli.jsonl {
            output(
                json!({"type":"start","id":c.id,"model":model.name,"max_tokens":model.max_tokens}),
            )?;
        }
        let call = model
            .chat(
                &cli.system,
                &[Message {
                    role: "user",
                    content: c.prompt.clone(),
                }],
                if eval { 0.0 } else { 0.7 },
                |s| {
                    if !cli.stream {
                        return Ok(());
                    }
                    if cli.jsonl {
                        output(json!({"type":"delta","id":c.id,"text":s}))
                    } else if !eval {
                        plain(s)
                    } else {
                        Ok(())
                    }
                },
            )
            .await;
        let a = match call {
            Ok(a) => a,
            Err(e) => {
                if cli.jsonl {
                    output(json!({"type":"error","id":c.id,"message":e,"code":1}))?;
                } else {
                    eprintln!("{}: {e}", c.id);
                }
                return Ok(1);
            }
        };
        let failures = c.failures(&a.text);
        let ok = failures.is_empty();
        passed += usize::from(ok);
        if cli.jsonl {
            output(json!({"type":"result","id":c.id,"passed":ok,"failures":failures,"answer":a}))?;
        } else if eval {
            plain(&format!(
                "{} {} ({} ms) {:?}\n",
                if ok { "PASS" } else { "FAIL" },
                c.id,
                a.elapsed_ms,
                failures
            ))?;
        } else {
            if !cli.stream {
                plain(&a.text)?;
            }
            plain("\n")?;
        }
    }
    if eval {
        if cli.jsonl {
            output(
                json!({"type":"summary","total":count,"passed":passed,"reserved_output_tokens":count*model.max_tokens as usize}),
            )?;
        } else {
            plain(&format!("{passed}/{count} passed\n"))?;
        }
    }
    Ok(if passed == count { 0 } else { 3 })
}
pub async fn entry() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            if !e.use_stderr() {
                let _ = e.print();
                return ExitCode::SUCCESS;
            }
            if std::env::args_os().any(|s| s == "--jsonl" || s == "--stream-json") {
                let _ = output(
                    json!({"type":"error","code":2,"message":"Invalid options, see --help"}),
                );
            } else {
                eprintln!("Invalid options, see --help");
            }
            return ExitCode::from(2);
        }
    };
    let result = tokio::select! {
        r=run(&cli)=>r,
        _=tokio::signal::ctrl_c()=>{
            if cli.jsonl{let _=output(json!({"type":"error","code":130,"message":"Interrupted"}));}
            return ExitCode::from(130)
        }
    };
    match result {
        Ok(n) => ExitCode::from(n),
        Err(message) => {
            if cli.jsonl {
                let _ = output(json!({"type":"error","code":2,"message":message}));
            } else {
                eprintln!("{message}");
            }
            ExitCode::from(2)
        }
    }
}
