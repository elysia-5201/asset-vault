import { useEffect, useMemo, useRef, useState } from "react";
import { ApiError, describeError, pingUnityAsset, recordAgentRollbackNote, restoreUnitySceneBackup, undoUnityGroup } from "../../api";
import type { AgentMessage, AgentThread } from "../../types";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";
import {
  getProjectTimelineJob,
  startProjectTimelineJob,
  type ProjectTimelineDiff,
  type ProjectTimelineJob,
} from "../../project-timeline-api";
import { partitionTimelineDriftEntries, type AgentChangelogSummary, type TimeMachineSnapshotRef } from "./agentChangelog";

export type AgentChangelogCardProps = {
  changelog: AgentChangelogSummary;
  defaultOpen: boolean;
  unityConnected: boolean;
  projectPath: string;
  activeThreadId?: number | null;
  onRollbackNoteRecorded?: (msg: AgentMessage, thread?: AgentThread) => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
};

type TmRollbackPhase = "idle" | "comparing" | "confirming" | "restoring";
type TmActionMode = "rollback" | "redo";

const MAX_TIMELINE_POLL_MS = 5 * 60 * 1000;
const MAX_TRANSIENT_POLL_ERRORS = 3;

function sleepAbortable(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(new DOMException("Aborted", "AbortError"));
      return;
    }
    const timer = window.setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      window.clearTimeout(timer);
      reject(new DOMException("Aborted", "AbortError"));
    };
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

async function pollTimelineJob(
  projectId: number,
  jobId: string,
  signal: AbortSignal,
  timeoutMessage: string,
  onProgress: (job: ProjectTimelineJob) => void,
): Promise<ProjectTimelineJob> {
  const deadline = Date.now() + MAX_TIMELINE_POLL_MS;
  let transientErrors = 0;

  for (;;) {
    if (Date.now() >= deadline) {
      throw new Error(timeoutMessage);
    }
    await sleepAbortable(transientErrors > 0 ? 1000 : 500, signal);
    let next: ProjectTimelineJob;
    try {
      next = await getProjectTimelineJob(projectId, jobId, signal);
      transientErrors = 0;
    } catch (e) {
      if (signal.aborted) throw e;
      const isClientErr = e instanceof ApiError && e.status >= 400 && e.status < 500;
      if (isClientErr || transientErrors >= MAX_TRANSIENT_POLL_ERRORS) {
        throw e;
      }
      transientErrors += 1;
      continue;
    }
    if (signal.aborted) {
      throw new DOMException("Aborted", "AbortError");
    }
    onProgress(next);
    if (next.state === "done" || next.state === "failed") {
      return next;
    }
  }
}

function timelinePhaseLabel(
  phase: string | undefined,
  tw: ReturnType<typeof useWorkbenchT>,
): string {
  switch (phase) {
    case "queued":
      return tw("tl.phase.queued");
    case "checking":
      return tw("tl.phase.checking");
    case "capturing_before_restore":
      return tw("tl.phase.capturing_before_restore");
    case "staging":
      return tw("tl.phase.staging");
    case "verifying":
      return tw("tl.phase.verifying");
    case "swapping":
      return tw("tl.phase.swapping");
    case "cleanup":
      return tw("tl.phase.cleanup");
    case "complete":
      return tw("tl.phase.complete");
    default:
      return tw("tl.phase.default");
  }
}

export function AgentChangelogCard(props: AgentChangelogCardProps) {
  const { changelog, defaultOpen, unityConnected, projectPath, activeThreadId, onRollbackNoteRecorded, onToast } = props;
  const { t, locale } = useI18n();
  const tw = useWorkbenchT();

  const [open, setOpen] = useState(defaultOpen);
  const [pingingKey, setPingingKey] = useState<string | null>(null);
  const [confirmRollback, setConfirmRollback] = useState(false);
  const [rollingBack, setRollingBack] = useState(false);
  const [confirmUndoGroup, setConfirmUndoGroup] = useState(false);
  const [undoingGroup, setUndoingGroup] = useState(false);
  const undoGroupBusyRef = useRef(false);

  const [tmPhase, setTmPhase] = useState<TmRollbackPhase>("idle");
  const [tmMode, setTmMode] = useState<TmActionMode>("rollback");
  const [tmTargetSnap, setTmTargetSnap] = useState<TimeMachineSnapshotRef | null>(null);
  const [redoSnap, setRedoSnap] = useState<TimeMachineSnapshotRef | null>(null);
  const [tmDiff, setTmDiff] = useState<ProjectTimelineDiff | null>(null);
  const [tmStatusText, setTmStatusText] = useState("");
  const [driftOpen, setDriftOpen] = useState(false);
  const drift = useMemo(
    () =>
      tmDiff
        ? partitionTimelineDriftEntries(
            tmDiff.entries ?? [],
            changelog.assetPaths,
            changelog.scenePaths,
          )
        : null,
    [tmDiff, changelog.assetPaths, changelog.scenePaths],
  );
  const tmAbortRef = useRef<AbortController | null>(null);
  const tmBusyRef = useRef(false);
  const mountedRef = useRef(true);

  const tmProjectId = changelog.timeMachineSnapshot?.projectId ?? 0;
  const tmSnapshotId = changelog.timeMachineSnapshot?.snapshotId ?? "";

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      tmBusyRef.current = false;
      tmAbortRef.current?.abort();
      tmAbortRef.current = null;
    };
  }, []);

  useEffect(() => {
    tmAbortRef.current?.abort();
    tmAbortRef.current = null;
    tmBusyRef.current = false;
    setTmPhase("idle");
    setTmMode("rollback");
    setTmTargetSnap(null);
    setRedoSnap(null);
    setTmDiff(null);
    setTmStatusText("");
    setDriftOpen(false);
  }, [tmProjectId, tmSnapshotId]);

  useEffect(() => {
    setConfirmUndoGroup(false);
  }, [changelog.firstUndoGroup]);

  const handleUndoUnityGroup = async () => {
    if (changelog.firstUndoGroup === null || undoGroupBusyRef.current || undoingGroup || !unityConnected || !projectPath.trim()) return;
    undoGroupBusyRef.current = true;
    setUndoingGroup(true);
    try {
      const res = await undoUnityGroup({
        group: changelog.firstUndoGroup,
        projectPath: projectPath.trim(),
      });
      if (!mountedRef.current) return;
      setConfirmUndoGroup(false);
      onToast("ok", tw("ag.changelogUndoGroupOk", { group: res.revertedToGroup }));
      if (activeThreadId) {
        recordAgentRollbackNote(activeThreadId, {
          action: "rollback",
          snapshotId: `unity-undo-group:${changelog.firstUndoGroup}`,
          snapshotName: changelog.firstUndoGroupName || `Unity Undo Group #${changelog.firstUndoGroup}`,
          locale,
        })
          .then((noteRes) => {
            if (mountedRef.current && noteRes.message) {
              onRollbackNoteRecorded?.(noteRes.message, noteRes.thread);
            }
          })
          .catch(() => { /* best-effort */ });
      }
    } catch (e) {
      if (mountedRef.current) {
        onToast("bad", tw("ag.changelogUndoGroupErr", { err: describeError(e) }));
      }
    } finally {
      undoGroupBusyRef.current = false;
      if (mountedRef.current) setUndoingGroup(false);
    }
  };

  const handlePingAsset = async (assetPath: string) => {
    if (!unityConnected) {
      onToast("info", tw("mw.needUnityMcp"));
      return;
    }
    const key = `asset:${assetPath}`;
    if (pingingKey) return;
    setPingingKey(key);
    try {
      const res = await pingUnityAsset({ assetPath });
      onToast("ok", tw("mw.pingedToast", { path: res.pingedPath || assetPath }));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setPingingKey(null);
    }
  };

  const handlePingScene = async (sceneObjectPath: string) => {
    if (!unityConnected) {
      onToast("info", tw("mw.needUnityMcp"));
      return;
    }
    const key = `scene:${sceneObjectPath}`;
    if (pingingKey) return;
    setPingingKey(key);
    try {
      const res = await pingUnityAsset({ sceneObjectPath });
      onToast("ok", tw("mw.pingedToast", { path: res.pingedPath || sceneObjectPath }));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setPingingKey(null);
    }
  };

  const canRollback = unityConnected && Boolean(projectPath.trim());

  const handleRestoreBackup = async () => {
    const bk = changelog.sceneBackup;
    if (!bk || rollingBack) return;
    if (!canRollback) {
      onToast("info", tw("mw.needUnityMcp"));
      return;
    }
    setRollingBack(true);
    try {
      const res = await restoreUnitySceneBackup({
        backupName: bk.backupName,
        originalName: bk.originalName,
        projectPath: projectPath.trim(),
      });
      setConfirmRollback(false);
      onToast(
        "ok",
        tw("ag.changelogRollbackDone", {
          backup: res.backupName || bk.backupName,
          avatar: res.restoredName || bk.originalName,
        }),
      );
    } catch (e) {
      onToast("bad", tw("ag.changelogRollbackErr", { err: describeError(e) }));
    } finally {
      setRollingBack(false);
    }
  };

  const handleCancelTmRollback = () => {
    tmAbortRef.current?.abort();
    tmAbortRef.current = null;
    tmBusyRef.current = false;
    setTmPhase("idle");
    setTmTargetSnap(null);
    setTmDiff(null);
    setTmStatusText("");
  };

  const handlePreviewTmAction = async (mode: TmActionMode, snap: TimeMachineSnapshotRef | null) => {
    if (!snap || tmPhase !== "idle" || tmBusyRef.current || rollingBack) return;
    tmBusyRef.current = true;
    tmAbortRef.current?.abort();
    const controller = new AbortController();
    tmAbortRef.current = controller;
    setTmMode(mode);
    setTmTargetSnap(snap);
    setTmPhase("comparing");
    setTmDiff(null);
    setTmStatusText(tw("ag.changelogTmComparing"));
    try {
      const started = await startProjectTimelineJob(
        snap.projectId,
        {
          type: "compare",
          from: snap.snapshotId,
          to: "current",
        },
        controller.signal,
      );
      if (!mountedRef.current || controller.signal.aborted) return;
      const finalJob =
        started.state === "done" || started.state === "failed"
          ? started
          : await pollTimelineJob(
              snap.projectId,
              started.id,
              controller.signal,
              tw("ag.changelogTmPollTimeout"),
              (j) => {
                if (mountedRef.current && !controller.signal.aborted) {
                  setTmStatusText(timelinePhaseLabel(j.phase, tw));
                }
              },
            );
      if (!mountedRef.current || controller.signal.aborted) return;
      if (finalJob.state === "failed") {
        setTmPhase("idle");
        setTmTargetSnap(null);
        setTmStatusText("");
        onToast(
          "bad",
          tw("ag.changelogTmRollbackErr", {
            err: finalJob.error || tw("tl.retryFallback"),
          }),
        );
        return;
      }
      const diff = finalJob.result?.diff ?? null;
      if (!diff) {
        setTmPhase("idle");
        setTmTargetSnap(null);
        setTmStatusText("");
        onToast(
          "bad",
          tw("ag.changelogTmRollbackErr", { err: tw("tl.retryFallback") }),
        );
        return;
      }
      if (diff.total === 0) {
        setTmPhase("idle");
        setTmTargetSnap(null);
        setTmDiff(null);
        setTmStatusText("");
        onToast("info", tw("ag.changelogTmNoDiff", { name: snap.name }));
        return;
      }
      if (!diff.token) {
        setTmPhase("idle");
        setTmTargetSnap(null);
        setTmStatusText("");
        onToast(
          "bad",
          tw("ag.changelogTmRollbackErr", { err: tw("tl.retryFallback") }),
        );
        return;
      }
      setTmDiff(diff);
      setTmPhase("confirming");
      setTmStatusText("");
    } catch (e) {
      if (!mountedRef.current || controller.signal.aborted) return;
      setTmPhase("idle");
      setTmTargetSnap(null);
      setTmDiff(null);
      setTmStatusText("");
      onToast("bad", tw("ag.changelogTmRollbackErr", { err: describeError(e) }));
    } finally {
      if (tmAbortRef.current === controller) {
        tmAbortRef.current = null;
        tmBusyRef.current = false;
      }
    }
  };

  const handleConfirmTmAction = async () => {
    const snap = tmTargetSnap ?? changelog.timeMachineSnapshot;
    if (!snap || tmPhase !== "confirming" || !tmDiff?.token || tmBusyRef.current || rollingBack) return;
    const actionMode = tmMode;
    tmBusyRef.current = true;
    tmAbortRef.current?.abort();
    const controller = new AbortController();
    tmAbortRef.current = controller;
    setTmPhase("restoring");
    setTmStatusText(tw("tl.phase.queued"));
    try {
      const started = await startProjectTimelineJob(
        snap.projectId,
        {
          type: "restore",
          snapshotId: snap.snapshotId,
          token: tmDiff.token,
        },
        controller.signal,
      );
      if (!mountedRef.current || controller.signal.aborted) return;
      const finalJob =
        started.state === "done" || started.state === "failed"
          ? started
          : await pollTimelineJob(
              snap.projectId,
              started.id,
              controller.signal,
              tw("ag.changelogTmPollTimeout"),
              (j) => {
                if (mountedRef.current && !controller.signal.aborted) {
                  setTmStatusText(timelinePhaseLabel(j.phase, tw));
                }
              },
            );
      if (!mountedRef.current || controller.signal.aborted) return;
      if (finalJob.state === "failed") {
        setTmPhase("idle");
        setTmTargetSnap(null);
        setTmDiff(null);
        setTmStatusText("");
        onToast(
          "bad",
          tw("ag.changelogTmRollbackErr", {
            err: finalJob.error || tw("tl.retryFallback"),
          }),
        );
        return;
      }
      const restoredName = finalJob.result?.snapshot?.name || snap.name;
      const backup = finalJob.result?.backup;
      setTmPhase("idle");
      setTmTargetSnap(null);
      setTmDiff(null);
      setTmStatusText("");
      if (actionMode === "rollback") {
        if (backup?.id) {
          setRedoSnap({
            projectId: snap.projectId,
            snapshotId: backup.id,
            name: backup.name,
            files: backup.files,
          });
        }
        onToast("ok", tw("ag.changelogTmRollbackDone", { name: restoredName }));
      } else {
        setRedoSnap(null);
        onToast("ok", tw("ag.changelogTmRedoOk", { name: restoredName }));
      }
      if (activeThreadId && activeThreadId > 0) {
        void recordAgentRollbackNote(activeThreadId, {
          action: actionMode,
          snapshotId: snap.snapshotId,
          snapshotName: restoredName,
          backupSnapshotId: backup?.id,
          backupSnapshotName: backup?.name,
          locale,
        })
          .then((res) => {
            if (mountedRef.current && res.message) {
              onRollbackNoteRecorded?.(res.message, res.thread);
            }
          })
          .catch(() => {
            // Non-blocking: rollback already succeeded on disk
          });
      }
    } catch (e) {
      if (!mountedRef.current || controller.signal.aborted) return;
      setTmPhase("idle");
      setTmTargetSnap(null);
      setTmDiff(null);
      setTmStatusText("");
      onToast("bad", tw("ag.changelogTmRollbackErr", { err: describeError(e) }));
    } finally {
      if (tmAbortRef.current === controller) {
        tmAbortRef.current = null;
        tmBusyRef.current = false;
      }
    }
  };

  const hasTargets = changelog.assetPaths.length > 0 || changelog.scenePaths.length > 0;
  const tmSnap = changelog.timeMachineSnapshot;

  return (
    <div className="agent-changelog-card">
      <button
        type="button"
        className="agent-changelog-head"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="agent-changelog-title">
          🛠️ {tw("ag.changelogTitle", { count: changelog.writes.length })}
        </span>
        <span className="agent-changelog-meta">
          {tmSnap && (
            <span className="agent-changelog-badge tm" title={tmSnap.name}>
              ⏱️ {tmSnap.name}
            </span>
          )}
          {changelog.sceneBackup && (
            <span className="agent-changelog-badge" title={changelog.sceneBackup.backupName}>
              💾 {changelog.sceneBackup.backupName}
            </span>
          )}
          <span aria-hidden="true">{open ? "▾" : "▸"}</span>
        </span>
      </button>

      {open && (
        <div className="agent-changelog-body">
          <ul className="agent-changelog-ops">
            {changelog.writes.map((w, idx) => (
              <li key={`${w.name}-${idx}`}>
                <span className="agent-changelog-op-label">{w.label}</span>
                {w.summary && <span className="agent-changelog-op-summary">{w.summary}</span>}
              </li>
            ))}
          </ul>

          {hasTargets && (
            <div className="agent-changelog-targets">
              <span className="agent-changelog-sublabel">{tw("ag.changelogLocateLabel")}</span>
              <div className="agent-changelog-chips">
                {changelog.scenePaths.map((sp) => {
                  const key = `scene:${sp}`;
                  return (
                    <button
                      key={key}
                      type="button"
                      className="agent-changelog-chip"
                      disabled={Boolean(pingingKey)}
                      title={tw("ag.changelogPingSceneTip", { path: sp })}
                      onClick={() => void handlePingScene(sp)}
                    >
                      🎯 {sp}
                    </button>
                  );
                })}
                {changelog.assetPaths.map((ap) => {
                  const key = `asset:${ap}`;
                  const shortName = ap.split("/").pop() || ap;
                  return (
                    <button
                      key={key}
                      type="button"
                      className="agent-changelog-chip"
                      disabled={Boolean(pingingKey)}
                      title={tw("ag.changelogPingAssetTip", { path: ap })}
                      onClick={() => void handlePingAsset(ap)}
                    >
                      📄 {shortName}
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {changelog.firstUndoGroup !== null && (
            <div className="agent-changelog-rollback">
              {confirmUndoGroup ? (
                <div className="agent-changelog-confirm">
                  <span className="agent-changelog-confirm-hint">
                    {tw("ag.changelogUndoGroupConfirm", { group: changelog.firstUndoGroup })}
                  </span>
                  <button
                    type="button"
                    className="btn tiny danger"
                    disabled={undoingGroup || rollingBack || tmPhase !== "idle"}
                    onClick={() => void handleUndoUnityGroup()}
                  >
                    {undoingGroup ? t("common.loading") : t("common.confirm")}
                  </button>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    disabled={undoingGroup}
                    onClick={() => setConfirmUndoGroup(false)}
                  >
                    {t("common.cancel")}
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="btn tiny"
                  disabled={!unityConnected || !projectPath.trim() || undoingGroup || rollingBack || tmPhase !== "idle"}
                  title={
                    unityConnected && projectPath.trim()
                      ? tw("ag.changelogUndoGroupTip")
                      : tw("mw.needUnityMcp")
                  }
                  onClick={() => setConfirmUndoGroup(true)}
                >
                  ↩️ {tw("ag.changelogUndoGroupBtn")}
                </button>
              )}
            </div>
          )}

          {tmSnap && (
            <div className="agent-changelog-rollback">
              <span className="agent-changelog-sublabel">
                ⏱️ {tmSnap.files !== undefined
                  ? tw("ag.changelogTmSnapLabel", {
                      name: tmSnap.name,
                      files: tmSnap.files,
                    })
                  : tw("ag.changelogTmSnapLabelNoFiles", { name: tmSnap.name })}
              </span>
              {tmSnap.sceneDirty && (
                <span className="agent-changelog-confirm-hint" style={{ color: "var(--warn)" }}>
                  ⚠️ {tw("ag.changelogSceneDirtyWarn")}
                </span>
              )}
              {tmPhase === "idle" && (
                <div className="row wrap" style={{ gap: "6px" }}>
                  <button
                    type="button"
                    className="btn tiny"
                    disabled={rollingBack}
                    title={tw("ag.changelogTmRollbackTip", { name: tmSnap.name })}
                    onClick={() => void handlePreviewTmAction("rollback", tmSnap)}
                  >
                    ⏪ {tw("ag.changelogTmRollbackBtn")}
                  </button>
                  {redoSnap && (
                    <button
                      type="button"
                      className="btn tiny ghost"
                      disabled={rollingBack}
                      title={tw("ag.changelogTmRedoTip", { name: redoSnap.name })}
                      onClick={() => void handlePreviewTmAction("redo", redoSnap)}
                    >
                      ⏩ {tw("ag.changelogTmRedoBtn")}
                    </button>
                  )}
                </div>
              )}
              <span
                role="status"
                aria-live="polite"
                style={{
                  position: "absolute",
                  width: 1,
                  height: 1,
                  padding: 0,
                  margin: -1,
                  overflow: "hidden",
                  clip: "rect(0, 0, 0, 0)",
                  whiteSpace: "nowrap",
                  border: 0,
                }}
              >
                {tmPhase === "comparing"
                  ? (tmStatusText || tw("ag.changelogTmComparing"))
                  : tmPhase === "restoring"
                    ? (tmStatusText || tw("tl.phase.default"))
                    : ""}
              </span>
              {tmPhase === "comparing" && (
                <div className="agent-changelog-confirm">
                  <span className="agent-changelog-sublabel">
                    {tmStatusText || tw("ag.changelogTmComparing")}
                  </span>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    onClick={handleCancelTmRollback}
                  >
                    {t("common.cancel")}
                  </button>
                </div>
              )}
              {tmPhase === "confirming" && tmDiff && drift && (() => {
                const hasEntries = drift.aiTouched.length > 0 || drift.otherChanges.length > 0;
                const badgeOf = (k: "added" | "modified" | "removed") => (k === "added" ? "+" : k === "removed" ? "-" : "~");
                return (
                  <div className="agent-changelog-confirm" style={{ flexDirection: "column", alignItems: "stretch", gap: "6px" }}>
                    <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                      <span className="agent-changelog-confirm-hint">
                        {tw(tmMode === "redo" ? "ag.changelogTmRedoConfirm" : "ag.changelogTmConfirm", {
                          name: (tmTargetSnap ?? tmSnap).name,
                          added: tmDiff.added,
                          modified: tmDiff.modified,
                          removed: tmDiff.removed,
                        })}
                      </span>
                      <button
                        type="button"
                        className="btn tiny danger"
                        disabled={rollingBack}
                        onClick={() => { setDriftOpen(false); void handleConfirmTmAction(); }}
                      >
                        {t("common.confirm")}
                      </button>
                      <button
                        type="button"
                        className="btn tiny ghost"
                        onClick={() => { setDriftOpen(false); handleCancelTmRollback(); }}
                      >
                        {t("common.cancel")}
                      </button>
                    </div>
                    {hasEntries && (
                      <div>
                        <button
                          type="button"
                          className="btn tiny ghost"
                          aria-expanded={driftOpen}
                          onClick={() => setDriftOpen((v) => !v)}
                        >
                          {driftOpen
                            ? tw("ag.changelogDriftHide")
                            : tw("ag.changelogDriftShow", { ai: drift.aiTouched.length, other: drift.otherChanges.length })}
                        </button>
                        {driftOpen && (
                          <div className="pre" style={{ marginTop: "6px", maxHeight: "180px", overflowY: "auto", fontSize: "11px" }}>
                            {drift.aiTouched.length > 0 && (
                              <div style={{ marginBottom: drift.otherChanges.length > 0 ? "6px" : 0 }}>
                                <div style={{ fontWeight: 600, marginBottom: "2px" }}>
                                  {tw("ag.changelogDriftAiGroup", { count: drift.aiTouched.length })}
                                </div>
                                {drift.aiTouched.slice(0, 25).map((e) => (
                                  <div key={`ai:${e.kind}:${e.path}`}>{badgeOf(e.kind)} {e.path}</div>
                                ))}
                                {drift.aiTouched.length > 25 && (
                                  <div className="hint">{tw("ag.changelogDriftMore", { count: drift.aiTouched.length - 25 })}</div>
                                )}
                              </div>
                            )}
                            {drift.otherChanges.length > 0 && (
                              <div>
                                <div style={{ fontWeight: 600, marginBottom: "2px" }}>
                                  {tw("ag.changelogDriftOtherGroup", { count: drift.otherChanges.length })}
                                </div>
                                {drift.otherChanges.slice(0, 25).map((e) => (
                                  <div key={`other:${e.kind}:${e.path}`}>{badgeOf(e.kind)} {e.path}</div>
                                ))}
                                {drift.otherChanges.length > 25 && (
                                  <div className="hint">{tw("ag.changelogDriftMore", { count: drift.otherChanges.length - 25 })}</div>
                                )}
                              </div>
                            )}
                            {tmDiff.truncated && (
                              <div className="hint" style={{ marginTop: "4px" }}>
                                {tw("ag.changelogDriftTruncated", { shown: tmDiff.entries.length, total: tmDiff.total })}
                              </div>
                            )}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                );
              })()}
              {tmPhase === "restoring" && (
                <span className="agent-changelog-confirm-hint">
                  ⏳ {tmStatusText || tw("tl.phase.default")}
                </span>
              )}
            </div>
          )}

          {changelog.sceneBackup && (
            <div className="agent-changelog-rollback">
              <button
                type="button"
                className="btn tiny ghost"
                disabled={Boolean(pingingKey)}
                title={tw("ag.changelogPingSceneTip", { path: changelog.sceneBackup.backupName })}
                onClick={() => void handlePingScene(changelog.sceneBackup!.backupName)}
              >
                🔍 {tw("ag.changelogLocateBackup")}
              </button>
              {confirmRollback ? (
                <div className="agent-changelog-confirm">
                  <span className="agent-changelog-confirm-hint">
                    {tw("ag.changelogRollbackConfirm", { backup: changelog.sceneBackup.backupName })}
                  </span>
                  <button
                    type="button"
                    className="btn tiny danger"
                    disabled={rollingBack || tmPhase !== "idle"}
                    onClick={() => void handleRestoreBackup()}
                  >
                    {rollingBack ? t("common.loading") : t("common.confirm")}
                  </button>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    disabled={rollingBack}
                    onClick={() => setConfirmRollback(false)}
                  >
                    {t("common.cancel")}
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="btn tiny"
                  disabled={!canRollback || rollingBack || tmPhase !== "idle"}
                  title={
                    canRollback
                      ? tw("ag.changelogRollbackTip", { backup: changelog.sceneBackup.backupName })
                      : tw("mw.needUnityMcp")
                  }
                  onClick={() => setConfirmRollback(true)}
                >
                  ⏪ {tw("ag.changelogRollbackBtn")}
                </button>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
