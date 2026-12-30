import { useEffect, useRef, useState } from "react";
import {
  addRoot, addWatch, compactMediaLibrary, describeError, getSettings, listRoots, listWatches, removeRoot, removeWatch,
  maintainLibrary, mediaCacheCleanup, mediaCachePreview, mediaCacheUsage, stagingCleanup, stagingUsage, startTranslateLibrary,
  testAgentConnection, updateSettings,
  unityInstallApply, unityInstallCancelPreview, unityInstallOperation, unityInstallPreview, unityInstallProbe,
  unityInstallRollback, unityInstallStatus,
} from "../api";
import { AI_PROVIDER_PRESETS, getAiProviderPreset, localizeAiProvider } from "../ai-providers";
import {
  createUnityInstallHandlers, installApplyBody, installCanApply, installChangeLabel, installStepLabel,
} from "../unity-install-view";
import type { DesktopPrefs } from "../file-intake";
import type {
  LibraryRootRow, SettingsResponse, StagingCleanupResult, StagingUsage, UnityInstallOperation,
  UnityInstallPreview, UnityInstallProbe, UnityInstallStatus, UnityWritePolicy, WatchEntry,
  LibraryMaintenanceResult,
} from "../types";
import {
  normalizeLocalePreference, normalizeTranslateTargetPref, TRANSLATE_TARGET_OPTIONS,
  useI18n, type LocalePreference, type TranslateTargetPref,
} from "../i18n";
import { formatBytes, shortenPath } from "../util";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { Badge, Spinner } from "./ui";
import { BackupPanel } from "./BackupPanel";
import { DesktopVersion } from "./DesktopVersion";
import { useCoreT } from "../i18n/modules/categories_core";

const SETTINGS_SECTIONS = [
  ["general", "settings.tabGeneral"],
  ["ai", "settings.tabAi"],
  ["translate", "settings.tabTranslate"],
  ["library", "settings.secLibrary"],
  ["import", "settings.secImport"],
  ["backup", "settings.secBackup"],
  ["maintenance", "settings.secMaintenance"],
  ["unity", "settings.secUnity"],
  ["app", "settings.secApp"],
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
  const { locale, preference, setLocalePreference, setTranslateTargetPref, t } = useI18n();
  const tc2 = useCoreT();
  const [section, setSection] = useState<SettingsSection>("general");
  const content = useRef<HTMLDivElement>(null);
  const [roots, setRoots] = useState<LibraryRootRow[]>([]);
  const [watches, setWatches] = useState<WatchEntry[]>([]);
  const [activeWatchPaths, setActiveWatchPaths] = useState<string[] | null>(null);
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
    backupKeepCount: "10",
    autoBackupIntervalDays: 0,
    themeMode: "dark" as "dark" | "light" | "system",
    uiLocale: preference as LocalePreference,
    searchSynonymsCustom: "",
    translateEnabled: false,
    translateProvider: "google" as "google" | "openai",
    translateTargetLang: "auto" as TranslateTargetPref,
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
  const [maintenanceLimit, setMaintenanceLimit] = useState("500");
  const [maintenanceResult, setMaintenanceResult] = useState<LibraryMaintenanceResult | null>(null);
  // 多厂商 AI API 设置
  const [selectedVendor, setSelectedVendor] = useState<string>("deepseek");
  const [aiDrafts, setAiDrafts] = useState<Record<string, { apiBase: string; model: string; apiKey: string }>>({});
  const [aiWritePolicy, setAiWritePolicy] = useState<UnityWritePolicy>("readonly");
  const [aiAutoSnapshot, setAiAutoSnapshot] = useState(true);
  const [aiCustomInstructions, setAiCustomInstructions] = useState("");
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
      props.onToast("bad", tc2("settings.pickFolderFail", { err: describeError(e) }));
    }
  };

  const loadDesktopPrefs = () => {
    const getter = typeof window !== "undefined" ? window.assetVaultDesktop?.getDesktopPrefs : undefined;
    if (!getter) return Promise.resolve();
    return getter()
      .then((p) => setDesktopPrefs(p))
      .catch(() => { /* 非桌面端或旧版忽略 */ });
  };

  const mergeServerSettings = (next: Partial<SettingsResponse>) => {
    setSettings((cur) => (cur ? { ...cur, ...next } : cur));
  };

  const reload = (opts?: { preserveDrafts?: boolean }) => Promise.all([listRoots(), listWatches(), getSettings(), loadDesktopPrefs()])
    .then(([r, w, s]) => {
      setRoots(r.roots); setWatches(w.watches);
      setActiveWatchPaths(Array.isArray(w.activePaths) ? w.activePaths : null);
      setSettings(s);
      if (opts?.preserveDrafts) return;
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
        backupKeepCount: String(typeof s.backupKeepCount === "number" && Number.isFinite(s.backupKeepCount)
          ? Math.max(1, Math.min(100, Math.round(s.backupKeepCount)))
          : 10),
        autoBackupIntervalDays: typeof s.autoBackupIntervalDays === "number" && Number.isFinite(s.autoBackupIntervalDays)
          ? Math.max(0, Math.min(90, Math.round(s.autoBackupIntervalDays)))
          : 0,
        themeMode: s.themeMode === "light" || s.themeMode === "system" ? s.themeMode : "dark",
        uiLocale: normalizeLocalePreference(s.uiLocale),
        searchSynonymsCustom: s.searchSynonymsCustom ?? "",
        translateEnabled: s.translateEnabled === true,
        translateProvider: s.translateProvider === "openai" ? "openai" : "google",
        translateTargetLang: normalizeTranslateTargetPref(s.translateTargetLang),
        translateApiBase: s.translateApiBase ?? "",
        translateApiKey: "",
        translateModel: s.translateModel ?? "",
      });
      setSelectedVendor(s.agentProvider?.trim() || "deepseek");
      setAiWritePolicy(s.agentUnityWritePolicy ?? (s.agentAllowUnityWrite === true ? "approve" : "readonly"));
      setAiAutoSnapshot(s.agentAutoSnapshot !== false);
      setAiCustomInstructions(s.agentCustomInstructions ?? "");
    })
    .catch((e) => setErr(describeError(e)));

  useEffect(() => { setLoading(true); void reload().finally(() => setLoading(false)); }, []);

  const { hidden, onClose } = props;
  useEffect(() => {
    if (hidden) return;
    pushEscLayer("settings-panel");
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !isTopEscLayer("settings-panel")) return;
      event.stopImmediatePropagation();
      onClose();
    };
    document.addEventListener("keydown", onEscape);
    return () => {
      dropEscLayer("settings-panel");
      document.removeEventListener("keydown", onEscape);
    };
  }, [hidden, onClose]);

  useEffect(() => {
    if (props.focusSection === "ai-providers" && !props.hidden) {
      setSection("ai");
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

  const doSaveAiProvider = () => run(t("settings.aiSaveEnable"), async () => {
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
      agentUnityWritePolicy: aiWritePolicy,
      agentAllowUnityWrite: aiWritePolicy !== "readonly",
      agentAutoSnapshot: aiAutoSnapshot,
      agentCustomInstructions: aiCustomInstructions,
    });
    setAiDrafts((prev) => {
      const cur = prev[vendor];
      if (!cur) return prev;
      return { ...prev, [vendor]: { ...cur, apiKey: "" } };
    });
    props.onToast("ok", tc2("settings.aiSaved", { name: getAiProviderPreset(vendor).name }) + (update.apiKey ? tc2("settings.aiKeyWritten") : ""));
    await reload({ preserveDrafts: true });
    props.onChanged();
  });

  const doChangeAiWritePolicy = (next: UnityWritePolicy) => run(t("settings.aiWritePolicy"), async () => {
    const allow = next !== "readonly";
    await updateSettings({ agentUnityWritePolicy: next, agentAllowUnityWrite: allow });
    setAiWritePolicy(next);
    mergeServerSettings({ agentUnityWritePolicy: next, agentAllowUnityWrite: allow });
    props.onToast("ok", t("agent.prefsSaved"));
    props.onChanged();
  });

  const doToggleAiAutoSnapshot = (next: boolean) => run(t("settings.aiAutoSnapshot"), async () => {
    await updateSettings({ agentAutoSnapshot: next });
    setAiAutoSnapshot(next);
    mergeServerSettings({ agentAutoSnapshot: next });
    props.onToast("ok", t("agent.prefsSaved"));
    props.onChanged();
  });

  const doSaveAiCustomInstructions = () => run(t("agent.prefsSave"), async () => {
    await updateSettings({ agentCustomInstructions: aiCustomInstructions });
    mergeServerSettings({ agentCustomInstructions: aiCustomInstructions });
    props.onToast("ok", t("agent.prefsSaved"));
    props.onChanged();
  });

  const doClearAiKey = () => run("API Key", async () => {
    const vendor = selectedVendor;
    if (!window.confirm(tc2("settings.aiClearConfirm", { name: getAiProviderPreset(vendor).name }))) return;
    await updateSettings({
      aiProviderUpdates: { [vendor]: { apiKey: null } },
    });
    setAiDrafts((prev) => {
      const cur = prev[vendor];
      if (!cur) return prev;
      return { ...prev, [vendor]: { ...cur, apiKey: "" } };
    });
    setAiTestResult(null);
    props.onToast("info", tc2("settings.aiKeyCleared", { name: getAiProviderPreset(vendor).name }));
    await reload({ preserveDrafts: true });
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
          text: tc2("settings.aiTestOk", {
            model: res.model,
            ms: res.latencyMs,
            reply: res.reply ? tc2("settings.aiTestReply", { text: res.reply.slice(0, 60) }) : "",
          }),
        });
      } else {
        setAiTestResult({
          ok: false,
          text: tc2("settings.aiTestFail", { ms: res.latencyMs, reply: res.reply || tc2("settings.aiNoReply") }),
        });
      }
    } catch (e) {
      setAiTestResult({
        ok: false,
        text: tc2("settings.aiTestErr", { err: describeError(e) }),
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
  const doStagingDryRun = () => run("staging", async () => {
    const r = await stagingCleanup(olderDays, true);
    setDryResult(r);
    props.onToast("info", tc2("settings.stagingDryToast", {
      files: r.files, bytes: formatBytes(r.bytes), fail: r.failed ? ` (${r.failed})` : "",
    }));
  });

  /** 真清理：只删 unity-staging 里 N 天以前的落地包，不碰素材。 */
  const doStagingCleanup = () => run("staging", async () => {
    if (!window.confirm(tc2("settings.stagingConfirm", { days: olderDays }))) return;
    const r = await stagingCleanup(olderDays, false);
    setCleanResult(r);
    setDryResult(null);
    props.onToast("ok", tc2("settings.stagingCleanToast", {
      files: r.files, bytes: formatBytes(r.bytes), fail: r.failed ? ` (${r.failed})` : "",
    }));
    loadStaging();
  });

  const loadMc = () => mediaCacheUsage().then(setMcUsage).catch(() => setMcUsage(null));
  useEffect(() => { loadMc(); }, []);
  const doMcPreview = () => run("cache", async () => { const r = await mediaCachePreview(); setMcPreview(r); setMcResult(null); props.onToast("info", tc2("settings.mcPreviewToast", { count: r.candidates.length })); });
  const doMcCleanup = () => run("cache", async () => { if (!mcPreview) return; if (!window.confirm(tc2("settings.mcConfirm", { count: mcPreview.candidates.length }))) return; const r = await mediaCacheCleanup(mcPreview.token); setMcResult(r); setMcPreview(null); props.onToast("ok", tc2("settings.mcCleanToast", { count: r.deleted })); loadMc(); });
  const doMediaCompact = () => run("compact", async () => {
    if (!window.confirm(tc2("settings.compactConfirm"))) return;
    const r = await compactMediaLibrary();
    setCompactResult(r);
    const savedMb = (r.bytesSaved / (1024 * 1024)).toFixed(2);
    props.onToast("ok", tc2("settings.compactToast", { done: r.compressed, total: r.scanned, mb: savedMb, dirs: r.emptyDirsRemoved }));
    loadMc();
  });
  const run = (label: string, fn: () => Promise<void>) => {
    if (busy) return;
    setBusy(label);
    fn().catch((e) => props.onToast("bad", tc2("settings.actionFailed", { label, err: describeError(e) }))).finally(() => setBusy(""));
  };

  const doMaintenance = (offset = 0) => run(t("settings.libMaintSection"), async () => {
    if (!window.confirm(tc2("settings.maintConfirm"))) return;
    const rawLimit = maintenanceLimit.trim();
    const parsedLimit = rawLimit === "" ? 500 : Number(rawLimit);
    const limit = Number.isFinite(parsedLimit) ? Math.max(1, Math.min(5000, Math.round(parsedLimit))) : 500;
    setMaintenanceLimit(String(limit));
    const r = await maintainLibrary({ scope: maintenanceScope, limit, offset });
    setMaintenanceResult(r);
    props.onToast("ok", tc2("settings.maintDoneToast", {
      scanned: r.scanned, avatars: r.avatarLinksAdded, applied: r.categoryApplied, suggested: r.categorySuggested, protected: r.protected,
    }));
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

  const doAddRoot = () => run(t("settings.addRootBtn"), async () => {
    const p = newRoot.trim();
    if (!p) { props.onToast("bad", tc2("settings.rootPathRequired")); return; }
    const r = await addRoot(p, "index_in_place");
    props.onToast("ok", tc2("settings.rootAdded", { id: r.id }));
    setNewRoot(""); await reload({ preserveDrafts: true }); props.onChanged();
  });

  const doDelRoot = (r: LibraryRootRow) => run(t("common.remove"), async () => {
    if (!window.confirm(tc2("settings.rootRemoveConfirm", { path: r.path }))) return;
    await removeRoot(r.id);
    props.onToast("info", tc2("settings.rootRemoved"));
    await reload({ preserveDrafts: true }); props.onChanged();
  });

  const refreshWatchStatus = async () => {
    await new Promise((resolve) => setTimeout(resolve, 180));
    const latest = await listWatches().catch(() => null);
    if (latest) {
      setWatches(latest.watches);
      setActiveWatchPaths(Array.isArray(latest.activePaths) ? latest.activePaths : null);
    }
  };

  const doAddWatch = () => run(t("settings.addWatchBtn"), async () => {
    const p = newWatch.trim();
    if (!p) { props.onToast("bad", tc2("settings.watchPathRequired")); return; }
    const r = await addWatch(p);
    props.onToast("ok", tc2("settings.watchAdded", { path: p }));
    setNewWatch(""); setWatches(r.watches);
    await refreshWatchStatus();
  });

  const doDelWatch = (p: string) => run(t("common.remove"), async () => {
    const r = await removeWatch(p);
    props.onToast("info", tc2("settings.watchRemoved", { path: p }));
    setWatches(r.watches);
    await refreshWatchStatus();
  });

  const doToggleAutostart = (enabled: boolean) => run(t("settings.autostart"), async () => {
    const fn = window.assetVaultDesktop?.setAutostart;
    if (!fn) { props.onToast("info", tc2("settings.desktopOnlyAutostart")); return; }
    const res = await fn(enabled, draft.startMinimized);
    setDesktopPrefs((cur) => (cur ? { ...cur, autostart: res.autostart } : cur));
    props.onToast("ok", res.autostart ? tc2("settings.autostartOn") : tc2("settings.autostartOff"));
  });

  const doToggleStartMinimized = (enabled: boolean) => run(t("settings.startMinimized"), async () => {
    await updateSettings({ startMinimized: enabled });
    setDraft((d) => ({ ...d, startMinimized: enabled }));
    mergeServerSettings({ startMinimized: enabled });
    if (desktopPrefs?.autostart && window.assetVaultDesktop?.setAutostart) {
      await window.assetVaultDesktop.setAutostart(true, enabled);
    }
    props.onToast("ok", enabled ? tc2("settings.startMinOn") : tc2("settings.startMinOff"));
  });

  const doToggleLiteUi = (enabled: boolean) => run(t("settings.liteUiLabel"), async () => {
    await updateSettings({ liteUi: enabled });
    setDraft((d) => ({ ...d, liteUi: enabled }));
    mergeServerSettings({ liteUi: enabled });
    if (typeof document !== "undefined") document.documentElement.dataset.lite = enabled ? "1" : "0";
    try { localStorage.setItem("av.liteUi", enabled ? "1" : "0"); } catch { /* 忽略 */ }
    props.onLiteUiChange?.(enabled);
    props.onToast("ok", enabled ? tc2("settings.liteUiOn") : tc2("settings.liteUiOff"));
    props.onChanged();
  });

  const doChangeThemeMode = (next: "dark" | "light" | "system") => run(t("settings.themeLabel"), async () => {
    await updateSettings({ themeMode: next });
    setDraft((d) => ({ ...d, themeMode: next }));
    mergeServerSettings({ themeMode: next });
    props.onThemeModeChange?.(next);
    try { localStorage.setItem("av.theme", next); } catch { /* 忽略 */ }
    props.onToast("ok", tc2("settings.themeUpdated"));
    props.onChanged();
  });

  const doChangeLocale = (next: LocalePreference) => run(t("settings.languageLabel"), async () => {
    await updateSettings({ uiLocale: next });
    setDraft((d) => ({ ...d, uiLocale: next }));
    mergeServerSettings({ uiLocale: next });
    setLocalePreference(next);
    const langLabel =
      next === "system" ? t("settings.languageSystem")
        : next === "ja-JP" ? t("settings.languageJa")
          : next === "en-US" ? t("settings.languageEn")
            : t("settings.languageZh");
    props.onToast("ok", t("settings.languageSaved", { lang: langLabel }));
    props.onChanged();
  });

  const doChangeTranslateTarget = (next: TranslateTargetPref) => run(t("settings.translateTargetLang"), async () => {
    await updateSettings({ translateTargetLang: next });
    setDraft((d) => ({ ...d, translateTargetLang: next }));
    mergeServerSettings({ translateTargetLang: next });
    setTranslateTargetPref(next);
    props.onToast("ok", t("settings.saved"));
    props.onChanged();
  });

  const doRegisterProtocol = () => run(t("settings.protocolRegisterBtn"), async () => {
    const fn = window.assetVaultDesktop?.registerProtocol;
    if (!fn) { props.onToast("info", tc2("settings.desktopOnlyProtocol")); return; }
    const res = await fn();
    props.onToast("ok", tc2("settings.protocolRegistered", { exe: res.exe }));
    await loadDesktopPrefs();
  });

  const doOpenDirectory = (label: string, dirPath: string) => run(label, async () => {
    const fn = window.assetVaultDesktop?.openDirectory;
    if (!fn || !dirPath) { props.onToast("info", tc2("settings.desktopOnlyOpenDir")); return; }
    const ok = await fn(dirPath);
    if (!ok) props.onToast("bad", tc2("settings.openDirFail", { label, path: dirPath }));
  });

  const doCopyServerUrl = async (url: string) => {
    if (!url) return;
    try {
      await navigator.clipboard.writeText(url);
      props.onToast("ok", tc2("settings.copiedServerUrl", { url }));
    } catch {
      props.onToast("bad", tc2("settings.copyServerUrlFail", { url }));
    }
  };

  const doSave = () => run(t("settings.saveBtn"), async () => {
    const patch: Parameters<typeof updateSettings>[0] = {};
    const rawKeep = draft.backupKeepCount.trim();
    const parsedKeep = rawKeep === "" ? 10 : Number(rawKeep);
    const keepCount = Number.isFinite(parsedKeep) ? Math.max(1, Math.min(100, Math.round(parsedKeep))) : 10;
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
    const autoBackupDays = Math.max(0, Math.min(90, Math.round(Number(draft.autoBackupIntervalDays) || 0)));
    const baseAutoBackup = typeof settings?.autoBackupIntervalDays === "number" && Number.isFinite(settings.autoBackupIntervalDays)
      ? Math.max(0, Math.min(90, Math.round(settings.autoBackupIntervalDays)))
      : 0;
    if (autoBackupDays !== baseAutoBackup) patch.autoBackupIntervalDays = autoBackupDays;
    const baseTheme = settings?.themeMode === "light" || settings?.themeMode === "system" ? settings.themeMode : "dark";
    if (draft.themeMode !== baseTheme) patch.themeMode = draft.themeMode;
    const baseLocale = normalizeLocalePreference(settings?.uiLocale);
    if (draft.uiLocale !== baseLocale) patch.uiLocale = draft.uiLocale;
    if (draft.searchSynonymsCustom !== (settings?.searchSynonymsCustom ?? "")) patch.searchSynonymsCustom = draft.searchSynonymsCustom;
    if (draft.translateEnabled !== (settings?.translateEnabled === true)) patch.translateEnabled = draft.translateEnabled;
    const baseProvider = settings?.translateProvider === "openai" ? "openai" : "google";
    if (draft.translateProvider !== baseProvider) patch.translateProvider = draft.translateProvider;
    const baseTargetLang = normalizeTranslateTargetPref(settings?.translateTargetLang);
    if (draft.translateTargetLang !== baseTargetLang) {
      patch.translateTargetLang = draft.translateTargetLang;
      setTranslateTargetPref(draft.translateTargetLang);
    }
    if (draft.translateApiBase.trim() !== (settings?.translateApiBase ?? "")) patch.translateApiBase = draft.translateApiBase.trim();
    if (draft.translateModel.trim() !== (settings?.translateModel ?? "")) patch.translateModel = draft.translateModel.trim();
    if (draft.translateApiKey.trim()) patch.translateApiKey = draft.translateApiKey.trim();
    if (Object.keys(patch).length === 0) { props.onToast("info", tc2("settings.noChanges")); return; }
    await updateSettings(patch);
    setDraft((d) => ({
      ...d,
      backupKeepCount: String(keepCount),
      updateToken: patch.updateToken ? "" : d.updateToken,
      translateApiKey: patch.translateApiKey ? "" : d.translateApiKey,
    }));
    props.onToast("ok", patch.updateToken || patch.translateApiKey ? tc2("settings.savedWithSecret") : t("settings.saved"));
    await reload({ preserveDrafts: true }); props.onChanged();
  });

  const doSaveTranslateAndSynonyms = () => run(t("settings.saveTranslateBtn"), async () => {
    const patch: Parameters<typeof updateSettings>[0] = {
      searchSynonymsCustom: draft.searchSynonymsCustom,
      translateEnabled: draft.translateEnabled,
      translateProvider: draft.translateProvider,
      translateTargetLang: draft.translateTargetLang,
      translateApiBase: draft.translateApiBase.trim(),
      translateModel: draft.translateModel.trim(),
    };
    if (draft.translateApiKey.trim()) patch.translateApiKey = draft.translateApiKey.trim();
    setTranslateTargetPref(draft.translateTargetLang);
    await updateSettings(patch);
    setDraft((d) => ({ ...d, translateApiKey: "" }));
    props.onToast("ok", t("settings.saved"));
    await reload({ preserveDrafts: true }); props.onChanged();
  });

  const doTranslateLibrary = (force: boolean) => run(force ? t("settings.retranslateAllBtn") : t("settings.translateAllBtn"), async () => {
    setTranslateTargetPref(draft.translateTargetLang);
    if (draft.translateTargetLang !== normalizeTranslateTargetPref(settings?.translateTargetLang)) {
      await updateSettings({ translateTargetLang: draft.translateTargetLang });
    }
    const r = await startTranslateLibrary({
      force,
      targetLang: draft.translateTargetLang === "auto" ? undefined : draft.translateTargetLang,
    });
    props.onToast("ok", `${t("settings.translateAllBtn")} (${r.pendingCount})`);
    await reload({ preserveDrafts: true });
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
  const mcpUrl = settings?.mcpEndpointUrl
    || (settings?.serverUrl ? settings.serverUrl.replace(/\/$/, "") + "/api/mcp" : "http://127.0.0.1:7317/api/mcp");

  const doCopyMcpText = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      props.onToast("ok", t("settings.mcpCopied"));
    } catch (e) {
      props.onToast("bad", describeError(e));
    }
  };

  const saveImportOrganization = () => {
    const parsed = validateImportRules(importOrg.rules);
    if (parsed.error) { props.onToast("bad", parsed.error); return; }
    try {
      localStorage.setItem(IMPORT_ORGANIZATION_KEY, JSON.stringify(importOrg));
      props.onToast("ok", tc2("settings.importOrgSaved"));
    } catch { props.onToast("bad", tc2("settings.importOrgSaveFail")); }
  };

  return (
    <div className="backdrop" hidden={props.hidden} onClick={props.onClose}>
      <div className="drawer settings-drawer" role="dialog" aria-modal="true" aria-label={t("settings.title")} onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>{t("settings.title")}</h3>
          {loading && <Spinner />}
          {busy && <Badge tone="busy">{busy}…</Badge>}
          <span className="spacer" />
          <button type="button" className="btn" data-dialog-close onClick={props.onClose}>{t("common.close")}</button>
        </div>
        <div className="settings-layout">
          <nav className="settings-nav" aria-label={t("settings.title")}>
            {SETTINGS_SECTIONS.map(([id, labelKey]) => (
              <button type="button" key={id} className="btn" aria-current={section === id ? "true" : undefined}
                aria-controls={"settings-" + id}
                onClick={() => { setSection(id); if (content.current) content.current.scrollTop = 0; }}>{t(labelKey)}</button>
            ))}
          </nav>
          <div className="settings-body settings-content" ref={content}>
            {err && <div className="notice bad">{tc2("settings.apiUnavailable", { err })}</div>}
            <section className="settings-group" id="settings-general" hidden={section !== "general"} aria-label={t("settings.tabGeneral")}>
              <div className="section">
                <h4>{t("settings.desktopSection")}</h4>
                <div className="settings-check-stack">
                  <label className="chk">
                    <input
                      type="checkbox"
                      checked={Boolean(desktopPrefs?.autostart)}
                      disabled={!!busy || !hasAutostart}
                      onChange={(e) => doToggleAutostart(e.target.checked)}
                    />
                    {t("settings.autostart")}{!hasAutostart ? ` (${t("settings.desktopOnly")})` : ""}
                  </label>
                  <label className="chk">
                    <input
                      type="checkbox"
                      checked={draft.startMinimized}
                      disabled={!!busy}
                      onChange={(e) => doToggleStartMinimized(e.target.checked)}
                    />
                    {t("settings.startMinimized")} (<span className="mono">--tray</span>)
                  </label>
                </div>
                <label className="hint" htmlFor="settings-close-action" style={{ display: "block", marginTop: "8px" }}>
                  {t("settings.closeActionLabel")}
                </label>
                <select
                  id="settings-close-action"
                  value={draft.closeAction}
                  onChange={(e) => setDraft((d) => ({ ...d, closeAction: e.target.value === "quit" ? "quit" : "tray" }))}
                >
                  <option value="tray">{t("settings.closeActionTray")}</option>
                  <option value="quit">{t("settings.closeActionQuit")}</option>
                </select>
                <div className="hint" style={{ marginTop: "4px" }}>{t("settings.windowBoundsHint")}</div>
                <div className="row settings-form-actions">
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>{t("settings.saveBtn")}</button>
                </div>
              </div>

              <div className="section">
                <h4>{t("settings.protocolSection")}</h4>
                <div className="settings-kv">
                  <span className="mono">booth-library-manager://</span>
                  {!hasProtocol ? (
                    <Badge tone="muted">{t("settings.desktopOnly")}</Badge>
                  ) : protocolMatchesCurrent ? (
                    <Badge tone="ok">{t("settings.protocolCurrent")}</Badge>
                  ) : desktopPrefs?.protocolRegistered ? (
                    <Badge tone="warn">{t("settings.protocolOther")}</Badge>
                  ) : (
                    <Badge tone="warn">{t("settings.protocolNone")}</Badge>
                  )}
                  <span className="spacer" />
                  <button type="button" className="btn" disabled={!!busy || !hasProtocol} onClick={doRegisterProtocol}>
                    {t("settings.protocolRegisterBtn")}
                  </button>
                </div>
                {desktopPrefs?.protocolExe && !protocolMatchesCurrent && (
                  <div className="hint mono" title={desktopPrefs.protocolExe}>
                    {t("settings.protocolCurrentPath")}{shortenPath(desktopPrefs.protocolExe, 76)}
                  </div>
                )}
              </div>

              <div className="section">
                <h4>{t("settings.networkSection")}</h4>
                <label className="hint" htmlFor="settings-proxy-mode">{t("settings.proxyModeLabel")}</label>
                <select
                  id="settings-proxy-mode"
                  value={draft.proxyMode}
                  onChange={(e) => setDraft((d) => ({
                    ...d,
                    proxyMode: e.target.value === "manual" || e.target.value === "direct" ? e.target.value : "system",
                  }))}
                >
                  <option value="system">{t("settings.proxySystem")}</option>
                  <option value="manual">{t("settings.proxyManual")}</option>
                  <option value="direct">{t("settings.proxyDirect")}</option>
                </select>
                {draft.proxyMode === "manual" && (
                  <>
                    <label className="hint" htmlFor="settings-proxy-url" style={{ display: "block", marginTop: "6px" }}>
                      {t("settings.proxyUrlLabel")}
                    </label>
                    <input
                      id="settings-proxy-url"
                      type="text"
                      value={draft.proxyUrl}
                      onChange={(e) => setDraft((d) => ({ ...d, proxyUrl: e.target.value }))}
                      placeholder="http://127.0.0.1:7890 / socks5://127.0.0.1:7891"
                    />
                  </>
                )}
                <div className="hint" style={{ marginTop: "4px" }}>
                  {t("settings.effectiveProxy")}<span className="mono">{settings?.effectiveProxy || t("settings.directConn")}</span>
                </div>
                <div className="row settings-form-actions">
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>{t("settings.saveBtn")}</button>
                </div>
              </div>

              <div className="section">
                <h4>{t("settings.appearanceSection")}</h4>
                <label className="hint" htmlFor="settings-ui-locale">{t("settings.languageLabel")}</label>
                <select
                  id="settings-ui-locale"
                  value={draft.uiLocale}
                  disabled={!!busy}
                  onChange={(e) => doChangeLocale(normalizeLocalePreference(e.target.value))}
                >
                  <option value="system">{t("settings.languageSystem")}</option>
                  <option value="zh-CN">{t("settings.languageZh")}</option>
                  <option value="ja-JP">{t("settings.languageJa")}</option>
                  <option value="en-US">{t("settings.languageEn")}</option>
                </select>
                <div className="hint" style={{ marginTop: "4px", marginBottom: "8px" }}>
                  {t("settings.languageHint")}
                </div>
                <label className="hint" htmlFor="settings-theme-mode">{t("settings.themeLabel")}</label>
                <select
                  id="settings-theme-mode"
                  value={draft.themeMode}
                  disabled={!!busy}
                  onChange={(e) => {
                    const next = e.target.value === "light" || e.target.value === "system" ? e.target.value : "dark";
                    doChangeThemeMode(next);
                  }}
                >
                  <option value="dark">{t("settings.themeDark")}</option>
                  <option value="light">{t("settings.themeLight")}</option>
                  <option value="system">{t("settings.themeSystem")}</option>
                </select>
                <label className="chk" style={{ marginTop: "8px" }}>
                  <input
                    type="checkbox"
                    checked={draft.liteUi}
                    disabled={!!busy}
                    onChange={(e) => doToggleLiteUi(e.target.checked)}
                  />
                  {t("settings.liteUiLabel")}
                </label>
              </div>
            </section>

            <section className="settings-group" id="settings-ai" hidden={section !== "ai"} aria-label={t("settings.tabAi")}>
              <div className="section" id="settings-ai-providers">
                <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginBottom: "6px" }}>
                  <h4 style={{ margin: 0 }}>{t("settings.aiSection")}</h4>
                  {settings?.agentProvider && (
                    <Badge tone={settings?.agentApiKeySet || (settings.agentProvider === "ollama" && settings.agentApiBase) ? "ok" : "muted"}>
                      {t("settings.aiActive")}{localizeAiProvider(getAiProviderPreset(settings.agentProvider), locale).name}{settings.agentModel ? ` · ${settings.agentModel}` : ""}
                    </Badge>
                  )}
                </div>
                <div className="hint">
                  {t("settings.aiHint")}
                </div>
                <div className="row" style={{ gap: "8px", alignItems: "center", marginTop: "8px" }}>
                  <select
                    id="settings-ai-vendor"
                    aria-label={t("settings.aiSection")}
                    style={{ flex: 1, minWidth: "220px" }}
                    value={selectedVendor}
                    disabled={!!busy}
                    onChange={(e) => {
                      setSelectedVendor(e.target.value);
                      setAiTestResult(null);
                    }}
                  >
                    {AI_PROVIDER_PRESETS.map((p) => {
                      const configured = isVendorConfigured(p.id);
                      const loc = localizeAiProvider(p, locale);
                      return (
                        <option key={p.id} value={p.id}>
                          {loc.name}{configured ? ` · ✓ ${t("common.configured")}` : ""}
                        </option>
                      );
                    })}
                  </select>
                  {isVendorConfigured(selectedVendor) && (
                    <Badge tone="ok">{t("common.configured")}</Badge>
                  )}
                </div>
                <div className="hint" style={{ marginTop: "6px" }}>
                  {localizeAiProvider(activeVendorPreset, locale).name}: {localizeAiProvider(activeVendorPreset, locale).hint}
                </div>
                <div style={{ display: "grid", gap: "8px", marginTop: "8px" }}>
                  <div>
                    <label className="hint" htmlFor="settings-ai-api-base">{t("settings.aiApiBase")}</label>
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
                    <label className="hint" htmlFor="settings-ai-model">{t("settings.aiModel")}</label>
                    <input
                      id="settings-ai-model"
                      type="text"
                      style={{ width: "100%", marginTop: "2px" }}
                      value={activeVendorDraft.model}
                      disabled={!!busy}
                      onChange={(e) => patchVendorDraft(selectedVendor, { model: e.target.value })}
                      placeholder={activeVendorPreset.models[0] || t("settings.aiModel")}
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
                        {t("settings.aiApiKey")}{activeVendorSaved?.apiKeySet ? ` (${t("common.configured")})` : ""}
                      </label>
                      <span className="spacer" />
                      {activeVendorSaved?.apiKeySet && (
                        <button
                          type="button"
                          className="btn tiny ghost"
                          disabled={!!busy}
                          onClick={doClearAiKey}
                        >
                          {t("settings.aiClearKey")}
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
                          ? t("settings.aiKeyPlaceholderSet")
                          : activeVendorPreset.needsKey
                            ? t("settings.aiKeyPlaceholderReq")
                            : t("settings.aiKeyPlaceholderOpt")
                      }
                    />
                  </div>
                </div>
                <div style={{ marginTop: "8px" }}>
                  <div className="row wrap" style={{ gap: "8px", alignItems: "center" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{t("settings.aiWritePolicy")}</span>
                    <div className="agent-policy-seg" role="group" aria-label={t("settings.aiWritePolicy")}>
                      {(
                        [
                          ["readonly", t("agent.policyReadonly"), t("agent.policyReadonlyTip")],
                          ["approve", t("agent.policyApprove"), t("agent.policyApproveTip")],
                          ["auto", t("agent.policyAuto"), t("agent.policyAutoTip")],
                        ] as const
                      ).map(([val, label, tip]) => (
                        <button
                          key={val}
                          type="button"
                          className={`agent-policy-btn tone-${val}${aiWritePolicy === val ? " active" : ""}`}
                          disabled={!!busy}
                          aria-pressed={aiWritePolicy === val}
                          title={tip}
                          onClick={() => doChangeAiWritePolicy(val)}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                  </div>
                  <div className="hint" style={{ marginTop: "3px" }}>{t("settings.aiWritePolicyHint")}</div>
                </div>
                <label className="chk" style={{ marginTop: "6px" }}>
                  <input
                    type="checkbox"
                    checked={aiAutoSnapshot}
                    disabled={!!busy}
                    onChange={(e) => doToggleAiAutoSnapshot(e.target.checked)}
                  />
                  {t("settings.aiAutoSnapshot")}
                </label>
                <div style={{ marginTop: "8px" }}>
                  <label className="hint" htmlFor="settings-ai-custom-instructions">
                    {t("settings.aiCustomInstructions")}
                  </label>
                  <textarea
                    id="settings-ai-custom-instructions"
                    rows={3}
                    style={{ width: "100%", marginTop: "2px", resize: "vertical" }}
                    value={aiCustomInstructions}
                    disabled={!!busy}
                    onChange={(e) => setAiCustomInstructions(e.target.value)}
                    placeholder={t("settings.aiCustomInstructionsPlaceholder")}
                  />
                  <div className="row wrap" style={{ gap: "8px", alignItems: "center", marginTop: "4px" }}>
                    <span className="hint" style={{ flex: 1, minWidth: 0 }}>
                      {t("settings.aiCustomInstructionsHint")}
                    </span>
                    <button
                      type="button"
                      className="btn tiny"
                      disabled={!!busy || aiCustomInstructions === (settings?.agentCustomInstructions ?? "")}
                      onClick={doSaveAiCustomInstructions}
                    >
                      {t("agent.prefsSave")}
                    </button>
                  </div>
                </div>
                {aiTestResult && (
                  <div className={"notice " + (aiTestResult.ok ? "ok" : "bad")} style={{ marginTop: "8px" }}>
                    {aiTestResult.text}
                  </div>
                )}
                <div className="row wrap settings-form-actions" style={{ gap: "8px" }}>
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSaveAiProvider}>
                    {t("settings.aiSaveEnable")}
                  </button>
                  <button type="button" className="btn" disabled={!!busy || aiTesting} onClick={() => void doTestAiConnection()}>
                    {aiTesting ? t("settings.aiTesting") : `🔌 ${t("settings.aiTest")}`}
                  </button>
                </div>
                <div
                  style={{
                    marginTop: "12px",
                    paddingTop: "10px",
                    borderTop: "1px solid var(--line)",
                    display: "grid",
                    gap: "6px",
                  }}
                >
                  <div style={{ fontWeight: 600, fontSize: "13px" }}>{t("settings.mcpServerTitle")}</div>
                  <div className="hint">{t("settings.mcpServerHint")}</div>
                  <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                    <input
                      type="text"
                      readOnly
                      className="mono"
                      aria-label={t("settings.mcpServerTitle")}
                      style={{ flex: 1, minWidth: "220px" }}
                      value={mcpUrl}
                      onFocus={(e) => e.currentTarget.select()}
                    />
                    <button
                      type="button"
                      className="btn tiny"
                      onClick={() => void doCopyMcpText(mcpUrl)}
                    >
                      {t("settings.mcpCopyUrl")}
                    </button>
                    <button
                      type="button"
                      className="btn tiny"
                      onClick={() => void doCopyMcpText(
                        JSON.stringify({ mcpServers: { "asset-vault": { type: "http", url: mcpUrl } } }, null, 2),
                      )}
                    >
                      {t("settings.mcpCopyConfig")}
                    </button>
                  </div>
                </div>
              </div>
            </section>

            <section className="settings-group" id="settings-translate" hidden={section !== "translate"} aria-label={t("settings.tabTranslate")}>
              <div className="section" id="settings-synonyms">
                <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginBottom: "6px" }}>
                  <h4 style={{ margin: 0 }}>{t("settings.translateSection")}</h4>
                  {settings?.translateStats && (
                    <Badge tone="ok">
                      {t("settings.translateStats", { done: settings.translateStats.translatedTitles, total: settings.translateStats.total })}
                    </Badge>
                  )}
                  {settings && (
                    <Badge tone="muted">{t("settings.synonymsBuiltin", { count: settings.searchSynonymsBuiltinCount ?? 0 })}</Badge>
                  )}
                  <span className="spacer" />
                  <button
                    type="button"
                    className="btn tiny primary"
                    disabled={!!busy}
                    onClick={() => doTranslateLibrary(false)}
                  >
                    {t("settings.translateAllBtn")}
                  </button>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    disabled={!!busy}
                    onClick={() => doTranslateLibrary(true)}
                  >
                    {t("settings.retranslateAllBtn")}
                  </button>
                </div>
                <label className="chk" style={{ marginTop: "4px" }}>
                  <input
                    type="checkbox"
                    checked={draft.translateEnabled}
                    disabled={!!busy}
                    onChange={(e) => setDraft((d) => ({ ...d, translateEnabled: e.target.checked }))}
                  />
                  {t("settings.autoTranslateLabel")}
                </label>
                <label className="hint" htmlFor="settings-translate-target" style={{ display: "block", marginTop: "8px" }}>
                  {t("settings.translateTargetLang")}
                </label>
                <select
                  id="settings-translate-target"
                  value={draft.translateTargetLang}
                  disabled={!!busy}
                  onChange={(e) => doChangeTranslateTarget(normalizeTranslateTargetPref(e.target.value))}
                >
                  <option value="auto">{t("settings.translateTargetAuto")}</option>
                  {TRANSLATE_TARGET_OPTIONS.map((opt) => (
                    <option key={opt.code} value={opt.code}>{opt.label} ({opt.code})</option>
                  ))}
                </select>
                <div className="hint" style={{ marginTop: "4px" }}>
                  {t("settings.translateTargetHint")}
                </div>
                <label className="hint" htmlFor="settings-translate-provider" style={{ display: "block", marginTop: "8px" }}>
                  {t("settings.translateEngine")}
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
                  <option value="google">{t("settings.translateGoogle")}</option>
                  <option value="openai">{t("settings.translateOpenAi")}</option>
                </select>
                {draft.translateProvider === "openai" && (
                  <div style={{ display: "grid", gap: "6px", marginTop: "8px" }}>
                    <div className="hint">
                      {t("settings.translateReuseHint")}
                    </div>
                    <div>
                      <label className="hint" htmlFor="settings-translate-api-base">{t("settings.aiApiBase")}</label>
                      <input
                        id="settings-translate-api-base"
                        type="text"
                        style={{ width: "100%", marginTop: "2px" }}
                        value={draft.translateApiBase}
                        disabled={!!busy}
                        onChange={(e) => setDraft((d) => ({ ...d, translateApiBase: e.target.value }))}
                        placeholder="https://api.deepseek.com/v1 / http://127.0.0.1:11434/v1"
                      />
                    </div>
                    <div className="row wrap" style={{ gap: "8px" }}>
                      <div style={{ flex: 1, minWidth: "180px" }}>
                        <label className="hint" htmlFor="settings-translate-model">{t("settings.aiModel")}</label>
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
                        <label className="hint" htmlFor="settings-translate-api-key">{t("settings.aiApiKey")}</label>
                        <input
                          id="settings-translate-api-key"
                          type="password"
                          style={{ width: "100%", marginTop: "2px" }}
                          value={draft.translateApiKey}
                          disabled={!!busy}
                          onChange={(e) => setDraft((d) => ({ ...d, translateApiKey: e.target.value }))}
                          placeholder={settings?.translateApiKeySet ? t("settings.aiKeyPlaceholderSet") : t("settings.aiKeyPlaceholderOpt")}
                        />
                      </div>
                    </div>
                  </div>
                )}
                <div className="hint" style={{ marginTop: "10px" }}>
                  {t("settings.synonymsHint")}
                </div>
                <textarea
                  id="settings-search-synonyms-custom"
                  rows={4}
                  style={{ width: "100%", marginTop: "6px" }}
                  value={draft.searchSynonymsCustom}
                  disabled={!!busy}
                  onChange={(e) => setDraft((d) => ({ ...d, searchSynonymsCustom: e.target.value }))}
                  placeholder={"salt, solt\nblack tights, pantyhose"}
                />
                <div className="row settings-form-actions">
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSaveTranslateAndSynonyms}>
                    {t("settings.saveTranslateBtn")}
                  </button>
                </div>
              </div>
            </section>
            <section className="settings-group" id="settings-backup" hidden={section !== "backup"} aria-label={t("settings.secBackup")}>
              <BackupPanel onToast={props.onToast} />
              <div className="section">
                <h4>{t("settings.backupSection")}</h4>
                <div className="row wrap" style={{ gap: "8px", alignItems: "center" }}>
                  <label className="hint" htmlFor="settings-backup-keep">{t("settings.backupKeepLabel")}{tc2("settings.backupKeepRange")}</label>
                  <input
                    id="settings-backup-keep"
                    type="number"
                    min={1}
                    max={100}
                    style={{ width: "80px" }}
                    value={draft.backupKeepCount}
                    onChange={(e) => setDraft((d) => ({ ...d, backupKeepCount: e.target.value }))}
                    onBlur={() => setDraft((d) => {
                      const raw = d.backupKeepCount.trim();
                      const parsed = raw === "" ? 10 : Number(raw);
                      const clamped = Number.isFinite(parsed) ? Math.max(1, Math.min(100, Math.round(parsed))) : 10;
                      return { ...d, backupKeepCount: String(clamped) };
                    })}
                  />
                  <label className="hint" htmlFor="settings-auto-backup" style={{ marginLeft: "8px" }}>{tc2("settings.autoBackupLabel")}</label>
                  <select
                    id="settings-auto-backup"
                    value={draft.autoBackupIntervalDays}
                    disabled={!!busy}
                    onChange={(e) => setDraft((d) => ({
                      ...d,
                      autoBackupIntervalDays: Math.max(0, Math.min(90, Number(e.target.value) || 0)),
                    }))}
                  >
                    <option value={0}>{tc2("settings.autoBackupOff")}</option>
                    <option value={1}>{tc2("settings.autoBackup1d")}</option>
                    <option value={3}>{tc2("settings.autoBackup3d")}</option>
                    <option value={7}>{tc2("settings.autoBackup7d")}</option>
                    <option value={14}>{tc2("settings.autoBackup14d")}</option>
                    <option value={30}>{tc2("settings.autoBackup30d")}</option>
                  </select>
                  <span className="spacer" />
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>{t("settings.saveBtn")}</button>
                </div>
                <div className="hint" style={{ marginTop: "6px" }}>{tc2("settings.autoBackupHint")}</div>
                <div className="row wrap" style={{ gap: "6px", marginTop: "8px", alignItems: "center" }}>
                  {settings?.dbHealth && (
                    <Badge tone={settings.dbHealth.ok ? "ok" : "bad"}>
                      {settings.dbHealth.ok
                        ? tc2("settings.dbHealthOk")
                        : tc2("settings.dbHealthWarn", { msg: settings.dbHealth.result })}
                    </Badge>
                  )}
                  {settings?.secretsEncrypted && (
                    <Badge tone="ok">{tc2("settings.dpapiEnabled")}</Badge>
                  )}
                </div>
              </div>
            </section>
            <section className="settings-group" id="settings-import" hidden={section !== "import"} aria-label={t("settings.secImport")}>
          <div className="section" data-testid="import-organization-settings">
            <h4>{t("settings.importOrgSection")}</h4>
            <div className="hint">{t("settings.importOrgHint")}</div>
            <label className="hint" style={{ display: "block", marginTop: "8px" }}>{t("settings.importOrgMode")}</label>
            <select value={importOrg.mode} onChange={(e) => setImportOrg((s) => ({ ...s, mode: e.target.value === "copy" ? "copy" : "in-place" }))}>
              <option value="in-place">{t("import.destInPlace")}</option>
              <option value="copy">{t("import.destCopy")}</option>
            </select>
            <label className="hint" style={{ display: "block", marginTop: "8px" }}>{t("settings.importOrgDest")}</label>
            <div className="settings-path-row">
              <input value={importOrg.destination} onChange={(e) => setImportOrg((s) => ({ ...s, destination: e.target.value }))} placeholder={t("settings.destPlaceholder")} />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(importOrg.destination, (p) => setImportOrg((s) => ({ ...s, destination: p })))}>
                  {t("common.browse")}
                </button>
              )}
            </div>
            <label className="hint" style={{ display: "block", marginTop: "8px" }}>{t("settings.importOrgRules")}</label>
            <textarea rows={4} style={{ width: "100%" }} value={importOrg.rules} onChange={(e) => setImportOrg((s) => ({ ...s, rules: e.target.value }))} placeholder={"# keyword => FolderName\navatar => Avatars\nunitypackage => UnityPackages"} />
            <div className="row settings-form-actions"><button type="button" className="btn primary" onClick={saveImportOrganization}>{t("settings.importOrgSave")}</button></div>
          </div>
          <div className="section">
            <h4>{t("settings.downloadDirLabel")}</h4>
            <label className="hint" htmlFor="settings-download-root">{t("settings.saveTo")}</label>
            <div className="settings-path-row">
              <input id="settings-download-root" type="text" value={draft.downloadRoot} onChange={(e) => setDraft((d) => ({ ...d, downloadRoot: e.target.value }))} placeholder={t("settings.downloadPlaceholder")} />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(draft.downloadRoot, (p) => setDraft((d) => ({ ...d, downloadRoot: p })))}>
                  {t("common.browse")}
                </button>
              )}
            </div>
            <div className="row settings-form-actions"><button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>{t("settings.saveBtn")}</button></div>
          </div>
            </section>

            <section className="settings-group" id="settings-library" hidden={section !== "library"} aria-label={t("settings.secLibrary")}>
          <div className="section">
            <h4>{t("settings.rootsSection")}</h4>
            <div className="hint" style={{ marginBottom: "6px" }}>
              {t("settings.rootsHint")}
            </div>
            {roots.map((r) => (
              <div className="row" key={r.id} style={{ gap: "8px", padding: "4px 0", alignItems: "center" }}>
                <span className="mono hint">#{r.id}</span>
                <span className="mono p" title={r.path} style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{shortenPath(r.path, 72)}</span>
                <Badge tone={r.mode === "managed" ? "busy" : "muted"}>{r.mode === "managed" ? t("settings.rootManaged") : t("settings.rootInPlace")}</Badge>
                {r.enabled ? null : <Badge tone="warn">{t("settings.disabled")}</Badge>}
                <button className="btn tiny" disabled={!!busy} onClick={() => props.onOpenScan(r.id)}>{t("settings.scanLibEllipsis")}</button>
                <button className="btn tiny" disabled={!!busy} onClick={() => doDelRoot(r)}>{t("common.remove")}</button>
              </div>
            ))}
            {!roots.length && !loading && <div className="hint">{t("settings.noRoots")}</div>}
            <div className="row" style={{ gap: "6px", marginTop: "8px" }}>
              <input type="text" aria-label={t("settings.rootsSection")} style={{ flex: 1, minWidth: 0 }} value={newRoot} onChange={(e) => setNewRoot(e.target.value)} placeholder={t("settings.rootPlaceholder")} />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(newRoot, setNewRoot)}>{t("common.browse")}</button>
              )}
              <button className="btn" disabled={!!busy} onClick={doAddRoot}>{t("settings.addRootBtn")}</button>
            </div>
          </div>

          <div className="section">
            <div className="row" style={{ gap: "8px", alignItems: "center", marginBottom: "4px" }}>
              <h4 style={{ margin: 0 }}>{t("settings.watchSection")}</h4>
              {activeWatchPaths !== null && watches.length > 0 && (
                <Badge tone={activeWatchPaths.length > 0 ? "ok" : "muted"}>
                  {tc2("settings.watchActiveCount", { count: activeWatchPaths.length })}
                </Badge>
              )}
            </div>
            <div className="hint" style={{ marginBottom: "6px" }}>
              {t("settings.watchHint")}
            </div>
            {watches.map((w) => {
              const normW = w.path.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
              const isActive = activeWatchPaths === null
                ? w.enabled
                : activeWatchPaths.some((ap) => ap.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase() === normW);
              const badgeTone = !w.enabled ? "muted" : isActive ? "ok" : "warn";
              const badgeText = !w.enabled
                ? t("settings.disabled")
                : isActive
                  ? t("settings.watching")
                  : tc2("settings.watchPathUnavailable");
              return (
                <div className="row" key={w.path} style={{ gap: "8px", padding: "4px 0", alignItems: "center" }}>
                  <span className="mono p" title={w.path} style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{shortenPath(w.path, 72)}</span>
                  <Badge tone={badgeTone}>{badgeText}</Badge>
                  <button className="btn tiny" disabled={!!busy} onClick={() => doDelWatch(w.path)}>{t("common.remove")}</button>
                </div>
              );
            })}
            {!watches.length && !loading && <div className="hint">{t("settings.noWatches")}</div>}
            <div className="row" style={{ gap: "6px", marginTop: "8px" }}>
              <input type="text" aria-label={t("settings.watchSection")} style={{ flex: 1, minWidth: 0 }} value={newWatch} onChange={(e) => setNewWatch(e.target.value)} placeholder={t("settings.watchPlaceholder")} />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!busy} onClick={() => void pickFolder(newWatch, setNewWatch)}>{t("common.browse")}</button>
              )}
              <button className="btn" disabled={!!busy} onClick={doAddWatch}>{t("settings.addWatchBtn")}</button>
            </div>
          </div>
            </section>

            <section className="settings-group" id="settings-maintenance" hidden={section !== "maintenance"} aria-label={t("settings.secMaintenance")}>
          <div className="section">
            <h4>{t("settings.stagingSection")}</h4>
            <div className="hint" style={{ marginBottom: "6px" }}>
              {t("settings.stagingHint")}
            </div>
            {stagingErr ? (
              <div className="hint">staging: {stagingErr}</div>
            ) : (
              <div className="hint">
                {t("settings.stagingCurrent")}{staging ? formatBytes(staging.bytes) + " · " + staging.files + (staging.dirs !== null ? " / " + staging.dirs : "") : t("common.loading")}
                <button className="btn tiny" style={{ marginLeft: "6px" }} disabled={!!busy} onClick={loadStaging}>{t("common.refresh")}</button>
              </div>
            )}
            <div className="row" style={{ gap: "6px", marginTop: "8px", alignItems: "center" }}>
              <label className="chk">
                {t("settings.stagingCleanPrefix")}
                <input
                  type="number" min={0} value={olderDays}
                  onChange={(e) => setOlderDays(Math.max(0, Number(e.target.value) || 0))}
                  style={{ width: "64px" }}
                />
                {t("settings.stagingDaysSuffix")}
              </label>
              <button className="btn tiny" disabled={!!busy} onClick={doStagingDryRun}>{t("settings.stagingPreview")}</button>
              <button className="btn tiny danger" disabled={!!busy} onClick={doStagingCleanup}>{t("settings.stagingExecute")}</button>
            </div>
            {dryResult && (
              <div className="hint" data-staging="dry">
                {tc2("settings.stagingDryResult", { files: dryResult.files, bytes: formatBytes(dryResult.bytes), fail: dryResult.failed ? ` (${dryResult.failed})` : "" })}
              </div>
            )}
            {cleanResult && (
              <div className="hint" data-staging="done">
                {tc2("settings.stagingDoneResult", { files: cleanResult.files, bytes: formatBytes(cleanResult.bytes), fail: cleanResult.failed ? ` (${cleanResult.failed})` : "" })}
              </div>
            )}
            <div className="hint" style={{ marginTop: "4px" }}>{t("settings.stagingDryHint")}</div>
          </div>

          <div className="section" data-testid="library-maintenance" aria-label={t("settings.libMaintSection")}>
            <h4>{t("settings.libMaintSection")}</h4>
            <div className="hint">{t("settings.libMaintHint")}</div>
            <div className="row wrap" style={{ gap: "6px", marginTop: "7px" }}>
              <select aria-label={t("settings.libMaintSection")} value={maintenanceScope} onChange={(e) => { setMaintenanceScope(e.target.value as "all" | "uncategorized"); setMaintenanceResult(null); }}>
                <option value="all">{t("settings.libMaintAll")}</option>
                <option value="uncategorized">{t("settings.libMaintUncat")}</option>
              </select>
              <label className="hint">{t("settings.libMaintBatch")}
                <input
                  type="number"
                  min={1}
                  max={5000}
                  value={maintenanceLimit}
                  onChange={(e) => setMaintenanceLimit(e.target.value)}
                  onBlur={() => {
                    const raw = maintenanceLimit.trim();
                    const parsed = raw === "" ? 500 : Number(raw);
                    const clamped = Number.isFinite(parsed) ? Math.max(1, Math.min(5000, Math.round(parsed))) : 500;
                    setMaintenanceLimit(String(clamped));
                  }}
                  style={{ width: "74px", marginLeft: "5px" }}
                />
              </label>
              <button className="btn" disabled={!!busy} onClick={() => doMaintenance(0)}>{t("settings.libMaintStart")}</button>
            </div>
            {maintenanceResult && <div className="hint" role="status" style={{ marginTop: "6px" }}>
              {tc2("settings.maintResultSummary", {
                scanned: maintenanceResult.scanned,
                total: maintenanceResult.totalInScope,
                avatars: maintenanceResult.avatarLinksAdded,
                applied: maintenanceResult.categoryApplied,
                protected: maintenanceResult.protected,
              })}
              {maintenanceResult.nextOffset !== null && <button className="btn tiny" disabled={!!busy} onClick={() => doMaintenance(maintenanceResult.nextOffset!)}>{tc2("settings.maintNextBatch")}</button>}
              {maintenanceResult.errors.length > 0 && <div className="notice">{tc2("settings.maintErrorSummary", { count: maintenanceResult.errors.length, id: maintenanceResult.errors[0]?.itemId ?? "", msg: maintenanceResult.errors[0]?.message ?? "" })}</div>}
            </div>}
          </div>
          <div className="section" data-testid="media-cache-panel" aria-label={t("settings.mediaCacheSection")}>
            <h4>{t("settings.mediaCacheSection")}</h4>
            <div className="hint">{t("settings.mediaCacheHint")}</div>
            {mcUsage?.blockedReason && <div className="err">{tc2("settings.mcBlocked")}</div>}
            {mcUsage && <div className="hint">{tc2("settings.mcUsageLine", {
              bytes: formatBytes(mcUsage.totalBytes),
              files: mcUsage.totalFiles,
              cands: mcUsage.candidates.length,
              ref: mcUsage.protected.referenced,
              recent: mcUsage.protected.recent,
              unknown: mcUsage.protected.unknown,
              sym: mcUsage.protected.symlink,
            })}</div>}
            <div className="row" style={{ gap: "6px", marginTop: "8px" }}>
              <button className="btn" disabled={!!busy} onClick={doMcPreview}>{t("settings.mediaCachePreview")}</button>
              <button className="btn danger" disabled={!!busy || !mcPreview || mcPreview.candidates.length === 0} onClick={doMcCleanup}>{t("settings.stagingExecute")}</button>
              <button className="btn" disabled={!!busy} onClick={doMediaCompact}>{t("settings.mediaCacheCompact")}</button>
            </div>
            {mcPreview && <div className="hint">{tc2("settings.mcPreviewLine", { count: mcPreview.candidates.length, bytes: formatBytes(mcPreview.candidates.reduce((n, c) => n + c.size, 0)) })}</div>}
            {mcResult && <div className="hint">{tc2("settings.mcResultLine", { deleted: mcResult.deleted, bytes: formatBytes(mcResult.bytesFreed), skipped: mcResult.skipped, failed: mcResult.failed })}</div>}
            {compactResult && <div className="hint">{tc2("settings.compactResultLine", {
              done: compactResult.compressed,
              total: compactResult.scanned,
              mb: (compactResult.bytesSaved / (1024 * 1024)).toFixed(2),
              before: formatBytes(compactResult.bytesBefore),
              after: formatBytes(compactResult.bytesAfter),
              dirs: compactResult.emptyDirsRemoved,
            })}</div>}
          </div>
            </section>

            <section className="settings-group" id="settings-unity" hidden={section !== "unity"} aria-label={t("settings.secUnity")}>
          <div className="section">
            <h4>{t("settings.unityConnSection")}</h4>
            <label className="hint" htmlFor="settings-unity-mcp">{t("settings.unityMcpLabel")}</label>
            <input id="settings-unity-mcp" type="text" value={draft.unityMcpUrl} onChange={(e) => setDraft((d) => ({ ...d, unityMcpUrl: e.target.value }))} placeholder={settings?.unityMcpCandidates?.join(" → ") ?? "http://127.0.0.1:8080/mcp"} />
            <label className="chk" style={{ marginTop: "6px" }}>
              <input
                type="checkbox"
                checked={draft.unityMcpAllowRemote}
                onChange={(e) => setDraft((d) => ({ ...d, unityMcpAllowRemote: e.target.checked }))}
              />
              {t("settings.unityAllowRemote")}
            </label>
            <div className="hint" style={{ marginTop: "2px" }}>
              {t("settings.unityAllowRemoteWarn")}
            </div>
            <div className="row settings-form-actions"><button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>{t("settings.saveBtn")}</button></div>
          </div>

          <div className="section" data-testid="unity-install-section" aria-label={t("settings.unityInstallSection")}>
            <h4>{t("settings.unityInstallSection")}</h4>
            <div className="hint">
              {t("settings.unityInstallHint")}
            </div>
            <label className="hint" style={{ display: "block", marginTop: "6px" }}>{t("settings.unityProjectPath")}</label>
            <div className="settings-path-row">
              <input
                data-testid="unity-install-project"
                value={uiProject}
                onChange={(e) => setUiProject(e.target.value)}
                placeholder={t("settings.unityProjectPlaceholder")}
              />
              {canPickFolder && (
                <button type="button" className="btn" disabled={!!uiBusy} onClick={() => void pickFolder(uiProject, setUiProject)}>{t("common.browse")}</button>
              )}
            </div>
            <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
              <button className="btn" data-testid="unity-install-preview" disabled={!!uiBusy} onClick={() => void uiHandlers.preview()}>{t("settings.unityPreview")}</button>
              <button className="btn" data-testid="unity-install-status" disabled={!!uiBusy} onClick={() => void uiHandlers.status()}>{t("settings.unityStatus")}</button>
              <button className="btn" data-testid="unity-install-probe" disabled={!!uiBusy} onClick={() => void uiHandlers.probe()}>{t("settings.unityProbe")}</button>
              <button className="btn tiny" data-testid="unity-install-cancel" disabled={!!uiBusy || !uiPreview} onClick={() => void uiHandlers.cancel()}>{t("settings.unityCancelPreview")}</button>
              <button className="btn tiny danger" data-testid="unity-install-rollback" disabled={!!uiBusy || !uiOperation?.operationId} onClick={() => void uiHandlers.rollback()}>{t("settings.unityRollback")}</button>
            </div>
            {uiError && <div className="notice bad">{uiError}</div>}

            {uiPreview && (
              <div style={{ marginTop: "8px" }}>
                <div className="hint">
                  {tc2("settings.uiPrevProject")}<span className="mono">{uiPreview.project.path}</span> ({uiPreview.project.name} · Unity {uiPreview.project.unityVersion})
                  <br />{tc2("settings.uiPrevTarget")}{uiPreview.package.id}@{uiPreview.package.targetVersion} · {tc2("settings.uiPrevChange")}{installChangeLabel(uiPreview.package.change)}
                  <br />manifest: <span className="mono">{uiPreview.project.manifestPath}</span> (before {uiPreview.project.manifestHash.slice(0, 12)})
                  <br />{tc2("settings.uiPrevBackup")}<span className="mono">{uiPreview.backup.dir}</span> · {tc2("settings.uiPrevExpires")}{uiPreview.expiresAt}
                </div>
                <pre className="mono" style={{ margin: "4px 0", padding: "6px", background: "var(--bg-hi)", borderRadius: "6px", fontSize: "11px", whiteSpace: "pre-wrap" }}>{uiPreview.diff}</pre>
                {uiPreview.prerequisites.length > 0 && (
                  <div className="hint">
                    {tc2("settings.uiPrevPrereq")}{uiPreview.prerequisites.map((p) => p.id + "=" + p.status + (p.detail ? " (" + p.detail + ")" : "")).join(" · ")}
                  </div>
                )}
                {!!uiPreview.dependencyHints?.length && <details className="hint">
                  <summary>{tc2("settings.uiPrevDeps", { count: uiPreview.dependencyHints.length })}</summary>
                  {uiPreview.dependencyHints.map((hint) => <div key={hint.packageId}>
                    <span className="mono">{hint.packageId}</span> · {hint.status} · {hint.detail}
                  </div>)}
                </details>}
                {uiPreview.warnings.length > 0 && (
                  <div className="hint" style={{ color: "var(--warn)" }}>{tc2("settings.uiPrevWarn", { msg: uiPreview.warnings.join("; ") })}</div>
                )}
                {uiPreview.package.change === "replace" && (
                  <label className="chk" style={{ marginTop: "4px" }}>
                    <input type="checkbox" checked={uiReplace} onChange={(e) => setUiReplace(e.target.checked)} />
                    {tc2("settings.uiReplaceConfirm")}
                  </label>
                )}
                <div className="row wrap" style={{ gap: "6px", marginTop: "6px", alignItems: "center" }}>
                  <button
                    className="btn"
                    data-testid="unity-install-apply"
                    disabled={!!uiBusy || !installCanApply(uiPreview, uiReplace)}
                    onClick={() => void uiHandlers.apply()}
                  >{t("settings.unityApply")}</button>
                  <span className="hint">{tc2("settings.uiApplyReq", { json: JSON.stringify(installApplyBody(uiPreview.previewId, uiReplace)) })}</span>
                </div>
                <div className="hint" style={{ marginTop: "2px" }}>
                  {tc2("settings.uiApplyNote")}
                </div>
              </div>
            )}

            {uiStatus && (
              <div className="hint" style={{ marginTop: "6px" }}>
                config={uiStatus.config} · upm={uiStatus.upm} · compile={uiStatus.compile} · bridge={uiStatus.bridge} · tool={uiStatus.tool} · server={uiStatus.server}
                <br />{tc2("settings.uiStatusNote")}
              </div>
            )}

            {uiOperation && (
              <div className="hint" style={{ marginTop: "6px" }}>
                {tc2("settings.uiOpPrefix")}{uiOperation.operationId}: {uiOperation.status} · before {uiOperation.beforeHash.slice(0, 12)} · after {(uiOperation.afterHash ?? "—").slice(0, 12)}
                <br />{tc2("settings.uiOpSteps")}{Object.entries(uiOperation.steps).map(([k, v]) => installStepLabel(k) + "=" + v).join(" · ")}
              </div>
            )}

            {uiProbe && (
              <div className="hint" style={{ marginTop: "6px" }}>
                {tc2("settings.uiProbePrefix")}projectMatch={String(uiProbe.projectMatch)} · compile={uiProbe.compile} · bridge={uiProbe.bridge} · tool={uiProbe.tool} · server={uiProbe.server}
                <br />{uiProbe.editor
                  ? "Editor: " + uiProbe.editor.projectName + " (" + uiProbe.editor.unityVersion + ")"
                  : tc2("settings.uiProbeNoEditor")}
              </div>
            )}
          </div>
            </section>

            <section className="settings-group" id="settings-app" hidden={section !== "app"} aria-label={t("settings.secApp")}>
              {!props.hidden && <DesktopVersion />}
              <div className="section">
                <h4>{t("settings.localDirsSection")}</h4>
                <div className="settings-kv">
                  <span className="hint">{t("settings.listenAddr")}</span>
                  <span className="mono">{serverUrl || "—"}</span>
                  <button type="button" className="btn tiny" disabled={!serverUrl} onClick={() => void doCopyServerUrl(serverUrl)}>
                    {t("settings.copyAddr")}
                  </button>
                </div>
                <div className="row wrap" style={{ gap: "6px", marginTop: "8px" }}>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !baseDataDir} onClick={() => doOpenDirectory(t("settings.openDataDir"), baseDataDir)}>
                    {t("settings.openDataDir")}
                  </button>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !logsDir} onClick={() => doOpenDirectory(t("settings.openLogsDir"), logsDir)}>
                    {t("settings.openLogsDir")}
                  </button>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !backupsDir} onClick={() => doOpenDirectory(t("settings.openBackupsDir"), backupsDir)}>
                    {t("settings.openBackupsDir")}
                  </button>
                  <button type="button" className="btn tiny" disabled={!!busy || !canOpenDir || !downloadsDir} onClick={() => doOpenDirectory(t("settings.openDownloadsDir"), downloadsDir)}>
                    {t("settings.openDownloadsDir")}
                  </button>
                </div>
                {!canOpenDir && <div className="hint" style={{ marginTop: "4px" }}>{t("settings.desktopOpenDirOnly")}</div>}
              </div>
              <div className="section">
                <h4>{t("settings.updateSection")}</h4>
                <div className="hint">{t("settings.dataDirLabel")} <span className="mono">{settings?.dataDir ?? "—"}</span></div>
                <label className="chk" style={{ marginTop: "6px" }}>
                  <input
                    type="checkbox"
                    checked={draft.autoCheckUpdate}
                    onChange={(e) => setDraft((d) => ({ ...d, autoCheckUpdate: e.target.checked }))}
                  />
                  {t("settings.autoUpdateLabel")}
                </label>
                <label className="hint" htmlFor="settings-update-repo" style={{ display: "block", marginTop: "6px" }}>{t("settings.updateRepoLabel")}</label>
                <input id="settings-update-repo" type="text" value={draft.updateRepo} onChange={(e) => setDraft((d) => ({ ...d, updateRepo: e.target.value }))} placeholder="elysia-5201/asset-vault" />
                <label className="hint" htmlFor="settings-update-token">{t("settings.updateTokenLabel", { status: settings?.updateTokenSet ? t("common.configured") : t("settings.notConfigured") })}</label>
                <input id="settings-update-token" type="password" value={draft.updateToken} onChange={(e) => setDraft((d) => ({ ...d, updateToken: e.target.value }))} placeholder={settings?.updateTokenSet ? t("settings.keepUnchanged") : "github_pat_…"} />
                <div className="row settings-form-actions">
                  <button type="button" className="btn" disabled={props.checkingUpdate} onClick={props.onCheckUpdate}>
                    {props.checkingUpdate ? t("settings.checkingUpdate") : t("settings.checkUpdateBtn")}
                  </button>
                  <button type="button" className="btn primary" disabled={!!busy} onClick={doSave}>{t("settings.saveBtn")}</button>
                </div>
              </div>
            </section>
          </div>
        </div>
      </div>
    </div>
  );
}
