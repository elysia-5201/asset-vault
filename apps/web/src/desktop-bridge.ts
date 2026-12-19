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
  };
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
  const add = async () => {
    const u1 = await tauri.event!.listen("tauri://drag-enter", () => {
      if (!opts.isBlocked()) opts.onHot(true);
    });
    const u2 = await tauri.event!.listen("tauri://drag-leave", () => {
      opts.onHot(false);
    });
    const u3 = await tauri.event!.listen<{ paths?: string[] }>("tauri://drag-drop", (ev) => {
      opts.onHot(false);
      if (opts.isBlocked()) return;
      const paths = Array.isArray(ev.payload?.paths) ? ev.payload.paths.filter((p) => typeof p === "string" && p.trim()) : [];
      if (paths.length) opts.onPaths(paths);
    });
    if (disposed) {
      u1(); u2(); u3();
    } else {
      unsubs.push(u1, u2, u3);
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
