# NeoCoder 竞品能力补齐设计

**日期：** 2026-11-26
**状态：** 已批准总体方向，P0 进入实施；P1/P2 各自后续独立设计
**目标：** 在现有 Tauri 2 + Rust + React/TypeScript Agent 上补齐安全恢复、自动化、并行与生态互操作能力，不重写已有子系统。

## 1. 审计结论

### 1.1 已有能力

- Agent / Ask / Edit / Plan、子代理并行调度、Skill、MCP、记忆/RAG、上下文压缩、模型与推理强度覆盖、用量与成本视图。
- 危险操作确认已有完整事件链：`ConfirmRequest` → `answer_confirm` → `ConfirmDangerDialog`。
- 文件快照、检查点列表、diff 与文件恢复已有后端和 UI。
- Agent 已有持久 PTY 会话工具 `run_terminal_session`，前端终端面板已有独立 PTY。
- Hooks 已有 13 个内置 Hook；DAP 后端完整；mock eval harness 已存在。

### 1.2 P0 真实断点

1. `confirm_write_paths` 与 `confirm_commands` 在沙箱里返回 `[CONFIRM_REQUIRED]` 字符串，但文件工具与终端工具把它当普通错误；现有确认 Hook 只覆盖删除、终端和调试，且终端默认全部询问，配置规则没有形成统一决策。
2. `SnapshotHook`、自动诊断、失败模式、自动回滚、文件变更 Hook 只读 `file_path`；`write_file` / `append_file` / `delete_file` 实际参数是 `path`，导致快照与后续恢复链漏掉这些工具。
3. 检查点通过 `git add` + `git commit` 创建，会移动 HEAD 并可能吞掉用户先前暂存的无关文件；恢复也会更新索引。检查点没有记录对话边界，因此只能恢复文件，不能恢复对话。
4. `/rewind` 不存在；现有 CheckpointPanel 只做文件恢复。
5. 聊天内 `!` Shell 不存在；已有 PTY 能力可复用，但命令执行、结果卡片和会话复用尚未接通。
6. 普通历史切换、新建会话、Fork 没有统一加载/清理模型与 effort 覆盖；`/resume` 有单独加载逻辑。
7. `ModelCall` 用量累计没有按 `session_id` 过滤，后台会话事件会污染当前 `/cost`、`/usage`、`/context`。

## 2. 总体拆分

P0-P2 是多个独立子系统，不作为一个不可验证的大改动实施。每个子项目单独形成规格、计划、测试与交付：

| 优先级 | 子项目 | 独立交付物 | 依赖 |
| --- | --- | --- | --- |
| P0 | 安全与恢复闭环 | 权限决策、完整快照、安全检查点、`/rewind`、`!` Shell、会话状态隔离 | 无 |
| P1 | 用户自动化与并行 | 用户 Hooks、Headless CLI/stream-json、后台 Agent + Worktree、插件包 | P0 的权限与检查点边界 |
| P2 | 规则、真实 eval 与连接器 | 项目规则发现、live LLM eval、远程/浏览器连接器、团队知识同步 | P1 的 CLI/插件协议 |

本次先交付 P0。P1/P2 在 P0 稳定后分别进入 brainstorming → spec → plan，不提前堆叠未经审计的接口。

## 3. P0 设计

### 3.1 权限决策闭环

**原则：** 沙箱负责硬边界，Hook 负责人机确认，工具负责人执行；三者不再通过魔法字符串隐式通信。

- `SandboxChecker` 保留 `check_path` / `check_command` 的硬 allow/deny 语义。
- 新增只读判定：
  - `requires_path_confirmation(path, project_path) -> Option<String>`
  - `requires_command_confirmation(command) -> Option<String>`
- `ConfirmHook` 从 `HookContext` 取得同一个 `Arc<SandboxChecker>`：
  - 删除、调试、用户配置为 confirm 的命令、配置为 confirm 的写入路径 → 发 `ConfirmRequest`。
  - 60 秒无响应或用户拒绝 → `HookResult::Deny`。
  - 用户允许后工具继续执行，沙箱硬检查再次通过，不会出现“允许后仍报 confirm 错误”。
- 普通 `run_terminal_command` 不再无条件弹窗；是否询问由 `confirm_commands` 决定。硬危险命令仍直接拒绝。
- `!` Shell 是用户显式输入命令，视为一次明确授权，不再重复弹确认框；但仍执行沙箱硬边界检查。

### 3.2 文件参数与快照统一

新增纯函数：

```rust
pub(crate) fn tool_path(args: &serde_json::Value) -> Option<&str> {
    args.get("file_path")
        .or_else(|| args.get("path"))
        .and_then(serde_json::Value::as_str)
}
```

SnapshotHook、AutoDiagnoseHook、ErrorPatternHook、AutoRollbackHook、FileChangeTrackerHook 全部使用该函数。快照键继续使用解析后的绝对路径；同一文件在一次 Agent 运行中只保留第一次内容。

### 3.3 安全检查点与对话边界

检查点不再改变真实 HEAD 或真实索引：

1. 创建唯一临时索引文件。
2. `GIT_INDEX_FILE=<temp> git read-tree HEAD`；仓库无 HEAD 时 `git read-tree --empty`。
3. `GIT_INDEX_FILE=<temp> git add -- <本次修改文件>`。
4. `git write-tree` 得到树对象。
5. `git commit-tree <tree> [-p HEAD]` 得到只供检查点引用的提交对象。
6. 删除本次创建的临时索引，绝不触碰用户索引。

检查点结构增加：

```rust
#[serde(default)]
pub message_count: Option<usize>,
```

Agent 创建检查点时从 `ChatState.memory` 读取当前持久化消息数。旧检查点该字段为 `None`，只能恢复文件，不能恢复对话。

恢复文件使用 `git restore --source=<hash> --worktree -- <files>`，不更新索引。若目标文件存在用户已暂存改动，恢复前拒绝并提示先提交或 stash，避免检查点覆盖暂存区。

### 3.4 `/rewind`

语法：

```text
/rewind
/rewind <iteration> [code|conversation|both]
```

- 无参数：打开 Rewind 对话框，列出当前会话检查点、时间、文件数和说明。
- `code`：只恢复检查点文件。
- `conversation`：只把持久化 transcript 截断到检查点的 `message_count`。
- `both`：先验证对话边界存在且会话未运行，再恢复文件并截断对话。
- 默认模式为 `both`；旧检查点缺少 `message_count` 时明确拒绝对话恢复，不静默降级。
- UI 必须展示模式、目标 iteration、文件清单和确认提示；执行后重新加载消息并刷新检查点列表。

### 3.5 `!` Shell

- 输入以 `!` 开头且后面非空时，在斜杠命令、Skill、`#` 记忆之前拦截。
- 新增 Tauri 命令 `run_shell_command(session_id, command, project_path, timeout_seconds)`。
- 复用 Agent 持久 PTY：每个聊天会话一个 `ui:<session_id>` shell，`cd` 与环境变量跨命令保留。
- PTY 首次启动时 `cwd` 设置为项目根目录；输出按唯一完成标记收集，默认 30 秒、上限 300 秒。
- 返回结构化结果：`command`、`output`、`exit_code`、`duration_ms`、`timed_out`。
- 前端渲染 `shell` 类型命令卡片，显示命令、退出码、耗时和输出；执行期间禁止重复发送。
- 命令同时写入 terminal history，供现有 `@terminal` / `@error` 使用。

### 3.6 会话状态与用量隔离

- `loadSessionIntoPanel(id)` 成为唯一历史加载入口：消息、todo、文件变更、日志、模型覆盖、effort、用量全部重置/加载。
- 新建会话与 Fork 也调用同一入口；新会话没有覆盖时显式设置为空。
- 用 `sessionIdRef` 让长期事件监听器读取当前会话；`ModelCall` 与 `ConfirmRequest` 仅处理 `payload.session_id === sessionIdRef.current` 的事件。
- `/clear` 只清当前会话，不清全局状态。

## 4. P0 验收标准

- 写、追加、删除文件都生成可恢复快照；自动诊断、失败统计和文件变更事件使用同一路径。
- confirm 路径写入会弹出确认；允许后成功，拒绝/超时后不写；confirm 命令同样闭环。
- 检查点创建前后真实 `HEAD`、真实索引和用户暂存内容不变。
- `/rewind` 三种模式行为正确；旧检查点不会假装支持对话恢复。
- `!` Shell 能执行命令、保留工作目录、显示退出码，危险命令仍被硬边界拒绝。
- 切换/新建/Fork 会话不残留模型与 effort；后台 ModelCall 不污染当前用量。
- Rust check/clippy/fmt 通过；前端类型检查与构建通过；浏览器验证确认、rewind、shell 和会话切换。

## 5. P1/P2 后续边界

### P1

- **用户 Hooks：** 配置文件 schema、事件覆盖、handler 执行、超时/取消、管理 UI；内置 Hook 保持独立。
- **Headless CLI / stream-json：** 非交互命令、JSONL 事件、退出码、CI 安全模式；不能依赖 Tauri WebView。
- **后台 Agent + Worktree：** 任务生命周期、隔离工作树、冲突检测、合并/丢弃 UI；并行写不得共享同一工作树。
- **插件系统：** 插件包 manifest、签名/权限、安装/启停、命令/Skill/Hook/MCP 贡献点。

### P2

- **项目规则发现：** 层级 `AGENTS.md` / `CLAUDE.md`、作用域、优先级、不受信任项目策略。
- **真实 LLM eval：** 独立 live 模式、显式成本预算、禁用 CI 默认执行；mock harness 继续只测控制流。
- **远程/浏览器连接器：** OAuth、令牌不落盘、连接器权限与审计；不把浏览器 Cookie 当认证边界。
- **团队知识同步：** 策略即代码、知识包导入导出、冲突处理、组织级强制规则。

## 6. 非目标

- 不在 P0 重写终端后端、检查点存储或 Hook 框架。
- 不把 mock LLM eval 冒充真实模型质量评估。
- 不在 P0 引入 OS 级进程/网络沙箱；这是独立安全项目。
- 不自动提交、推送、部署或修改共享基础设施。

## 7. 参考口径

竞品功能核对以 2026-11-26 官方现行文档为准，详细来源见实施会话的 Sources；本设计只采用已审计的能力方向，不复制竞品实现细节。
