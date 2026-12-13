// The sandboxed renderer can resolve dropped files or request a staged archive entry.
const { contextBridge, ipcRenderer, webUtils } = require("electron");

contextBridge.exposeInMainWorld("assetVaultDesktop", {
  getPathForFile: (f) => {
    try {
      const p = webUtils.getPathForFile(f);
      return typeof p === "string" && p !== "" ? p : null;
    } catch {
      return null;
    }
  },
  prepareArchiveDrag: (entry) => ipcRenderer.invoke("archive-drag:prepare", entry),
  startArchiveDrag: (token) => ipcRenderer.invoke("archive-drag:start", token),
  extractArchiveAndOpen: (req) => ipcRenderer.invoke("archive-extract:open", req),
  chooseImportFolder: (defaultPath) => ipcRenderer.invoke("import-folder:choose", defaultPath),
  chooseMissingAssetFile: () => ipcRenderer.invoke("missing-asset:choose-file"),
  chooseLocalFiles: (options) => ipcRenderer.invoke("local-files:choose", options),
  revealLibraryFile: (assetId) => ipcRenderer.invoke("library-file:reveal", assetId),
  exportCatalog: (format, includeLocalPaths) => ipcRenderer.invoke("catalog:export", format, includeLocalPaths),
});
