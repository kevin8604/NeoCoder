//! Built-in slash commands — the local command layer.
//!
//! These are intercepted before the text reaches the model, so listing
//! commands, reading token usage or renaming a session costs zero tokens (same
//! contract as Claude Code's built-in commands, and the reason the registry
//! must not be a prompt template).
//!
//! This module is deliberately pure and owns the *only* copy of:
//! * the command registry — `/help` text, the composer menu and the send-time
//!   router all read it, so a command can never be documented but unimplemented;
//! * argument validation — every command reports its own arity the same way;
//! * the `Effort` → settings mapping — the knob the model loop actually reads.

use crate::config::AppSettings;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandGroup {
    Help,
    Context,
    Metrics,
    Session,
    Model,
}

impl CommandGroup {
    fn title(self) -> &'static str {
        match self {
            CommandGroup::Help => "帮助",
            CommandGroup::Context => "上下文",
            CommandGroup::Metrics => "度量",
            CommandGroup::Session => "会话",
            CommandGroup::Model => "模型",
        }
    }

    /// Registry display order.
    fn order(self) -> u8 {
        match self {
            CommandGroup::Help => 0,
            CommandGroup::Context => 1,
            CommandGroup::Metrics => 2,
            CommandGroup::Session => 3,
            CommandGroup::Model => 4,
        }
    }
}

/// One built-in command. `args_hint` is display-only (Claude Code style).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub name: &'static str,
    /// Empty string means the command takes no arguments.
    pub args_hint: &'static str,
    pub description: &'static str,
    pub group: CommandGroup,
    /// True when the command refuses to run without arguments.
    pub args_required: bool,
}

const fn spec(
    name: &'static str,
    args_hint: &'static str,
    description: &'static str,
    group: CommandGroup,
    args_required: bool,
) -> CommandSpec {
    CommandSpec {
        name,
        args_hint,
        description,
        group,
        args_required,
    }
}

/// The registry. Adding an entry here is the first step for every new command:
/// `/help` and the composer menu pick it up automatically, and
/// `registry_names_match_handlers`-style coverage is enforced from the frontend
/// router, which switches on these exact names.
pub fn builtin_commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "help",
            "[命令]",
            "列出所有内置命令；带参数时看单条用法",
            CommandGroup::Help,
            false,
        ),
        spec(
            "context",
            "",
            "上下文窗口占用网格（真实 prompt 分块 + 占比）",
            CommandGroup::Context,
            false,
        ),
        spec(
            "compact",
            "[侧重点]",
            "立即压缩会话历史，可指定保留重点",
            CommandGroup::Context,
            false,
        ),
        spec(
            "cost",
            "",
            "本次会话 token 用量与估算费用",
            CommandGroup::Metrics,
            false,
        ),
        spec(
            "usage",
            "",
            "费用 + prompt cache 命中率 + 生成速度",
            CommandGroup::Metrics,
            false,
        ),
        spec(
            "clear",
            "",
            "清空当前会话历史",
            CommandGroup::Session,
            false,
        ),
        spec(
            "rename",
            "<新标题>",
            "重命名当前会话（便于 /resume 找回）",
            CommandGroup::Session,
            true,
        ),
        spec(
            "export",
            "[文件名]",
            "把会话导出为 Markdown 文件",
            CommandGroup::Session,
            false,
        ),
        spec(
            "resume",
            "[序号|名称]",
            "不带参数列出可恢复会话，带参数切换过去",
            CommandGroup::Session,
            false,
        ),
        spec(
            "memory",
            "<内容>",
            "写入长期记忆（等价于行首的 # 快捷方式）",
            CommandGroup::Session,
            true,
        ),
        spec(
            "model",
            "[模型名]",
            "不带参数显示当前模型，带参数只对本会话生效",
            CommandGroup::Model,
            false,
        ),
        spec(
            "effort",
            "[low|medium|high|max]",
            "推理强度：思考开关 + API 调用预算倍数",
            CommandGroup::Model,
            false,
        ),
    ]
}

/// Lookup by bare name; tolerates a leading `/` and any casing.
pub fn find(name: &str) -> Option<CommandSpec> {
    let key = name.trim().trim_start_matches('/').to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    builtin_commands().into_iter().find(|c| c.name == key)
}

/// Split `/name args…` into `("name", "args")`. Returns `None` when the input
/// is not a command — including `/multi word command`, where the command word
/// itself would be `multi` and the rest arguments (that is a command with a
/// multi-word argument, which is exactly what `/rename` needs).
pub fn parse(input: &str) -> Option<(&str, &str)> {
    let rest = input.strip_prefix('/')?.trim_start();
    if rest.is_empty() {
        return None;
    }
    match rest.find(char::is_whitespace) {
        Some(idx) => Some((&rest[..idx], rest[idx..].trim())),
        None => Some((rest, "")),
    }
}

/// Usage line for an invocation that is missing required arguments.
pub fn usage_error(spec: &CommandSpec, args: &str) -> Option<String> {
    if spec.args_required && args.trim().is_empty() {
        return Some(if spec.args_hint.is_empty() {
            format!("/{} 需要参数。", spec.name)
        } else {
            format!(
                "/{name} 需要参数。用法：/{name} {hint}",
                name = spec.name,
                hint = spec.args_hint
            )
        });
    }
    None
}

/// Grouped Markdown for `/help`. Data-driven, so it cannot rot away from the
/// registry it documents.
pub fn format_help(filter: &str) -> String {
    let cmds = builtin_commands();
    if !filter.trim().is_empty() {
        let key = filter.trim().trim_start_matches('/').to_ascii_lowercase();
        return match cmds.iter().find(|c| c.name == key) {
            Some(c) => format!(
                "**/{} {}**\n\n{}\n\n组：{}{}",
                c.name,
                if c.args_hint.is_empty() {
                    ""
                } else {
                    c.args_hint
                },
                c.description,
                c.group.title(),
                if c.args_required {
                    "（参数必填）"
                } else {
                    ""
                },
            ),
            None => format!("没有找到命令 `/{key}`。输入 `/help` 查看全部。"),
        };
    }

    let mut out = String::from("内置命令（本地拦截，不消耗 token）：\n");
    let mut groups: Vec<CommandGroup> = cmds.iter().map(|c| c.group).collect();
    groups.sort_by_key(|g| g.order());
    groups.dedup();
    for group in groups {
        out.push_str(&format!("\n### {}\n", group.title()));
        for c in cmds.iter().filter(|c| c.group == group) {
            let hint = if c.args_hint.is_empty() {
                String::new()
            } else {
                format!(" {}", c.args_hint)
            };
            out.push_str(&format!("- `/{}{}` — {}\n", c.name, hint, c.description));
        }
    }
    out
}

/// Reasoning effort, as `/effort` exposes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Max,
}

/// The concrete knobs an `Effort` resolves to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffortPlan {
    pub thinking_enabled: bool,
    pub thinking_budget: u32,
    /// Multiplier on `max_api_calls_per_session`.
    pub budget_multiplier: f64,
}

impl Effort {
    pub fn levels() -> [Effort; 4] {
        [Effort::Low, Effort::Medium, Effort::High, Effort::Max]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Max => "max",
        }
    }

    pub fn parse(raw: &str) -> Option<Effort> {
        let m = raw.trim().to_ascii_lowercase();
        match m.as_str() {
            "low" | "minimal" => Some(Effort::Low),
            "medium" | "med" | "default" => Some(Effort::Medium),
            "high" | "max_thinking" => Some(Effort::High),
            "max" | "ultrathink" => Some(Effort::Max),
            _ => None,
        }
    }

    pub fn plan(self) -> EffortPlan {
        match self {
            Effort::Low => EffortPlan {
                thinking_enabled: false,
                thinking_budget: 0,
                budget_multiplier: 0.5,
            },
            Effort::Medium => EffortPlan {
                thinking_enabled: false,
                thinking_budget: 0,
                budget_multiplier: 1.0,
            },
            Effort::High => EffortPlan {
                thinking_enabled: true,
                thinking_budget: 4096,
                budget_multiplier: 1.5,
            },
            Effort::Max => EffortPlan {
                thinking_enabled: true,
                thinking_budget: 10_000,
                budget_multiplier: 2.0,
            },
        }
    }

    /// Project onto a settings snapshot. Called on a *fresh clone of the global
    /// settings* per send, which is why scaling the call budget here does not
    /// compound across turns.
    pub fn apply(self, settings: &mut AppSettings) {
        let plan = self.plan();
        settings.thinking_enabled = plan.thinking_enabled;
        settings.thinking_budget = plan.thinking_budget;
        let scaled = (settings.max_api_calls_per_session as f64 * plan.budget_multiplier).round();
        settings.max_api_calls_per_session = scaled.max(1.0) as u32;
    }
}

/// Turn a user-supplied export name into a single flat `*.md` file name.
/// Only the last path component is kept (so `../../x` cannot escape the export
/// directory), everything that is not alphanumeric/`-`/`_` becomes `_`, and the
/// result is capped at 80 characters on a char boundary.
pub fn safe_filename(raw: &str, fallback: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("");

    let mut stem = String::new();
    let mut prev_underscore = true; // collapses leading separators too
    for ch in base.chars() {
        let mapped = if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            ch
        } else {
            '_'
        };
        if mapped == '_' {
            if prev_underscore {
                continue;
            }
            prev_underscore = true;
        } else {
            prev_underscore = false;
        }
        stem.push(mapped);
    }
    let stem = stem.trim_matches('_').to_string();
    let mut stem: String = stem.chars().take(80).collect();
    if stem.is_empty() {
        stem = fallback.to_string();
    }
    format!("{stem}.md")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_unique_names() {
        let mut names: Vec<&str> = builtin_commands().iter().map(|c| c.name).collect();
        let before = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), before, "duplicate command name in registry");
    }

    #[test]
    fn every_command_appears_in_help() {
        let help = format_help("");
        for c in builtin_commands() {
            assert!(
                help.contains(&format!("/{}", c.name)),
                "registry command {} missing from /help",
                c.name
            );
        }
    }

    #[test]
    fn help_groups_are_ordered_and_labelled() {
        let help = format_help("");
        for group in ["帮助", "上下文", "度量", "会话", "模型"] {
            assert!(help.contains(group), "missing group heading: {group}");
        }
        // 模型 must come after 度量, matching CommandGroup::order().
        assert!(help.find("度量").unwrap() < help.find("模型").unwrap());
    }

    #[test]
    fn help_filter_shows_usage_for_one_command() {
        let help = format_help("rename");
        assert!(help.contains("**/rename"));
        assert!(help.contains("参数必填"));
        assert!(
            !help.contains("compact"),
            "filtered help leaks other commands"
        );
    }

    #[test]
    fn help_filter_reports_unknown_command() {
        assert!(format_help("/nope").contains("没有找到命令 `/nope`"));
    }

    #[test]
    fn parse_splits_name_from_multiword_args() {
        assert_eq!(parse("/context"), Some(("context", "")));
        assert_eq!(
            parse("/rename auth module refactor"),
            Some(("rename", "auth module refactor"))
        );
        assert_eq!(
            parse("/model deepseek-chat"),
            Some(("model", "deepseek-chat"))
        );
    }

    #[test]
    fn parse_rejects_non_commands() {
        assert_eq!(parse("read this file"), None);
        assert_eq!(parse("/"), None);
        assert_eq!(parse("/   "), None);
        // A path is not a command, but the router only treats a leading slash
        // as one — document that by asserting the split, not by hiding it.
        assert_eq!(parse("/src/main.rs"), Some(("src/main.rs", "")));
    }

    #[test]
    fn find_tolerates_slash_and_case() {
        assert_eq!(find("Context").map(|c| c.name), Some("context"));
        assert_eq!(find("/compact").map(|c| c.name), Some("compact"));
        assert_eq!(find("src/main.rs"), None);
        assert_eq!(find(""), None);
    }

    #[test]
    fn usage_error_only_for_missing_required_args() {
        let rename = find("rename").unwrap();
        assert!(usage_error(&rename, "").is_some());
        assert!(usage_error(&rename, "   ").is_some());
        assert!(usage_error(&rename, "新标题").is_none());
        let ctx = find("context").unwrap();
        assert!(
            usage_error(&ctx, "").is_none(),
            "optional-arg command must not complain"
        );
    }

    #[test]
    fn usage_error_message_shows_the_hint() {
        let msg = usage_error(&find("memory").unwrap(), "").unwrap();
        assert!(msg.contains("/memory <内容>"), "got: {msg}");
    }

    #[test]
    fn effort_parse_roundtrip() {
        for level in Effort::levels() {
            assert_eq!(Effort::parse(level.as_str()), Some(level));
        }
        assert_eq!(Effort::parse(" ULTRATHINK "), Some(Effort::Max));
        assert_eq!(Effort::parse("sideways"), None);
    }

    #[test]
    fn effort_plans_are_monotonic() {
        let m = |e: Effort| Effort::plan(e).budget_multiplier;
        assert!(m(Effort::Low) < m(Effort::Medium));
        assert!(m(Effort::Medium) < m(Effort::High));
        assert!(m(Effort::High) < m(Effort::Max));
        assert!(!Effort::plan(Effort::Low).thinking_enabled);
        assert!(Effort::plan(Effort::Max).thinking_enabled);
        assert!(
            Effort::plan(Effort::High).thinking_budget <= Effort::plan(Effort::Max).thinking_budget
        );
    }

    #[test]
    fn apply_scales_budget_and_clamps_to_at_least_one() {
        let mut s = AppSettings {
            max_api_calls_per_session: 1,
            ..Default::default()
        };
        Effort::Low.apply(&mut s);
        assert_eq!(
            s.max_api_calls_per_session, 1,
            "0.5x of 1 must not round down to a zero-call session"
        );

        let mut s = AppSettings {
            max_api_calls_per_session: 100,
            ..Default::default()
        };
        Effort::High.apply(&mut s);
        assert_eq!(s.max_api_calls_per_session, 150);
        assert!(s.thinking_enabled);
        assert_eq!(s.thinking_budget, 4096);
    }

    #[test]
    fn effort_scales_from_the_pristine_base_on_every_dispatch() {
        // The router patches a *fresh clone* of the global settings per send.
        // Two dispatches at the same effort must therefore agree...
        let base = AppSettings::default();
        let mut first = base.clone();
        Effort::Max.apply(&mut first);
        let mut second = base.clone();
        Effort::Max.apply(&mut second);
        assert_eq!(
            first.max_api_calls_per_session,
            second.max_api_calls_per_session
        );

        // ...while re-applying to an already-patched snapshot compounds. That is
        // exactly why apply_session_overrides must never run twice on one clone.
        let mut compounded = base.clone();
        Effort::Max.apply(&mut compounded);
        Effort::Max.apply(&mut compounded);
        assert!(compounded.max_api_calls_per_session > first.max_api_calls_per_session);
    }

    #[test]
    fn safe_filename_flattens_and_substitutes() {
        assert_eq!(
            safe_filename("auth refactor", "session"),
            "auth_refactor.md"
        );
        assert_eq!(safe_filename("a/b/c", "s"), "c.md");
        assert_eq!(safe_filename("..\\..\\evil", "s"), "evil.md");
        assert_eq!(safe_filename("已登录 模块", "s"), "已登录_模块.md");
    }

    #[test]
    fn safe_filename_falls_back_when_nothing_survives() {
        assert_eq!(safe_filename("", "session"), "session.md");
        assert_eq!(safe_filename("///", "session"), "session.md");
        assert_eq!(safe_filename("   ", "session"), "session.md");
    }

    #[test]
    fn safe_filename_caps_length_on_char_boundary() {
        let long = "标".repeat(200);
        let out = safe_filename(&long, "s");
        assert_eq!(out.chars().count(), 80 + ".md".chars().count());
        assert!(out.ends_with(".md"));
    }
}
