# Agent CLI、无界面运行和真实模型评估

在仓库根目录执行以下命令。独立包只依赖 Rust 和系统 TLS 库，无需启动桌面应用或安装 WebView。原有的 `neocoder-cli` 入口和独立的 `neocoder-headless` 使用同一实现。省略输入参数可进入交互模式，支持 history、clear、help、exit。

```sh
cargo build --locked -p neocoder-headless
cargo run -q -p neocoder-headless -- --provider ollama --model qwen2.5-coder --prompt "解释 Rust 的借用规则" --jsonl
echo "Explain git worktree" | cargo run -q -p neocoder-headless -- --headless --jsonl
```

第一条推理示例要求本机 Ollama 已安装指定模型。第二条默认使用 OpenAI 和 gpt-4o，须提前设置 NEOCODER_API_KEY，可能产生费用。可选提供商有 openai、anthropic（别名 claude）、deepseek、ollama，切换时请指定可用的 --model。--base-url 接受 HTTPS 或回环 HTTP 地址，填写到版本路径即可，程序会追加 chat/completions、messages 或 api/chat。自定义地址只使用 NEOCODER_ENDPOINT_KEY 或显式 --api-key，避免把默认密钥发给其他服务。建议使用环境变量。

## 第 21 阶段 · 模型与工具能力

桌面普通聊天、Agent 工具调用、独立 CLI 和真实评估共享 `headless/src/engine.rs`。Claude 扩展思考保留专用的桌面事件。桌面设置里选择 OpenAI，填入兼容地址和 Chat Model，保存后对聊天、Agent 和相关审查生效。补全和向量索引沿用原设置。Ollama 使用设置中的本地服务地址。自定义服务请在启动应用前设置 `NEOCODER_ENDPOINT_KEY`。

点击“检测模型能力”或运行以下命令，会向当前模型发出最多两次请求，每次最多 256 个输出 Token，可能产生费用。探测使用固定测试数据，不会发送项目或运行文件工具。

```sh
cargo install --locked --path headless --bin neocoder
neocoder probe --provider ollama --model qwen2.5-coder --json
neocoder probe --provider anthropic --model YOUR_MODEL --json
neocoder probe --provider custom --base-url http://127.0.0.1:8000/v1 --model YOUR_MODEL
```

也可直接用 `cargo run --locked -p neocoder-headless --bin neocoder --` 加子命令。探测返回 `stream`、`text`、`tool_call`、`tool_result`。结果为 false 表示本次没有确认该能力。服务拒绝工具参数时，程序对 HTTP 400 和 422 尝试一次纯文本请求。CI 需要检查结果字段，探测命令成功退出仅表示获得了报告。

## 第 22 阶段 · 执行与恢复

```sh
neocoder exec "找出任务队列的并发控制逻辑" --jsonl
neocoder exec "修复空输入处理，并补充一个单元测试" --sandbox workspace-write --max-steps 12 --json
neocoder resume --last --sandbox workspace-write --jsonl
neocoder review --base main --json
neocoder resume SESSION_ID --json
```

- 默认使用 OpenAI 和 gpt-4o。新任务可指定 `--provider`、`--model` 和 `--base-url`。省略 exec 提示词会读取标准输入。用 `-C PATH` 指定工作区。以上命令会调用模型，请核对服务和费用。
- 默认 `read-only` 允许列目录、读取 UTF-8 文件、字面量检索。显式 `workspace-write` 增加已有目录中新建文件和精确单处替换，单文件上限 128 KiB。CLI 不开放任意 Shell、桌面浏览器或 MCP 工具。它使用应用层路径和工具限制，不提供操作系统级隔离。只在可信仓库使用，避免并发修改路径或链接。
- `review` 只读，输入为指定版本到当前工作区的已跟踪变更，默认基线 HEAD。空差异、无效基线和大于 128 KiB 的差异会报错。未跟踪文件不在初始差异中。审查仅生成报告，不发布 PR 评论。
- 每次执行最多 16 轮模型请求，可用 `--max-steps` 设置 1 至 100。超时、达到轮数、输出校验失败或中断后，使用会话 ID 或当前工作区的 `--last` 继续。恢复自动采用原模型和服务地址，仍需提供密钥并重复原写入授权。已完成的任务直接返回保存的结果。中断恰好发生在写入期间时，会把结果标记为未知并要求模型先检查文件。
- 会话存放在系统应用数据目录的 `cli/sessions`，可设置工作区之外的 `NEOCODER_HOME`，会话将保存在其 `sessions` 子目录。文件使用会话锁和原子替换，单会话上限 16 MiB。不会保存模型鉴权字段。提示、回复、读取的代码、工具参数和差异可能包含敏感信息，会进入本地明文记录并发送至所选模型。请保护该目录并按需清理。CLI 会话与桌面任务历史分开。
- `--jsonl` 输出 start、delta、tool_call、tool_result 和 result 或 error，按 id 与 call_id 关联。只需要最终机器可读结果时使用 `--json`。result 中的 answer 是最终答案，changed_files 仅列出本任务成功写入的路径，reported_tokens 仅累计服务返回的用量。退出码 0 表示成功，1 表示执行失败，2 表示输入或初始化错误，130 表示中断。

### 校验最终答案

将如下文件保存为 `review.schema.json`。

```json
{
  "type": "object",
  "required": ["summary", "issues"],
  "properties": {
    "summary": {"type": "string"},
    "issues": {"type": "array", "items": {"type": "string"}}
  },
  "additionalProperties": false
}
```

```sh
neocoder review --base main --output-schema review.schema.json --json
```

`exec` 和 `review` 支持 `--output-schema`。程序提示模型输出纯 JSON，收到最终答案后在本地校验，通过后写入 `result.answer`。校验失败会返回非零退出码，恢复后请求更正。增量事件不保证符合结构。支持 type（单一类型）、properties、required、additionalProperties（布尔值）、items、enum、const，以及描述字段 $schema、title、description。未支持的约束会在发出请求前被拒绝。

## 回退与工具规则

新任务可传入 `--hooks rules.json`。写入任务可用 `neocoder rewind --last --sandbox workspace-write` 预览，再加 `--apply` 执行。详见[权限、恢复和自动化](agent-safety-and-automation.md)。

## 原有无工具聊天和评估接口

- --headless、--stdin 或 --jsonl 在未指定 --prompt 时读取 UTF-8 标准输入直到 EOF。单条提示最多 64 KiB。仅请求模型，不运行工具或更改工作区。
- --jsonl 将每个事件作为独立 JSON 行立即写入标准输出。按 id 关联 start、delta 和 result，拼接 delta.text 或直接读取 result.answer.text，避免重复拼接。--stream=false 隐藏增量，后端仍使用流式协议。评估正常结束时另有 summary。错误事件为 error。
- --timeout 指定每次请求的超时秒数，默认 180。退出码 0 表示成功，1 表示调用或响应流出错，2 表示参数、输入或配置错误，3 表示有用例未通过，130 表示捕获到中断。遇到服务错误时停止后续请求。
- 输出可能包含模型复述的输入，请谨慎保存日志。真实评估会向选定服务发送系统提示和用例提示。

## 评估

桌面端在评测面板展开「真实模型评估」，确认当前提供商、聊天模型与预算后运行。单批最多 10 条用例，可选同端点的第二个模型，最多共 20 次请求，每次最多 4096 个输出 Token，同一时间只运行一批。结果包含响应、断言、首字延迟、总耗时和服务返回的输出用量。原模拟评测与自动调优不会触发真实调用。

```sh
cargo run -q -p neocoder-headless -- --provider ollama --model qwen2.5-coder --eval headless/fixtures/smoke.jsonl --live --max-calls 2 --max-tokens 128 --budget-tokens 256 --jsonl
```

--eval - 从标准输入读取用例。每行一个 JSON 对象，id 必须唯一，至少给出一项断言。exact 忽略首尾空白，contains 和 forbidden 分别要求包含全部和排除全部列出的字符串，区分大小写。

```json
{"id":"addition","prompt":"Return only 17 + 25 as digits.","exact":"42","forbidden":["43"]}
```

CLI 每批最多 100 条、512 KiB。发出首个请求前检查整批格式、请求次数和输出预算。预留量等于用例数乘以模型数再乘以单次上限。输入用量、服务商计价和实际费用需单独核对。

## 回归检查

在 Windows、macOS 和 Linux 的 CI 中运行 `cargo test --locked -p neocoder-headless`、`npm ci`、`npm test`、`npm run build` 和 `npm run check:bundle`。建议使用 Node 24。CLI 测试使用回环模拟服务，不依赖真实密钥。入口脚本和预加载 JavaScript 合计上限为 768 KiB（压缩传输前），不计按需加载的编辑器和图表。体积指标不能直接代表启动耗时或运行时内存。


### 双模型与项目规则

在上述真实评估命令中增加 `--compare-model 候选模型ID`，两个模型共用服务商、端点和授权。例如运行两条 smoke 用例时使用 `--max-calls 4 --max-tokens 128 --budget-tokens 512`。每个 JSONL 结果都带模型名，每对完成后发出 `comparison` 事件，变化值为 `improved`、`regressed` 或 `unchanged`。总通过数按模型请求计数。

`neocoder rules [路径...]` 输出本地项目规则预览。新任务通过 `exec --rules 报告路径` 或 `review --rules 报告路径` 使用已审阅的规则。详见[规则授权、真实模型对比与连接器](project-rules-and-connectors.md)。
