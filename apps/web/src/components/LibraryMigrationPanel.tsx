import { useEffect, useRef, useState } from "react";
import { describeError } from "../api";
import {
  applyLibraryMigration,
  cancelFullLibraryMigration,
  getActiveFullMigration,
  getFullMigrationStatus,
  listMigrationRoots,
  planFullLibraryMigration,
  previewLibraryMigration,
  startFullLibraryMigration,
  type FullMigrationPlan,
  type FullMigrationSampleItem,
  type FullMigrationTaskStatus,
  type MigrationPreview,
  type MigrationRoot,
} from "../library-migration-api";
import { formatBytes, shortenPath } from "../util";
import { useI18n } from "../i18n";
import { tImportScan, useImportScanT } from "../i18n/modules/import_scan";

function rootLabel(root: MigrationRoot, ti: ReturnType<typeof useImportScanT>): string {
  const count = typeof root.assetCount === "number" ? ti("mig.rootCount", { count: root.assetCount }) : "";
  const disabled = root.enabled !== 1 ? ti("mig.rootDisabled") : "";
  return `${root.path}${count}${disabled}`;
}

function actionMeta(action: FullMigrationSampleItem["action"]): { label: string; cls: string } {
  switch (action) {
    case "copy":
      return { label: tImportScan("mig.actionCopy"), cls: "copy" };
    case "verify_existing":
      return { label: tImportScan("mig.actionVerify"), cls: "verify" };
    case "missing_source":
      return { label: tImportScan("mig.actionMissing"), cls: "missing" };
  }
}

export function LibraryMigrationPanel(props: { onClose: () => void; onChanged: () => void }) {
  const { t } = useI18n();
  const ti = useImportScanT();
  const [directory, setDirectory] = useState("");
  const [roots, setRoots] = useState<MigrationRoot[]>([]);
  const [sourceRootId, setSourceRootId] = useState(0);

  // Full automated migration state
  const [plan, setPlan] = useState<FullMigrationPlan | null>(null);
  const [planning, setPlanning] = useState(false);
  const [deleteSourceAfterVerify, setDeleteSourceAfterVerify] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [starting, setStarting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [task, setTask] = useState<FullMigrationTaskStatus | null>(null);
  const [error, setError] = useState("");
  const prevTaskStateRef = useRef<FullMigrationTaskStatus["state"] | null>(null);

  // Legacy manual rebind state
  const [preview, setPreview] = useState<MigrationPreview | null>(null);
  const [selected, setSelected] = useState<number[]>([]);
  const [legacyResult, setLegacyResult] = useState<{ applied: number; failed: number } | null>(null);
  const [legacyBusy, setLegacyBusy] = useState(false);
  const [legacyError, setLegacyError] = useState("");

  const chooseFolder = typeof window === "undefined" ? undefined : window.assetVaultDesktop?.chooseImportFolder;
  const isTaskRunning = task?.state === "running";
  const formBusy = planning || starting || isTaskRunning;
  const dialogBusy = planning || starting || legacyBusy || isTaskRunning;
  const mountedRef = useRef(true);
  useEffect(() => () => { mountedRef.current = false; }, []);

  const reloadRoots = () =>
    listMigrationRoots()
      .then(({ roots: rows }) => {
        if (!mountedRef.current) return;
        setRoots(rows);
        setSourceRootId((current) => {
          if (current && rows.some((r) => r.id === current)) return current;
          return rows.find((root) => root.enabled === 1)?.id ?? rows[0]?.id ?? 0;
        });
      })
      .catch((e) => {
        if (mountedRef.current) setError(describeError(e));
      });

  useEffect(() => {
    let active = true;
    void reloadRoots();
    void getActiveFullMigration()
      .then(({ task: activeTask }) => {
        if (!active) return;
        if (activeTask) {
          prevTaskStateRef.current = activeTask.state;
          setTask(activeTask);
        }
      })
      .catch(() => {
        /* ignore initial active task lookup failure */
      });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    if (!task || task.state !== "running") return;
    let active = true;
    const taskId = task.taskId;
    const timer = window.setInterval(() => {
      void getFullMigrationStatus(taskId)
        .then(({ task: next }) => {
          if (!active) return;
          const prevState = prevTaskStateRef.current;
          prevTaskStateRef.current = next.state;
          setTask(next);
          if (prevState === "running" && next.state !== "running") {
            props.onChanged();
            void reloadRoots();
          }
        })
        .catch(() => {
          /* retry on next poll tick */
        });
    }, 500);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [task?.taskId, task?.state]);

  const clearPlanAndConfirm = () => {
    setPlan(null);
    setDeleteSourceAfterVerify(false);
    setConfirmed(false);
  };

  const handleSourceRootChange = (nextId: number) => {
    setSourceRootId(nextId);
    clearPlanAndConfirm();
    setError("");
  };

  const handleDirectoryChange = (nextDir: string) => {
    setDirectory(nextDir);
    clearPlanAndConfirm();
    setError("");
  };

  const handleBrowse = async () => {
    if (!chooseFolder) return;
    try {
      const picked = await chooseFolder(directory.trim() || undefined);
      if (picked && picked.trim()) handleDirectoryChange(picked.trim());
    } catch (e) {
      setError(describeError(e));
    }
  };

  const runFullPlan = async () => {
    const dest = directory.trim();
    if (!sourceRootId || !dest) return;
    setPlanning(true);
    setError("");
    clearPlanAndConfirm();
    try {
      const nextPlan = await planFullLibraryMigration(sourceRootId, dest, false);
      setPlan(nextPlan);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setPlanning(false);
    }
  };

  const handleStartFullMigration = async () => {
    if (!plan || !confirmed || !plan.spaceSufficient) return;
    const migratableCount = plan.totalAssets - plan.missingSourceCount;
    if (migratableCount <= 0) return;
    const deleteLine = deleteSourceAfterVerify
      ? ti("mig.confirmDeleteLine")
      : ti("mig.confirmKeepLine");
    const ok = window.confirm(
      ti("mig.confirmStart", {
        source: plan.sourcePath,
        dest: plan.destPath,
        total: plan.totalAssets,
        migratable: migratableCount,
        size: formatBytes(plan.totalBytes),
        deleteLine,
      })
    );
    if (!ok) return;

    setStarting(true);
    setError("");
    try {
      const { task: started } = await startFullLibraryMigration(plan.planId, deleteSourceAfterVerify);
      prevTaskStateRef.current = started.state;
      setTask(started);
      setPlan(null);
      setConfirmed(false);
      setDeleteSourceAfterVerify(false);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setStarting(false);
    }
  };

  const handleCancel = async () => {
    if (!task || task.state !== "running" || cancelling) return;
    setCancelling(true);
    setError("");
    try {
      const { task: updated } = await cancelFullLibraryMigration(task.taskId);
      const prevState = prevTaskStateRef.current;
      prevTaskStateRef.current = updated.state;
      setTask(updated);
      if (prevState === "running" && updated.state !== "running") {
        props.onChanged();
        void reloadRoots();
      }
    } catch (e) {
      setError(describeError(e));
    } finally {
      setCancelling(false);
    }
  };

  const handleResetTask = () => {
    prevTaskStateRef.current = null;
    setTask(null);
    clearPlanAndConfirm();
    setError("");
    void reloadRoots();
  };

  // Legacy manual rebind handlers
  const runPreview = async () => {
    setLegacyBusy(true);
    setLegacyError("");
    setPreview(null);
    setLegacyResult(null);
    try {
      const p = await previewLibraryMigration(sourceRootId, directory.trim());
      setPreview(p);
      setSelected(p.candidates.map((row) => row.assetId));
    } catch (e) {
      setLegacyError(describeError(e));
    } finally {
      setLegacyBusy(false);
    }
  };

  const apply = async () => {
    if (!preview || selected.length === 0) return;
    if (!window.confirm(ti("mig.confirmLegacyApply", { count: selected.length }))) return;
    setLegacyBusy(true);
    setLegacyError("");
    try {
      const r = await applyLibraryMigration(preview.previewId, selected);
      setLegacyResult({ applied: r.applied, failed: r.failed });
      props.onChanged();
      if (r.remainingCandidates > 0 || preview.truncated) await runPreview();
      else setPreview(null);
    } catch (e) {
      setLegacyError(describeError(e));
    } finally {
      setLegacyBusy(false);
    }
  };

  const toggle = (id: number) =>
    setSelected((current) => (current.includes(id) ? current.filter((x) => x !== id) : [...current, id]));

  const progressRatio = task
    ? task.totalBytes > 0
      ? Math.min(1, task.copiedBytes / task.totalBytes)
      : task.totalFiles > 0
        ? Math.min(1, task.processedFiles / task.totalFiles)
        : 0
    : 0;
  const progressPct = Math.round(progressRatio * 100);
  const migratableCount = plan ? plan.totalAssets - plan.missingSourceCount : 0;

  return (
    <div
      className="backdrop"
      onClick={() => {
        if (!dialogBusy) props.onClose();
      }}
    >
      <div
        className="drawer project-inventory-dialog mig-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="migration-title"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="drawer-head">
          <h3 id="migration-title">{t("migration.title")}</h3>
          <button className="btn" data-dialog-close disabled={dialogBusy} onClick={props.onClose}>
            {t("common.close")}
          </button>
        </div>
        <div className="library-health-body mig-body">
          <p className="hint" style={{ marginTop: 0 }}>
            {ti("mig.intro")}
          </p>

          <label className="hint mig-label">{t("migration.sourceRoot")}</label>
          <select
            className="mig-select"
            value={sourceRootId}
            onChange={(e) => handleSourceRootChange(Number(e.target.value))}
            disabled={formBusy || roots.length === 0}
          >
            {roots.map((root) => (
              <option key={root.id} value={root.id}>
                {rootLabel(root, ti)}
              </option>
            ))}
          </select>
          {!roots.length && <p className="hint">{ti("mig.noRoots")}</p>}

          <label className="hint mig-label">{t("migration.targetDir")}</label>
          <div className="row wrap mig-dest-row">
            <input
              style={{ flex: 1, minWidth: "220px" }}
              value={directory}
              onChange={(e) => handleDirectoryChange(e.target.value)}
              placeholder={ti("mig.destPlaceholder")}
              disabled={formBusy}
            />
            {chooseFolder && (
              <button type="button" className="btn" disabled={formBusy} onClick={() => void handleBrowse()}>
                {t("common.browse")}
              </button>
            )}
            <button
              type="button"
              className="btn primary"
              disabled={formBusy || !sourceRootId || !directory.trim()}
              onClick={() => void runFullPlan()}
            >
              {planning ? t("common.loading") : t("migration.planBtn")}
            </button>
          </div>

          {error && (
            <p className="notice bad" role="alert" style={{ marginTop: "8px" }}>
              {error}
            </p>
          )}

          {plan && !task && (
            <div className="mig-section">
              <div className="mig-stats">
                <div className="mig-stat-card">
                  <div className="mig-stat-label">{ti("mig.statFiles")}</div>
                  <div className="mig-stat-value">{ti("mig.statFilesValue", { count: plan.totalAssets })}</div>
                  <div className="mig-stat-sub">
                    {ti("mig.statFilesSub", { copy: plan.copyCount, existing: plan.alreadyAtDestCount, missing: plan.missingSourceCount })}
                  </div>
                </div>
                <div className="mig-stat-card">
                  <div className="mig-stat-label">{ti("mig.statSize")}</div>
                  <div className="mig-stat-value">{formatBytes(plan.totalBytes)}</div>
                  <div className="mig-stat-sub">{ti("mig.statBytesToCopy", { size: formatBytes(plan.bytesToCopy) })}</div>
                </div>
                <div className={`mig-stat-card${!plan.spaceSufficient ? " is-bad" : ""}`}>
                  <div className="mig-stat-label">{ti("mig.statFreeSpace")}</div>
                  <div className="mig-stat-value">
                    {plan.destFreeBytes != null ? formatBytes(plan.destFreeBytes) : ti("common.unknown")}
                  </div>
                  <div className="mig-stat-sub">
                    {!plan.spaceSufficient ? ti("mig.spaceInsufficient") : plan.destExists ? ti("mig.destExists") : ti("mig.destWillCreate")}
                  </div>
                </div>
              </div>

              {plan.sampleItems.length > 0 && (
                <details className="mig-details">
                  <summary>{ti("mig.sampleSummary", { count: plan.sampleItems.length })}</summary>
                  <div className="mig-sample-list">
                    {plan.sampleItems.map((item) => {
                      const meta = actionMeta(item.action);
                      return (
                        <div className="mig-sample-row" key={item.assetId}>
                          <span className={`mig-badge is-${meta.cls}`}>{meta.label}</span>
                          <span className="mono mig-sample-path" title={item.relPath}>
                            {shortenPath(item.relPath, 88)}
                          </span>
                          <span className="hint mig-sample-size">{formatBytes(item.size)}</span>
                        </div>
                      );
                    })}
                  </div>
                </details>
              )}

              <div className="mig-warn-card">
                <div className="mig-warn-title">{ti("mig.warnTitle")}</div>
                <ul className="mig-warn-list">
                  <li>
                    {ti("mig.warnItem1a")}<code className="mono">{plan.sourcePath}</code>{ti("mig.warnItem1b")}{" "}
                    <code className="mono">{plan.destPath}</code>{ti("mig.warnItem1c")}
                    <strong>{ti("mig.warnItem1Strong")}</strong>{ti("mig.warnItem1d")}
                  </li>
                  <li>
                    {ti("mig.warnItem2a")}<strong>{ti("mig.warnItem2Strong")}</strong>{ti("mig.warnItem2b")}
                  </li>
                  <li>
                    {ti("mig.warnItem3")}
                  </li>
                  {plan.warnings.map((w, idx) => (
                    <li key={idx}>{w}</li>
                  ))}
                </ul>

                <label className="mig-check-row">
                  <input
                    type="checkbox"
                    checked={deleteSourceAfterVerify}
                    disabled={starting}
                    onChange={(e) => setDeleteSourceAfterVerify(e.target.checked)}
                  />
                  <span>{t("migration.deleteSource")}</span>
                </label>
                {deleteSourceAfterVerify && (
                  <p className="mig-delete-alert">
                    {ti("mig.deleteAlert")}
                  </p>
                )}

                <label className="mig-check-row is-confirm">
                  <input
                    type="checkbox"
                    checked={confirmed}
                    disabled={starting}
                    onChange={(e) => setConfirmed(e.target.checked)}
                  />
                  <span>{t("migration.confirmCheck")}</span>
                </label>

                <div className="row wrap" style={{ gap: "8px", marginTop: "10px" }}>
                  <button
                    type="button"
                    className="btn primary"
                    disabled={!confirmed || !plan.spaceSufficient || migratableCount <= 0 || starting}
                    onClick={() => void handleStartFullMigration()}
                  >
                    {starting ? t("common.loading") : t("migration.startBtn")}
                  </button>
                  {!plan.spaceSufficient && (
                    <span className="mig-inline-bad">{ti("mig.spaceInsufficientInline")}</span>
                  )}
                  {plan.spaceSufficient && migratableCount <= 0 && (
                    <span className="hint">{ti("mig.noMigratable")}</span>
                  )}
                </div>
              </div>
            </div>
          )}

          {task && (
            <div className="mig-section mig-progress-card">
              <div className="row" style={{ justifyContent: "space-between", alignItems: "center", gap: "8px" }}>
                <strong>{task.state === "running" ? ti("mig.runningTitle") : ti("mig.reportTitle")}</strong>
                <span className="mono hint">{progressPct}%</span>
              </div>

              <div className="mig-progress-track" aria-label={ti("mig.progressLabel")}>
                <div
                  className={`mig-progress-fill is-${task.state}`}
                  style={{ width: `${progressPct}%` }}
                />
              </div>

              <div className="hint" style={{ marginTop: "6px" }}>
                {ti("mig.progressFiles", { done: task.processedFiles, total: task.totalFiles, copiedBytes: formatBytes(task.copiedBytes), totalBytes: formatBytes(task.totalBytes) })}
              </div>
              <div className="hint mono" style={{ marginTop: "2px", wordBreak: "break-all" }}>
                {shortenPath(task.sourcePath, 60)} → {shortenPath(task.destPath, 60)}
              </div>

              {task.state === "running" && (
                <div className="mig-current">
                  <div className="mig-current-step">{task.currentStep || ti("mig.processing")}</div>
                  {task.currentFile && (
                    <div className="hint mono" title={task.currentFile}>
                      {shortenPath(task.currentFile, 96)}
                    </div>
                  )}
                </div>
              )}

              <div className="mig-counters">
                <span className="mig-counter is-ok">{ti("mig.counterVerified", { count: task.verifiedOk })}</span>
                <span className="mig-counter is-info">{ti("mig.counterReused", { count: task.reusedExisting })}</span>
                <span className={`mig-counter${task.corruptedCount > 0 ? " is-bad" : ""}`}>
                  {ti("mig.counterCorrupted", { count: task.corruptedCount })}
                </span>
                <span className={`mig-counter${task.failedCount > 0 ? " is-bad" : ""}`}>
                  {ti("mig.counterFailed", { count: task.failedCount })}
                </span>
                {task.sourceDeletedCount > 0 && (
                  <span className="mig-counter is-warn">{ti("mig.counterDeleted", { count: task.sourceDeletedCount })}</span>
                )}
              </div>

              {task.state === "running" ? (
                <div className="row" style={{ marginTop: "10px", gap: "8px" }}>
                  <button
                    type="button"
                    className="btn"
                    disabled={cancelling}
                    onClick={() => void handleCancel()}
                  >
                    {cancelling ? t("common.loading") : t("migration.cancelBtn")}
                  </button>
                  <span className="hint">{ti("mig.cancelHint")}</span>
                </div>
              ) : (
                <>
                  <div
                    className={`mig-banner is-${
                      task.state === "done"
                        ? "ok"
                        : task.state === "failed"
                          ? "bad"
                          : "warn"
                    }`}
                    role="status"
                  >
                    {task.state === "done" && (
                      <>
                        {ti("mig.doneBanner", {
                          rebound: task.reboundAssets,
                          skipped: task.skippedMissing > 0 ? ti("mig.doneSkippedSuffix", { count: task.skippedMissing }) : "",
                        })}
                      </>
                    )}
                    {task.state === "done_with_errors" && (
                      <>
                        {ti("mig.doneWithErrorsBanner", { rebound: task.reboundAssets, corrupted: task.corruptedCount, failed: task.failedCount })}
                      </>
                    )}
                    {task.state === "cancelled" && (
                      <>
                        {ti("mig.cancelledBanner", { rebound: task.reboundAssets })}
                      </>
                    )}
                    {task.state === "failed" && (
                      <>
                        {ti("mig.failedBanner", { rebound: task.reboundAssets, failed: task.failedCount, corrupted: task.corruptedCount })}
                      </>
                    )}
                  </div>

                  {task.errors.length > 0 && (
                    <div className="mig-error-list">
                      {task.errors.map((err, idx) => (
                        <div
                          className={`mig-error-row${err.corrupted ? " is-corrupt" : ""}`}
                          key={`${err.assetId}-${idx}`}
                        >
                          <div>
                            <strong>{err.title || ti("common.itemFallback", { id: err.itemId })}</strong>
                            {err.corrupted && <span className="mig-badge is-missing" style={{ marginLeft: "6px" }}>{ti("mig.corruptBadge")}</span>}
                          </div>
                          <div className="hint mono" title={err.relPath}>
                            {shortenPath(err.relPath, 90)}
                          </div>
                          <div className="mig-error-reason">{err.reason}</div>
                        </div>
                      ))}
                    </div>
                  )}

                  <div className="row" style={{ marginTop: "10px", gap: "8px" }}>
                    <button type="button" className="btn primary" onClick={handleResetTask}>
                      {ti("mig.newMigrationBtn")}
                    </button>
                  </div>
                </>
              )}
            </div>
          )}

          <details className="mig-details mig-legacy">
            <summary>{ti("mig.legacySummary")}</summary>
            <div style={{ marginTop: "8px" }}>
              <p className="hint" style={{ marginTop: 0 }}>
                {ti("mig.legacyIntro")}
              </p>
              <div className="row wrap" style={{ gap: "6px" }}>
                <button
                  type="button"
                  className="btn"
                  disabled={legacyBusy || !sourceRootId || !directory.trim()}
                  onClick={() => void runPreview()}
                >
                  {legacyBusy ? ti("mig.processing") : ti("mig.legacyPreviewBtn")}
                </button>
              </div>
              {legacyError && (
                <p className="notice bad" role="alert" style={{ marginTop: "8px" }}>
                  {legacyError}
                </p>
              )}
              {legacyResult && (
                <p className="notice ok" role="status" style={{ marginTop: "8px" }}>
                  {ti("mig.legacyResult", { applied: legacyResult.applied, failed: legacyResult.failed })}
                </p>
              )}
              {preview && (
                <div style={{ marginTop: "12px" }}>
                  <div className="hint">
                    {ti("mig.legacyStats", { visited: preview.visited, hashed: preview.hashed, available: preview.available, ambiguous: preview.ambiguous, skipped: preview.skipped })}
                  </div>
                  {(preview.truncated || preview.available > preview.candidates.length) && (
                    <div className="notice warn" style={{ marginTop: "6px" }}>
                      {ti("mig.legacyTruncated", { limit: preview.applyLimit })}
                    </div>
                  )}
                  {preview.candidates.length > 0 ? (
                    <>
                      <div className="row wrap" style={{ gap: "8px", margin: "8px 0" }}>
                        <button
                          type="button"
                          className="btn tiny"
                          disabled={legacyBusy}
                          onClick={() => setSelected(preview.candidates.map((row) => row.assetId))}
                        >
                          {ti("mig.legacySelectAll")}
                        </button>
                        <button type="button" className="btn tiny" disabled={legacyBusy} onClick={() => setSelected([])}>
                          {ti("mig.legacyClearSelection")}
                        </button>
                        <span className="hint">
                          {ti("mig.legacySelectedCount", { selected: selected.length, total: preview.candidates.length })}
                        </span>
                      </div>
                      <div className="library-health-results">
                        {preview.candidates.map((row) => (
                          <label className="row" key={row.assetId} style={{ gap: "8px", padding: "5px 0", alignItems: "flex-start" }}>
                            <input type="checkbox" checked={selected.includes(row.assetId)} onChange={() => toggle(row.assetId)} />
                            <span style={{ minWidth: 0, flex: 1 }}>
                              <strong>{row.title || ti("common.itemFallback", { id: row.itemId })}</strong> · {formatBytes(row.size)}
                              <span className="hint"> · {row.sourceUnavailable ? ti("mig.legacySourceUnavailable") : ti("mig.legacySourceKept")}</span>
                              <div className="hint mono" title={row.oldPath}>
                                {shortenPath(row.oldPath, 90)}
                              </div>
                              <div className="hint mono" title={row.newPath}>
                                → {shortenPath(row.newPath, 90)}
                              </div>
                            </span>
                          </label>
                        ))}
                      </div>
                      <button
                        type="button"
                        className="btn primary"
                        style={{ marginTop: "8px" }}
                        disabled={legacyBusy || selected.length === 0}
                        onClick={() => void apply()}
                      >
                        {ti("mig.legacyApplyBtn")}
                      </button>
                    </>
                  ) : (
                    <p className="hint" style={{ marginTop: "8px" }}>
                      {ti("mig.legacyEmpty")}
                    </p>
                  )}
                </div>
              )}
            </div>
          </details>
        </div>
      </div>
    </div>
  );
}
