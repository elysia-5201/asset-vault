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
import { useI18n } from "../i18n";
import { tWorkbench, useWorkbenchT } from "../i18n/modules/workbench";
import "./project-timeline.css";

export function ProjectTimeline({ projects, onClose, onRegisterCurrentProject, onProjectsChanged, preferredProjectPath, refreshSignal, embedded }: {
  projects: ProjectRow[];
  onClose: () => void;
  onRegisterCurrentProject: () => Promise<number>;
  onProjectsChanged: () => Promise<void>;
  preferredProjectPath?: string | null;
  refreshSignal?: number;
  embedded?: boolean;
}) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const matchedPreferredId = useMemo(() => {
    const target = preferredProjectPath?.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase();
    if (!target) return 0;
    return projects.find((row) => row.path.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase() === target)?.id ?? 0;
  }, [projects, preferredProjectPath]);
  const [projectId, setProjectId] = useState(matchedPreferredId || projects[0]?.id || 0);
  const project = projects.find((row) => row.id === projectId);
  const [snapshots, setSnapshots] = useState<ProjectSnapshot[]>([]);
  const [snapshotTab, setSnapshotTab] = useState<"all" | "mine" | "ai">("all");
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
  const lastPreferredRef = useRef<number>(matchedPreferredId);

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
        const newest = [...result.snapshots].sort((a, b) => b.createdAt.localeCompare(a.createdAt))[0];
        setFrom((old) => old && result.snapshots.some((s) => s.id === old) ? old : newest?.id ?? "");
        setTo((old) => old === "current" || result.snapshots.some((s) => s.id === old) ? old : "current");
      }
    } catch (e) { if (!signal?.aborted) setError(describeError(e)); }
    finally { if (!signal?.aborted) setLoading(false); }
  }, [projectId]);

  useEffect(() => {
    if (matchedPreferredId && matchedPreferredId !== lastPreferredRef.current) {
      lastPreferredRef.current = matchedPreferredId;
      selectProject(matchedPreferredId);
    } else if (projectId === 0) {
      if (matchedPreferredId) {
        lastPreferredRef.current = matchedPreferredId;
        setProjectId(matchedPreferredId);
      } else if (projects.length > 0) {
        setProjectId(projects[0]!.id);
      }
    }
  }, [projectId, projects, matchedPreferredId]);

  useEffect(() => {
    if (!refreshSignal) return;
    void refresh();
  }, [refreshSignal, refresh]);

  useEffect(() => { if (!embedded) closeRef.current?.focus(); }, [embedded]);
  useEffect(() => { active.current = true; const c = new AbortController(); void refresh(c.signal); return () => { active.current = false; c.abort(); }; }, [refresh]);
  useEffect(() => {
    if (!job || job.state === "done" || job.state === "failed") return;
    const controller = new AbortController();
    let retryTimer: number | undefined;
    const timer = window.setTimeout(() => void getProjectTimelineJob(projectId, job.id, controller.signal).then((next) => {
      if (controller.signal.aborted) return;
      setError("");
      setJob(next);
      if (next.state === "done") {
        if (next.operation === "capture" || lastOperation === "capture") {
          setName("");
          setNote("");
        }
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
        setJob((current) => current?.id === job.id ? { ...current, state: "failed", error: tWorkbench("tl.jobNotFound") } : current);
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
  const mineSnapshots = useMemo(() => sorted.filter((s) => s.kind !== "ai_auto"), [sorted]);
  const aiSnapshots = useMemo(() => sorted.filter((s) => s.kind === "ai_auto"), [sorted]);
  const visibleSnapshots = useMemo(
    () => (snapshotTab === "mine" ? mineSnapshots : snapshotTab === "ai" ? aiSnapshots : sorted),
    [snapshotTab, mineSnapshots, aiSnapshots, sorted],
  );
  const renderCompareOptions = () => {
    if (mineSnapshots.length > 0 && aiSnapshots.length > 0) {
      return <>
        <optgroup label={tw("tl.groupMine")}>{mineSnapshots.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}</optgroup>
        <optgroup label={tw("tl.groupAi")}>{aiSnapshots.map((s) => <option key={s.id} value={s.id}>🤖 {s.name}</option>)}</optgroup>
      </>;
    }
    return sorted.map((s) => <option key={s.id} value={s.id}>{s.kind === "ai_auto" ? `🤖 ${s.name}` : s.name}</option>);
  };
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

  const body = <>
    <div className="project-timeline-body">
      {!!projects.length && <label className="timeline-project">{t("timeline.projectLabel")}
        <select disabled={busy || launching || registering} value={projectId} onChange={(e) => selectProject(Number(e.target.value))}>
          {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
        <small>{project?.path}</small>
      </label>}
      <details className="timeline-register" open={!projects.length || undefined}>
        <summary>{t("timeline.registerSummary")}</summary>
        <form className="row wrap" onSubmit={(e) => {
          e.preventDefault();
          if (projectPath.trim() && !busy && !launching && !registering) void register(projectPath.trim());
        }}>
          <input value={projectPath} onChange={(e) => setProjectPath(e.target.value)}
            aria-label={t("timeline.registerPlaceholder")} placeholder={t("timeline.registerPlaceholder")} />
          <button className="btn" disabled={registering || busy || launching || !projectPath.trim()}>{t("timeline.registerPathBtn")}</button>
          <button className="btn" type="button" disabled={registering || busy || launching}
            onClick={() => void register()}>{registering ? t("timeline.registering") : t("timeline.registerCurrentBtn")}</button>
        </form>
      </details>
      {error && <div className="err timeline-message" role="alert">{error}</div>}
      {project && <>
        <div className="timeline-capture"><div><strong>{t("timeline.captureTitle")}</strong><span>{t("timeline.captureHint")}</span></div>
          <div className="timeline-capture-fields"><input value={name} onChange={(e) => setName(e.target.value)} maxLength={80} placeholder={t("timeline.namePlaceholder")} aria-label={t("timeline.namePlaceholder")} />
            <input value={note} onChange={(e) => setNote(e.target.value)} maxLength={500} placeholder={t("timeline.notePlaceholder")} aria-label={t("timeline.notePlaceholder")} />
            <button className="btn primary" disabled={busy || launching || recoveryRequired || !name.trim()} onClick={() => void begin({ type: "capture", name: name.trim(), note: note.trim() || undefined })}>{busy || launching ? t("timeline.processing") : t("timeline.captureBtn")}</button></div>
        </div>
        {recoveryRequired && <div className="timeline-recovery" role="alert"><strong>{t("timeline.recoveryTitle")}</strong><p>{t("timeline.recoveryHint")}</p><button className="btn danger" disabled={busy} onClick={() => void recoverInterrupted()}>{t("timeline.recoveryBtn")}</button></div>}
        {busy && <div className="timeline-progress" role="status"><span className="timeline-spinner" />{phaseText(job?.phase, job?.state, tw)}{job?.processed != null && <>{tw("tl.processedCount", { count: job.processed })}</>}</div>}
        {job?.state === "failed" && <div className="err timeline-message" role="alert">{tw("tl.jobFailed", { error: job.error || tw("tl.retryFallback") })}</div>}
        {job?.state === "done" && job.operation === "capture" && job.result?.snapshot && <div className="ok timeline-message" role="status">{tw("tl.captureDone", { name: job.result.snapshot.name })}</div>}
        {job?.state === "done" && job.operation === "restore" && <div className="ok timeline-message" role="status">{tw("tl.restoreDone", { name: job.result?.snapshot?.name ?? tw("tl.selectedSnap") })}</div>}
        {job?.state === "done" && lastOperation === "recover" && <div className="ok timeline-message" role="status">{tw("tl.recoverDone")}</div>}
        {job?.state === "done" && job.result?.deletion && <div className="ok timeline-message" role="status">
          {tw("tl.deleteDone", { name: job.result.deletion.snapshot.name, bytes: formatBytes(job.result.deletion.reclaimedBytes) })}
          {job.result.deletion.cleanupFailures > 0 && tw("tl.cleanupFailures", { count: job.result.deletion.cleanupFailures })}
        </div>}
        <div className="timeline-compare"><div><strong>{t("timeline.compareTitle")}</strong><span>{t("timeline.compareHint")}</span></div>
          <select value={from} onChange={(e) => setFrom(e.target.value)} aria-label={tw("tl.compareFrom")}><option value="">{t("timeline.selectSnapshot")}</option>{renderCompareOptions()}</select>
          <span className="timeline-arrow">→</span><select value={to} onChange={(e) => setTo(e.target.value)} aria-label={tw("tl.compareTo")}><option value="current">{t("timeline.currentProject")}</option>{renderCompareOptions()}</select>
          <button className="btn" disabled={busy || recoveryRequired || !from || from === to} onClick={() => void begin({ type: "compare", from, to })}>{t("timeline.compareBtn")}</button>
        </div>
        {diff && <DiffView key={job?.id} projectId={projectId} jobId={job?.id} diff={diff} restoreMode={!!restoreTarget} onRestore={() => setConfirmRestore(true)} />}
        <div className="timeline-list-head">
          <div className="timeline-list-head-left">
            <h4>{t("timeline.snapshotsTitle")}</h4>
            <div className="timeline-filter-tabs" role="tablist" aria-label={t("timeline.snapshotsTitle")}>
              <button type="button" role="tab" aria-selected={snapshotTab === "all"} className={"timeline-filter-tab" + (snapshotTab === "all" ? " active" : "")} onClick={() => setSnapshotTab("all")}>{tw("tl.filterAll", { count: sorted.length })}</button>
              <button type="button" role="tab" aria-selected={snapshotTab === "mine"} className={"timeline-filter-tab" + (snapshotTab === "mine" ? " active" : "")} onClick={() => setSnapshotTab("mine")}>{tw("tl.filterMine", { count: mineSnapshots.length })}</button>
              <button type="button" role="tab" aria-selected={snapshotTab === "ai"} className={"timeline-filter-tab ai" + (snapshotTab === "ai" ? " active" : "")} onClick={() => setSnapshotTab("ai")}>🤖 {tw("tl.filterAi", { count: aiSnapshots.length })}</button>
            </div>
          </div>
          <button className="btn tiny" disabled={loading || busy} onClick={() => void refresh()}>{t("common.refresh")}</button>
        </div>
        {loading ? <div className="timeline-empty">{t("timeline.loadingSnapshots")}</div> : !sorted.length ? <div className="timeline-empty">{t("timeline.emptySnapshots")}</div> : !visibleSnapshots.length ? <div className="timeline-empty">{snapshotTab === "ai" ? tw("tl.emptyAi") : tw("tl.emptyMine")}</div> : <ol className="timeline-list">{visibleSnapshots.map((s) => <li key={s.id} className={"timeline-entry" + (s.kind === "ai_auto" ? " ai-auto" : "")}><div className="timeline-dot" /><div className="timeline-card"><div className="timeline-card-top"><div><strong>{s.name}</strong>{s.kind === "ai_auto" && <span className="timeline-badge ai">🤖 {tw("tl.aiAutoBadge")}</span>}{s.kind === "before_restore" && <span className="timeline-badge">{t("timeline.beforeRestoreBadge")}</span>}</div><time>{formatDate(s.createdAt)}</time></div>
          {s.note && <p>{s.note}</p>}<div className="timeline-meta">{t("timeline.filesMeta", { files: s.files.toLocaleString(), bytes: formatBytes(s.bytes), stored: formatBytes(s.storedBytes) })}</div>
          <div className="timeline-actions">
            <button className="btn tiny" disabled={busy || recoveryRequired} onClick={() => {
              setFrom(s.id); setTo("current"); void begin({ type: "compare", from: s.id, to: "current" });
            }}>{t("timeline.compareCurrent")}</button>
            <button className="btn tiny" disabled={busy || recoveryRequired} onClick={() => previewRestore(s)}>{t("timeline.previewRestore")}</button>
            <button className="btn tiny" disabled={busy || launching || recoveryRequired} aria-expanded={deleteTarget === s.id}
              onClick={() => setDeleteTarget((open) => open === s.id ? null : s.id)}>{t("timeline.deleteSnapshot")}</button>
          </div>
          {deleteTarget === s.id && <div className="timeline-delete-confirm">
            <p>{tw("tl.deleteWarn", { name: s.name })}</p>
            <div className="timeline-actions">
              <button className="btn tiny" onClick={() => setDeleteTarget(null)}>{t("common.cancel")}</button>
              <button className="btn tiny danger" disabled={busy || launching || recoveryRequired}
                onClick={() => void begin({ type: "delete", snapshotId: s.id, confirmed: true })}>{t("timeline.confirmDelete")}</button>
            </div>
          </div>}
        </div></li>)}</ol>}
      </>}
    </div>
    {confirmRestore && restoreTarget && (typeof document !== "undefined"
      ? createPortal(
          <div className="timeline-confirm-backdrop" role="presentation" onClick={() => setConfirmRestore(false)}>
            <div className="timeline-confirm" role="alertdialog" aria-labelledby="timeline-confirm-title" onClick={(e) => e.stopPropagation()}>
              <h4 id="timeline-confirm-title">{t("timeline.confirmRestoreTitle")}</h4>
              <p>{tw("tl.restoreConfirmBody", { name: restoreTarget.name })}</p>
              <div>
                <button className="btn" onClick={() => setConfirmRestore(false)}>{t("timeline.confirmRestoreCancel")}</button>
                <button className="btn danger" disabled={!diff?.token || busy || launching} onClick={() => void confirmRestoreNow()}>{t("timeline.confirmRestoreOk")}</button>
              </div>
            </div>
          </div>,
          document.body,
        )
      : null)}
  </>;

  if (embedded) {
    return <section className="embedded-panel project-timeline" aria-label={t("timeline.title")}>{body}</section>;
  }

  return <div className="backdrop" onClick={onClose}><section className="drawer project-timeline" role="dialog" aria-label={t("timeline.title")} onClick={(e) => e.stopPropagation()}>
    <header className="drawer-head"><div><h3>{t("timeline.title")}</h3><p>{t("timeline.subtitle")}</p></div><button className="btn" data-dialog-close ref={closeRef} onClick={onClose}>{t("common.close")}</button></header>
    {body}
  </section></div>;
}

function DiffView({ projectId, jobId, diff, restoreMode, onRestore }: { projectId: number; jobId?: string; diff: ProjectTimelineDiff; restoreMode: boolean; onRestore: () => void }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const counts = restoreMode ? { added: diff.removed, modified: diff.modified, removed: diff.added } : diff;
  const labels = restoreMode
    ? { added: t("timeline.diffWillRestore"), modified: t("timeline.diffWillOverwrite"), removed: t("timeline.diffWillRemove") }
    : { added: t("timeline.diffAdded"), modified: t("timeline.diffModified"), removed: t("timeline.diffRemoved") };
  return <section className="timeline-diff" aria-label={restoreMode ? t("timeline.restorePreview") : t("timeline.fileChanges")}><div className="timeline-diff-head"><strong>{restoreMode ? t("timeline.restorePreview") : t("timeline.fileChanges")}</strong><div><span className="diff-added">+{counts.added} {labels.added}</span><span className="diff-modified">~{counts.modified} {labels.modified}</span><span className="diff-removed">−{counts.removed} {labels.removed}</span></div></div>
    {restoreMode && <p className="timeline-restore-note">{tw("tl.restoreScope")}</p>}
    <ul>{diff.entries.map((entry, index) => <li key={`${entry.path}:${index}`}><span className={`diff-kind ${restoreMode ? (entry.kind === "added" ? "removed" : entry.kind === "removed" ? "added" : "modified") : entry.kind}`}>{restoreMode ? (entry.kind === "added" ? "−" : entry.kind === "removed" ? "+" : "~") : entry.kind === "added" ? "+" : entry.kind === "removed" ? "−" : "~"}</span><code>{entry.path}</code><small>{entry.beforeBytes != null || entry.afterBytes != null ? `${entry.beforeBytes == null ? "—" : formatBytes(entry.beforeBytes)} → ${entry.afterBytes == null ? "—" : formatBytes(entry.afterBytes)}` : ""}</small>{jobId && canPreviewTimelineFile(entry.path) && <TimelineTextPreview projectId={projectId} jobId={jobId} path={entry.path} />}</li>)}</ul>
    {diff.truncated && <div className="hint">{tw("tl.diffTruncated")}</div>}
    {restoreMode && <button className="btn danger timeline-restore-button" disabled={!diff.token || diff.total === 0} onClick={onRestore}>{t("timeline.continueRestore")}</button>}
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
  const { t } = useI18n();
  const tw = useWorkbenchT();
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
        {open ? t("timeline.hideContent") : t("timeline.viewContent")}
      </button>
      {open && (
        <div className="timeline-text-preview-body">
          {loading ? (
            <span>{tw("tl.loadingText")}</span>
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
                      ? tw("tl.textIdentical")
                      : `${tw("tl.hunksSummary", { count: diff.hunks.length })}${diff.truncatedDiff ? tw("tl.hunksTruncDiff") : ""}${diff.truncatedHunks ? tw("tl.hunksTruncHunks") : ""}`}
                  </span>
                </div>
                <div className="gd-controls">
                  <div className="seg" role="group" aria-label={tw("tl.diffViewAria")}>
                    <button type="button" className={viewMode === "unified" ? "on" : ""} onClick={() => setViewMode("unified")}>{t("timeline.diffUnified")}</button>
                    <button type="button" className={viewMode === "split" ? "on" : ""} onClick={() => setViewMode("split")}>{t("timeline.diffSplit")}</button>
                  </div>
                </div>
              </div>

              {!hasChanges ? (
                <div className="hint" style={{ padding: "8px 10px" }}>{tw("tl.noLineDiff")}</div>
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
                        <th colSpan={3}>{tw("tl.fromVer")}{!hasBefore ? tw("tl.notExist") : ""}</th>
                        <th colSpan={3}>{tw("tl.toVer")}{!hasAfter ? tw("tl.notExist") : ""}</th>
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
            <span>{tw("tl.noTextContent")}</span>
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

function phaseText(phase?: string, state?: string, tw: (k: Parameters<typeof tWorkbench>[0]) => string = (k) => tWorkbench(k)): string {
  const keys = {
    queued: "tl.phase.queued", checking: "tl.phase.checking", capturing_before_restore: "tl.phase.capturing_before_restore",
    staging: "tl.phase.staging", verifying: "tl.phase.verifying", swapping: "tl.phase.swapping",
    cleanup: "tl.phase.cleanup", complete: "tl.phase.complete", recovery_check: "tl.phase.recovery_check",
    recovery_rollback: "tl.phase.recovery_rollback", recovery_cleanup: "tl.phase.recovery_cleanup",
    recovery_complete: "tl.phase.recovery_complete", delete_checking: "tl.phase.delete_checking", delete_reclaiming: "tl.phase.delete_reclaiming",
  } as const;
  const key = phase && phase in keys ? keys[phase as keyof typeof keys] : undefined;
  return key ? tw(key) : state === "queued" ? tw("tl.phase.queued") : tw("tl.phase.default");
}
