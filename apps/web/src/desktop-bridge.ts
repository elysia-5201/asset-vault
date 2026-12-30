/**
 * Tauri 2 desktop bridge adapter.
 * When running inside Tauri 2 (withGlobalTauri: true), populates `window.assetVaultDesktop`
 * with the same contract as Electron's `preload.cjs`, plus optional Tauri desktop prefs methods.
 */

import type { DesktopPrefs } from "./file-intake";

type TauriGlobal = {
  core?: { invoke: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T> };
  event?: {
    listen: <T = unknown>(
      event: string,
      handler: (ev: { payload: T }) => void,
    ) => Promise<() => void>;
  };
};

function getTauri(): TauriGlobal | null {
  if (typeof window === "undefined") return null;
  const g = (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__;
  return g && typeof g.core?.invoke === "function" ? g : null;
}

export function isTauriRuntime(): boolean {
  return getTauri() !== null;
}

export function installTauriDesktopBridge(): void {
  if (typeof window === "undefined") return;
  if (window.assetVaultDesktop) return;
  const tauri = getTauri();
  if (!tauri?.core?.invoke) return;
  const invoke = tauri.core.invoke;

  window.assetVaultDesktop = {
    // WebView2 delivers dropped file paths asynchronously via Tauri's `tauri://drag-drop` event
    // handled in GlobalDrop; DOM File objects do not carry raw OS paths.
    getPathForFile: () => null,
    chooseImportFolder: (defaultPath?: string) =>
      invoke<string | null>("choose_import_folder", { defaultPath: defaultPath ?? null }),
    chooseMissingAssetFile: () => invoke<string | null>("choose_missing_asset_file"),
    chooseLocalFiles: (options?: { kind?: "images" | "any" }) =>
      invoke<string[]>("choose_local_files", { options: options ?? null }),
    revealLibraryFile: (assetId: number) =>
      invoke<boolean>("reveal_library_file", { assetId }),
    exportCatalog: (format: "json" | "csv", includeLocalPaths: boolean) =>
      invoke<boolean>("export_catalog", { format, includeLocalPaths }),
    prepareArchiveDrag: (entry) =>
      invoke<{ token: string } | { error: string }>("prepare_archive_drag", { entry }),
    startArchiveDrag: (token: string) =>
      invoke<{ ok: true } | { ok: false; error: string; retry?: boolean }>("start_archive_drag", { token }),
    extractArchiveAndOpen: (req) =>
      invoke("extract_archive_and_open", { req }),
    getDesktopPrefs: () => invoke<DesktopPrefs>("get_desktop_prefs"),
    setAutostart: (enabled: boolean, startMinimized: boolean) =>
      invoke<{ ok: boolean; autostart: boolean }>("set_autostart", { enabled, startMinimized }),
    registerProtocol: () => invoke<{ ok: boolean; exe: string }>("register_protocol"),
    openDirectory: (path: string) => invoke<boolean>("open_directory", { path }),
    setAlwaysOnTop: (enabled: boolean) => invoke<boolean>("set_always_on_top", { enabled }),
    setTrayLocale: (locale: string) => invoke<boolean>("set_tray_locale", { locale }),
    installAppUpdate: (downloadUrl: string, assetName?: string | null) =>
      invoke<{ ok: boolean; restarting?: boolean }>("install_app_update", {
        downloadUrl,
        assetName: assetName ?? null,
      }),
  };

  // Intercept external http(s) link clicks (e.g., BOOTH links, Release links, description links)
  // so they always open in the user's default system browser instead of being blocked by WebView2.
  document.addEventListener("click", (event) => {
    if (event.defaultPrevented || event.button !== 0) return;
    const target = event.target instanceof Element ? event.target.closest("a[href]") : null;
    if (!(target instanceof HTMLAnchorElement)) return;
    const rawHref = target.getAttribute("href")?.trim() ?? "";
    if (!rawHref || rawHref.startsWith("#")) return;
    let parsed: URL;
    try {
      parsed = new URL(target.href, window.location.href);
    } catch {
      return;
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return;
    const isExternal = parsed.origin !== window.location.origin;
    if (!isExternal && target.target !== "_blank") return;
    event.preventDefault();
    void invoke<boolean>("open_external_url", { url: parsed.href }).catch(() => {
      window.open(parsed.href, "_blank", "noopener,noreferrer");
    });
  });
}

export function subscribeTauriFileDrop(opts: {
  isBlocked: () => boolean;
  onHot: (hot: boolean) => void;
  onPaths: (paths: string[]) => void;
}): () => void {
  const tauri = getTauri();
  if (!tauri?.event?.listen) return () => {};
  let disposed = false;
  const unsubs: Array<() => void> = [];
  const register = (unsub: () => void) => {
    if (disposed) {
      try { unsub(); } catch { /* ignore */ }
    } else {
      unsubs.push(unsub);
    }
  };
  const add = async () => {
    try {
      register(await tauri.event!.listen("tauri://drag-enter", () => {
        if (!opts.isBlocked()) opts.onHot(true);
      }));
      register(await tauri.event!.listen("tauri://drag-leave", () => {
        opts.onHot(false);
      }));
      register(await tauri.event!.listen<{ paths?: string[] }>("tauri://drag-drop", (ev) => {
        opts.onHot(false);
        if (opts.isBlocked()) return;
        const paths = Array.isArray(ev.payload?.paths) ? ev.payload.paths.filter((p) => typeof p === "string" && p.trim()) : [];
        if (paths.length) opts.onPaths(paths);
      }));
    } catch {
      /* ignore partial listener setup failure; earlier listeners remain tracked in unsubs */
    }
  };
  void add();
  return () => {
    disposed = true;
    for (const u of unsubs) {
      try { u(); } catch { /* ignore */ }
    }
  };
}

export function subscribeTauriTrayAction(
  onAction: (action: "modding" | "scan") => void,
): () => void {
  const tauri = getTauri();
  if (!tauri?.event?.listen) return () => {};
  let disposed = false;
  let unsub: (() => void) | null = null;
  void tauri.event.listen<string>("av:tray-action", (ev) => {
    if (ev.payload === "modding" || ev.payload === "scan") {
      onAction(ev.payload);
    }
  }).then((u) => {
    if (disposed) u();
    else unsub = u;
  });
  return () => {
    disposed = true;
    try { unsub?.(); } catch { /* ignore */ }
  };
}
