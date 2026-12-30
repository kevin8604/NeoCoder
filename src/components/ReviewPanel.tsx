import { useState, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ExternalLink, Files, History, X } from "lucide-react";

export interface FileChange {
  file_path: string;
  hunks: DiffHunk[];
}

interface DiffHunk {
  type: "added" | "removed" | "unchanged";
  content: string;
  old_start: number;
  new_start: number;
}

export default function ReviewPanel({ sessionId, changes, onFile, onRefresh, onClose, onHistory, project, running }: {
  sessionId: string;
  changes: FileChange[];
  onFile: (path: string) => void;
  onRefresh: (path: string) => Promise<void>;
  onClose: () => void;
  onHistory: () => void;
  project?: string | null;
  running: boolean;
}) {
  const [fileStates, setFileStates] = useState<Record<string, "pending" | "accepted" | "rejected">>({});
  const [expandedFiles, setExpandedFiles] = useState<Set<string>>(new Set(changes.map(c => c.file_path)));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    setFileStates({});
    setError("");
    setExpandedFiles(new Set(changes.map(c => c.file_path)));
  }, [changes]);

  const pending = changes.filter(c => !fileStates[c.file_path]);
  // Global snapshot batches can include unrelated files. Limit actions to visible pending paths.
  async function decide(keep: boolean, files = pending) {
    if (busy || running || (!keep && !confirm("将用快照覆盖所选文件，后续手动修改也会丢失。确定撤销 " + files.length + " 个文件？"))) return;
    setBusy(true);
    setError("");
    try {
      // Check the whole selection before restoring the first file.
      if (!keep) {
        for (const { file_path: filePath, hunks } of files) {
          const disk = await invoke<string>("read_file", { path: filePath }).catch(err => {
            if (String(err).startsWith("File not found:") && hunks.every(h => h.type === "removed")) return "";
            throw err;
          });
          const expected = hunks
            .filter(line => line.type !== "removed").map(line => line.content).join("\n");
          if (disk.replace(/\r\n/g, "\n").replace(/\n$/, "") !== expected)
            throw new Error(filePath + " 已被再次修改，已停止撤销。");
        }
      }
      if (files === pending) {
        await invoke(keep ? "accept_all_changes" : "reject_all_changes", { sessionId });
      } else {
        await invoke(keep ? "accept_change" : "reject_change", { sessionId, filePath: files[0].file_path });
      }
      for (const { file_path: filePath } of files) {
        setFileStates(prev => ({ ...prev, [filePath]: keep ? "accepted" : "rejected" }));
        if (!keep) await onRefresh(filePath);
      }
    } catch (err) {
      setError("操作失败：" + String(err));
    } finally {
      setBusy(false);
    }
  }

  function toggleFile(filePath: string) {
    setExpandedFiles(prev => {
      const next = new Set(prev);
      if (next.has(filePath)) next.delete(filePath);
      else next.add(filePath);
      return next;
    });
  }

  // Compute per-file stats
  function computeStats(hunks: DiffHunk[]) {
    let added = 0, removed = 0;
    hunks.forEach(h => {
      if (h.type === "added") added++;
      else if (h.type === "removed") removed++;
    });
    return { added, removed };
  }

  // Filter hunks to show only changes with context (hide long unchanged sections)
  function filterHunks(hunks: DiffHunk[], contextLines = 3): DiffHunk[] {
    const result: DiffHunk[] = [];
    let last = -1;
    for (let index = 0; index < hunks.length; index++) {
      if (hunks[index].type === "unchanged") continue;
      const start = Math.max(last + 1, index - contextLines);
      const end = Math.min(hunks.length - 1, index + contextLines);
      if (start > last + 1) {
        result.push({ type: "unchanged", content: "... 已折叠 " + (start - last - 1) + " 行", old_start: 0, new_start: 0 });
      }
      for (let n = start; n <= end; n++) result.push(hunks[n]);
      last = end;
    }
    return result;
  }

  const total = computeStats(changes.flatMap(c => c.hunks));
  return <>
    <div className="review-head"><strong>代码审查</strong>
      {project && <button onClick={onHistory}><History size={15}/>检查点</button>}
      <button title="关闭审查" onClick={onClose}><X size={16}/></button>
    </div>
    {!changes.length ? <div className="review-empty">
      <Files size={30} strokeWidth={1.4}/>
      <strong>暂无文件变更</strong>
      <p>Agent 产生的文件差异会显示在这里。</p>
    </div> : <div className="diff-card">
      <div className="diff-card-header">
        <strong>最近一次修改 · {changes.length} 个文件</strong>
        <span className="diff-stat-added">+{total.added}</span>
        <span className="diff-stat-removed">−{total.removed}</span>
      </div>
      {error && <p role="alert">{error}</p>}
      {pending.length > 0 && <div className="review-actions">
        <button disabled={running || busy} onClick={() => decide(true)}>全部保留</button>
        <button disabled={running || busy} onClick={() => decide(false)}>全部撤销</button>
      </div>}
      <div className="diff-file-list">
        {changes.map((fc, idx) => {
          const state = fileStates[fc.file_path] || "pending";
          const stats = computeStats(fc.hunks);
          const isExpanded = expandedFiles.has(fc.file_path);
          const fileName = fc.file_path.split(/[\\/]/).pop() || fc.file_path;
          const displayHunks = filterHunks(fc.hunks);

          return (
            <div key={idx} className={`diff-file ${state !== "pending" ? `diff-file-${state}` : ""}`}>
              <div className="diff-file-header" onClick={() => toggleFile(fc.file_path)}>
                <span className="diff-file-toggle">{isExpanded ? "▼" : "▶"}</span>
                <span className="diff-file-path" title={fc.file_path}>{fileName}</span>
                <span className="diff-file-stats">
                  {stats.added > 0 && <span className="diff-stat-added">+{stats.added}</span>}
                  {stats.removed > 0 && <span className="diff-stat-removed">-{stats.removed}</span>}
                </span>
                <div className="diff-file-actions" onClick={(e) => e.stopPropagation()}>
                  <button title="在编辑器中打开" onClick={() => onFile(fc.file_path)}><ExternalLink size={13}/></button>
                  {state === "pending" && (
                    <>
                      <button className="diff-btn-accept" disabled={busy || running} onClick={() => decide(true, [fc])} aria-label={"保留 " + fileName} title="保留修改">✓</button>
                      <button className="diff-btn-reject" disabled={busy || running} onClick={() => decide(false, [fc])} aria-label={"撤销 " + fileName} title="撤销修改">✕</button>
                    </>
                  )}
                  {state === "accepted" && <span className="diff-state-label accepted">已保留</span>}
                  {state === "rejected" && <span className="diff-state-label rejected">已撤销</span>}
                </div>
              </div>
              {isExpanded && state !== "rejected" && (
                <div className="diff-hunks">
                  {displayHunks.map((hunk, hi) => (
                    <div
                      key={hi}
                      className={`diff-line diff-line-${hunk.type}`}
                    >
                      <span className="diff-line-prefix">
                        {hunk.type === "added" ? "+" : hunk.type === "removed" ? "-" : hunk.content.startsWith("...") ? "" : " "}
                      </span>
                      <span className="diff-line-num">
                        {hunk.old_start > 0 ? hunk.old_start : ""}
                        {hunk.old_start > 0 && hunk.new_start > 0 ? "→" : ""}
                        {hunk.new_start > 0 ? hunk.new_start : ""}
                      </span>
                      <code>{hunk.content}</code>
                    </div>
                  ))}
                </div>
              )}
              {isExpanded && state === "rejected" && (
                <div className="diff-rejected-msg">已恢复至修改前的内容</div>
              )}
            </div>
          );
        })}
      </div>
    </div>}
  </>;
}
