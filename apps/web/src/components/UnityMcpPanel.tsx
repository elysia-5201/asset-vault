import { safeExternalUrl } from "../shared/safe-url";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  describeError, unityInstallApply, unityInstallCancelPreview, unityInstallLatest, unityInstallOperation,
  unityInstallPreview, unityInstallProbe, unityInstallRollback, unityInstallStatus, type ProjectRow,
} from "../api";
import type {
  UnityInstallOperation, UnityInstallPreview, UnityInstallProbe, UnityInstallStatus, UnityMcpLatestRelease,
} from "../types";
import type { UnityLiveStatus } from "../use-unity-live-status";
import { compareMcpSemver, installCanApply, installChangeLabel } from "../unity-install-view";
import { useI18n } from "../i18n";
import { tWorkbench, useWorkbenchT } from "../i18n/modules/workbench";
import { formatDate } from "../util";
import { Badge, Spinner } from "./ui";

const PREREQ_KEY = {
  unity_version: "mcp.prereq.unity_version",
  uv: "mcp.prereq.uv",
  git: "mcp.prereq.git",
  writable: "mcp.prereq.writable",
  editor: "mcp.prereq.editor",
} as const;

function statusBadge(
  kind: "server" | "bridge" | "tool" | "compile" | "upm",
  value: string,
  t: ReturnType<typeof useI18n>["t"],
): { label: string; tone: "ok" | "warn" | "bad" | "muted" } {
  if (kind === "server") {
    if (value === "connected") return { label: t("mcp.stConnected"), tone: "ok" };
    if (value === "unreachable") return { label: t("mcp.stDisconnected"), tone: "warn" };
    return { label: t("mcp.stUnchecked"), tone: "muted" };
  }
  if (kind === "bridge") {
    if (value === "connected") return { label: t("mcp.stMatched"), tone: "ok" };
    if (value === "editor_not_open") return { label: t("mcp.stEditorClosed"), tone: "warn" };
    if (value === "project_mismatch") return { label: t("mcp.stMismatch"), tone: "warn" };
    return { label: t("mcp.stUnchecked"), tone: "muted" };
  }
  if (kind === "tool") {
    if (value === "compatible") return { label: t("mcp.stCompatible"), tone: "ok" };
    if (value === "incompatible") return { label: t("mcp.stIncompatible"), tone: "bad" };
    return { label: t("mcp.stUnchecked"), tone: "muted" };
  }
  if (kind === "compile") {
    if (value === "ok") return { label: t("mcp.stCompileOk"), tone: "ok" };
    if (value === "errors") return { label: t("mcp.stCompileErr"), tone: "bad" };
    return { label: t("mcp.stUnchecked"), tone: "muted" };
  }
  if (value === "resolved") return { label: t("mcp.stResolved"), tone: "ok" };
  if (value === "pending") return { label: t("mcp.stPending"), tone: "warn" };
  return { label: t("mcp.stUnchecked"), tone: "muted" };
}

export function UnityMcpPanel(props: {
  projects: ProjectRow[];
  unity: UnityLiveStatus;
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
  embedded?: boolean;
}) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const currentEditor = props.unity.status?.ok ? props.unity.status.editor : undefined;
  const [projectPath, setProjectPath] = useState(() => currentEditor?.projectPath ?? props.projects[0]?.path ?? "");
  const [latest, setLatest] = useState<UnityMcpLatestRelease | null>(null);
  const [checkingLatest, setCheckingLatest] = useState(false);
  const [versionMode, setVersionMode] = useState<"latest" | "bundled" | "custom">("latest");
  const [customVersion, setCustomVersion] = useState("");

  const [status, setStatus] = useState<UnityInstallStatus | null>(null);
  const [statusLoading, setStatusLoading] = useState(false);
  const [preview, setPreview] = useState<UnityInstallPreview | null>(null);
  const [confirmReplace, setConfirmReplace] = useState(false);
  const [operation, setOperation] = useState<UnityInstallOperation | null>(null);
  const [probe, setProbe] = useState<UnityInstallProbe | null>(null);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");

  const bundledVersion = latest?.bundledVersion ?? "10.0.0";
  const targetVersion = useMemo(() => {
    if (versionMode === "custom") return customVersion.trim().replace(/^v/i, "");
    if (versionMode === "latest" && latest?.latestVersion) return latest.latestVersion;
    return bundledVersion;
  }, [versionMode, customVersion, latest?.latestVersion, bundledVersion]);

  const { onToast } = props;
  const onToastRef = useRef(onToast);
  useEffect(() => { onToastRef.current = onToast; }, [onToast]);
  const statusSeqRef = useRef(0);

  const fetchLatest = useCallback(async (refresh = false) => {
    setCheckingLatest(true);
    try {
      const info = await unityInstallLatest(refresh);
      setLatest(info);
      if (refresh) {
        if (info.latestVersion) onToastRef.current("ok", tWorkbench("mcp.toastLatestOk", { ver: info.latestVersion }));
        else onToastRef.current("info", info.error || tWorkbench("mcp.toastLatestFallback"));
      }
    } catch (e) {
      if (refresh) onToastRef.current("bad", tWorkbench("mcp.toastLatestErr", { err: describeError(e) }));
    } finally {
      setCheckingLatest(false);
    }
  }, []);

  useEffect(() => { void fetchLatest(false); }, [fetchLatest]);

  const refreshStatus = useCallback(async (pathRaw: string, ver: string) => {
    const seq = ++statusSeqRef.current;
    const p = pathRaw.trim();
    if (!p) { setStatus(null); setStatusLoading(false); return; }
    setStatusLoading(true);
    setError("");
    try {
      const next = await unityInstallStatus(p, ver || undefined);
      if (statusSeqRef.current !== seq) return;
      setStatus(next);
    } catch (e) {
      if (statusSeqRef.current !== seq) return;
      setStatus(null);
      setError(describeError(e));
    } finally {
      if (statusSeqRef.current === seq) setStatusLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!projectPath.trim()) {
      statusSeqRef.current++;
      setStatus(null);
      setStatusLoading(false);
      return;
    }
    const timer = window.setTimeout(() => { void refreshStatus(projectPath, targetVersion); }, 220);
    return () => {
      window.clearTimeout(timer);
      statusSeqRef.current++;
    };
  }, [projectPath, targetVersion, refreshStatus]);

  const manualPathRef = useRef(false);
  const lastEditorPathRef = useRef(currentEditor?.projectPath ?? "");

  const selectProjectPath = useCallback((nextPath: string, manual = false) => {
    manualPathRef.current = manual && nextPath.trim().length > 0;
    setProjectPath(nextPath);
    setPreview(null);
    setConfirmReplace(false);
    setOperation(null);
    setProbe(null);
    setError("");
  }, []);

  const editorProjectPath = currentEditor?.projectPath ?? "";
  useEffect(() => {
    if (!editorProjectPath || editorProjectPath === lastEditorPathRef.current) return;
    lastEditorPathRef.current = editorProjectPath;
    if (!manualPathRef.current) {
      selectProjectPath(editorProjectPath, false);
    }
  }, [editorProjectPath, selectProjectPath]);

  const canBrowseFolder = typeof window !== "undefined" && typeof window.assetVaultDesktop?.chooseImportFolder === "function";

  const browseFolder = async () => {
    try {
      const picked = await window.assetVaultDesktop?.chooseImportFolder?.(projectPath.trim() || undefined);
      if (picked) selectProjectPath(picked, true);
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      onToastRef.current("bad", tWorkbench("mcp.toastBrowseErr", { err: msg }));
    }
  };

  const useCurrentEditor = async () => {
    setBusy("editor");
    try {
      const live = await props.unity.refresh();
      const ed = live?.ok ? live.editor : undefined;
      if (!ed?.projectPath) {
        props.onToast("bad", tw("mcp.toastNoEditor"));
        return;
      }
      lastEditorPathRef.current = ed.projectPath;
      selectProjectPath(ed.projectPath, false);
      props.onToast("ok", tw("mcp.toastSwitchedEditor", { name: ed.projectName || ed.projectPath }));
    } finally {
      setBusy("");
    }
  };

  const runPreview = async () => {
    const p = projectPath.trim();
    if (!p) { props.onToast("bad", tw("mcp.toastNeedProject")); return; }
    if (!targetVersion) { props.onToast("bad", tw("mcp.toastNeedVersion")); return; }
    setBusy("preview");
    setError("");
    setConfirmReplace(false);
    try {
      const next = await unityInstallPreview(p, targetVersion);
      setPreview(next);
      setProbe(null);
      if (next.package.change === "none") {
        props.onToast("info", tw("mcp.toastAlreadyInstalled", { ver: next.package.targetVersion }));
      } else {
        props.onToast("info", tw("mcp.toastPreviewReady", { change: installChangeLabel(next.package.change) }));
      }
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", tw("mcp.toastPreviewErr", { err: msg }));
    } finally {
      setBusy("");
    }
  };

  const runApply = async () => {
    if (!preview) return;
    if (!installCanApply(preview, confirmReplace)) {
      props.onToast("bad", preview.package.change === "conflict" ? tw("mcp.toastConflict") : tw("mcp.toastConfirmReplace"));
      return;
    }
    setBusy("apply");
    setError("");
    let applied = false;
    try {
      const res = await unityInstallApply(preview.previewId, confirmReplace);
      applied = true;
      const actionText = preview.package.change === "replace" ? tw("mcp.actionUpdate") : tw("mcp.actionInstall");
      setPreview(null);
      setConfirmReplace(false);
      let opFetchError = "";
      if (res.operationId) {
        try {
          const op = await unityInstallOperation(res.operationId);
          setOperation(op);
        } catch (opErr) {
          setOperation(null);
          opFetchError = describeError(opErr);
        }
      } else {
        setOperation(null);
      }
      await refreshStatus(projectPath, targetVersion);
      void props.unity.refresh();
      if (opFetchError) {
        const notice = tw("mcp.toastOpFetchErr", { err: opFetchError });
        setError(notice);
        props.onToast("info", notice);
      } else {
        props.onToast(
          "ok",
          res.status === "already_installed"
            ? tw("mcp.toastNoChange")
            : tw("mcp.toastApplied", { action: actionText }),
        );
      }
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", applied ? tw("mcp.toastApplyPostErr", { err: msg }) : tw("mcp.toastApplyErr", { err: msg }));
    } finally {
      setBusy("");
    }
  };

  const runCancelPreview = async () => {
    if (!preview) return;
    setBusy("cancel");
    try {
      await unityInstallCancelPreview(preview.previewId);
      setPreview(null);
      setConfirmReplace(false);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy("");
    }
  };

  const runProbe = async () => {
    const p = projectPath.trim();
    if (!p && !preview && !operation) {
      props.onToast("bad", tw("mcp.toastNeedProjectShort"));
      return;
    }
    setBusy("probe");
    setError("");
    let tempPreviewId: string | null = null;
    try {
      let input: { previewId?: string; operationId?: string } | null = preview
        ? { previewId: preview.previewId }
        : operation?.operationId
          ? { operationId: operation.operationId }
          : null;
      if (!input) {
        const tempPreview = await unityInstallPreview(p, targetVersion || undefined);
        tempPreviewId = tempPreview.previewId;
        input = { previewId: tempPreviewId };
      }
      const next = await unityInstallProbe(input);
      setProbe(next);
      await refreshStatus(p, targetVersion);
      void props.unity.refresh();
      if (next.server === "connected" && next.projectMatch && next.tool === "compatible") {
        props.onToast("ok", tw("mcp.toastProbeOk"));
      } else {
        props.onToast("info", next.warnings[0] || tw("mcp.toastProbeUpdated"));
      }
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", tw("mcp.toastProbeErr", { err: msg }));
    } finally {
      if (tempPreviewId) {
        void unityInstallCancelPreview(tempPreviewId).catch(() => {});
      }
      setBusy("");
    }
  };

  const runRollback = async () => {
    if (!operation?.operationId) return;
    if (!window.confirm(tw("mcp.confirmRollback"))) return;
    setBusy("rollback");
    setError("");
    try {
      const rolled = await unityInstallRollback(operation.operationId);
      setOperation(rolled);
      await refreshStatus(projectPath, targetVersion);
      props.onToast("ok", tw("mcp.toastRollbackOk"));
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", tw("mcp.toastRollbackErr", { err: msg }));
    } finally {
      setBusy("");
    }
  };

  const currentVer = status?.currentVersion ?? null;
  const versionDiff = currentVer && targetVersion ? compareMcpSemver(targetVersion, currentVer) : 0;
  const hasUpgrade = status?.config === "not_applied" && !!currentVer && versionDiff > 0;
  const hasVersionSwitch = status?.config === "not_applied" && !!currentVer && versionDiff !== 0;

  const primaryActionLabel = useMemo(() => {
    if (!status) return tw("mcp.btnCheckPreview", { ver: targetVersion || bundledVersion });
    if (status.config === "conflict") return tw("mcp.btnConflict");
    if (status.config === "applied") return tw("mcp.btnInstalledRepreview", { ver: targetVersion });
    if (hasUpgrade) return tw("mcp.btnPreviewUpdate", { from: currentVer, to: targetVersion });
    if (hasVersionSwitch) return tw("mcp.btnPreviewSwitch", { from: currentVer, to: targetVersion });
    if (currentVer) return tw("mcp.btnPreviewRepair", { ver: targetVersion });
    return tw("mcp.btnPreviewInstall", { ver: targetVersion });
  }, [status, targetVersion, bundledVersion, hasUpgrade, hasVersionSwitch, currentVer, tw]);

  const effectiveProbe = probe ?? (status ? {
    server: status.server,
    bridge: status.bridge,
    tool: status.tool,
    compile: status.compile,
    editor: null,
    projectMatch: status.bridge === "connected",
    warnings: status.warnings,
  } : null);

  const mcpBody = (
      <div className="mcp-body">
        <section className="mcp-card">
          <div className="mcp-card-head">
            <div className="row wrap" style={{ gap: "8px" }}>
              <b>{t("mcp.pluginVersion")}</b>
              <span className="hint">{t("mcp.officialPkg")} <code className="mono">com.coplaydev.unity-mcp</code></span>
            </div>
            <div className="row" style={{ gap: "6px" }}>
              {latest?.latestVersion ? (
                <Badge tone="ok">{t("mcp.githubLatest", { ver: latest.latestVersion })}</Badge>
              ) : (
                <Badge tone="muted">{checkingLatest ? t("mcp.checking") : t("mcp.bundledVer", { ver: bundledVersion })}</Badge>
              )}
              {safeExternalUrl(latest?.releaseUrl) && (
                <a className="btn tiny ghost" href={safeExternalUrl(latest?.releaseUrl)!} target="_blank" rel="noreferrer">{t("mcp.releaseNotes")}</a>
              )}
              {props.embedded && (
                <button type="button" className="btn tiny" disabled={checkingLatest} onClick={() => void fetchLatest(true)}>
                  {checkingLatest ? t("mcp.checking") : t("mcp.checkLatest")}
                </button>
              )}
            </div>
          </div>

          <div className="mcp-ver-row">
            <div className="seg" role="group" aria-label={tw("mcp.verGroupAria")}>
              <button
                type="button"
                className={versionMode === "latest" ? "on" : ""}
                onClick={() => { setVersionMode("latest"); setPreview(null); }}
              >
                {t("mcp.modeLatest")} {latest?.latestVersion ? `v${latest.latestVersion}` : `(v${bundledVersion})`}
              </button>
              <button
                type="button"
                className={versionMode === "bundled" ? "on" : ""}
                onClick={() => { setVersionMode("bundled"); setPreview(null); }}
              >
                {t("mcp.modeBundled")} v{bundledVersion}
              </button>
              <button
                type="button"
                className={versionMode === "custom" ? "on" : ""}
                onClick={() => { setVersionMode("custom"); setPreview(null); }}
              >
                {t("mcp.modeCustom")}
              </button>
            </div>
            {versionMode === "custom" && (
              <input
                type="text"
                className="mcp-ver-input"
                aria-label={tw("mcp.customVerAria")}
                placeholder={tw("mcp.customVerPlaceholder")}
                value={customVersion}
                onChange={(e) => { setCustomVersion(e.target.value); setPreview(null); }}
              />
            )}
            {latest?.publishedAt && (
              <span className="hint">{tw("mcp.publishedAt", { date: formatDate(latest.publishedAt) })}</span>
            )}
            {latest?.error && <span className="hint" style={{ color: "var(--warn)" }}>{latest.error}</span>}
          </div>
        </section>

        <section className="mcp-card">
          <div className="mcp-card-head">
            <b>{t("mcp.targetProject")}</b>
            <div className="row wrap" style={{ gap: "6px" }}>
              {props.projects.length > 0 && (
                <select
                  className="mcp-proj-select"
                  aria-label={tw("mcp.registeredAria")}
                  value={props.projects.some((p) => p.path === projectPath) ? projectPath : ""}
                  onChange={(e) => { if (e.target.value) selectProjectPath(e.target.value, true); }}
                >
                  <option value="">{t("mcp.registeredProjects")}</option>
                  {props.projects.map((p) => <option key={p.id} value={p.path}>{p.name}</option>)}
                </select>
              )}
              <button type="button" className="btn tiny" disabled={!!busy} onClick={() => void useCurrentEditor()}>
                {busy === "editor" ? tw("mcp.reading") : currentEditor ? t("mcp.currentProjectBtn", { name: currentEditor.projectName || "Unity" }) : t("mcp.readCurrentUnity")}
              </button>
              {canBrowseFolder && (
                <button type="button" className="btn tiny" disabled={!!busy} onClick={() => void browseFolder()}>{t("mcp.browseFolder")}</button>
              )}
            </div>
          </div>

          <div className="mcp-path-row">
            <input
              type="text"
              value={projectPath}
              aria-label={tw("mcp.rootPathAria")}
              placeholder={t("mcp.pathPlaceholder")}
              onChange={(e) => selectProjectPath(e.target.value, true)}
            />
            <button
              type="button"
              className="btn tiny"
              disabled={statusLoading || !projectPath.trim()}
              onClick={() => void refreshStatus(projectPath, targetVersion)}
            >
              {statusLoading ? <Spinner /> : t("mcp.detectBtn")}
            </button>
          </div>

          {error && <div className="err" role="alert">{error}</div>}

          {status && (
            <div className="mcp-status-summary">
              <div className="mcp-status-meta">
                <b>{status.projectName}</b>
                <Badge tone="muted">Unity {status.unityVersion}</Badge>
                {status.config === "applied" && <Badge tone="ok">{t("mcp.installedLatest", { ver: status.targetVersion })}</Badge>}
                {status.config === "not_applied" && !currentVer && <Badge tone="warn">{t("mcp.notInstalled")}</Badge>}
                {hasUpgrade && <Badge tone="violet">{t("mcp.upgradable", { from: currentVer, to: targetVersion })}</Badge>}
                {status.config === "not_applied" && !!currentVer && !hasUpgrade && (
                  <Badge tone="warn">{tw("mcp.verMismatchBadge", { from: currentVer, to: targetVersion })}</Badge>
                )}
                {status.config === "conflict" && <Badge tone="bad">{t("mcp.conflict")}</Badge>}
                <Badge tone={statusBadge("upm", status.upm, t).tone}>UPM：{statusBadge("upm", status.upm, t).label}</Badge>
              </div>
              <div className="row wrap" style={{ gap: "6px" }}>
                <button
                  type="button"
                  className={`btn tiny${status.config !== "applied" && status.config !== "conflict" ? " primary" : ""}`}
                  disabled={!!busy || status.config === "conflict" || !targetVersion}
                  onClick={() => void runPreview()}
                >
                  {busy === "preview" ? <Spinner /> : primaryActionLabel}
                </button>
                <button
                  type="button"
                  className="btn tiny"
                  disabled={!!busy || !projectPath.trim()}
                  onClick={() => void runProbe()}
                >
                  {busy === "probe" ? t("mcp.verifying") : t("mcp.verifyConn")}
                </button>
              </div>
            </div>
          )}
        </section>

        {preview && (
          <section className="mcp-card mcp-preview-card">
            <div className="mcp-card-head">
              <div className="row wrap" style={{ gap: "8px" }}>
                <b>{t("mcp.previewChanges")}</b>
                <Badge tone={preview.package.change === "conflict" ? "bad" : preview.package.change === "none" ? "ok" : "violet"}>
                  {preview.package.change === "replace"
                    ? tw("mcp.replaceLabel", { ver: preview.package.targetVersion })
                    : `${installChangeLabel(preview.package.change)} v${preview.package.targetVersion}`}
                </Badge>
              </div>
              <button type="button" className="btn tiny ghost" disabled={!!busy} onClick={() => void runCancelPreview()}>{t("mcp.cancelPreview")}</button>
            </div>

            <div className="mcp-prereqs">
              {preview.prerequisites.filter((p) => p.id !== "editor").map((p) => (
                <Badge key={p.id} tone={p.status === "ok" ? "ok" : "warn"} title={p.detail}>
                  {p.id in PREREQ_KEY ? tw(PREREQ_KEY[p.id as keyof typeof PREREQ_KEY]) : p.id} {p.status === "ok" ? "✓" : "⚠"}
                </Badge>
              ))}
            </div>

            {preview.diff ? (
              <div className="mcp-diff" role="region" aria-label={tw("mcp.diffAria")}>
                {preview.diff.split(/\r?\n/).map((line, i) => (
                  <div key={i} className={`mcp-diff-line ${line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : ""}`}>
                    {line}
                  </div>
                ))}
              </div>
            ) : (
              <div className="hint">{t("mcp.noManifestChange")}</div>
            )}

            <div className="hint">{tw("mcp.manifestSafeHint")}</div>

            {preview.warnings.filter((w) => !w.includes("Editor 未提供")).length > 0 && (
              <div className="notice warn">
                {preview.warnings.filter((w) => !w.includes("Editor 未提供")).join("；")}
              </div>
            )}

            {preview.package.change === "replace" && (
              <label className="chk">
                <input type="checkbox" checked={confirmReplace} onChange={(e) => setConfirmReplace(e.target.checked)} />
                <span>
                  {tw("mcp.confirmReplacePrefix")} <code className="mono">{preview.package.id}</code>
                  {preview.package.current?.version ? ` ${tw("mcp.confirmReplaceFrom", { ver: preview.package.current.version })}` : ""} {tw("mcp.confirmReplaceTo")} <b>v{preview.package.targetVersion}</b>
                </span>
              </label>
            )}

            {preview.package.change !== "none" && (
              <div className="row wrap" style={{ gap: "8px" }}>
                <button
                  type="button"
                  className="btn primary"
                  disabled={!!busy || !installCanApply(preview, confirmReplace)}
                  onClick={() => void runApply()}
                >
                  {busy === "apply" ? <Spinner /> : preview.package.change === "replace" ? t("mcp.confirmUpdate", { ver: preview.package.targetVersion }) : t("mcp.confirmInstall", { ver: preview.package.targetVersion })}
                </button>
                <button type="button" className="btn ghost" disabled={!!busy} onClick={() => void runCancelPreview()}>{t("common.cancel")}</button>
              </div>
            )}
          </section>
        )}

        {operation && (
          <section className={`mcp-card ${operation.status === "rolled_back" ? "" : "mcp-done-card"}`}>
            <div className="mcp-card-head">
              <div className="row wrap" style={{ gap: "8px" }}>
                <Badge tone={operation.status === "config_applied" ? "ok" : operation.status === "rolled_back" ? "warn" : "muted"}>
                  {operation.status === "config_applied" ? t("mcp.appliedBadge") : operation.status === "rolled_back" ? t("mcp.rolledBackBadge") : operation.status}
                </Badge>
                <b>{tw("mcp.targetVerLabel", { ver: operation.targetVersion })}</b>
              </div>
              <div className="row" style={{ gap: "6px" }}>
                {operation.status === "config_applied" && (
                  <>
                    <button type="button" className="btn tiny primary" disabled={!!busy} onClick={() => void runProbe()}>
                      {busy === "probe" ? t("mcp.verifying") : t("mcp.verifyConn")}
                    </button>
                    <button type="button" className="btn tiny danger" disabled={!!busy} onClick={() => void runRollback()}>
                      {busy === "rollback" ? tw("mcp.rollingBack") : t("mcp.rollbackBtn")}
                    </button>
                  </>
                )}
              </div>
            </div>
            {operation.status === "config_applied" && (
              <div className="hint">{tw("mcp.nextStepHint")}</div>
            )}
          </section>
        )}

        {effectiveProbe && (
          <section className="mcp-card">
            <div className="mcp-card-head">
              <b>{t("mcp.connStatus")}</b>
              <button type="button" className="btn tiny ghost" disabled={!!busy || !projectPath.trim()} onClick={() => void runProbe()}>
                {busy === "probe" ? t("mcp.verifying") : t("mcp.reverify")}
              </button>
            </div>
            <div className="mcp-steps-grid">
              {(["server", "bridge", "tool", "compile"] as const).map((k) => {
                const info = statusBadge(k, effectiveProbe[k], t);
                const titles = { server: t("mcp.stepServer"), bridge: t("mcp.stepBridge"), tool: t("mcp.stepTool"), compile: t("mcp.stepCompile") };
                return (
                  <div className="mcp-step-cell" key={k}>
                    <span className="hint">{titles[k]}</span>
                    <Badge tone={info.tone}>{info.label}</Badge>
                  </div>
                );
              })}
            </div>
            {probe?.editor && (
              <div className="hint">
                {tw("mcp.currentEditor", { name: probe.editor.projectName, ver: probe.editor.unityVersion })}
              </div>
            )}
            {effectiveProbe.warnings.length > 0 && (
              <div className="hint" style={{ color: "var(--warn)" }}>
                {tw("mcp.warningsPrefix", { warnings: effectiveProbe.warnings.join("；") })}
              </div>
            )}
          </section>
        )}
      </div>
  );

  if (props.embedded) {
    return (
      <section className="embedded-panel mcp-panel" aria-label={t("mcp.title")}>
        {mcpBody}
      </section>
    );
  }

  return (
    <div className="drawer mcp-panel">
      <div className="drawer-head">
        <h3>{t("mcp.title")}</h3>
        <button type="button" className="btn tiny" disabled={checkingLatest} onClick={() => void fetchLatest(true)}>
          {checkingLatest ? t("mcp.checking") : t("mcp.checkLatest")}
        </button>
        <button type="button" className="btn" data-dialog-close onClick={props.onClose}>{t("common.close")}</button>
      </div>
      {mcpBody}
    </div>
  );
}
