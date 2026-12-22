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

function rootLabel(root: MigrationRoot): string {
  const count = typeof root.assetCount === "number" ? `（${root.assetCount} 个文件）` : "";
  const disabled = root.enabled !== 1 ? "（已停用）" : "";
  return `${root.path}${count}${disabled}`;
}

function actionMeta(action: FullMigrationSampleItem["action"]): { label: string; cls: string } {
  switch (action) {
    case "copy":
      return { label: "待复制", cls: "copy" };
    case "verify_existing":
      return { label: "校验已有", cls: "verify" };
    case "missing_source":
      return { label: "源盘缺失", cls: "missing" };
  }
}

export function LibraryMigrationPanel(props: { onClose: () => void; onChanged: () => void }) {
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
  const dialogBusy = planning || starting || legacyBusy;

  const reloadRoots = () =>
    listMigrationRoots()
      .then(({ roots: rows }) => {
        setRoots(rows);
        setSourceRootId((current) => {
          if (current && rows.some((r) => r.id === current)) return current;
          return rows.find((root) => root.enabled === 1)?.id ?? rows[0]?.id ?? 0;
        });
      })
      .catch((e) => setError(describeError(e)));

  useEffect(() => {
    void reloadRoots();
    void getActiveFullMigration()
      .then(({ task: active }) => {
        if (active) {
          prevTaskStateRef.current = active.state;
          setTask(active);
        }
      })
      .catch(() => {
        /* ignore initial active task lookup failure */
      });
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
      ? "\n\n【高风险】已勾选校验通过并改绑后永久删除源目录旧文件！"
      : "\n\n默认保留源目录原件。";
    const ok = window.confirm(
      `确认开始全量迁移？\n\n源目录：${plan.sourcePath}\n目标目录：${plan.destPath}\n文件数：${plan.totalAssets} 个（可处理 ${migratableCount} 个）\n总大小：${formatBytes(plan.totalBytes)}${deleteLine}`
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
    if (!window.confirm(`将 ${selected.length} 个已校验文件记录重新绑定到目标目录？不会移动或修改任何磁盘文件。`)) return;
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
        if (!dialogBusy && !isTaskRunning) props.onClose();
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
          <h3 id="migration-title">迁移素材库</h3>
          <button className="btn" data-dialog-close disabled={dialogBusy} onClick={props.onClose}>
            关闭
          </button>
        </div>
        <div className="library-health-body mig-body">
          <p className="hint" style={{ marginTop: 0 }}>
            自动将源库目录下的全部素材复制到目标目录，逐文件回读计算 SHA-256 与源文件及数据库哈希比对，确认完全一致、无损坏后再自动改绑路径。
          </p>

          <label className="hint mig-label">源库目录</label>
          <select
            className="mig-select"
            value={sourceRootId}
            onChange={(e) => handleSourceRootChange(Number(e.target.value))}
            disabled={formBusy || roots.length === 0}
          >
            {roots.map((root) => (
              <option key={root.id} value={root.id}>
                {rootLabel(root)}
              </option>
            ))}
          </select>
          {!roots.length && <p className="hint">没有已登记的源库目录。请先在设置中添加旧库根目录。</p>}

          <label className="hint mig-label">目标素材目录</label>
          <div className="row wrap mig-dest-row">
            <input
              style={{ flex: 1, minWidth: "220px" }}
              value={directory}
              onChange={(e) => handleDirectoryChange(e.target.value)}
              placeholder="例如 D:\AssetVault-Library"
              disabled={formBusy}
            />
            {chooseFolder && (
              <button type="button" className="btn" disabled={formBusy} onClick={() => void handleBrowse()}>
                浏览…
              </button>
            )}
            <button
              type="button"
              className="btn primary"
              disabled={formBusy || !sourceRootId || !directory.trim()}
              onClick={() => void runFullPlan()}
            >
              {planning ? "正在扫描…" : "扫描并生成全量迁移计划"}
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
                  <div className="mig-stat-label">需迁移文件</div>
                  <div className="mig-stat-value">{plan.totalAssets} 个</div>
                  <div className="mig-stat-sub">
                    新复制 {plan.copyCount} · 目标已有待校验 {plan.alreadyAtDestCount} · 源盘缺失跳过 {plan.missingSourceCount}
                  </div>
                </div>
                <div className="mig-stat-card">
                  <div className="mig-stat-label">迁移总大小</div>
                  <div className="mig-stat-value">{formatBytes(plan.totalBytes)}</div>
                  <div className="mig-stat-sub">待写入 {formatBytes(plan.bytesToCopy)}</div>
                </div>
                <div className={`mig-stat-card${!plan.spaceSufficient ? " is-bad" : ""}`}>
                  <div className="mig-stat-label">目标磁盘剩余空间</div>
                  <div className="mig-stat-value">
                    {plan.destFreeBytes != null ? formatBytes(plan.destFreeBytes) : "未知"}
                  </div>
                  <div className="mig-stat-sub">
                    {!plan.spaceSufficient ? "空间不足，请更换磁盘或清理空间" : plan.destExists ? "目标目录已存在" : "将自动创建目标目录"}
                  </div>
                </div>
              </div>

              {plan.sampleItems.length > 0 && (
                <details className="mig-details">
                  <summary>查看文件样本清单（显示前 {plan.sampleItems.length} 项）</summary>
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
                <div className="mig-warn-title">⚠ 迁移前警告与确认</div>
                <ul className="mig-warn-list">
                  <li>
                    软件将把源库 <code className="mono">{plan.sourcePath}</code> 下的全部文件自动复制到{" "}
                    <code className="mono">{plan.destPath}</code>（保持原目录结构），并
                    <strong>逐文件回读计算 SHA-256</strong>，同时比对源文件与数据库哈希，确认完全一致、无损坏后才会自动改绑数据库路径；
                  </li>
                  <li>
                    迁移过程中<strong>请勿关闭 AssetVault、勿手动移动或修改源/目标目录中的文件、勿在 Unity 中执行导包</strong>；
                  </li>
                  <li>
                    如检测到任何文件校验不一致或疑似损坏，将立即清理该损坏副本、保留源记录不变并在结果报告中标红列出；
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
                  <span>校验 100% 一致并完成数据库改绑后，自动删除源目录对应旧文件（高风险，默认保留原件）</span>
                </label>
                {deleteSourceAfterVerify && (
                  <p className="mig-delete-alert">
                    ⚠ 已勾选删除源文件：每个文件在回读 SHA-256 完全一致且改绑成功后会被永久删除，请务必确认目标磁盘可靠！
                  </p>
                )}

                <label className="mig-check-row is-confirm">
                  <input
                    type="checkbox"
                    checked={confirmed}
                    disabled={starting}
                    onChange={(e) => setConfirmed(e.target.checked)}
                  />
                  <span>我已核对源目录与目标目录路径，知晓迁移注意事项，手动确认开始全量迁移</span>
                </label>

                <div className="row wrap" style={{ gap: "8px", marginTop: "10px" }}>
                  <button
                    type="button"
                    className="btn primary"
                    disabled={!confirmed || !plan.spaceSufficient || migratableCount <= 0 || starting}
                    onClick={() => void handleStartFullMigration()}
                  >
                    {starting ? "正在启动…" : "确认开始全量迁移"}
                  </button>
                  {!plan.spaceSufficient && (
                    <span className="mig-inline-bad">目标磁盘可用空间不足，无法开始迁移。</span>
                  )}
                  {plan.spaceSufficient && migratableCount <= 0 && (
                    <span className="hint">没有可迁移的源文件（全部缺失）。</span>
                  )}
                </div>
              </div>
            </div>
          )}

          {task && (
            <div className="mig-section mig-progress-card">
              <div className="row" style={{ justifyContent: "space-between", alignItems: "center", gap: "8px" }}>
                <strong>{task.state === "running" ? "正在执行全量迁移与校验…" : "全量迁移结果报告"}</strong>
                <span className="mono hint">{progressPct}%</span>
              </div>

              <div className="mig-progress-track" aria-label="迁移进度">
                <div
                  className={`mig-progress-fill is-${task.state}`}
                  style={{ width: `${progressPct}%` }}
                />
              </div>

              <div className="hint" style={{ marginTop: "6px" }}>
                {task.processedFiles} / {task.totalFiles} 个文件 · {formatBytes(task.copiedBytes)} / {formatBytes(task.totalBytes)}
              </div>
              <div className="hint mono" style={{ marginTop: "2px", wordBreak: "break-all" }}>
                {shortenPath(task.sourcePath, 60)} → {shortenPath(task.destPath, 60)}
              </div>

              {task.state === "running" && (
                <div className="mig-current">
                  <div className="mig-current-step">{task.currentStep || "处理中…"}</div>
                  {task.currentFile && (
                    <div className="hint mono" title={task.currentFile}>
                      {shortenPath(task.currentFile, 96)}
                    </div>
                  )}
                </div>
              )}

              <div className="mig-counters">
                <span className="mig-counter is-ok">✓ 校验一致 {task.verifiedOk}</span>
                <span className="mig-counter is-info">♻ 复用一致 {task.reusedExisting}</span>
                <span className={`mig-counter${task.corruptedCount > 0 ? " is-bad" : ""}`}>
                  ⚠ 损坏/不一致 {task.corruptedCount}
                </span>
                <span className={`mig-counter${task.failedCount > 0 ? " is-bad" : ""}`}>
                  ✕ 失败 {task.failedCount}
                </span>
                {task.sourceDeletedCount > 0 && (
                  <span className="mig-counter is-warn">🗑 已删旧件 {task.sourceDeletedCount}</span>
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
                    {cancelling ? "正在中止…" : "安全中止"}
                  </button>
                  <span className="hint">中止后已完成校验并改绑的文件将保留有效，未完成副本会被安全清理。</span>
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
                        迁移完成：已改绑 {task.reboundAssets} 个文件，全部通过 SHA-256 回读校验
                        {task.skippedMissing > 0 ? `（跳过源盘缺失 ${task.skippedMissing} 个）` : ""}。
                      </>
                    )}
                    {task.state === "done_with_errors" && (
                      <>
                        迁移完成但存在异常：已改绑 {task.reboundAssets} 个文件；损坏/不一致 {task.corruptedCount} 个，失败 {task.failedCount} 个。损坏副本已清理，源记录保持不变。
                      </>
                    )}
                    {task.state === "cancelled" && (
                      <>
                        迁移已安全中止：中止前已改绑 {task.reboundAssets} 个文件。可重新扫描并生成计划继续迁移剩余文件。
                      </>
                    )}
                    {task.state === "failed" && (
                      <>
                        迁移失败：已改绑 {task.reboundAssets} 个文件；失败 {task.failedCount} 个，损坏/不一致 {task.corruptedCount} 个。请检查下方错误列表后重试。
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
                            <strong>{err.title || `项目 #${err.itemId}`}</strong>
                            {err.corrupted && <span className="mig-badge is-missing" style={{ marginLeft: "6px" }}>损坏/不一致</span>}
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
                      开始新迁移
                    </button>
                  </div>
                </>
              )}
            </div>
          )}

          <details className="mig-details mig-legacy">
            <summary>旧版手动模式：已手动复制文件，仅重新绑定路径</summary>
            <div style={{ marginTop: "8px" }}>
              <p className="hint" style={{ marginTop: 0 }}>
                先把源磁盘上的素材复制到目标目录，保持目录结构不变。预览会按相对路径匹配，并校验目标文件 SHA-256 与数据库记录一致。应用只重新绑定记录，不会移动或删除旧文件。
              </p>
              <div className="row wrap" style={{ gap: "6px" }}>
                <button
                  type="button"
                  className="btn"
                  disabled={legacyBusy || !sourceRootId || !directory.trim()}
                  onClick={() => void runPreview()}
                >
                  {legacyBusy ? "正在处理…" : "预览迁移"}
                </button>
              </div>
              {legacyError && (
                <p className="notice bad" role="alert" style={{ marginTop: "8px" }}>
                  {legacyError}
                </p>
              )}
              {legacyResult && (
                <p className="notice ok" role="status" style={{ marginTop: "8px" }}>
                  已重新绑定 {legacyResult.applied} 个记录；失败 {legacyResult.failed} 个。文件仍在原位置。
                </p>
              )}
              {preview && (
                <div style={{ marginTop: "12px" }}>
                  <div className="hint">
                    扫描 {preview.visited} 项，校验 {preview.hashed} 个文件；发现 {preview.available} 个唯一匹配，歧义或已登记目标 {preview.ambiguous} 组，跳过 {preview.skipped} 项。
                  </div>
                  {(preview.truncated || preview.available > preview.candidates.length) && (
                    <div className="notice warn" style={{ marginTop: "6px" }}>
                      本次最多显示 {preview.applyLimit} 个匹配项。应用后可再次预览剩余记录。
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
                          全选唯一匹配
                        </button>
                        <button type="button" className="btn tiny" disabled={legacyBusy} onClick={() => setSelected([])}>
                          清空选择
                        </button>
                        <span className="hint">
                          已选 {selected.length} / {preview.candidates.length}
                        </span>
                      </div>
                      <div className="library-health-results">
                        {preview.candidates.map((row) => (
                          <label className="row" key={row.assetId} style={{ gap: "8px", padding: "5px 0", alignItems: "flex-start" }}>
                            <input type="checkbox" checked={selected.includes(row.assetId)} onChange={() => toggle(row.assetId)} />
                            <span style={{ minWidth: 0, flex: 1 }}>
                              <strong>{row.title || `项目 #${row.itemId}`}</strong> · {formatBytes(row.size)}
                              <span className="hint"> · {row.sourceUnavailable ? "旧文件不可用" : "旧文件仍可读取，保留原件"}</span>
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
                        重新绑定所选记录
                      </button>
                    </>
                  ) : (
                    <p className="hint" style={{ marginTop: "8px" }}>
                      没有可安全自动匹配的缺失记录。歧义项和已登记目标不会自动改绑。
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
