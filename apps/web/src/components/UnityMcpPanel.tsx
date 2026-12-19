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
import { formatDate } from "../util";
import { Badge, Spinner } from "./ui";

const PREREQ_LABEL: Record<string, string> = {
  unity_version: "Unity 版本",
  uv: "uv 环境",
  git: "Git",
  writable: "目录可写",
  editor: "Editor 状态",
};

function statusBadge(
  kind: "server" | "bridge" | "tool" | "compile" | "upm",
  value: string,
): { label: string; tone: "ok" | "warn" | "bad" | "muted" } {
  if (kind === "server") {
    if (value === "connected") return { label: "已连接", tone: "ok" };
    if (value === "unreachable") return { label: "未连接", tone: "warn" };
    return { label: "未检测", tone: "muted" };
  }
  if (kind === "bridge") {
    if (value === "connected") return { label: "已匹配当前工程", tone: "ok" };
    if (value === "editor_not_open") return { label: "Unity 未打开", tone: "warn" };
    if (value === "project_mismatch") return { label: "打开了其他工程", tone: "warn" };
    return { label: "未检测", tone: "muted" };
  }
  if (kind === "tool") {
    if (value === "compatible") return { label: "兼容可用", tone: "ok" };
    if (value === "incompatible") return { label: "不兼容", tone: "bad" };
    return { label: "未检测", tone: "muted" };
  }
  if (kind === "compile") {
    if (value === "ok") return { label: "无报错", tone: "ok" };
    if (value === "errors") return { label: "存在编译错误", tone: "bad" };
    return { label: "未检测", tone: "muted" };
  }
  if (value === "resolved") return { label: "已解析", tone: "ok" };
  if (value === "pending") return { label: "等待 Unity 解析", tone: "warn" };
  return { label: "未知", tone: "muted" };
}

export function UnityMcpPanel(props: {
  projects: ProjectRow[];
  unity: UnityLiveStatus;
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}) {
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
        if (info.latestVersion) onToastRef.current("ok", `已获取最新版本：v${info.latestVersion}`);
        else onToastRef.current("info", info.error || "暂无法联网获取最新版，已使用内置稳定版");
      }
    } catch (e) {
      if (refresh) onToastRef.current("bad", "检查最新版本失败：" + describeError(e));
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

  const selectProjectPath = (nextPath: string) => {
    setProjectPath(nextPath);
    setPreview(null);
    setConfirmReplace(false);
    setOperation(null);
    setProbe(null);
    setError("");
  };

  const canBrowseFolder = typeof window !== "undefined" && typeof window.assetVaultDesktop?.chooseImportFolder === "function";

  const browseFolder = async () => {
    try {
      const picked = await window.assetVaultDesktop?.chooseImportFolder?.(projectPath.trim() || undefined);
      if (picked) selectProjectPath(picked);
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      onToastRef.current("bad", "选择工程目录失败：" + msg);
    }
  };

  const useCurrentEditor = async () => {
    setBusy("editor");
    try {
      const live = await props.unity.refresh();
      const ed = live?.ok ? live.editor : undefined;
      if (!ed?.projectPath) {
        props.onToast("bad", "未检测到已连接的 Unity 工程");
        return;
      }
      selectProjectPath(ed.projectPath);
      props.onToast("ok", "已切换到当前 Unity 工程：" + (ed.projectName || ed.projectPath));
    } finally {
      setBusy("");
    }
  };

  const runPreview = async () => {
    const p = projectPath.trim();
    if (!p) { props.onToast("bad", "请先选择 Unity 工程路径"); return; }
    if (!targetVersion) { props.onToast("bad", "请输入有效的目标版本号（如 10.0.0）"); return; }
    setBusy("preview");
    setError("");
    setConfirmReplace(false);
    try {
      const next = await unityInstallPreview(p, targetVersion);
      setPreview(next);
      setProbe(null);
      if (next.package.change === "none") {
        props.onToast("info", `当前工程已安装 v${next.package.targetVersion}，无需更改`);
      } else {
        props.onToast("info", `已生成变更预览（未写入文件）：${installChangeLabel(next.package.change)}`);
      }
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", "预览失败：" + msg);
    } finally {
      setBusy("");
    }
  };

  const runApply = async () => {
    if (!preview) return;
    if (!installCanApply(preview, confirmReplace)) {
      props.onToast("bad", preview.package.change === "conflict" ? "存在冲突，无法自动写入" : "请先勾选确认更新/替换版本");
      return;
    }
    setBusy("apply");
    setError("");
    let applied = false;
    try {
      const res = await unityInstallApply(preview.previewId, confirmReplace);
      applied = true;
      const actionText = preview.package.change === "replace" ? "更新" : "安装";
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
      if (opFetchError) {
        const notice = `manifest.json 已写入，但读取操作详情失败：${opFetchError}`;
        setError(notice);
        props.onToast("info", notice);
      } else {
        props.onToast(
          "ok",
          res.status === "already_installed"
            ? "该版本已安装，未修改文件"
            : `MCP ${actionText}配置已安全写入 manifest.json（已自动备份）`,
        );
      }
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", (applied ? "manifest.json 已写入，但后续刷新失败：" : "写入失败：") + msg);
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
      props.onToast("bad", "请先选择 Unity 工程");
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
      if (next.server === "connected" && next.projectMatch && next.tool === "compatible") {
        props.onToast("ok", "Unity MCP 连接正常，工具兼容可用！");
      } else {
        props.onToast("info", next.warnings[0] || "已更新探测结果，请查看下方状态指示灯");
      }
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", "验证连接失败：" + msg);
    } finally {
      if (tempPreviewId) {
        void unityInstallCancelPreview(tempPreviewId).catch(() => {});
      }
      setBusy("");
    }
  };

  const runRollback = async () => {
    if (!operation?.operationId) return;
    if (!window.confirm("确认回滚本次 manifest.json 修改并恢复到操作前的备份？")) return;
    setBusy("rollback");
    setError("");
    try {
      const rolled = await unityInstallRollback(operation.operationId);
      setOperation(rolled);
      await refreshStatus(projectPath, targetVersion);
      props.onToast("ok", "已回滚 manifest.json 到修改前的备份");
    } catch (e) {
      const msg = describeError(e);
      setError(msg);
      props.onToast("bad", "回滚失败：" + msg);
    } finally {
      setBusy("");
    }
  };

  const currentVer = status?.currentVersion ?? null;
  const versionDiff = currentVer && targetVersion ? compareMcpSemver(targetVersion, currentVer) : 0;
  const hasUpgrade = status?.config === "not_applied" && !!currentVer && versionDiff > 0;
  const hasVersionSwitch = status?.config === "not_applied" && !!currentVer && versionDiff !== 0;

  const primaryActionLabel = useMemo(() => {
    if (!status) return `检查并预览 v${targetVersion || bundledVersion}`;
    if (status.config === "conflict") return "存在配置冲突";
    if (status.config === "applied") return `已安装 v${targetVersion}（重新预览）`;
    if (hasUpgrade) return `预览更新（v${currentVer} → v${targetVersion}）`;
    if (hasVersionSwitch) return `预览切换（v${currentVer} → v${targetVersion}）`;
    if (currentVer) return `预览修复配置（→ v${targetVersion}）`;
    return `预览安装 v${targetVersion}`;
  }, [status, targetVersion, bundledVersion, hasUpgrade, hasVersionSwitch, currentVer]);

  const effectiveProbe = probe ?? (status ? {
    server: status.server,
    bridge: status.bridge,
    tool: status.tool,
    compile: status.compile,
    editor: null,
    projectMatch: status.bridge === "connected",
    warnings: status.warnings,
  } : null);

  return (
    <div className="drawer mcp-panel">
      <div className="drawer-head">
        <h3>Unity MCP 安装与更新</h3>
        <button type="button" className="btn tiny" disabled={checkingLatest} onClick={() => void fetchLatest(true)}>
          {checkingLatest ? "检查中…" : "检查最新版"}
        </button>
        <button type="button" className="btn" data-dialog-close onClick={props.onClose}>关闭</button>
      </div>

      <div className="mcp-body">
        <section className="mcp-card">
          <div className="mcp-card-head">
            <div className="row wrap" style={{ gap: "8px" }}>
              <b>MCP 插件版本</b>
              <span className="hint">官方包 <code className="mono">com.coplaydev.unity-mcp</code></span>
            </div>
            <div className="row" style={{ gap: "6px" }}>
              {latest?.latestVersion ? (
                <Badge tone="ok">GitHub 最新 v{latest.latestVersion}</Badge>
              ) : (
                <Badge tone="muted">{checkingLatest ? "正在检查最新…" : `内置稳定版 v${bundledVersion}`}</Badge>
              )}
              {latest?.releaseUrl && (
                <a className="btn tiny ghost" href={latest.releaseUrl} target="_blank" rel="noreferrer">发布说明 ↗</a>
              )}
            </div>
          </div>

          <div className="mcp-ver-row">
            <div className="seg" role="group" aria-label="目标版本">
              <button
                type="button"
                className={versionMode === "latest" ? "on" : ""}
                onClick={() => { setVersionMode("latest"); setPreview(null); }}
              >
                最新版 {latest?.latestVersion ? `v${latest.latestVersion}` : `(v${bundledVersion})`}
              </button>
              <button
                type="button"
                className={versionMode === "bundled" ? "on" : ""}
                onClick={() => { setVersionMode("bundled"); setPreview(null); }}
              >
                稳定版 v{bundledVersion}
              </button>
              <button
                type="button"
                className={versionMode === "custom" ? "on" : ""}
                onClick={() => { setVersionMode("custom"); setPreview(null); }}
              >
                指定版本
              </button>
            </div>
            {versionMode === "custom" && (
              <input
                type="text"
                className="mcp-ver-input"
                aria-label="自定义版本号"
                placeholder="例如 10.0.0"
                value={customVersion}
                onChange={(e) => { setCustomVersion(e.target.value); setPreview(null); }}
              />
            )}
            {latest?.publishedAt && (
              <span className="hint">发布于 {formatDate(latest.publishedAt)}</span>
            )}
            {latest?.error && <span className="hint" style={{ color: "var(--warn)" }}>{latest.error}</span>}
          </div>
        </section>

        <section className="mcp-card">
          <div className="mcp-card-head">
            <b>目标 Unity 工程</b>
            <div className="row wrap" style={{ gap: "6px" }}>
              {props.projects.length > 0 && (
                <select
                  className="mcp-proj-select"
                  aria-label="选择已登记的 Unity 工程"
                  value={props.projects.some((p) => p.path === projectPath) ? projectPath : ""}
                  onChange={(e) => { if (e.target.value) selectProjectPath(e.target.value); }}
                >
                  <option value="">已登记工程…</option>
                  {props.projects.map((p) => <option key={p.id} value={p.path}>{p.name}</option>)}
                </select>
              )}
              <button type="button" className="btn tiny" disabled={!!busy} onClick={() => void useCurrentEditor()}>
                {busy === "editor" ? "读取中…" : currentEditor ? `当前工程 (${currentEditor.projectName || "Unity"})` : "读取当前 Unity"}
              </button>
              {canBrowseFolder && (
                <button type="button" className="btn tiny" disabled={!!busy} onClick={() => void browseFolder()}>浏览文件夹…</button>
              )}
            </div>
          </div>

          <div className="mcp-path-row">
            <input
              type="text"
              value={projectPath}
              aria-label="Unity 工程根目录"
              placeholder="选择或粘贴 Unity 工程根目录（需含 Packages/manifest.json）"
              onChange={(e) => selectProjectPath(e.target.value)}
            />
            <button
              type="button"
              className="btn tiny"
              disabled={statusLoading || !projectPath.trim()}
              onClick={() => void refreshStatus(projectPath, targetVersion)}
            >
              {statusLoading ? <Spinner /> : "检测"}
            </button>
          </div>

          {error && <div className="err" role="alert">{error}</div>}

          {status && (
            <div className="mcp-status-summary">
              <div className="mcp-status-meta">
                <b>{status.projectName}</b>
                <Badge tone="muted">Unity {status.unityVersion}</Badge>
                {status.config === "applied" && <Badge tone="ok">已安装 v{status.targetVersion}（最新目标）</Badge>}
                {status.config === "not_applied" && !currentVer && <Badge tone="warn">尚未安装 Unity MCP</Badge>}
                {hasUpgrade && <Badge tone="violet">可更新：v{currentVer} → v{targetVersion}</Badge>}
                {status.config === "not_applied" && !!currentVer && !hasUpgrade && (
                  <Badge tone="warn">当前 v{currentVer} ≠ 目标 v{targetVersion}</Badge>
                )}
                {status.config === "conflict" && <Badge tone="bad">配置冲突（如本地路径）</Badge>}
                <Badge tone={statusBadge("upm", status.upm).tone}>UPM：{statusBadge("upm", status.upm).label}</Badge>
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
                  {busy === "probe" ? "验证中…" : "验证 Unity 连接"}
                </button>
              </div>
            </div>
          )}
        </section>

        {preview && (
          <section className="mcp-card mcp-preview-card">
            <div className="mcp-card-head">
              <div className="row wrap" style={{ gap: "8px" }}>
                <b>变更预览</b>
                <Badge tone={preview.package.change === "conflict" ? "bad" : preview.package.change === "none" ? "ok" : "violet"}>
                  {preview.package.change === "replace"
                    ? `更新/替换 → v${preview.package.targetVersion}`
                    : `${installChangeLabel(preview.package.change)} v${preview.package.targetVersion}`}
                </Badge>
              </div>
              <button type="button" className="btn tiny ghost" disabled={!!busy} onClick={() => void runCancelPreview()}>取消预览</button>
            </div>

            <div className="mcp-prereqs">
              {preview.prerequisites.filter((p) => p.id !== "editor").map((p) => (
                <Badge key={p.id} tone={p.status === "ok" ? "ok" : "warn"} title={p.detail}>
                  {PREREQ_LABEL[p.id] ?? p.id} {p.status === "ok" ? "✓" : "⚠"}
                </Badge>
              ))}
            </div>

            {preview.diff ? (
              <div className="mcp-diff" role="region" aria-label="manifest.json 变更差异">
                {preview.diff.split(/\r?\n/).map((line, i) => (
                  <div key={i} className={`mcp-diff-line ${line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : ""}`}>
                    {line}
                  </div>
                ))}
              </div>
            ) : (
              <div className="hint">manifest.json 无需改动。</div>
            )}

            <div className="hint">
              仅修改 <span className="mono">Packages/manifest.json</span> 的目标依赖，写入前会自动备份到本机备份目录，随时可一键回滚。建议先在 Unity 中保存当前场景。
            </div>

            {preview.warnings.filter((w) => !w.includes("Editor 未提供")).length > 0 && (
              <div className="notice warn">
                {preview.warnings.filter((w) => !w.includes("Editor 未提供")).join("；")}
              </div>
            )}

            {preview.package.change === "replace" && (
              <label className="chk">
                <input type="checkbox" checked={confirmReplace} onChange={(e) => setConfirmReplace(e.target.checked)} />
                <span>
                  确认将 <code className="mono">{preview.package.id}</code>
                  {preview.package.current?.version ? ` 从 v${preview.package.current.version}` : ""} 更新为 <b>v{preview.package.targetVersion}</b>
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
                  {busy === "apply" ? <Spinner /> : preview.package.change === "replace" ? `确认更新到 v${preview.package.targetVersion}` : `确认安装 v${preview.package.targetVersion}`}
                </button>
                <button type="button" className="btn ghost" disabled={!!busy} onClick={() => void runCancelPreview()}>取消</button>
              </div>
            )}
          </section>
        )}

        {operation && (
          <section className={`mcp-card ${operation.status === "rolled_back" ? "" : "mcp-done-card"}`}>
            <div className="mcp-card-head">
              <div className="row wrap" style={{ gap: "8px" }}>
                <Badge tone={operation.status === "config_applied" ? "ok" : operation.status === "rolled_back" ? "warn" : "muted"}>
                  {operation.status === "config_applied" ? "配置已写入" : operation.status === "rolled_back" ? "已回滚" : operation.status}
                </Badge>
                <b>目标版本 v{operation.targetVersion}</b>
              </div>
              <div className="row" style={{ gap: "6px" }}>
                {operation.status === "config_applied" && (
                  <>
                    <button type="button" className="btn tiny primary" disabled={!!busy} onClick={() => void runProbe()}>
                      {busy === "probe" ? "验证中…" : "验证 Unity 连接"}
                    </button>
                    <button type="button" className="btn tiny danger" disabled={!!busy} onClick={() => void runRollback()}>
                      {busy === "rollback" ? "回滚中…" : "回滚本次修改"}
                    </button>
                  </>
                )}
              </div>
            </div>
            {operation.status === "config_applied" && (
              <div className="hint">
                下一步：切回 Unity 窗口等待 Package Manager 自动拉取并完成编译，确认 MCP Server 启动后再点击「验证 Unity 连接」。
              </div>
            )}
          </section>
        )}

        {effectiveProbe && (
          <section className="mcp-card">
            <div className="mcp-card-head">
              <b>连接与就绪状态</b>
              <button type="button" className="btn tiny ghost" disabled={!!busy || !projectPath.trim()} onClick={() => void runProbe()}>
                {busy === "probe" ? "探测中…" : "重新验证"}
              </button>
            </div>
            <div className="mcp-steps-grid">
              {(["server", "bridge", "tool", "compile"] as const).map((k) => {
                const info = statusBadge(k, effectiveProbe[k]);
                const titles = { server: "MCP 服务", bridge: "Editor 桥接", tool: "工具兼容", compile: "脚本编译" };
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
                当前连接 Editor：{probe.editor.projectName}（Unity {probe.editor.unityVersion}）
              </div>
            )}
            {effectiveProbe.warnings.length > 0 && (
              <div className="hint" style={{ color: "var(--warn)" }}>
                提示：{effectiveProbe.warnings.join("；")}
              </div>
            )}
          </section>
        )}
      </div>
    </div>
  );
}
