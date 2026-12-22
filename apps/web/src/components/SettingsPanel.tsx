import { useEffect, useRef, useState } from "react";
import {
  addRoot, addWatch, compactMediaLibrary, describeError, getSettings, listRoots, listWatches, removeRoot, removeWatch,
  maintainLibrary, mediaCacheCleanup, mediaCachePreview, mediaCacheUsage, stagingCleanup, stagingUsage, startTranslateLibrary,
  testAgentConnection, updateSettings,
  unityInstallApply, unityInstallCancelPreview, unityInstallOperation, unityInstallPreview, unityInstallProbe,
  unityInstallRollback, unityInstallStatus,
} from "../api";
import { AI_PROVIDER_PRESETS, getAiProviderPreset } from "../ai-providers";
import {
  createUnityInstallHandlers, installApplyBody, installCanApply, installChangeLabel, installStepLabel,
} from "../unity-install-view";
import type { DesktopPrefs } from "../file-intake";
import type {
  LibraryRootRow, SettingsResponse, StagingCleanupResult, StagingUsage, UnityInstallOperation,
  UnityInstallPreview, UnityInstallProbe, UnityInstallStatus, WatchEntry,
  LibraryMaintenanceResult,
} from "../types";
import { formatBytes, shortenPath } from "../util";
import { Badge, Spinner } from "./ui";
import { BackupPanel } from "./BackupPanel";
import { DesktopVersion } from "./DesktopVersion";

const SETTINGS_SECTIONS = [
  ["general", "常规与桌面"],
  ["library", "素材目录"],
  ["import", "导入与下载"],
  ["backup", "备份与导出"],
  ["maintenance", "缓存与维护"],
  ["unity", "Unity"],
  ["app", "应用与更新"],
] as const;
type SettingsSection = typeof SETTINGS_SECTIONS[number][0];
import { IMPORT_ORGANIZATION_KEY, readImportOrganization, validateImportRules } from "../import-organization";

function normalizeExePath(p: string | null | undefined): string {
  return String(p ?? "").trim().replace(/\//g, "\\").toLowerCase();
}

function joinSubDir(base: string | undefined, leaf: string): string {
  if (!base) return "";
  const sep = base.includes("\\") ? "\\" : "/";
  return base.replace(/[\\/]+$/, "") + sep + leaf;
}

/**
 * 设置：常规与桌面、库根（扫描范围）、收件箱监听、下载目录 / Unity MCP / 检查更新仓库与 token。
 * 这些端点早就有（GET/POST/DELETE /roots、/watch，GET/PUT /settings），此前只能调 API；
 * 这里补齐界面，并且每个操作都落到真实接口 + 明确的成功/失败提示。
 */
export function SettingsPanel(props: {
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
  onChanged: () => void;
  onThemeModeChange?: (mode: "dark" | "light" | "system") => void;
  onLiteUiChange?: (enabled: boolean) => void;
  hidden?: boolean;
  onOpenScan: (rootId: number) => void;
  onCheckUpdate: () => void;
  checkingUpdate: boolean;
  focusSection?: string | null;
}) {
  const [section, setSection] = useState<SettingsSection>("general");
  const content = useRef<HTMLDivElement>(null);
  const [roots, setRoots] = useState<LibraryRootRow[]>([]);
  const [watches, setWatches] = useState<WatchEntry[]>([]);
  const [settings, setSettings] = useState<SettingsResponse | null>(null);
  const [desktopPrefs, setDesktopPrefs] = useState<DesktopPrefs | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState("");
  const [err, setErr] = useState("");
  const [newRoot, setNewRoot] = useState("");
  const [newWatch, setNewWatch] = useState("");
  const [draft, setDraft] = useState({
    downloadRoot: "",
    unityMcpUrl: "",
    unityMcpAllowRemote: false,
    updateRepo: "",
    updateToken: "",
    closeAction: "tray" as "tray" | "quit",
    startMinimized: false,
    proxyMode: "system" as "system" | "manual" | "direct",
    proxyUrl: "",
    liteUi: false,
    autoCheckUpdate: false,
    backupKeepCount: 10,
    themeMode: "dark" as "dark" | "light" | "system",
    searchSynonymsCustom: "",
    translateEnabled: false,
    translateProvider: "google" as "google" | "openai",
    translateApiBase: "",
    translateApiKey: "",
    translateModel: "",
  });
  const [importOrg, setImportOrg] = useState(readImportOrganization);
  // staging（导入落地包缓存）用量与清理
  const [staging, setStaging] = useState<StagingUsage | null>(null);
  const [stagingErr, setStagingErr] = useState("");
  const [olderDays, setOlderDays] = useState(7);
  const [dryResult, setDryResult] = useState<StagingCleanupResult | null>(null);
  const [cleanResult, setCleanResult] = useState<StagingCleanupResult | null>(null);
  const [mcUsage, setMcUsage] = useState<import("../types").MediaCacheUsage | null>(null);
  const [mcPreview, setMcPreview] = useState<import("../types").MediaCachePreview | null>(null);
  const [mcResult, setMcResult] = useState<import("../types").MediaCacheCleanupResult | null>(null);
  const [compactResult, setCompactResult] = useState<import("../api").MediaCompactResult | null>(null);
  // Unity 一键安装：工程路径初始为空（不自动填充、不猜工程）
  const [uiProject, setUiProject] = useState("");
  const [uiPreview, setUiPreview] = useState<UnityInstallPreview | null>(null);
  const [uiOperation, setUiOperation] = useState<UnityInstallOperation | null>(null);
  const [uiStatus, setUiStatus] = useState<UnityInstallStatus | null>(null);
  const [uiProbe, setUiProbe] = useState<UnityInstallProbe | null>(null);
  const [uiError, setUiError] = useState("");
  const [uiReplace, setUiReplace] = useState(false);
  const [uiBusy, setUiBusy] = useState("");
  const [maintenanceScope, setMaintenanceScope] = useState<"all" | "uncategorized">("all");
  const [maintenanceLimit, setMaintenanceLimit] = useState(500);
  const [maintenanceOffset, setMaintenanceOffset] = useState(0);
  const [maintenanceResult, setMaintenanceResult] = useState<LibraryMaintenanceResult | null>(null);
  // 多厂商 AI API 设置
  const [selectedVendor, setSelectedVendor] = useState<string>("deepseek");
  const [aiDrafts, setAiDrafts] = useState<Record<string, { apiBase: string; model: string; apiKey: string }>>({});
  const [aiAllowUnityWrite, setAiAllowUnityWrite] = useState(false);
  const [aiTesting, setAiTesting] = useState(false);
  const [aiTestResult, setAiTestResult] = useState<{ ok: boolean; text: string } | null>(null);

  const canPickFolder = typeof window !== "undefined" && typeof window.assetVaultDesktop?.chooseImportFolder === "function";
  const canOpenDir = typeof window !== "undefined" && typeof window.assetVaultDesktop?.openDirectory === "function";
  const hasAutostart = typeof window !== "undefined" && typeof window.assetVaultDesktop?.setAutostart === "function";
  const hasProtocol = typeof window !== "undefined" && typeof window.assetVaultDesktop?.registerProtocol === "function";

  const pickFolder = async (current: string, onPicked: (path: string) => void) => {
    const choose = window.assetVaultDesktop?.chooseImportFolder;
    if (!choose) return;
    try {
      const picked = await choose(current.trim() || undefined);
      if (picked) onPicked(picked);
    } catch (e) {
      props.onToast("bad", "选择目录失败：" + describeError(e));
    }
  };

  const loadDesktopPrefs = () => {
    const getter = typeof window !== "undefined" ? window.assetVaultDesktop?.getDesktopPrefs : undefined;
    if (!getter) return Promise.resolve();
    return getter()
      .then((p) => setDesktopPrefs(p))
      .catch(() => { /* 非桌面端或旧版忽略 */ });
  };

  const reload = () => Promise.all([listRoots(), listWatches(), getSettings(), loadDesktopPrefs()])
    .then(([r, w, s]) => {
      setRoots(r.roots); setWatches(w.watches); setSettings(s);
      setDraft({
        downloadRoot: s.downloadRoot ?? "",
        unityMcpUrl: s.unityMcpUrl ?? "",
        unityMcpAllowRemote: s.unityMcpAllowRemote === true,
        updateRepo: s.updateRepo ?? "",
        updateToken: "",
        closeAction: s.closeAction === "quit" ? "quit" : "tray",
        startMinimized: s.startMinimized === true,
        proxyMode: s.proxyMode === "manual" || s.proxyMode === "direct" ? s.proxyMode : "system",
        proxyUrl: s.proxyUrl ?? "",
        liteUi: s.liteUi === true,
        autoCheckUpdate: s.autoCheckUpdate === true,
        backupKeepCount: typeof s.backupKeepCount === "number" && Number.isFinite(s.backupKeepCount)
          ? Math.max(1, Math.min(100, Math.round(s.backupKeepCount)))
          : 10,
        themeMode: s.themeMode === "light" || s.themeMode === "system" ? s.themeMode : "dark",
        searchSynonymsCustom: s.searchSynonymsCustom ?? "",
        translateEnabled: s.translateEnabled === true,
        translateProvider: s.translateProvider === "openai" ? "openai" : "google",
        translateApiBase: s.translateApiBase ?? "",
        translateApiKey: "",
        translateModel: s.translateModel ?? "",
      });
      setSelectedVendor(s.agentProvider?.trim() || "deepseek");
      setAiAllowUnityWrite(s.agentAllowUnityWrite === true);
    })
    .catch((e) => setErr(describeError(e)));

  useEffect(() => { setLoading(true); void reload().finally(() => setLoading(false)); }, []);

  useEffect(() => {
    if (props.focusSection === "ai-providers" && !props.hidden) {
      setSection("general");
      const timer = window.setTimeout(() => {
        document.getElementById("settings-ai-providers")?.scrollIntoView({ behavior: "smooth", block: "start" });
      }, 60);
      return () => window.clearTimeout(timer);
    }
    return undefined;
  }, [props.focusSection, props.hidden]);

  const getVendorSaved = (id: string) => settings?.aiProviders?.[id];
  const getVendorDraft = (id: string) => {
    const preset = getAiProviderPreset(id);
    const saved = getVendorSaved(id);
    const d = aiDrafts[id];
    return {
      apiBase: d?.apiBase ?? (saved?.apiBase || preset.defaultBase),
      model: d?.model ?? (saved?.model || preset.models[0] || ""),
      apiKey: d?.apiKey ?? "",
    };
  };
  const patchVendorDraft = (id: string, patch: Partial<{ apiBase: string; model: string; apiKey: string }>) => {
    const cur = getVendorDraft(id);
    setAiDrafts((prev) => ({ ...prev, [id]: { ...cur, ...patch } }));
    setAiTestResult(null);
  };
  const isVendorConfigured = (id: string) => {
    const saved = getVendorSaved(id);
    if (!saved) return false;
    if (saved.apiKeySet) return true;
    return id === "ollama" && Boolean(saved.apiBase?.trim());
  };

  const activeVendorPreset = getAiProviderPreset(selectedVendor);
  const activeVendorSaved = getVendorSaved(selectedVendor);
  const activeVendorDraft = getVendorDraft(selectedVendor);

  const doSaveAiProvider = () => run("保存 AI 模型配置", async () => {
    const vendor = selectedVendor;
    const d = getVendorDraft(vendor);
    const update: { apiBase?: string; apiKey?: string | null; model?: string } = {
      apiBase: d.apiBase.trim(),
      model: d.model.trim(),
    };
    if (d.apiKey.trim()) {
      update.apiKey = d.apiKey.trim();
    }
    await updateSettings({
      agentProvider: vendor,
      aiProviderUpdates: { [vendor]: update },
      agentAllowUnityWrite: aiAllowUnityWrite,
    });
    setAiDrafts((prev) => {
      const cur = prev[vendor];
      if (!cur) return prev;
      return { ...prev, [vendor]: { ...cur, apiKey: "" } };
    });
    props.onToast("ok", `已保存并启用 ${getAiProviderPreset(vendor).name}` + (update.apiKey ? "（API Key 已写入）" : ""));
    await reload();
    props.onChanged();
  });

  const doClearAiKey = () => run("清除 API Key", async () => {
    const vendor = selectedVendor;
    if (!window.confirm(`确认清除 ${getAiProviderPreset(vendor).name} 已保存的 API Key？`)) return;
    await updateSettings({
      aiProviderUpdates: { [vendor]: { apiKey: null } },
    });
    setAiDrafts((prev) => {
      const cur = prev[vendor];
      if (!cur) return prev;
      return { ...prev, [vendor]: { ...cur, apiKey: "" } };
    });
    setAiTestResult(null);
    props.onToast("info", `已清除 ${getAiProviderPreset(vendor).name} 的 API Key`);
    await reload();
    props.onChanged();
  });

  const doTestAiConnection = async () => {
    if (aiTesting) return;
    const vendor = selectedVendor;
    const d = getVendorDraft(vendor);
    setAiTesting(true);
    setAiTestResult(null);
    try {
      const res = await testAgentConnection({
        provider: vendor,
        apiBase: d.apiBase.trim() || undefined,
        apiKey: d.apiKey.trim() || undefined,
        model: d.model.trim() || undefined,
      });
      if (res.ok) {
        setAiTestResult({
          ok: true,
          text: `连接成功 · ${res.model} · ${res.latencyMs}ms${res.reply ? ` · 回复：「${res.reply.slice(0, 60)}」` : ""}`,
        });
      } else {
        setAiTestResult({
          ok: false,
          text: `连接失败（${res.latencyMs}ms）：${res.reply || "未收到有效响应"}`,
        });
      }
    } catch (e) {
      setAiTestResult({
        ok: false,
        text: "连接失败：" + describeError(e),
      });
    } finally {
      setAiTesting(false);
    }
  };

  const loadStaging = () => {
    setStagingErr("");
    stagingUsage()
      .then((u) => setStaging(u))
      .catch((e) => setStagingErr(describeError(e)));
  };
  useEffect(() => { loadStaging(); }, []);

  /** dry-run：只预览会删多少，不动磁盘。 */
  const doStagingDryRun = () => run("staging 预览", async () => {
    const r = await stagingCleanup(olderDays, true);
    setDryResult(r);
    props.onToast("info", "dry-run：可清理 " + r.files + " 个文件 / " + formatBytes(r.bytes) +
      (r.failed ? "，预计失败 " + r.failed : ""));
  });

  /** 真清理：只删 unity-staging 里 N 天以前的落地包，不碰素材。 */
  const doStagingCleanup = () => run("staging 清理", async () => {
    if (!window.confirm("清理 unity-staging 中 " + olderDays + " 天以前的落地包？\n只删导入缓存，不删素材、不改工程。")) return;
    const r = await stagingCleanup(olderDays, false);
    setCleanResult(r);
    setDryResult(null);
    props.onToast("ok", "已清理 " + r.files + " 个文件，释放 " + formatBytes(r.bytes) +
      (r.failed ? "；失败 " + r.failed : ""));
    loadStaging();
  });

  const loadMc = () => mediaCacheUsage().then(setMcUsage).catch(() => setMcUsage(null));
  useEffect(() => { loadMc(); }, []);
  const doMcPreview = () => run("缓存预览", async () => { const r = await mediaCachePreview(); setMcPreview(r); setMcResult(null); props.onToast("info", "可清理 " + r.candidates.length + " 个文件"); });
  const doMcCleanup = () => run("缓存清理", async () => { if (!mcPreview) return; if (!window.confirm("清理 " + mcPreview.candidates.length + " 个未引用的托管缩略图副本？")) return; const r = await mediaCacheCleanup(mcPreview.token); setMcResult(r); setMcPreview(null); props.onToast("ok", "已清理 " + r.deleted + " 个文件"); loadMc(); });
  const doMediaCompact = () => run("压缩媒体库", async () => {
    if (!window.confirm("将已有较大的 PNG/JPEG/WebP 原图等比压缩为 WebP（≤1920px，仅节省≥15% 时替换），并清理空目录。GIF 与小图保留不动。继续？")) return;
    const r = await compactMediaLibrary();
    setCompactResult(r);
    const savedMb = (r.bytesSaved / (1024 * 1024)).toFixed(2);
    props.onToast("ok", `压缩完成：处理 ${r.compressed}/${r.scanned} 张，节省 ${savedMb} MB，清理空目录 ${r.emptyDirsRemoved} 个`);
    loadMc();
  });
  const run = (label: string, fn: () => Promise<void>) => {
    if (busy) return;
    setBusy(label);
    fn().catch((e) => props.onToast("bad", label + "失败：" + describeError(e))).finally(() => setBusy(""));
  };

  const doMaintenance = (offset = 0) => run("库维护", async () => {
    if (!window.confirm("按所选范围重新匹配头像并更新自动分类建议。手动分类、已确认分类和手动头像关联会保留。继续？")) return;
    const r = await maintainLibrary({ scope: maintenanceScope, limit: maintenanceLimit, offset });
    setMaintenanceResult(r);
    setMaintenanceOffset(offset);
    props.onToast("ok", `库维护完成：扫描 ${r.scanned} 项，新增头像关联 ${r.avatarLinksAdded}，自动分类 ${r.categoryApplied}，建议 ${r.categorySuggested}，保护 ${r.protected} 项。`);
    props.onChanged();
  });

  /** Unity 安装 handler：真实逻辑在 unity-install-view，这里只接 state 与传输。 */
  const uiHandlers = createUnityInstallHandlers({
    api: {
      preview: unityInstallPreview, apply: unityInstallApply, operation: unityInstallOperation,
      rollback: unityInstallRollback, cancelPreview: unityInstallCancelPreview,
      status: unityInstallStatus, probe: unityInstallProbe,
    },
    getProjectPath: () => uiProject,
    getPreview: () => uiPreview,
    getReplaceConfirmed: () => uiReplace,
    getOperationId: () => uiOperation?.operationId ?? null,
    setPreview: setUiPreview,
    setOperation: setUiOperation,
    setStatus: setUiStatus,
    setProbe: setUiProbe,
    setError: setUiError,
    setBusy: setUiBusy,
    onToast: props.onToast,
    describeError,
  });

  const doAddRoot = () => run("添加库根", async () => {
    const p = newRoot.trim();
    if (!p) { props.onToast("bad", "先填库根路径"); return; }
    const r = await addRoot(p, "index_in_place");
    props.onToast("ok", "已添加库根 #" + r.id + "（就地索引，不改动你的文件）");
    setNewRoot(""); await reload(); props.onChanged();
  });

  const doDelRoot = (r: LibraryRootRow) => run("移除库根", async () => {
    if (!window.confirm("从扫描列表移除这个目录？\n" + r.path + "\n磁盘文件和已入库的素材记录会保留。重新添加同一路径即可恢复。")) return;
    await removeRoot(r.id);
    props.onToast("info", "已从扫描列表移除库根");
    await reload(); props.onChanged();
  });

  const doAddWatch = () => run("添加监听", async () => {
    const p = newWatch.trim();
    if (!p) { props.onToast("bad", "先填要监听的目录"); return; }
    const r = await addWatch(p);
    props.onToast("ok", "已添加收件箱监听：" + p);
    setNewWatch(""); setWatches(r.watches);
  });

  const doDelWatch = (p: string) => run("删除监听", async () => {
    const r = await removeWatch(p);
    props.onToast("info", "已移除监听：" + p);
    setWatches(r.watches);
  });

  const doToggleAutostart = (enabled: boolean) => run("开机自启动", async () => {
    const fn = window.assetVaultDesktop?.setAutostart;
    if (!fn) { props.onToast("info", "仅桌面端支持设置开机自启动"); return; }
    const res = await fn(enabled, draft.startMinimized);
    setDesktopPrefs((cur) => (cur ? { ...cur, autostart: res.autostart } : cur));
    props.onToast("ok", res.autostart ? "已开启开机自启动" : "已关闭开机自启动");
  });

  const doToggleStartMinimized = (enabled: boolean) => run("启动最小化设置", async () => {
    setDraft((d) => ({ ...d, startMinimized: enabled }));
    await updateSettings({ startMinimized: enabled });
    if (desktopPrefs?.autostart && window.assetVaultDesktop?.setAutostart) {
      await window.assetVaultDesktop.setAutostart(true, enabled);
    }
    props.onToast("ok", enabled ? "已开启启动时静默最小化到系统托盘" : "已关闭启动时静默最小化");
    await reload();
  });

  const doToggleLiteUi = (enabled: boolean) => run("轻量省内存模式", async () => {
    setDraft((d) => ({ ...d, liteUi: enabled }));
    if (typeof document !== "undefined") document.documentElement.dataset.lite = enabled ? "1" : "0";
    try { localStorage.setItem("av.liteUi", enabled ? "1" : "0"); } catch { /* 忽略 */ }
    props.onLiteUiChange?.(enabled);
    await updateSettings({ liteUi: enabled });
    props.onToast("ok", enabled ? "已开启轻量省内存模式（已立即生效）" : "已关闭轻量省内存模式");
    await reload(); props.onChanged();
  });

  const doChangeThemeMode = (next: "dark" | "light" | "system") => run("主题模式", async () => {
    setDraft((d) => ({ ...d, themeMode: next }));
    props.onThemeModeChange?.(next);
    try { localStorage.setItem("av.theme", next); } catch { /* 忽略 */ }
    await updateSettings({ themeMode: next });
    props.onToast("ok", "主题模式已更新");
    await reload(); props.onChanged();
  });

  const doRegisterProtocol = () => run("注册协议", async () => {
    const fn = window.assetVaultDesktop?.registerProtocol;
    if (!fn) { props.onToast("info", "仅桌面端支持注册协议"); return; }
    const res = await fn();
    props.onToast("ok", "已注册 booth-library-manager:// 协议：" + res.exe);
    await loadDesktopPrefs();
  });

  const doOpenDirectory = (label: string, dirPath: string) => run("打开" + label, async () => {
    const fn = window.assetVaultDesktop?.openDirectory;
    if (!fn || !dirPath) { props.onToast("info", "仅桌面端支持直接打开本地目录"); return; }
    const ok = await fn(dirPath);
    if (!ok) props.onToast("bad", `无法打开${label}：${dirPath}`);
  });

  const doCopyServerUrl = async (url: string) => {
    if (!url) return;
    try {
      await navigator.clipboard.writeText(url);
      props.onToast("ok", "已复制本地服务地址：" + url);
    } catch {
      props.onToast("bad", "复制失败，请手动复制：" + url);
    }
  };

  const doSave = () => run("保存设置", async () => {
    const patch: Parameters<typeof updateSettings>[0] = {};
    const keepCount = Math.max(1, Math.min(100, Math.round(Number(draft.backupKeepCount) || 10)));
    if (draft.downloadRoot.trim() !== (settings?.downloadRoot ?? "")) patch.downloadRoot = draft.downloadRoot.trim();
    if (draft.unityMcpUrl.trim() !== (settings?.unityMcpUrl ?? "")) patch.unityMcpUrl = draft.unityMcpUrl.trim();
    if (draft.unityMcpAllowRemote !== (settings?.unityMcpAllowRemote === true)) patch.unityMcpAllowRemote = draft.unityMcpAllowRemote;
    if (draft.updateRepo.trim() !== (settings?.updateRepo ?? "")) patch.updateRepo = draft.updateRepo.trim();
    if (draft.updateToken.trim()) patch.updateToken = draft.updateToken.trim();
    if (draft.closeAction !== (settings?.closeAction === "quit" ? "quit" : "tray")) patch.closeAction = draft.closeAction;
    if (draft.startMinimized !== (settings?.startMinimized === true)) patch.startMinimized = draft.startMinimized;
    const baseProxyMode = settings?.proxyMode === "manual" || settings?.proxyMode === "direct" ? settings.proxyMode : "system";
    if (draft.proxyMode !== baseProxyMode) patch.proxyMode = draft.proxyMode;
    if (draft.proxyUrl.trim() !== (settings?.proxyUrl ?? "")) patch.proxyUrl = draft.proxyUrl.trim();
    if (draft.liteUi !== (settings?.liteUi === true)) patch.liteUi = draft.liteUi;
    if (draft.autoCheckUpdate !== (settings?.autoCheckUpdate === true)) patch.autoCheckUpdate = draft.autoCheckUpdate;
    const baseKeep = typeof settings?.backupKeepCount === "number" && Number.isFinite(settings.backupKeepCount)
      ? Math.max(1, Math.min(100, Math.round(settings.backupKeepCount)))
      : 10;
    if (keepCount !== baseKeep) patch.backupKeepCount = keepCount;
    const baseTheme = settings?.themeMode === "light" || settings?.themeMode === "system" ? settings.themeMode : "dark";
    if (draft.themeMode !== baseTheme) patch.themeMode = draft.themeMode;
    if (draft.searchSynonymsCustom !== (settings?.searchSynonymsCustom ?? "")) patch.searchSynonymsCustom = draft.searchSynonymsCustom;
    if (draft.translateEnabled !== (settings?.translateEnabled === true)) patch.translateEnabled = draft.translateEnabled;
    const baseProvider = settings?.translateProvider === "openai" ? "openai" : "google";
    if (draft.translateProvider !== baseProvider) patch.translateProvider = draft.translateProvider;
    if (draft.translateApiBase.trim() !== (settings?.translateApiBase ?? "")) patch.translateApiBase = draft.translateApiBase.trim();
    if (draft.translateModel.trim() !== (settings?.translateModel ?? "")) patch.translateModel = draft.translateModel.trim();
    if (draft.translateApiKey.trim()) patch.translateApiKey = draft.translateApiKey.trim();
    if (Object.keys(patch).length === 0) { props.onToast("info", "没有需要保存的改动"); return; }
    await updateSettings(patch);
    props.onToast("ok", "设置已保存" + (patch.updateToken || patch.translateApiKey ? "（密钥已写入，之后只显示「已配置」）" : ""));
    await reload(); props.onChanged();
  });

  const doSaveTranslateAndSynonyms = () => run("保存翻译与同义词", async () => {
    const patch: Parameters<typeof updateSettings>[0] = {
      searchSynonymsCustom: draft.searchSynonymsCustom,
      translateEnabled: draft.translateEnabled,
      translateProvider: draft.translateProvider,
      translateApiBase: draft.translateApiBase.trim(),
      translateModel: draft.translateModel.trim(),
    };
    if (draft.translateApiKey.trim()) patch.translateApiKey = draft.translateApiKey.trim();
    await updateSettings(patch);
    props.onToast("ok", "中文搜索与翻译设置已保存" + (patch.translateApiKey ? "（API Key 已写入）" : ""));
    await reload(); props.onChanged();
  });

  const doTranslateLibrary = (force: boolean) => run(force ? "重译全库标题" : "翻译全库标题", async () => {
    const r = await startTranslateLibrary({ force });
    props.onToast("ok", `已启动全库中文标题翻译任务（待翻译 ${r.pendingCount} 条）`);
    await reload();
    props.onChanged();
  });

  const protocolMatchesCurrent = Boolean(
    desktopPrefs?.protocolRegistered &&
    desktopPrefs.protocolExe &&
    desktopPrefs.currentExe &&
    normalizeExePath(desktopPrefs.protocolExe) === normalizeExePath(desktopPrefs.currentExe),
  );
  const baseDataDir = settings?.dataDir || desktopPrefs?.dataDir || "";
  const logsDir = settings?.logsDir || desktopPrefs?.logsDir || joinSubDir(baseDataDir, "logs");
  const backupsDir = settings?.backupsDir || joinSubDir(baseDataDir, "backups");
  const downloadsDir = settings?.downloadRoot || draft.downloadRoot.trim() || joinSubDir(baseDataDir, "downloads");
  const serverUrl = desktopPrefs?.serverUrl || settings?.serverUrl || (typeof location !== "undefined" ? location.origin : "");

  const saveImportOrganization = () => {
    const parsed = validateImportRules(importOrg.rules);
    if (parsed.error) { props.onToast("bad", parsed.error); return; }
    try {
      localStorage.setItem(IMPORT_ORGANIZATION_KEY, JSON.stringify(importOrg));
      props.onToast("ok", "导入整理规则已保存");
    } catch { props.onToast("bad", "无法保存导入整理规则"); }
  };

  return (
    <div className="backdrop" hidden={props.hidden} onClick={props.onClose}>
      <div className="drawer settings-drawer" role="dialog" aria-modal="true" aria-label="设置" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>设置</h3>
          {loading && <Spinner />}
          {busy && <Badge tone="busy">{busy}…</Badge>}
          <span className="spacer" />
          <button type="button" className="btn" data-dialog-close onClick={props.onClose}>关闭</button>
        </div>
        <div className="settings-layout">
          <nav className="settings-nav" aria-label="设置分类">
            {SETTINGS_SECTIONS.map(([id, label]) => (
              <button type="button" key={id} className="btn" aria-current={section === id ? "true" : undefined}
                aria-controls={"settings-" + id}
                onClick={() => { setSection(id); if (content.current) content.current.scrollTop = 0; }}>{label}</button>
            ))}
          </nav>
          <div className="settings-body settings-content" ref={content}>
            {err && <div className="notice bad">设置接口不可用：{err}</div>}
            <section className="settings-group" id="settings-general" hidden={section !== "general"} aria-label="常规与桌面">
              <div className="section">
                <h4>启动与关闭行为</h4>
                <div className="settings-check-stack">
                  <label className="chk">
                    <input
                      type="checkbox"
                      checked={Boolean(desktopPrefs?.autostart)}
                      disabled={!!busy || !hasAutostart}
                      onChange={(e) => doToggleAutostart(e.target.checked)}
                    />
                    开机自启动{!hasAutostart ? "（仅桌面版可用）" : ""}
                  </label>
                  <label className="chk">
                    <input
                      type="checkbox"
                      checked={draft.startMinimized}
                      disabled={!!busy}
                      onChange={(e) => doToggleStartMinimized(e.target.checked)}
                    />
                    启动时静默最小化到系统托盘（与自启动联动更新 <span className="mono">--tray</span> 参数）
                  </label>
                </div>
                <label className="hint" htmlFor="settings-close-action" style={{ display: "block", marginTop: "8px" }}>
                  点击窗口关闭按钮（×）时
                </label>
                <select
                  id="settings-close-action"
                  value={draft.closeAction}
                  onChange={(e) => setDraft((d) => ({ ...d, closeAction: e.target.value === "quit" ? "quit" : "tray" }))}
                >
                  <option value="tray">隐藏到系统托盘并释放窗口内存（推荐）</option>
                  <option value="quit">直接彻底退出程序</option>
                </select>
                <div className="hint" style={{ marginTop: "4px" }}>已自动记住窗口大小、位置与最大化状态。</div>
                <div className="row settings-form-actions">
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>保存设置</button>
                </div>
              </div>

              <div className="section">
                <h4>系统集成（BOOTH 协议）</h4>
                <div className="settings-kv">
                  <span className="mono">booth-library-manager://</span>
                  {!hasProtocol ? (
                    <Badge tone="muted">仅桌面版可用</Badge>
                  ) : protocolMatchesCurrent ? (
                    <Badge tone="ok">已注册当前程序</Badge>
                  ) : desktopPrefs?.protocolRegistered ? (
                    <Badge tone="warn">指向其他路径</Badge>
                  ) : (
                    <Badge tone="warn">未注册</Badge>
                  )}
                  <span className="spacer" />
                  <button type="button" className="btn" disabled={!!busy || !hasProtocol} onClick={doRegisterProtocol}>
                    一键注册 / 接管协议
                  </button>
                </div>
                {desktopPrefs?.protocolExe && !protocolMatchesCurrent && (
                  <div className="hint mono" title={desktopPrefs.protocolExe}>
                    当前注册：{shortenPath(desktopPrefs.protocolExe, 76)}
                  </div>
                )}
              </div>

              <div className="section">
                <h4>网络代理（BOOTH / 更新 / Unity MCP）</h4>
                <label className="hint" htmlFor="settings-proxy-mode">代理模式</label>
                <select
                  id="settings-proxy-mode"
                  value={draft.proxyMode}
                  onChange={(e) => setDraft((d) => ({
                    ...d,
                    proxyMode: e.target.value === "manual" || e.target.value === "direct" ? e.target.value : "system",
                  }))}
                >
                  <option value="system">跟随系统代理（自动识别 OpenClash 等）</option>
                  <option value="manual">手动指定代理</option>
                  <option value="direct">直连不使用代理</option>
                </select>
                {draft.proxyMode === "manual" && (
                  <>
                    <label className="hint" htmlFor="settings-proxy-url" style={{ display: "block", marginTop: "6px" }}>
                      代理地址
                    </label>
                    <input
                      id="settings-proxy-url"
                      type="text"
                      value={draft.proxyUrl}
                      onChange={(e) => setDraft((d) => ({ ...d, proxyUrl: e.target.value }))}
                      placeholder="http://127.0.0.1:7890 或 socks5://127.0.0.1:7891"
                    />
                  </>
                )}
                <div className="hint" style={{ marginTop: "4px" }}>
                  当前生效代理：<span className="mono">{settings?.effectiveProxy || "直连"}</span>
                </div>
                <div className="row settings-form-actions">
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>保存设置</button>
                </div>
              </div>

              <div className="section">
                <h4>界面与省内存</h4>
                <label className="hint" htmlFor="settings-theme-mode">主题模式</label>
                <select
                  id="settings-theme-mode"
                  value={draft.themeMode}
                  disabled={!!busy}
                  onChange={(e) => {
                    const next = e.target.value === "light" || e.target.value === "system" ? e.target.value : "dark";
                    doChangeThemeMode(next);
                  }}
                >
                  <option value="dark">深色（Obsidian）</option>
                  <option value="light">浅色（Paper）</option>
                  <option value="system">跟随系统</option>
                </select>
                <label className="chk" style={{ marginTop: "8px" }}>
                  <input
                    type="checkbox"
                    checked={draft.liteUi}
                    disabled={!!busy}
                    onChange={(e) => doToggleLiteUi(e.target.checked)}
                  />
                  轻量省内存模式（关闭全屏毛玻璃模糊与过渡动画，降低 WebView2 显存与内存占用，立即生效）
                </label>
              </div>

              <div className="section" id="settings-ai-providers">
                <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginBottom: "6px" }}>
                  <h4 style={{ margin: 0 }}>🤖 AI 模型与多厂商 API</h4>
                  {settings?.agentProvider && (
                    <Badge tone={settings?.agentApiKeySet || (settings.agentProvider === "ollama" && settings.agentApiBase) ? "ok" : "muted"}>
                      当前启用：{getAiProviderPreset(settings.agentProvider).name}{settings.agentModel ? ` · ${settings.agentModel}` : ""}
                    </Badge>
                  )}
                </div>
                <div className="hint">
                  切换厂商会自动载入各自独立保存的地址、模型与 Key，互不覆盖。
                </div>
                <div className="ai-vendor-grid" role="tablist" aria-label="选择 AI 服务厂商">
                  {AI_PROVIDER_PRESETS.map((p) => {
                    const active = selectedVendor === p.id;
                    const configured = isVendorConfigured(p.id);
                    return (
                      <button
                        key={p.id}
                        type="button"
                        role="tab"
                        aria-selected={active}
                        className={"ai-vendor-pill" + (active ? " active" : "")}
                        onClick={() => {
                          setSelectedVendor(p.id);
                          setAiTestResult(null);
                        }}
                        title={p.hint + (configured ? "（已配置）" : "")}
                      >
                        <span>{p.name}</span>
                        {configured && <span className="ai-vendor-dot" aria-label="已配置" title="已配置" />}
                      </button>
                    );
                  })}
                </div>
                <div className="hint" style={{ marginTop: "6px" }}>
                  {activeVendorPreset.name}：{activeVendorPreset.hint}
                </div>
                <div style={{ display: "grid", gap: "8px", marginTop: "8px" }}>
                  <div>
                    <label className="hint" htmlFor="settings-ai-api-base">API Base URL（OpenAI 兼容）</label>
                    <input
                      id="settings-ai-api-base"
                      type="text"
                      style={{ width: "100%", marginTop: "2px" }}
                      value={activeVendorDraft.apiBase}
                      disabled={!!busy}
                      onChange={(e) => patchVendorDraft(selectedVendor, { apiBase: e.target.value })}
                      placeholder={activeVendorPreset.defaultBase || "https://api.example.com/v1"}
                    />
                  </div>
                  <div>
                    <label className="hint" htmlFor="settings-ai-model">模型名称</label>
                    <input
                      id="settings-ai-model"
                      type="text"
                      style={{ width: "100%", marginTop: "2px" }}
                      value={activeVendorDraft.model}
                      disabled={!!busy}
                      onChange={(e) => patchVendorDraft(selectedVendor, { model: e.target.value })}
                      placeholder={activeVendorPreset.models[0] || "输入模型 ID"}
                    />
                    {activeVendorPreset.models.length > 0 && (
                      <div className="ai-model-chips">
                        {activeVendorPreset.models.map((m) => (
                          <button
                            key={m}
                            type="button"
                            className={"ai-model-chip" + (activeVendorDraft.model === m ? " active" : "")}
                            onClick={() => patchVendorDraft(selectedVendor, { model: m })}
                          >
                            {m}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                  <div>
                    <div className="row" style={{ gap: "6px", alignItems: "center" }}>
                      <label className="hint" htmlFor="settings-ai-api-key">
                        API Key{activeVendorSaved?.apiKeySet ? "（已配置）" : ""}
                      </label>
                      <span className="spacer" />
                      {activeVendorSaved?.apiKeySet && (
                        <button
                          type="button"
                          className="btn tiny ghost"
                          disabled={!!busy}
                          onClick={doClearAiKey}
                        >
                          清除 Key
                        </button>
                      )}
                    </div>
                    <input
                      id="settings-ai-api-key"
                      type="password"
                      style={{ width: "100%", marginTop: "2px" }}
                      value={activeVendorDraft.apiKey}
                      disabled={!!busy}
                      onChange={(e) => patchVendorDraft(selectedVendor, { apiKey: e.target.value })}
                      placeholder={
                        activeVendorSaved?.apiKeySet
                          ? "已配置（留空保持不变）"
                          : activeVendorPreset.needsKey
                            ? "请输入 API Key"
                            : "本地 Ollama 可留空"
                      }
                    />
                  </div>
                </div>
                <label className="chk" style={{ marginTop: "8px" }}>
                  <input
                    type="checkbox"
                    checked={aiAllowUnityWrite}
                    disabled={!!busy}
                    onChange={(e) => setAiAllowUnityWrite(e.target.checked)}
                  />
                  允许改模 AI 助手直接修改 Unity 场景与资产（执行 C# 修复脚本）
                </label>
                {aiTestResult && (
                  <div className={"notice " + (aiTestResult.ok ? "ok" : "bad")} style={{ marginTop: "8px" }}>
                    {aiTestResult.text}
                  </div>
                )}
                <div className="row wrap settings-form-actions" style={{ gap: "8px" }}>
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSaveAiProvider}>
                    保存并启用当前厂商
                  </button>
                  <button type="button" className="btn" disabled={!!busy || aiTesting} onClick={() => void doTestAiConnection()}>
                    {aiTesting ? "测试中…" : "🔌 测试连接"}
                  </button>
                </div>
              </div>

              <div className="section">
                <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginBottom: "6px" }}>
                  <h4 style={{ margin: 0 }}>中文搜索与自动翻译</h4>
                  {settings?.translateStats && (
                    <Badge tone="ok">
                      已译标题 {settings.translateStats.translatedTitles} / {settings.translateStats.total} 条
                    </Badge>
                  )}
                  {settings && (
                    <Badge tone="muted">已内置 {settings.searchSynonymsBuiltinCount ?? 0} 组词条</Badge>
                  )}
                  <span className="spacer" />
                  <button
                    type="button"
                    className="btn tiny primary"
                    disabled={!!busy}
                    onClick={() => doTranslateLibrary(false)}
                  >
                    🌐 一键翻译全库标题
                  </button>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    disabled={!!busy}
                    onClick={() => doTranslateLibrary(true)}
                  >
                    重译全部
                  </button>
                </div>
                <label className="chk" style={{ marginTop: "4px" }}>
                  <input
                    type="checkbox"
                    checked={draft.translateEnabled}
                    disabled={!!busy}
                    onChange={(e) => setDraft((d) => ({ ...d, translateEnabled: e.target.checked }))}
                  />
                  导入 BOOTH 素材时自动翻译中文标题
                </label>
                <label className="hint" htmlFor="settings-translate-provider" style={{ display: "block", marginTop: "8px" }}>
                  翻译引擎
                </label>
                <select
                  id="settings-translate-provider"
                  value={draft.translateProvider}
                  disabled={!!busy}
                  onChange={(e) => setDraft((d) => ({
                    ...d,
                    translateProvider: e.target.value === "openai" ? "openai" : "google",
                  }))}
                >
                  <option value="google">免费 Google 翻译（走代理，免配置）</option>
                  <option value="openai">OpenAI 兼容接口（DeepSeek / 硅基流动 / Ollama）</option>
                </select>
                {draft.translateProvider === "openai" && (
                  <div style={{ display: "grid", gap: "6px", marginTop: "8px" }}>
                    <div className="hint">
                      提示：留空下方 API 地址 / 模型 / Key 时，会自动复用上方已启用的 AI 厂商配置。
                    </div>
                    <div>
                      <label className="hint" htmlFor="settings-translate-api-base">API 地址</label>
                      <input
                        id="settings-translate-api-base"
                        type="text"
                        style={{ width: "100%", marginTop: "2px" }}
                        value={draft.translateApiBase}
                        disabled={!!busy}
                        onChange={(e) => setDraft((d) => ({ ...d, translateApiBase: e.target.value }))}
                        placeholder="https://api.deepseek.com/v1 或 http://127.0.0.1:11434/v1"
                      />
                    </div>
                    <div className="row wrap" style={{ gap: "8px" }}>
                      <div style={{ flex: 1, minWidth: "180px" }}>
                        <label className="hint" htmlFor="settings-translate-model">模型名称</label>
                        <input
                          id="settings-translate-model"
                          type="text"
                          style={{ width: "100%", marginTop: "2px" }}
                          value={draft.translateModel}
                          disabled={!!busy}
                          onChange={(e) => setDraft((d) => ({ ...d, translateModel: e.target.value }))}
                          placeholder="deepseek-chat / qwen2.5:7b"
                        />
                      </div>
                      <div style={{ flex: 1, minWidth: "180px" }}>
                        <label className="hint" htmlFor="settings-translate-api-key">API Key</label>
                        <input
                          id="settings-translate-api-key"
                          type="password"
                          style={{ width: "100%", marginTop: "2px" }}
                          value={draft.translateApiKey}
                          disabled={!!busy}
                          onChange={(e) => setDraft((d) => ({ ...d, translateApiKey: e.target.value }))}
                          placeholder={settings?.translateApiKeySet ? "已设置（留空保持不变）" : "本地 Ollama 可留空"}
                        />
                      </div>
                    </div>
                  </div>
                )}
                <div className="hint" style={{ marginTop: "10px" }}>
                  搜索中文（如「双马尾」「渐变」「黑丝」「猫耳」「索尔特」）时自动扩展匹配日文、英文、分类名与素体别名。
                </div>
                <textarea
                  id="settings-search-synonyms-custom"
                  rows={4}
                  style={{ width: "100%", marginTop: "6px" }}
                  value={draft.searchSynonymsCustom}
                  disabled={!!busy}
                  onChange={(e) => setDraft((d) => ({ ...d, searchSynonymsCustom: e.target.value }))}
                  placeholder={"每行一组同义词，用逗号分隔，例如：\n盐, 索尔特, ソルト, salt\n黑丝, 黒タイツ, black tights"}
                />
                <div className="row settings-form-actions">
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSaveTranslateAndSynonyms}>
                    保存翻译与同义词
                  </button>
                </div>
              </div>

              <div className="section">
                <h4>本地服务与快捷目录</h4>
                <div className="settings-kv">
                  <span className="hint">监听地址</span>
                  <span className="mono">{serverUrl || "—"}</span>
                  <button type="button" className="btn tiny" disabled={!serverUrl} onClick={() => void doCopyServerUrl(serverUrl)}>
                    复制地址
                  </button>
                </div>
                <div className="row wrap" style={{ gap: "6px", marginTop: "8px" }}>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !baseDataDir} onClick={() => doOpenDirectory("数据目录", baseDataDir)}>
                    打开数据目录
                  </button>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !logsDir} onClick={() => doOpenDirectory("日志目录", logsDir)}>
                    打开日志目录
                  </button>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !backupsDir} onClick={() => doOpenDirectory("备份目录", backupsDir)}>
                    打开备份目录
                  </button>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !downloadsDir} onClick={() => doOpenDirectory("下载目录", downloadsDir)}>
                    打开下载目录
                  </button>
                </div>
                {!canOpenDir && <div className="hint" style={{ marginTop: "4px" }}>仅桌面版支持一键打开本地目录。</div>}
              </div>
            </section>
            <section className="settings-group" id="settings-backup" hidden={section !== "backup"} aria-label="备份与导出">
              <BackupPanel onToast={props.onToast} />
              <div className="section">
                <h4>自动备份保留策略</h4>
                <div className="row wrap" style={{ gap: "8px", alignItems: "center" }}>
                  <label className="hint" htmlFor="settings-backup-keep">自动保留最近备份份数（1–100）</label>
                  <input
                    id="settings-backup-keep"
                    type="number"
                    min={1}
                    max={100}
                    style={{ width: "80px" }}
                    value={draft.backupKeepCount}
                    onChange={(e) => setDraft((d) => ({
                      ...d,
                      backupKeepCount: Math.max(1, Math.min(100, Number(e.target.value) || 1)),
                    }))}
                  />
                  <span className="spacer" />
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>保存设置</button>
                </div>
              </div>
            </section>
            <section className="settings-group" id="settings-import" hidden={section !== "import"} aria-label="导入与下载">
          <div className="section" data-testid="import-organization-settings">
            <h4>导入整理规则</h4>
            <div className="hint">设置默认导入方式、目标目录和可选的文件名规则。符合首条规则时，已确认的整批文件会放入指定子目录；不会把文件名直接用作文件夹名。</div>
            <label className="hint" style={{ display: "block", marginTop: "8px" }}>默认导入方式</label>
            <select value={importOrg.mode} onChange={(e) => setImportOrg((s) => ({ ...s, mode: e.target.value === "copy" ? "copy" : "in-place" }))}>
              <option value="in-place">登记原位置的文件</option>
              <option value="copy">复制到指定目录</option>
            </select>
            <label className="hint" style={{ display: "block", marginTop: "8px" }}>默认目标目录</label>
            <div className="settings-path-row">
              <input value={importOrg.destination} onChange={(e) => setImportOrg((s) => ({ ...s, destination: e.target.value }))} placeholder="可填写绝对目录路径" />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(importOrg.destination, (p) => setImportOrg((s) => ({ ...s, destination: p })))}>
                  浏览…
                </button>
              )}
            </div>
            <label className="hint" style={{ display: "block", marginTop: "8px" }}>文件名规则（按顺序匹配，首条生效）</label>
            <textarea rows={4} style={{ width: "100%" }} value={importOrg.rules} onChange={(e) => setImportOrg((s) => ({ ...s, rules: e.target.value }))} placeholder={"# 匹配文字 => 单个文件夹名\navatar => Avatars\nunitypackage => UnityPackages"} />
            <div className="row settings-form-actions"><button type="button" className="btn primary" onClick={saveImportOrganization}>保存整理规则</button></div>
          </div>
          <div className="section">
            <h4>BOOTH 下载目录</h4>
            <label className="hint" htmlFor="settings-download-root">保存到</label>
            <div className="settings-path-row">
              <input id="settings-download-root" type="text" value={draft.downloadRoot} onChange={(e) => setDraft((d) => ({ ...d, downloadRoot: e.target.value }))} placeholder="留空使用数据目录下的 downloads" />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(draft.downloadRoot, (p) => setDraft((d) => ({ ...d, downloadRoot: p })))}>
                  浏览…
                </button>
              )}
            </div>
            <div className="row settings-form-actions"><button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>保存设置</button></div>
          </div>
            </section>

            <section className="settings-group" id="settings-library" hidden={section !== "library"} aria-label="素材目录">
          <div className="section">
            <h4>库根（扫描范围）</h4>
            <div className="hint" style={{ marginBottom: "6px" }}>
              默认「就地索引」：只读你的目录、不搬文件。扫到的东西进素材库，原件不动。
            </div>
            {roots.map((r) => (
              <div className="row" key={r.id} style={{ gap: "8px", padding: "4px 0", alignItems: "center" }}>
                <span className="mono hint">#{r.id}</span>
                <span className="mono p" title={r.path} style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{shortenPath(r.path, 72)}</span>
                <Badge tone={r.mode === "managed" ? "busy" : "muted"}>{r.mode === "managed" ? "托管" : "就地索引"}</Badge>
                {r.enabled ? null : <Badge tone="warn">已停用</Badge>}
                <button className="btn tiny" disabled={!!busy} onClick={() => props.onOpenScan(r.id)}>扫描库…</button>
                <button className="btn tiny" disabled={!!busy} onClick={() => doDelRoot(r)}>移除</button>
              </div>
            ))}
            {!roots.length && !loading && <div className="hint">还没有库根。加一个目录就能开始扫。</div>}
            <div className="row" style={{ gap: "6px", marginTop: "8px" }}>
              <input type="text" aria-label="库根路径" style={{ flex: 1, minWidth: 0 }} value={newRoot} onChange={(e) => setNewRoot(e.target.value)} placeholder="例如 D:\素材库" />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(newRoot, setNewRoot)}>浏览…</button>
              )}
              <button className="btn" disabled={!!busy} onClick={doAddRoot}>添加库根</button>
            </div>
          </div>

          <div className="section">
            <h4>收件箱监听</h4>
            <div className="hint" style={{ marginBottom: "6px" }}>
              把这些目录设成收件箱（比如 IDM / 浏览器下载目录）：新落盘的 zip/7z/rar/unitypackage 会自动建档入库。
            </div>
            {watches.map((w) => (
              <div className="row" key={w.path} style={{ gap: "8px", padding: "4px 0", alignItems: "center" }}>
                <span className="mono p" title={w.path} style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{shortenPath(w.path, 72)}</span>
                <Badge tone={w.enabled ? "ok" : "muted"}>{w.enabled ? "监听中" : "已停用"}</Badge>
                <button className="btn tiny" disabled={!!busy} onClick={() => doDelWatch(w.path)}>移除</button>
              </div>
            ))}
            {!watches.length && !loading && <div className="hint">没有监听目录。</div>}
            <div className="row" style={{ gap: "6px", marginTop: "8px" }}>
              <input type="text" aria-label="监听目录" style={{ flex: 1, minWidth: 0 }} value={newWatch} onChange={(e) => setNewWatch(e.target.value)} placeholder="例如 D:\Downloads\booth" />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(newWatch, setNewWatch)}>浏览…</button>
              )}
              <button className="btn" disabled={!!busy} onClick={doAddWatch}>添加监听</button>
            </div>
          </div>
            </section>

            <section className="settings-group" id="settings-maintenance" hidden={section !== "maintenance"} aria-label="缓存与维护">
          <div className="section">
            <h4>导入落地缓存（staging）</h4>
            <div className="hint" style={{ marginBottom: "6px" }}>
              导入时把压缩包里的 .unitypackage 落到这个目录再交给 Unity。它只是缓存，可以随时清；<b>不会动素材、不改工程</b>。
            </div>
            {stagingErr ? (
              <div className="hint">staging 接口不可用：{stagingErr}</div>
            ) : (
              <div className="hint">
                当前用量：{staging ? formatBytes(staging.bytes) + " · " + staging.files + " 个文件" + (staging.dirs !== null ? " · " + staging.dirs + " 个目录" : "") : "载入中…"}
                <button className="btn tiny" style={{ marginLeft: "6px" }} disabled={!!busy} onClick={loadStaging}>刷新</button>
              </div>
            )}
            <div className="row" style={{ gap: "6px", marginTop: "8px", alignItems: "center" }}>
              <label className="chk">
                清理
                <input
                  type="number" min={0} value={olderDays}
                  onChange={(e) => setOlderDays(Math.max(0, Number(e.target.value) || 0))}
                  style={{ width: "64px" }}
                />
                天以前的
              </label>
              <button className="btn tiny" disabled={!!busy} onClick={doStagingDryRun}>预览清理（dry-run）</button>
              <button className="btn tiny danger" disabled={!!busy} onClick={doStagingCleanup}>执行清理</button>
            </div>
            {dryResult && (
              <div className="hint" data-staging="dry">
                dry-run：将删除 {dryResult.files} 个文件 / 释放 {formatBytes(dryResult.bytes)}
                {dryResult.failed ? "；预计失败 " + dryResult.failed + " 项（可能被占用）" : ""}
              </div>
            )}
            {cleanResult && (
              <div className="hint" data-staging="done">
                已清理 {cleanResult.files} 个文件 / 释放 {formatBytes(cleanResult.bytes)}
                {cleanResult.failed ? "；失败 " + cleanResult.failed + " 项" : ""}
              </div>
            )}
            <div className="hint" style={{ marginTop: "4px" }}>dry-run 只统计不删除；「执行清理」会二次确认。</div>
          </div>

          <div className="section" data-testid="library-maintenance" aria-label="库维护">
            <h4>库维护</h4>
            <div className="hint">重新匹配头像并更新自动分类建议，保留手动或已确认的关联和分类。</div>
            <div className="row wrap" style={{ gap: "6px", marginTop: "7px" }}>
              <select aria-label="维护范围" value={maintenanceScope} onChange={(e) => { setMaintenanceScope(e.target.value as "all" | "uncategorized"); setMaintenanceOffset(0); setMaintenanceResult(null); }}>
                <option value="all">全部素材</option>
                <option value="uncategorized">只处理未分类素材</option>
              </select>
              <label className="hint">每批条数
                <input type="number" min={1} max={5000} value={maintenanceLimit} onChange={(e) => setMaintenanceLimit(Math.max(1, Math.min(5000, Number(e.target.value) || 1)))} style={{ width: "74px", marginLeft: "5px" }} />
              </label>
              <button className="btn" disabled={!!busy} onClick={() => doMaintenance(0)}>开始维护</button>
            </div>
            {maintenanceResult && <div className="hint" role="status" style={{ marginTop: "6px" }}>
              本批处理 {maintenanceResult.scanned} 项，共 {maintenanceResult.totalInScope} 项。新增头像关联 {maintenanceResult.avatarLinksAdded} 项，自动分类 {maintenanceResult.categoryApplied} 项，保留人工分类 {maintenanceResult.protected} 项。
              {maintenanceResult.nextOffset !== null && <button className="btn tiny" disabled={!!busy} onClick={() => doMaintenance(maintenanceResult.nextOffset!)}>继续下一批</button>}
              {maintenanceResult.errors.length > 0 && <div className="notice">{maintenanceResult.errors.length} 项失败。首项 #{maintenanceResult.errors[0]?.itemId} {maintenanceResult.errors[0]?.message}</div>}
            </div>}
          </div>
          <div className="section" data-testid="media-cache-panel" aria-label="托管缩略图缓存">
            <h4>托管缩略图缓存</h4>
            <div className="hint">只清理 dataDir/media 下 24h 前、无任何条目引用的托管副本；原资源/压缩包/其它缓存不动。</div>
            {mcUsage?.blockedReason && <div className="err">该链接布局不支持清理（root/祖先为 symlink/reparse）</div>}
            {mcUsage && <div className="hint">占用 {formatBytes(mcUsage.totalBytes)} · 文件 {mcUsage.totalFiles} · 候选 {mcUsage.candidates.length}（引用保护 {mcUsage.protected.referenced} / 近期 {mcUsage.protected.recent} / 未知 {mcUsage.protected.unknown} / 链接 {mcUsage.protected.symlink}）</div>}
            <div className="row" style={{ gap: "6px", marginTop: "8px" }}>
              <button className="btn" disabled={!!busy} onClick={doMcPreview}>预览可清理</button>
              <button className="btn danger" disabled={!!busy || !mcPreview || mcPreview.candidates.length === 0} onClick={doMcCleanup}>执行清理</button>
              <button className="btn" disabled={!!busy} onClick={doMediaCompact}>压缩已有原图 (WebP) 并清理空目录</button>
            </div>
            {mcPreview && <div className="hint">预览：{mcPreview.candidates.length} 个文件 / {formatBytes(mcPreview.candidates.reduce((n, c) => n + c.size, 0))}；确认后仅删这些。</div>}
            {mcResult && <div className="hint">已清理 {mcResult.deleted} 个 / {formatBytes(mcResult.bytesFreed)}；跳过 {mcResult.skipped}，失败 {mcResult.failed}。</div>}
            {compactResult && <div className="hint">已压缩 {compactResult.compressed}/{compactResult.scanned} 张，节省 {(compactResult.bytesSaved / (1024 * 1024)).toFixed(2)} MB（{formatBytes(compactResult.bytesBefore)} → {formatBytes(compactResult.bytesAfter)}），清理空目录 {compactResult.emptyDirsRemoved} 个。</div>}
          </div>
            </section>

            <section className="settings-group" id="settings-unity" hidden={section !== "unity"} aria-label="Unity">
          <div className="section">
            <h4>连接 Unity</h4>
            <label className="hint" htmlFor="settings-unity-mcp">Unity MCP 地址（可选，留空自动探测）</label>
            <input id="settings-unity-mcp" type="text" value={draft.unityMcpUrl} onChange={(e) => setDraft((d) => ({ ...d, unityMcpUrl: e.target.value }))} placeholder={settings?.unityMcpCandidates?.join(" → ") ?? "http://127.0.0.1:8080/mcp"} />
            <label className="chk" style={{ marginTop: "6px" }}>
              <input
                type="checkbox"
                checked={draft.unityMcpAllowRemote}
                onChange={(e) => setDraft((d) => ({ ...d, unityMcpAllowRemote: e.target.checked }))}
              />
              允许非回环 Unity MCP 端点（默认关闭）
            </label>
            <div className="hint" style={{ marginTop: "2px" }}>
              风险：HTTP 端点没有账号/token 保护，内网里任何能访问该端口的程序都能驱动你的 Unity 执行 C#、导入素材。
              只在确实需要时打开；打开后仍会拒绝 file://、内嵌用户名/密码等非法地址，关掉时已保存的远程地址会一起清除。
            </div>
            <div className="row settings-form-actions"><button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>保存设置</button></div>
          </div>

          <div className="section" data-testid="unity-install-section" aria-label="Unity 一键安装">
            <h4>Unity 一键安装</h4>
            <div className="hint">
              只改工程 <span className="mono">Packages/manifest.json</span> 的目标依赖；不装 Python/uv、不下载 zip、不调用 Unity。
              预览只读工程；应用前请先保存并暂时关闭 Unity 工程（哈希校验不是原子 CAS）。
            </div>
            <label className="hint" style={{ display: "block", marginTop: "6px" }}>Unity 工程路径（需含 Packages/manifest.json）</label>
            <div className="settings-path-row">
              <input
                data-testid="unity-install-project"
                value={uiProject}
                onChange={(e) => setUiProject(e.target.value)}
                placeholder="例如 E:\MyUnityProject"
              />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!uiBusy} onClick={() => void pickFolder(uiProject, setUiProject)}>浏览…</button>
              )}
            </div>
            <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
              <button className="btn" data-testid="unity-install-preview" disabled={!!uiBusy} onClick={() => void uiHandlers.preview()}>预览（只读）</button>
              <button className="btn" data-testid="unity-install-status" disabled={!!uiBusy} onClick={() => void uiHandlers.status()}>读取状态</button>
              <button className="btn" data-testid="unity-install-probe" disabled={!!uiBusy} onClick={() => void uiHandlers.probe()}>显式探测</button>
              <button className="btn tiny" data-testid="unity-install-cancel" disabled={!!uiBusy || !uiPreview} onClick={() => void uiHandlers.cancel()}>取消预览</button>
              <button className="btn tiny danger" data-testid="unity-install-rollback" disabled={!!uiBusy || !uiOperation?.operationId} onClick={() => void uiHandlers.rollback()}>回滚配置</button>
            </div>
            {uiError && <div className="notice bad">{uiError}</div>}

            {uiPreview && (
              <div style={{ marginTop: "8px" }}>
                <div className="hint">
                  工程：<span className="mono">{uiPreview.project.path}</span>（{uiPreview.project.name} · Unity {uiPreview.project.unityVersion}）
                  <br />目标：{uiPreview.package.id}@{uiPreview.package.targetVersion} · 变化：{installChangeLabel(uiPreview.package.change)}
                  <br />manifest：<span className="mono">{uiPreview.project.manifestPath}</span>（before {uiPreview.project.manifestHash.slice(0, 12)}）
                  <br />备份目录：<span className="mono">{uiPreview.backup.dir}</span> · 预览过期：{uiPreview.expiresAt}
                </div>
                <pre className="mono" style={{ margin: "4px 0", padding: "6px", background: "var(--bg-hi)", borderRadius: "6px", fontSize: "11px", whiteSpace: "pre-wrap" }}>{uiPreview.diff}</pre>
                {uiPreview.prerequisites.length > 0 && (
                  <div className="hint">
                    前置：{uiPreview.prerequisites.map((p) => p.id + "=" + p.status + (p.detail ? "（" + p.detail + "）" : "")).join(" · ")}
                  </div>
                )}
                {!!uiPreview.dependencyHints?.length && <details className="hint">
                  <summary>UPM 依赖预检（{uiPreview.dependencyHints.length}）</summary>
                  {uiPreview.dependencyHints.map((hint) => <div key={hint.packageId}>
                    <span className="mono">{hint.packageId}</span> · {hint.status} · {hint.detail}
                  </div>)}
                </details>}
                {uiPreview.warnings.length > 0 && (
                  <div className="hint" style={{ color: "var(--warn)" }}>警告：{uiPreview.warnings.join("；")}</div>
                )}
                {uiPreview.package.change === "replace" && (
                  <label className="chk" style={{ marginTop: "4px" }}>
                    <input type="checkbox" checked={uiReplace} onChange={(e) => setUiReplace(e.target.checked)} />
                    确认替换同包不同版本（会改写目标依赖）
                  </label>
                )}
                <div className="row wrap" style={{ gap: "6px", marginTop: "6px", alignItems: "center" }}>
                  <button
                    className="btn"
                    data-testid="unity-install-apply"
                    disabled={!!uiBusy || !installCanApply(uiPreview, uiReplace)}
                    onClick={() => void uiHandlers.apply()}
                  >应用配置</button>
                  <span className="hint">确认请求：{JSON.stringify(installApplyBody(uiPreview.previewId, uiReplace))}</span>
                </div>
                <div className="hint" style={{ marginTop: "2px" }}>
                  应用只写 manifest；<b>config_applied 不等于 UPM 解析/编译/桥接/工具就绪</b>，这些要显式探测。
                </div>
              </div>
            )}

            {uiStatus && (
              <div className="hint" style={{ marginTop: "6px" }}>
                状态：config={uiStatus.config} · upm={uiStatus.upm} · compile={uiStatus.compile} · bridge={uiStatus.bridge} · tool={uiStatus.tool} · server={uiStatus.server}
                <br />unknown 一律不当作成功；config=applied 只表示 manifest 已含目标依赖。
              </div>
            )}

            {uiOperation && (
              <div className="hint" style={{ marginTop: "6px" }}>
                操作 {uiOperation.operationId}：{uiOperation.status} · before {uiOperation.beforeHash.slice(0, 12)} · after {(uiOperation.afterHash ?? "—").slice(0, 12)}
                <br />步骤：{Object.entries(uiOperation.steps).map(([k, v]) => installStepLabel(k) + "=" + v).join(" · ")}
              </div>
            )}

            {uiProbe && (
              <div className="hint" style={{ marginTop: "6px" }}>
                探测：projectMatch={String(uiProbe.projectMatch)} · compile={uiProbe.compile} · bridge={uiProbe.bridge} · tool={uiProbe.tool} · server={uiProbe.server}
                <br />{uiProbe.editor
                  ? "Editor：" + uiProbe.editor.projectName + "（" + uiProbe.editor.unityVersion + "）"
                  : "Editor：未连接（unknown 不当作成功）"}
              </div>
            )}
          </div>
            </section>

            <section className="settings-group" id="settings-app" hidden={section !== "app"} aria-label="应用与更新">
              {!props.hidden && <DesktopVersion />}
              <div className="section">
                <h4>更新设置</h4>
                <div className="hint">数据目录 <span className="mono">{settings?.dataDir ?? "—"}</span></div>
                <label className="chk" style={{ marginTop: "6px" }}>
                  <input
                    type="checkbox"
                    checked={draft.autoCheckUpdate}
                    onChange={(e) => setDraft((d) => ({ ...d, autoCheckUpdate: e.target.checked }))}
                  />
                  启动时自动检查更新
                </label>
                <label className="hint" htmlFor="settings-update-repo" style={{ display: "block", marginTop: "6px" }}>更新仓库（owner/repo，留空使用默认仓库）</label>
                <input id="settings-update-repo" type="text" value={draft.updateRepo} onChange={(e) => setDraft((d) => ({ ...d, updateRepo: e.target.value }))} placeholder="elysia-5201/asset-vault" />
                <label className="hint" htmlFor="settings-update-token">GitHub token（可选，{settings?.updateTokenSet ? "已配置" : "未配置"}）</label>
                <input id="settings-update-token" type="password" value={draft.updateToken} onChange={(e) => setDraft((d) => ({ ...d, updateToken: e.target.value }))} placeholder={settings?.updateTokenSet ? "留空保留原值" : "github_pat_…"} />
                <div className="row settings-form-actions">
                  <button type="button" className="btn" disabled={props.checkingUpdate} onClick={props.onCheckUpdate}>
                    {props.checkingUpdate ? "检查中…" : "检查更新"}
                  </button>
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>保存设置</button>
                </div>
              </div>
            </section>
          </div>
        </div>
      </div>
    </div>
  );
}
