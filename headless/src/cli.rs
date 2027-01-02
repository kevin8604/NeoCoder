use super::*;
use crate::runtime::{Profile, Runtime, Sandbox, Task};
use clap::{Parser, Subcommand};

#[derive(Subcommand)]
enum Action {
    /// Inspect scoped instructions. Approve by passing the reviewed report via --rules.
    Rules { targets: Vec<String> },
    /// Run an agent task. Read stdin when the prompt is omitted.
    Exec {
        task: Option<String>,
        #[arg(long)]
        output_schema: Option<PathBuf>,
    },
    /// Review tracked Git changes in read-only mode
    Review {
        #[arg(long, default_value = "HEAD")]
        base: String,
        instructions: Option<String>,
        #[arg(long)]
        output_schema: Option<PathBuf>,
    },
    /// Continue an interrupted session or replay its completed result
    Resume {
        #[arg(required_unless_present = "last")]
        id: Option<String>,
        #[arg(long, conflicts_with = "id")]
        last: bool,
    },
    /// Preview file rollback. Only --apply changes the workspace.
    Rewind {
        #[arg(required_unless_present = "last")]
        id: Option<String>,
        #[arg(long, conflicts_with = "id")]
        last: bool,
        #[arg(long)]
        apply: bool,
    },
    /// Test streamed tool calling and result handling (up to two requests)
    Probe,
}

use std::{
    io::{self, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(version, about = "NeoCoder • Agent, chat, CI and live evaluation")]
struct Cli {
    #[command(subcommand)]
    action: Option<Action>,
    #[arg(global = true, short, long, value_enum, ignore_case = true)]
    provider: Option<Provider>,
    #[arg(global = true, short, long)]
    model: Option<String>,
    /// Prefer NEOCODER_API_KEY to avoid shell history
    #[arg(global = true, short, long)]
    api_key: Option<String>,
    #[arg(global = true, long)]
    base_url: Option<String>,
    #[arg(global=true,short,long,default_value=SYSTEM)]
    system: String,
    #[arg(global=true,long,default_value_t=true,action=clap::ArgAction::Set,num_args=0..=1,default_missing_value="true",require_equals=true)]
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
    #[arg(global = true, long, alias = "stream-json")]
    jsonl: bool,
    /// Evaluate a JSONL suite, or '-' for stdin
    #[arg(long,requires_all=["live","budget_tokens","max_calls"])]
    eval: Option<PathBuf>,
    /// Evaluate a second model on the same endpoint, sharing both limits
    #[arg(long, requires = "eval")]
    compare_model: Option<String>,
    /// Authorize real model calls for evaluation
    #[arg(long, requires = "eval")]
    live: bool,
    #[arg(long, requires = "eval")]
    max_calls: Option<u32>,
    /// Maximum reserved output tokens for the entire suite
    #[arg(long, requires = "eval")]
    budget_tokens: Option<u32>,
    #[arg(global = true, long, default_value_t = 4096)]
    max_tokens: u32,
    #[arg(global = true, long, default_value_t = 180)]
    timeout: u64,
    /// Emit a single JSON result or error for agent commands
    #[arg(global = true, long, conflicts_with = "jsonl")]
    json: bool,
    #[arg(global = true, long, short = 'C', default_value = ".")]
    workspace: PathBuf,
    #[arg(global = true, long, value_enum, default_value = "read-only")]
    sandbox: Sandbox,
    /// Maximum model turns per invocation
    #[arg(global=true,long,default_value_t=16,value_parser=clap::value_parser!(u32).range(1..=100))]
    max_steps: u32,
    /// User tool rules for a new agent task (JSON array)
    #[arg(global = true, long)]
    hooks: Option<PathBuf>,
    /// Reviewed local rules report, only for new exec or review tasks
    #[arg(global = true, long)]
    rules: Option<PathBuf>,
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
fn profile(cli: &Cli) -> Profile {
    Profile {
        provider: cli.provider.unwrap_or(Provider::OpenAI),
        base_url: cli.base_url.clone(),
        model: cli.model.clone().unwrap_or_else(|| "gpt-4o".into()),
    }
}

fn model_for(cli: &Cli, p: &Profile) -> Result<Model, String> {
    let key = cli
        .api_key
        .clone()
        .or_else(|| {
            if p.base_url.is_some() {
                std::env::var("NEOCODER_ENDPOINT_KEY").ok()
            } else if p.provider != Provider::Ollama {
                std::env::var("NEOCODER_API_KEY").ok()
            } else {
                None
            }
        })
        .unwrap_or_default();
    Model::new(
        p.provider,
        key,
        p.base_url.as_deref(),
        p.model.clone(),
        cli.max_tokens,
        cli.timeout,
    )
}

fn schema(path: &Option<PathBuf>) -> Result<Option<Value>, String> {
    path.as_ref()
        .map(|path| {
            let body = read(
                std::fs::File::open(path).map_err(|_| "Cannot open schema")?,
                MAX_INPUT,
            )?;
            serde_json::from_str(&body).map_err(|_| "Invalid JSON schema".into())
        })
        .transpose()
}
fn render_result(cli: &Cli, v: Value) -> Result<u8, String> {
    if cli.json || cli.jsonl {
        output(v)?
    } else if let Some(text) = v["answer"].as_str() {
        plain(text)?;
        plain("\n")?
    } else {
        output(v["answer"].clone())?
    }
    Ok(0)
}

async fn agent(cli: &Cli, action: &Action) -> Result<u8, String> {
    if cli.eval.is_some() || cli.prompt.is_some() || cli.stdin {
        return Err("Agent commands cannot be combined with chat or eval input".into());
    }
    let root = &cli.workspace;
    if let Action::Rules { targets } = action {
        output(json!(rules::discover(root, targets, |_| true)?))?;
        return Ok(0);
    }
    if matches!(action, Action::Probe) {
        let mut model = model_for(cli, &profile(cli))?;
        model.max_tokens = model.max_tokens.min(256);
        let mut result = model.probe().await?;
        result["type"] = json!("capabilities");
        output(result)?;
        return Ok(0);
    }
    let home = std::env::var_os("NEOCODER_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            directories::ProjectDirs::from("dev", "NeoCoder", "NeoCoder")
                .map(|p| p.data_local_dir().join("cli"))
        })
        .ok_or("Set NEOCODER_HOME")?;
    if let Action::Rewind { id, apply, .. } = action {
        let mut session = Runtime::resume(root, &home, id.as_deref(), cli.sandbox)?;
        output(session.rewind(*apply)?)?;
        return Ok(0);
    }
    let (mut runtime, model) = if let Action::Resume { id, .. } = action {
        let runtime = Runtime::resume(root, &home, id.as_deref(), cli.sandbox)?;
        let p = runtime.profile();
        if cli.provider.is_some_and(|v| v != p.provider)
            || cli.model.as_ref().is_some_and(|m| m != &p.model)
            || cli
                .base_url
                .as_ref()
                .is_some_and(|b| Some(b) != p.base_url.as_ref())
        {
            return Err("Resume requires the original provider, model and endpoint".into());
        }
        if let Some(v) = runtime.completed_result() {
            return render_result(cli, v.clone());
        }
        let model = model_for(cli, p)?;
        (runtime, model)
    } else {
        let model = model_for(cli, &profile(cli))?;
        let (task, path) = match action {
            Action::Exec {
                task,
                output_schema,
            } => {
                let task = match task {
                    Some(s) => s.clone(),
                    None => read(io::stdin(), MAX_INPUT)?,
                };
                if task.len() > MAX_INPUT {
                    return Err("Task too large".into());
                }
                (Task::Exec(task), output_schema)
            }
            Action::Review {
                base,
                instructions,
                output_schema,
            } => (
                Task::Review {
                    base: base.clone(),
                    instructions: instructions.clone().unwrap_or_default(),
                },
                output_schema,
            ),
            _ => unreachable!(),
        };
        let hooks = if let Some(path) = &cli.hooks {
            let data = read(
                std::fs::File::open(path).map_err(|_| "Cannot open hook configuration")?,
                MAX_INPUT,
            )?;
            let hooks: hooks::Rules =
                serde_json::from_str(&data).map_err(|_| "Invalid tool hooks")?;
            hooks
        } else {
            hooks::Rules::default()
        };
        let mut system = cli.system.clone();
        if let Some(path) = &cli.rules {
            let text = read(
                std::fs::File::open(path).map_err(|_| "Cannot open reviewed rules report")?,
                MAX_BATCH,
            )?;
            let report = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|_| "Invalid rules report")?;
            system.push_str(&rules::from_report(root, report)?);
        }
        let runtime = Runtime::start(
            root,
            &home,
            &model,
            cli.sandbox,
            task,
            &system,
            runtime::Constraints {
                schema: schema(path)?,
                hooks,
            },
        )?;
        (runtime, model)
    };
    if !cli.json && !cli.jsonl {
        eprintln!("Session {}", runtime.id());
    }
    let result = runtime
        .run(&model, cli.max_steps, |event| {
            if cli.jsonl && (cli.stream || event["type"] != "delta") {
                output(event)
            } else {
                if !cli.json && !cli.jsonl && event["type"] == "tool_call" {
                    eprintln!("Running {}", event["name"]);
                }
                Ok(())
            }
        })
        .await;
    match result {
        Ok(v) => render_result(cli, v),
        Err(message) => {
            if cli.json || cli.jsonl {
                output(json!({"type":"error","code":1,"id":runtime.id(),"message":message}))?
            } else {
                eprintln!("{message}")
            }
            Ok(1)
        }
    }
}
async fn run(cli: &Cli) -> Result<u8, String> {
    if cli.system.len() > MAX_INPUT {
        return Err("System prompt too large".into());
    }
    if (cli.hooks.is_some() || cli.rules.is_some())
        && !matches!(
            cli.action,
            Some(Action::Exec { .. } | Action::Review { .. })
        )
    {
        return Err("--hooks and --rules are only allowed for new tasks".into());
    }
    if let Some(action) = &cli.action {
        return agent(cli, action).await;
    }
    if cli.json {
        return Err("Use --json with an agent command".into());
    }
    let model = model_for(cli, &profile(cli))?;
    let eval = cli.eval.is_some();
    let names = evaluation_models(&model.name, cli.compare_model.as_deref())?;
    let mut models = vec![model];
    if let Some(candidate) = names.get(1) {
        let mut p = profile(cli);
        p.model = candidate.clone();
        models.push(model_for(cli, &p)?);
    }
    let cases = if let Some(path) = &cli.eval {
        let text = if path.as_os_str() == "-" {
            read(io::stdin(), MAX_BATCH)?
        } else {
            read(
                std::fs::File::open(path).map_err(|_| "Cannot open suite")?,
                MAX_BATCH,
            )?
        };
        batch_suite(
            &text,
            cli.max_calls.unwrap_or_default(),
            cli.max_tokens,
            cli.budget_tokens.unwrap_or_default(),
            models.len(),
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
        return repl(cli, &models[0]).await.map(|_| 0);
    };
    let count = cases.len() * models.len();
    let mut passed = 0;
    for c in cases {
        let mut baseline = None;
        for model in &models {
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
                            output(json!({"type":"delta","id":c.id,"model":model.name,"text":s}))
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
                        output(
                            json!({"type":"error","id":c.id,"model":model.name,"message":e,"code":1}),
                        )?;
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
                output(
                    json!({"type":"result","id":c.id,"model":model.name,"passed":ok,"failures":failures,"answer":a}),
                )?;
            } else if eval {
                if models.len() > 1 {
                    plain(&format!("{} ", model.name))?;
                }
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
            if let Some(first) = baseline {
                let change = match (first, ok) {
                    (false, true) => "improved",
                    (true, false) => "regressed",
                    _ => "unchanged",
                };
                if cli.jsonl {
                    output(json!({"type":"comparison","id":c.id,"models":names,"change":change}))?;
                } else {
                    plain(&format!("{} {change}\n", c.id))?;
                }
            }
            baseline = Some(ok);
        }
    }
    if eval {
        if cli.jsonl {
            output(
                json!({"type":"summary","total":count,"passed":passed,"reserved_output_tokens":count*cli.max_tokens as usize}),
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
            if std::env::args_os().any(|s| s == "--json" || s == "--jsonl" || s == "--stream-json")
            {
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
            if cli.json || cli.jsonl{let _=output(json!({"type":"error","code":130,"message":"Interrupted"}));}
            return ExitCode::from(130)
        }
    };
    match result {
        Ok(n) => ExitCode::from(n),
        Err(message) => {
            if cli.json || cli.jsonl {
                let _ = output(json!({"type":"error","code":2,"message":message}));
            } else {
                eprintln!("{message}");
            }
            ExitCode::from(2)
        }
    }
}
