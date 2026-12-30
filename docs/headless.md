# 无界面运行和真实模型评估

在仓库根目录执行以下命令。独立包只依赖 Rust 和系统 TLS 库，无需启动桌面应用或安装 WebView。原有的 `neocoder-cli` 入口和独立的 `neocoder-headless` 使用同一实现。省略输入参数可进入交互模式，支持 history、clear、help、exit。

```sh
cargo build --locked -p neocoder-headless
cargo run -q -p neocoder-headless -- --provider ollama --model qwen2.5-coder --prompt "解释 Rust 的借用规则" --jsonl
echo "Explain git worktree" | cargo run -q -p neocoder-headless -- --headless --jsonl
```

第一条推理示例要求本机 Ollama 已安装指定模型。第二条默认使用 OpenAI 和 gpt-4o，须提前设置 NEOCODER_API_KEY，可能产生费用。可选提供商有 openai、anthropic（别名 claude）、deepseek、ollama，切换时请指定可用的 --model。--base-url 接受 HTTPS 或回环 HTTP 地址，填写到版本路径即可，程序会追加 chat/completions、messages 或 api/chat。自定义地址只使用 NEOCODER_ENDPOINT_KEY 或显式 --api-key，避免把默认密钥发给其他服务。建议使用环境变量。

## 自动化接口

- --headless、--stdin 或 --jsonl 在未指定 --prompt 时读取 UTF-8 标准输入直到 EOF。单条提示最多 64 KiB。仅请求模型，不运行工具或更改工作区。
- --jsonl 将每个事件作为独立 JSON 行立即写入标准输出。按 id 关联 start、delta 和 result，拼接 delta.text 或直接读取 result.answer.text，避免重复拼接。--stream=false 隐藏增量，后端仍使用流式协议。评估正常结束时另有 summary。错误事件为 error。
- --timeout 指定每次请求的超时秒数，默认 180。退出码 0 表示成功，1 表示调用或响应流出错，2 表示参数、输入或配置错误，3 表示有用例未通过，130 表示捕获到中断。遇到服务错误时停止后续请求。
- 输出可能包含模型复述的输入，请谨慎保存日志。真实评估会向选定服务发送系统提示和用例提示。

## 评估

桌面端在评测面板展开「真实模型评估」，确认当前提供商、聊天模型与预算后运行。单批最多 10 个请求，每个最多 4096 个输出 Token，同一时间只运行一批。结果包含响应、断言、首字延迟、总耗时和服务返回的输出用量。原模拟评测与自动调优不会触发真实调用。

```sh
cargo run -q -p neocoder-headless -- --provider ollama --model qwen2.5-coder --eval headless/fixtures/smoke.jsonl --live --max-calls 2 --max-tokens 128 --budget-tokens 256 --jsonl
```

--eval - 从标准输入读取用例。每行一个 JSON 对象，id 必须唯一，至少给出一项断言。exact 忽略首尾空白，contains 和 forbidden 分别要求包含全部和排除全部列出的字符串，区分大小写。

```json
{"id":"addition","prompt":"Return only 17 + 25 as digits.","exact":"42","forbidden":["43"]}
```

CLI 每批最多 100 条、512 KiB。发出首个请求前检查整批格式、请求次数和输出预算。预留量等于用例数乘以单次上限。输入用量、服务商计价和实际费用需单独核对。

## 回归检查

在 Windows、macOS 和 Linux 的 CI 中运行 `cargo test --locked -p neocoder-headless`、`npm ci`、`npm test`、`npm run build` 和 `npm run check:bundle`。建议使用 Node 24。CLI 测试使用回环模拟服务，不依赖真实密钥。入口脚本和预加载 JavaScript 合计上限为 768 KiB（压缩传输前），不计按需加载的编辑器和图表。体积指标不能直接代表启动耗时或运行时内存。
