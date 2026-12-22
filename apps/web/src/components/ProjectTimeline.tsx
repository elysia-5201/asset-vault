import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { ProjectRow } from "../api";
import { ApiError, describeError } from "../api";
import { formatBytes, formatDate } from "../util";
import {
  canPreviewTimelineFile, getProjectTimelineFilePreview, getProjectTimelineJob, listProjectSnapshots,
  registerTimelineProject, startProjectTimelineJob,
  type ProjectSnapshot, type ProjectTimelineDiff, type ProjectTimelineJob, type ProjectTimelineFilePreview,
} from "../project-timeline-api";
import { attachInlineHighlights, buildSplitRows, computeTextDiff, type DiffHunk, type DiffLine } from "../text-diff";
import "./project-timeline.css";

export function ProjectTimeline({ projects, onClose, onRegisterCurrentProject, onProjectsChanged, preferredProjectPath, refreshSignal }: {
  projects: ProjectRow[];
  onClose: () => void;
  onRegisterCurrentProject: () => Promise<number>;
  onProjectsChanged: () => Promise<void>;
  preferredProjectPath?: string | null;
  refreshSignal?: number;
}) {
  const matchedPreferredId = useMemo(() => {
    const target = preferredProjectPath?.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase();
    if (!target) return 0;
    return projects.find((row) => row.path.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase() === target)?.id ?? 0;
  }, [projects, preferredProjectPath]);
  const [projectId, setProjectId] = useState(matchedPreferredId || projects[0]?.id || 0);
  const project = projects.find((row) => row.id === projectId);
  const [snapshots, setSnapshots] = useState<ProjectSnapshot[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [name, setName] = useState("");
  const [note, setNote] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("current");
  const [job, setJob] = useState<ProjectTimelineJob | null>(null);
  const [diff, setDiff] = useState<ProjectTimelineDiff | null>(null);
  const [restoreTarget, setRestoreTarget] = useState<ProjectSnapshot | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);
  const [confirmRestore, setConfirmRestore] = useState(false);
  const [recoveryRequired, setRecoveryRequired] = useState(false);
  const [registering, setRegistering] = useState(false);
  const [projectPath, setProjectPath] = useState("");
  const [launching, setLaunching] = useState(false);
  const [lastOperation, setLastOperation] = useState<"capture" | "restore" | "recover" | null>(null);
  const [pollTick, setPollTick] = useState(0);
  const launchLock = useRef(false);
  const closeRef = useRef<HTMLButtonElement>(null);
  const active = useRef(true);

  const refresh = useCallback(async (signal?: AbortSignal) => {
    if (!projectId) { setLoading(false); return; }
    setLoading(true); setError("");
    try {
      const result = await listProjectSnapshots(projectId, signal);
      if (!signal?.aborted && active.current) {
        setSnapshots(result.snapshots);
        setRecoveryRequired(!!result.recoveryRequired);
        if (result.activeJob) {
          setJob(result.activeJob);
          try {
            const saved = JSON.parse(sessionStorage.getItem(`av.timeline:${projectId}:${result.activeJob.id}`) ?? "null") as { type?: "capture" | "restore" | "recover"; targetId?: string } | null;
            if (saved?.targetId) {
              setRestoreTarget(result.snapshots.find((s) => s.id === saved.targetId) ?? null);
            }
            if (saved?.type) setLastOperation(saved.type);
          } catch { /* Ignore malformed session metadata. */ }
        }
        setFrom((old) => old && result.snapshots.some((s) => s.id === old) ? old : result.snapshots[0]?.id ?? "");
        setTo((old) => old === "current" || result.snapshots.some((s) => s.id === old) ? old : "current");
      }
    } catch (e) { if (!signal?.aborted) setError(describeError(e)); }
    finally { if (!signal?.aborted) setLoading(false); }
  }, [projectId]);

  useEffect(() => {
    if (matchedPreferredId && projectId === 0) {
      setProjectId(matchedPreferredId);
    } else if (projectId === 0 && projects.length > 0) {
      setProjectId(projects[0]!.id);
    }
  }, [projectId, projects, matchedPreferredId]);

  useEffect(() => {
    if (!refreshSignal) return;
    void refresh();
  }, [refreshSignal, refresh]);

  useEffect(() => { active.current = true; closeRef.current?.focus(); const c = new AbortController(); void refresh(c.signal); return () => { active.current = false; c.abort(); }; }, [refresh]);
  useEffect(() => {
    if (!job || job.state === "done" || job.state === "failed") return;
    const controller = new AbortController();
    let retryTimer: number | undefined;
    const timer = window.setTimeout(() => void getProjectTimelineJob(projectId, job.id, controller.signal).then((next) => {
      if (controller.signal.aborted) return;
      setError("");
      setJob(next);
      if (next.state === "done") {
        if (next.result?.diff) setDiff(next.result.diff);
        else if (lastOperation === "restore" || lastOperation === "recover") {
          setDiff(null);
        }
        try { sessionStorage.removeItem(`av.timeline:${projectId}:${next.id}`); } catch { /* Session storage is optional. */ }
        void refresh();
      }
      if (next.state === "failed") void refresh();
    }).catch((e) => {
      if (controller.signal.aborted) return;
      setError(describeError(e));
      if (e instanceof ApiError && e.status === 404) {
        setJob((current) => current?.id === job.id ? { ...current, state: "failed", error: "任务记录不存在，请刷新项目时间线后确认状态。" } : current);
      } else {
        retryTimer = window.setTimeout(() => {
          if (!controller.signal.aborted) setPollTick((tick) => tick + 1);
        }, 1600);
      }
    }), 700);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
      if (retryTimer !== undefined) window.clearTimeout(retryTimer);
    };
  }, [job, projectId, refresh, pollTick, lastOperation]);

  const busy = job?.state === "queued" || job?.state === "running";
  const sorted = useMemo(() => [...snapshots].sort((a, b) => b.createdAt.localeCompare(a.createdAt)), [snapshots]);
  function selectProject(id: number) {
    setProjectId(id);
    setSnapshots([]);
    setDiff(null);
    setJob(null);
    setFrom("");
    setTo("current");
    setRestoreTarget(null);
    setDeleteTarget(null);
    setConfirmRestore(false);
    setRecoveryRequired(false);
    setLastOperation(null);
  }
  async function register(path?: string) {
    setRegistering(true);
    setError("");
    try {
      const id = path ? (await registerTimelineProject(path)).id : await onRegisterCurrentProject();
      if (path) await onProjectsChanged();
      if (id !== projectId) selectProject(id);
      setProjectPath("");
    } catch (e) { setError(describeError(e)); }
    finally { setRegistering(false); }
  }
  async function begin(operation: Parameters<typeof startProjectTimelineJob>[1], keepRestoreTarget = false) {
    if (launchLock.current || busy) return;
    launchLock.current = true;
    setLaunching(true);
    setError(""); setDiff(null); setConfirmRestore(false); setDeleteTarget(null);
    if (operation.type !== "compare" || !keepRestoreTarget) setRestoreTarget(null);
    setLastOperation(operation.type === "capture" || operation.type === "restore" || operation.type === "recover" ? operation.type : null);
    try {
      const started = await startProjectTimelineJob(projectId, operation);
      setJob(started);
      try { sessionStorage.setItem(`av.timeline:${projectId}:${started.id}`, JSON.stringify({ type: operation.type, ...(operation.type === "restore" ? { targetId: operation.snapshotId } : {}) })); } catch { /* Session storage is optional. */ }
    }
    catch (e) { setError(describeError(e)); }
    finally { launchLock.current = false; setLaunching(false); }
  }
  function previewRestore(snapshot: ProjectSnapshot) {
    if (launchLock.current || busy) return;
    setRestoreTarget(snapshot);
    void begin({ type: "compare", from: snapshot.id, to: "current" }, true);
  }
  async function confirmRestoreNow() {
    if (launchLock.current || busy || !restoreTarget || !diff?.token) return;
    launchLock.current = true;
    setLaunching(true);
    setConfirmRestore(false);
    try {
      setError(""); setLastOperation("restore"); setDiff(null);
      const started = await startProjectTimelineJob(projectId, { type: "restore", snapshotId: restoreTarget.id, token: diff.token });
      setJob(started);
      try { sessionStorage.setItem(`av.timeline:${projectId}:${started.id}`, JSON.stringify({ type: "restore", targetId: restoreTarget.id })); } catch { /* Session storage is optional. */ }
    }
    catch (e) { setError(describeError(e)); }
    finally { launchLock.current = false; setLaunching(false); }
  }
  async function recoverInterrupted() {
    if (launchLock.current || busy) return;
    launchLock.current = true;
    setLaunching(true);
    setError("");
    try {
      setLastOperation("recover");
      const started = await startProjectTimelineJob(projectId, { type: "recover" });
      setJob(started);
      try { sessionStorage.setItem(`av.timeline:${projectId}:${started.id}`, JSON.stringify({ type: "recover" })); } catch { /* Session storage is optional. */ }
    }
    catch (e) { setError(describeError(e)); }
    finally { launchLock.current = false; setLaunching(false); }
  }

  return <div className="backdrop" onClick={onClose}><section className="drawer project-timeline" role="dialog" aria-label="Unity 工程时间机器" onClick={(e) => e.stopPropagation()}>
    <header className="drawer-head"><div><h3>Unity 工程时间机器</h3><p>为工程创建命名快照、查看文件变化，并预览后恢复。</p></div><button className="btn" data-dialog-close ref={closeRef} onClick={onClose}>关闭</button></header>
    <div className="project-timeline-body">
      {!!projects.length && <label className="timeline-project">Unity 工程
        <select disabled={busy || launching || registering} value={projectId} onChange={(e) => selectProject(Number(e.target.value))}>
          {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
        <small>{project?.path}</small>
      </label>}
      <details className="timeline-register" open={!projects.length || undefined}>
        <summary>登记 Unity 工程</summary>
        <form className="row wrap" onSubmit={(e) => {
          e.preventDefault();
          if (projectPath.trim() && !busy && !launching && !registering) void register(projectPath.trim());
        }}>
          <input value={projectPath} onChange={(e) => setProjectPath(e.target.value)}
            aria-label="Unity 工程文件夹路径" placeholder="Unity 工程文件夹路径" />
          <button className="btn" disabled={registering || busy || launching || !projectPath.trim()}>登记此路径</button>
          <button className="btn" type="button" disabled={registering || busy || launching}
            onClick={() => void register()}>{registering ? "正在登记…" : "登记当前打开的工程"}</button>
        </form>
      </details>
      {error && <div className="err timeline-message" role="alert">{error}</div>}
      {project && <>
        <div className="timeline-capture"><div><strong>创建快照</strong><span>先在 Unity 中保存编辑，再为当前工程创建快照。</span></div>
          <div className="timeline-capture-fields"><input value={name} onChange={(e) => setName(e.target.value)} maxLength={80} placeholder="快照名称，例如：角色材质调整前" aria-label="快照名称" />
            <input value={note} onChange={(e) => setNote(e.target.value)} maxLength={500} placeholder="备注（可选）" aria-label="快照备注" />
            <button className="btn primary" disabled={busy || launching || recoveryRequired || !name.trim()} onClick={() => void begin({ type: "capture", name: name.trim(), note: note.trim() || undefined })}>{busy || launching ? "处理中…" : "创建快照"}</button></div>
        </div>
        {recoveryRequired && <div className="timeline-recovery" role="alert"><strong>检测到中断的恢复操作</strong><p>先关闭 Unity，确认项目文件没有被占用，再撤销未完成的恢复操作。</p><button className="btn danger" disabled={busy} onClick={() => void recoverInterrupted()}>撤销中断的恢复</button></div>}
        {busy && <div className="timeline-progress" role="status"><span className="timeline-spinner" />{phaseText(job?.phase, job?.state)}{job?.processed != null && <> · 已处理 {job.processed} 个</>}</div>}
        {job?.state === "failed" && <div className="err timeline-message" role="alert">操作失败：{job.error || "请重试"}</div>}
        {job?.state === "done" && job.operation === "capture" && job.result?.snapshot && <div className="ok timeline-message" role="status">快照“{job.result.snapshot.name}”已创建。</div>}
        {job?.state === "done" && job.operation === "restore" && <div className="ok timeline-message" role="status">已恢复至“{job.result?.snapshot?.name ?? "所选快照"}”，并保存恢复前备份。</div>}
        {job?.state === "done" && lastOperation === "recover" && <div className="ok timeline-message" role="status">已撤销中断的恢复操作。</div>}
        {job?.state === "done" && job.result?.deletion && <div className="ok timeline-message" role="status">
          已删除快照“{job.result.deletion.snapshot.name}”，回收 {formatBytes(job.result.deletion.reclaimedBytes)}。
          {job.result.deletion.cleanupFailures > 0 && `有 ${job.result.deletion.cleanupFailures} 个内容文件暂未清理。`}
        </div>}
        <div className="timeline-compare"><div><strong>比较快照</strong><span>选择两个时间点，检查新增、修改和删除的文件。</span></div>
          <select value={from} onChange={(e) => setFrom(e.target.value)} aria-label="比较起点"><option value="">选择快照</option>{sorted.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}</select>
          <span className="timeline-arrow">→</span><select value={to} onChange={(e) => setTo(e.target.value)} aria-label="比较终点"><option value="current">当前项目</option>{sorted.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}</select>
          <button className="btn" disabled={busy || recoveryRequired || !from || from === to} onClick={() => void begin({ type: "compare", from, to })}>比较</button>
        </div>
        {diff && <DiffView key={job?.id} projectId={projectId} jobId={job?.id} diff={diff} restoreMode={!!restoreTarget} onRestore={() => setConfirmRestore(true)} />}
        <div className="timeline-list-head"><h4>快照</h4><button className="btn tiny" disabled={loading || busy} onClick={() => void refresh()}>刷新</button></div>
        {loading ? <div className="timeline-empty">正在读取快照…</div> : !sorted.length ? <div className="timeline-empty">暂无快照。创建第一个快照，记录项目当前状态。</div> : <ol className="timeline-list">{sorted.map((s) => <li key={s.id} className="timeline-entry"><div className="timeline-dot" /><div className="timeline-card"><div className="timeline-card-top"><div><strong>{s.name}</strong>{s.kind === "before_restore" && <span className="timeline-badge">恢复前备份</span>}</div><time>{formatDate(s.createdAt)}</time></div>
          {s.note && <p>{s.note}</p>}<div className="timeline-meta">{s.files.toLocaleString()} 个文件 · {formatBytes(s.bytes)} · 新增存储 {formatBytes(s.storedBytes)}</div>
          <div className="timeline-actions">
            <button className="btn tiny" disabled={busy || recoveryRequired} onClick={() => {
              setFrom(s.id); setTo("current"); void begin({ type: "compare", from: s.id, to: "current" });
            }}>与当前比较</button>
            <button className="btn tiny" disabled={busy || recoveryRequired} onClick={() => previewRestore(s)}>预览恢复</button>
            <button className="btn tiny" disabled={busy || launching || recoveryRequired} aria-expanded={deleteTarget === s.id}
              onClick={() => setDeleteTarget((open) => open === s.id ? null : s.id)}>删除快照</button>
          </div>
          {deleteTarget === s.id && <div className="timeline-delete-confirm">
            <p>删除后将无法恢复至“{s.name}”。只有此快照使用的内容会被回收。</p>
            <div className="timeline-actions">
              <button className="btn tiny" onClick={() => setDeleteTarget(null)}>取消</button>
              <button className="btn tiny danger" disabled={busy || launching || recoveryRequired}
                onClick={() => void begin({ type: "delete", snapshotId: s.id, confirmed: true })}>确认删除</button>
            </div>
          </div>}
        </div></li>)}</ol>}
      </>}
    </div>
    {confirmRestore && restoreTarget && (typeof document !== "undefined"
      ? createPortal(
          <div className="timeline-confirm-backdrop" role="presentation" onClick={() => setConfirmRestore(false)}>
            <div className="timeline-confirm" role="alertdialog" aria-labelledby="timeline-confirm-title" onClick={(e) => e.stopPropagation()}>
              <h4 id="timeline-confirm-title">确认恢复项目？</h4>
              <p>将完整恢复到“{restoreTarget.name}”。当前项目会先自动创建恢复前备份快照。请先关闭 Unity，确保项目文件没有被占用。</p>
              <div>
                <button className="btn" onClick={() => setConfirmRestore(false)}>返回检查</button>
                <button className="btn danger" disabled={!diff?.token || busy || launching} onClick={() => void confirmRestoreNow()}>确认完整恢复</button>
              </div>
            </div>
          </div>,
          document.body,
        )
      : null)}
  </section></div>;
}

function DiffView({ projectId, jobId, diff, restoreMode, onRestore }: { projectId: number; jobId?: string; diff: ProjectTimelineDiff; restoreMode: boolean; onRestore: () => void }) {
  const counts = restoreMode ? { added: diff.removed, modified: diff.modified, removed: diff.added } : diff;
  const labels = restoreMode ? { added: "将恢复", modified: "将覆盖", removed: "将移除" } : { added: "新增", modified: "修改", removed: "删除" };
  return <section className="timeline-diff" aria-label="文件变化预览"><div className="timeline-diff-head"><strong>{restoreMode ? "恢复预览" : "文件变化"}</strong><div><span className="diff-added">+{counts.added} {labels.added}</span><span className="diff-modified">~{counts.modified} {labels.modified}</span><span className="diff-removed">−{counts.removed} {labels.removed}</span></div></div>
    {restoreMode && <p className="timeline-restore-note">恢复范围为 Assets、Packages、ProjectSettings。请先关闭 Unity，执行时会自动保存当前工程快照。</p>}
    <ul>{diff.entries.map((entry, index) => <li key={`${entry.path}:${index}`}><span className={`diff-kind ${restoreMode ? (entry.kind === "added" ? "removed" : entry.kind === "removed" ? "added" : "modified") : entry.kind}`}>{restoreMode ? (entry.kind === "added" ? "−" : entry.kind === "removed" ? "+" : "~") : entry.kind === "added" ? "+" : entry.kind === "removed" ? "−" : "~"}</span><code>{entry.path}</code><small>{entry.beforeBytes != null || entry.afterBytes != null ? `${entry.beforeBytes == null ? "—" : formatBytes(entry.beforeBytes)} → ${entry.afterBytes == null ? "—" : formatBytes(entry.afterBytes)}` : ""}</small>{jobId && canPreviewTimelineFile(entry.path) && <TimelineTextPreview projectId={projectId} jobId={jobId} path={entry.path} />}</li>)}</ul>
    {diff.truncated && <div className="hint">文件列表已截断；上方统计包含全部变化。</div>}
    {restoreMode && <button className="btn danger timeline-restore-button" disabled={!diff.token || diff.total === 0} onClick={onRestore}>继续到恢复确认</button>}
  </section>;
}

function DiffCodeText({ line }: { line: DiffLine }) {
  if (!line.spans) return <>{line.text || "\u00A0"}</>;
  return (
    <>
      {line.spans.map((sp, i) => sp.changed
        ? <mark key={i} className={`gd-mark gd-mark-${line.kind}`}>{sp.text}</mark>
        : <span key={i}>{sp.text}</span>)}
    </>
  );
}

function TimelineTextPreview({ projectId, jobId, path }: { projectId: number; jobId: string; path: string }) {
  const [open, setOpen] = useState(false);
  const [preview, setPreview] = useState<ProjectTimelineFilePreview | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [viewMode, setViewMode] = useState<"unified" | "split">("unified");

  useEffect(() => {
    if (!open || preview) return;
    const controller = new AbortController();
    setLoading(true); setError("");
    void getProjectTimelineFilePreview(projectId, jobId, path, controller.signal)
      .then((result) => { if (!controller.signal.aborted) setPreview(result); })
      .catch((e) => { if (!controller.signal.aborted) setError(describeError(e)); })
      .finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [open, preview, projectId, jobId, path]);

  const diff = useMemo(() => {
    if (!preview || preview.unavailable) return null;
    if (preview.diff) {
      const hunks: DiffHunk[] = preview.diff.hunks.map((h) => {
        const lines: DiffLine[] = h.lines.map((l) => ({
          kind: l.kind,
          text: l.text,
          oldLine: l.oldLine,
          newLine: l.newLine,
        }));
        attachInlineHighlights(lines);
        return { ...h, lines };
      });
      return {
        hunks,
        added: preview.diff.added,
        removed: preview.diff.removed,
        unchanged: preview.diff.unchanged,
        truncatedDiff: preview.diff.truncatedDiff,
        truncatedHunks: !!preview.diff.truncatedHunks,
      };
    }
    const local = computeTextDiff(preview.before, preview.after, 3);
    return {
      hunks: local.hunks,
      added: local.added,
      removed: local.removed,
      unchanged: local.unchanged,
      truncatedDiff: local.truncatedDiff,
      truncatedHunks: false,
    };
  }, [preview]);
  const hasChanges = !!diff && (diff.added > 0 || diff.removed > 0);
  const hasBefore = preview?.hasBefore ?? (preview?.before != null);
  const hasAfter = preview?.hasAfter ?? (preview?.after != null);

  return (
    <div className="timeline-text-preview">
      <button type="button" className="btn tiny" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        {open ? "收起内容" : "查看内容"}
      </button>
      {open && (
        <div className="timeline-text-preview-body">
          {loading ? (
            <span>正在读取文本内容…</span>
          ) : error ? (
            <span className="err" role="alert">{error}</span>
          ) : preview?.unavailable ? (
            <span>{preview.unavailable}</span>
          ) : diff ? (
            <div className="gd-wrap">
              <div className="gd-bar">
                <div className="gd-stats">
                  <span className="gd-stat-add">+{diff.added}</span>
                  <span className="gd-stat-del">−{diff.removed}</span>
                  <span className="hint">
                    {!hasChanges
                      ? "文本内容完全一致"
                      : `${diff.hunks.length} 处改动片段（仅显示修改上下 3 行）${diff.truncatedDiff ? " · 差异较大，按块对比" : ""}${diff.truncatedHunks ? " · 改动过多，已截断后续片段" : ""}`}
                  </span>
                </div>
                <div className="gd-controls">
                  <div className="seg" role="group" aria-label="对比视图">
                    <button type="button" className={viewMode === "unified" ? "on" : ""} onClick={() => setViewMode("unified")}>Git 统一</button>
                    <button type="button" className={viewMode === "split" ? "on" : ""} onClick={() => setViewMode("split")}>左右分栏</button>
                  </div>
                </div>
              </div>

              {!hasChanges ? (
                <div className="hint" style={{ padding: "8px 10px" }}>文本内容无行级改动。</div>
              ) : viewMode === "unified" ? (
                <div className="gd-scroll">
                  <table className="gd-table gd-unified">
                    <tbody>
                      {diff.hunks.map((hunk, hi) => (
                        <FragmentHunkUnified key={hi} header={hunk.header} lines={hunk.lines} />
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : (
                <div className="gd-scroll">
                  <table className="gd-table gd-split">
                    <thead>
                      <tr>
                        <th colSpan={3}>起点版本{!hasBefore ? "（不存在）" : ""}</th>
                        <th colSpan={3}>终点版本{!hasAfter ? "（不存在）" : ""}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {diff.hunks.map((hunk, hi) => (
                        <FragmentHunkSplit key={hi} header={hunk.header} lines={hunk.lines} />
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          ) : (
            <span>没有可显示的文本内容。</span>
          )}
        </div>
      )}
    </div>
  );
}

function FragmentHunkUnified({ header, lines }: { header: string; lines: DiffLine[] }) {
  return (
    <>
      {header && (
        <tr className="gd-hunk-row">
          <td colSpan={4}>{header}</td>
        </tr>
      )}
      {lines.map((line, i) => (
        <tr key={i} className={`gd-row gd-${line.kind}`}>
          <td className="gd-ln">{line.oldLine ?? ""}</td>
          <td className="gd-ln">{line.newLine ?? ""}</td>
          <td className="gd-sign">{line.kind === "add" ? "+" : line.kind === "del" ? "−" : " "}</td>
          <td className="gd-code"><DiffCodeText line={line} /></td>
        </tr>
      ))}
    </>
  );
}

function FragmentHunkSplit({ header, lines }: { header: string; lines: DiffLine[] }) {
  const rows = useMemo(() => buildSplitRows(lines), [lines]);
  return (
    <>
      {header && (
        <tr className="gd-hunk-row">
          <td colSpan={6}>{header}</td>
        </tr>
      )}
      {rows.map((r, i) => (
        <tr key={i} className="gd-split-row">
          <td className={`gd-ln gd-${r.left?.kind ?? "empty"}`}>{r.left?.oldLine ?? ""}</td>
          <td className={`gd-sign gd-${r.left?.kind ?? "empty"}`}>{r.left?.kind === "del" ? "−" : " "}</td>
          <td className={`gd-code gd-split-left gd-${r.left?.kind ?? "empty"}`}>{r.left ? <DiffCodeText line={r.left} /> : "\u00A0"}</td>
          <td className={`gd-ln gd-${r.right?.kind ?? "empty"}`}>{r.right?.newLine ?? ""}</td>
          <td className={`gd-sign gd-${r.right?.kind ?? "empty"}`}>{r.right?.kind === "add" ? "+" : " "}</td>
          <td className={`gd-code gd-${r.right?.kind ?? "empty"}`}>{r.right ? <DiffCodeText line={r.right} /> : "\u00A0"}</td>
        </tr>
      ))}
    </>
  );
}

function phaseText(phase?: string, state?: string): string {
  const labels: Record<string, string> = { queued: "等待处理", checking: "检查项目", capturing_before_restore: "创建恢复前备份", staging: "准备恢复文件", verifying: "校验恢复内容", swapping: "应用恢复内容", cleanup: "清理临时文件", complete: "完成", recovery_check: "检查中断状态", recovery_rollback: "撤销未完成恢复", recovery_cleanup: "清理恢复文件", recovery_complete: "撤销完成", delete_checking: "检查快照引用", delete_reclaiming: "回收未引用的内容" };
  return labels[phase ?? ""] ?? (state === "queued" ? labels.queued : "正在处理项目文件");
}
