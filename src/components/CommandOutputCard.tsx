import type { ReactNode } from "react";
import type { ModelPrice } from "../hooks/useTauri";

// ── Usage accumulator ───────────────────────────────────────────────────────
// `/context`, `/cost` and `/usage` are read-only views over the ModelCall events
// the agent loop already emits — no extra IPC, no second source of truth. Only
// Agent mode emits them, so an empty accumulator is a real state, not an error.

export interface PromptSectionUsage {
  title: string;
  chars: number;
}

export interface ModelCallSample {
  iteration: number;
  durationMs: number;
  promptTokens: number;
  completionTokens: number;
  cachedTokens: number;
  promptChars: number;
  sections: PromptSectionUsage[];
}

export interface UsageTotals {
  calls: number;
  promptTokens: number;
  completionTokens: number;
  cachedTokens: number;
  durationMs: number;
  last: ModelCallSample | null;
}

export interface ModelCallPayload {
  iteration?: number;
  duration_ms?: number;
  prompt_tokens?: number;
  completion_tokens?: number;
  cached_tokens?: number;
  prompt_chars?: number;
  prompt_sections?: PromptSectionUsage[];
}

export function emptyUsage(): UsageTotals {
  return {
    calls: 0,
    promptTokens: 0,
    completionTokens: 0,
    cachedTokens: 0,
    durationMs: 0,
    last: null,
  };
}

export function addModelCall(totals: UsageTotals, raw: ModelCallPayload): UsageTotals {
  const sample: ModelCallSample = {
    iteration: raw.iteration ?? 0,
    durationMs: raw.duration_ms ?? 0,
    promptTokens: raw.prompt_tokens ?? 0,
    completionTokens: raw.completion_tokens ?? 0,
    cachedTokens: raw.cached_tokens ?? 0,
    promptChars: raw.prompt_chars ?? 0,
    sections: raw.prompt_sections ?? [],
  };
  return {
    calls: totals.calls + 1,
    promptTokens: totals.promptTokens + sample.promptTokens,
    completionTokens: totals.completionTokens + sample.completionTokens,
    cachedTokens: totals.cachedTokens + sample.cachedTokens,
    durationMs: totals.durationMs + sample.durationMs,
    last: sample,
  };
}

// ── Formatting helpers (pure) ───────────────────────────────────────────────

export function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

export function fmtDuration(ms: number): string {
  if (ms >= 60_000) return `${(ms / 60_000).toFixed(1)}min`;
  if (ms >= 1_000) return `${(ms / 1_000).toFixed(1)}s`;
  return `${Math.round(ms)}ms`;
}

export function fmtChars(n: number): string {
  return n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n);
}

/** 0..1, never NaN: mirrors agent::trace::cache_hit_rate. */
export function cacheHitRate(cached: number, prompt: number): number {
  return prompt > 0 ? Math.min(cached / prompt, 1) : 0;
}

export function tokPerSec(completionTokens: number, durationMs: number): number {
  return durationMs > 0 ? completionTokens / (durationMs / 1000) : 0;
}

/** Same arithmetic as agent::cost::estimate_cost_usd. */
export function estimateCostUsd(price: ModelPrice | null, prompt: number, completion: number): number {
  if (!price) return 0;
  return (prompt / 1_000_000) * price.input + (completion / 1_000_000) * price.output;
}

export function fmtUsd(n: number): string {
  return n >= 0.01 ? `$${n.toFixed(4)}` : `$${n.toFixed(6)}`;
}

const NO_DATA = "本会话还没有模型调用数据。ModelCall 只在 Agent 模式上报——切到 Agent 发一条消息后再看。";

function CardShell({ title, subtitle, children }: {
  title: string;
  subtitle?: string;
  children: ReactNode;
}) {
  return (
    <div className="cmd-card">
      <div className="cmd-card-head">
        <span className="cmd-card-title">{title}</span>
        {subtitle && <span className="cmd-card-sub">{subtitle}</span>}
      </div>
      {children}
    </div>
  );
}

function Stat({ label, value, hint }: { label: string; value: string; hint?: string }) {
  return (
    <div className="cmd-stat" title={hint}>
      <span className="cmd-stat-value">{value}</span>
      <span className="cmd-stat-label">{label}</span>
    </div>
  );
}

function Bar({ ratio, tone }: { ratio: number; tone?: "warn" | "ok" }) {
  const pct = Math.max(0, Math.min(ratio, 1)) * 100;
  return (
    <div className="cmd-bar">
      <div className={`cmd-bar-fill${tone ? ` ${tone}` : ""}`} style={{ width: `${pct}%` }} />
    </div>
  );
}

// ── /context ────────────────────────────────────────────────────────────────

export function ContextReport({ usage, model, windowTokens, messageCount }: {
  usage: UsageTotals;
  model: string;
  windowTokens: number;
  messageCount: number;
}) {
  if (usage.calls === 0 || !usage.last) {
    return <CardShell title="/context" subtitle={model}><p className="cmd-empty">{NO_DATA}</p></CardShell>;
  }
  const last = usage.last;
  const used = windowTokens > 0 ? last.promptTokens / windowTokens : 0;
  const free = Math.max(windowTokens - last.promptTokens, 0);
  const sections = [...last.sections].sort((a, b) => b.chars - a.chars);
  const top = sections.slice(0, 8);
  const restChars = sections.slice(8).reduce((sum, s) => sum + s.chars, 0);

  return (
    <CardShell title="/context" subtitle={`${model || "未知模型"} · 窗口 ${windowTokens > 0 ? fmtTokens(windowTokens) : "未知"}`}>
      <div className="cmd-stats">
        <Stat label="最近一次 prompt" value={fmtTokens(last.promptTokens)} hint="含系统提示、工具定义与消息历史" />
        <Stat label="占用" value={windowTokens > 0 ? `${(used * 100).toFixed(1)}%` : "—"} />
        <Stat label="剩余" value={windowTokens > 0 ? fmtTokens(free) : "—"} />
        <Stat label="会话消息" value={String(messageCount)} />
      </div>
      {windowTokens > 0 && <Bar ratio={used} tone={used >= 0.8 ? "warn" : "ok"} />}
      <div className="cmd-section-title">系统提示分块（按字符占比，共 {fmtChars(last.promptChars)} 字符）</div>
      {top.length === 0 ? (
        <p className="cmd-empty">这次调用没有上报分块信息。</p>
      ) : (
        <div className="cmd-rows">
          {top.map((s) => {
            const share = last.promptChars > 0 ? s.chars / last.promptChars : 0;
            return (
              <div className="cmd-row" key={s.title}>
                <span className="cmd-row-label" title={s.title}>{s.title}</span>
                <Bar ratio={share} />
                <span className="cmd-row-value">{fmtChars(s.chars)} · {(share * 100).toFixed(1)}%</span>
              </div>
            );
          })}
          {restChars > 0 && (
            <div className="cmd-row">
              <span className="cmd-row-label">其他 {sections.length - 8} 块</span>
              <Bar ratio={last.promptChars > 0 ? restChars / last.promptChars : 0} />
              <span className="cmd-row-value">{fmtChars(restChars)}</span>
            </div>
          )}
        </div>
      )}
      <p className="cmd-note">
        分块只覆盖系统提示；prompt token 还包含工具定义与消息历史，事件不单独拆分这两部分。
        占用达到 80% 时 Agent 会自动压缩，也可以手动 <code>/compact</code>。
      </p>
    </CardShell>
  );
}

// ── /cost ───────────────────────────────────────────────────────────────────

export function CostReport({ usage, model, price }: {
  usage: UsageTotals;
  model: string;
  price: ModelPrice | null;
}) {
  if (usage.calls === 0) {
    return <CardShell title="/cost" subtitle={model}><p className="cmd-empty">{NO_DATA}</p></CardShell>;
  }
  const cost = estimateCostUsd(price, usage.promptTokens, usage.completionTokens);
  const hit = cacheHitRate(usage.cachedTokens, usage.promptTokens);
  return (
    <CardShell title="/cost" subtitle={`${model || "未知模型"} · 本次会话累计`}>
      <div className="cmd-stats">
        <Stat label="估算花费" value={price ? fmtUsd(cost) : "无价目"} hint={price ? "按官方价目表估算，非账单" : "该模型不在价目表内，不编造金额"} />
        <Stat label="输入 tokens" value={fmtTokens(usage.promptTokens)} />
        <Stat label="输出 tokens" value={fmtTokens(usage.completionTokens)} />
        <Stat label="缓存命中" value={`${(hit * 100).toFixed(1)}%`} hint={`${fmtTokens(usage.cachedTokens)} / ${fmtTokens(usage.promptTokens)}`} />
      </div>
      {price ? (
        <p className="cmd-note">
          价目：输入 ${price.input}/M · 输出 ${price.output}/M（每百万 token）。
          缓存命中部分按输入全价计入，因此这是保守上界，实际账单通常更低。
        </p>
      ) : (
        <p className="cmd-note">该模型没有内置价目（本地模型视为 $0），只显示 token 用量。</p>
      )}
    </CardShell>
  );
}

// ── /usage ──────────────────────────────────────────────────────────────────

export function UsageReport({ usage, model }: { usage: UsageTotals; model: string }) {
  if (usage.calls === 0) {
    return <CardShell title="/usage" subtitle={model}><p className="cmd-empty">{NO_DATA}</p></CardShell>;
  }
  const last = usage.last!;
  const avgMs = usage.durationMs / usage.calls;
  const tps = tokPerSec(usage.completionTokens, usage.durationMs);
  const lastTps = tokPerSec(last.completionTokens, last.durationMs);
  return (
    <CardShell title="/usage" subtitle={`${model || "未知模型"} · ${usage.calls} 次模型调用`}>
      <div className="cmd-stats">
        <Stat label="总 tokens" value={fmtTokens(usage.promptTokens + usage.completionTokens)} />
        <Stat label="平均时延" value={fmtDuration(avgMs)} />
        <Stat label="平均吞吐" value={`${tps.toFixed(1)} tok/s`} />
        <Stat label="模型累计耗时" value={fmtDuration(usage.durationMs)} />
      </div>
      <div className="cmd-section-title">最近一次调用（turn {last.iteration + 1}）</div>
      <div className="cmd-rows">
        <div className="cmd-row">
          <span className="cmd-row-label">输入 → 输出</span>
          <span className="cmd-row-value">{fmtTokens(last.promptTokens)} → {fmtTokens(last.completionTokens)} tok</span>
        </div>
        <div className="cmd-row">
          <span className="cmd-row-label">时延 / 吞吐</span>
          <span className="cmd-row-value">{fmtDuration(last.durationMs)} · {lastTps.toFixed(1)} tok/s</span>
        </div>
        <div className="cmd-row">
          <span className="cmd-row-label">缓存命中</span>
          <span className="cmd-row-value">
            {fmtTokens(last.cachedTokens)} · {(cacheHitRate(last.cachedTokens, last.promptTokens) * 100).toFixed(1)}%
          </span>
        </div>
        <div className="cmd-row">
          <span className="cmd-row-label">系统提示</span>
          <span className="cmd-row-value">{fmtChars(last.promptChars)} 字符 · {last.sections.length} 块</span>
        </div>
      </div>
    </CardShell>
  );
}

// ── Inline command output ───────────────────────────────────────────────────
// Each command result is snapshotted into the transcript, so scrolling back shows
// what the numbers were *then*, not the current totals.

export type CommandOutput =
  | { kind: "context"; usage: UsageTotals; model: string; windowTokens: number; messageCount: number }
  | { kind: "cost"; usage: UsageTotals; model: string; price: ModelPrice | null }
  | { kind: "usage"; usage: UsageTotals; model: string }
  | { kind: "markdown"; text: string }
  | { kind: "notice"; text: string; ok: boolean };

export function CommandOutputView({ output, markdown }: {
  output: CommandOutput;
  markdown: (text: string) => ReactNode;
}) {
  switch (output.kind) {
    case "context":
      return (
        <ContextReport
          usage={output.usage}
          model={output.model}
          windowTokens={output.windowTokens}
          messageCount={output.messageCount}
        />
      );
    case "cost":
      return <CostReport usage={output.usage} model={output.model} price={output.price} />;
    case "usage":
      return <UsageReport usage={output.usage} model={output.model} />;
    case "notice":
      return (
        <div className={`cmd-notice${output.ok ? "" : " error"}`}>
          {output.text}
        </div>
      );
    case "markdown":
      return <div className="cmd-markdown">{markdown(output.text)}</div>;
  }
}