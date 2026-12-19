// AssetVault 桌面壳（Electron 主进程）。
// 顺序很重要：①单实例锁（第二实例只转交 URL 后立刻退出，绝不再起服务/DB）②起 HTTP 服务 ③等 GUI ready 再建窗口。
import { app, BrowserWindow, Menu, Notification, dialog, ipcMain, nativeImage, shell } from "electron";
import { join, dirname, isAbsolute } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { existsSync, mkdirSync, appendFileSync, renameSync, statSync } from "node:fs";
import { writeFile } from "node:fs/promises";

const PROTOCOL = "booth-library-manager";
const SERVER_ONLY = process.argv.includes("--server-only");
const BOOT_SPLASH_URL = "data:text/html;charset=utf-8," + encodeURIComponent(
  "<!doctype html><meta charset=\"utf-8\"><title>AssetVault</title>"
  + "<style>html,body{margin:0;height:100%;background:#121728;background-image:linear-gradient(108deg,rgba(94,158,255,.14) 0%,rgba(122,136,255,.11) 46%,rgba(177,138,255,.16) 100%);color:#eef3fc;font:13.5px/1.6 'Segoe UI Variable',system-ui,-apple-system,sans-serif;display:grid;place-items:center}"
  + ".card{text-align:center;padding:28px 34px;border-radius:16px;background:rgba(20,26,44,.78);border:1px solid rgba(186,206,255,.14);box-shadow:0 24px 68px rgba(4,7,18,.6)}"
  + ".logo{width:46px;height:46px;margin:0 auto 14px;border-radius:13px;background:linear-gradient(135deg,#5e9eff,#8c7aff);display:grid;place-items:center;box-shadow:0 8px 24px rgba(94,158,255,.35);animation:p 1.8s ease-in-out infinite}"
  + "@keyframes p{0%,100%{transform:scale(1);opacity:1}50%{transform:scale(1.04);opacity:.9}}"
  + ".title{font-weight:700;font-size:15px;letter-spacing:-.01em}.sub{color:#76859b;font-size:12px;margin-top:5px}</style>"
  + "<div class=\"card\"><div class=\"logo\"><svg width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"#fff\" stroke-width=\"2.1\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M12 2 3 7l9 5 9-5-9-5Z\"/><path d=\"m3 12 9 5 9-5\"/><path d=\"m3 17 9 5 9-5\"/></svg></div>"
  + "<div class=\"title\">AssetVault</div><div class=\"sub\">正在启动本地素材库服务…</div></div>",
);
const here = dirname(fileURLToPath(import.meta.url));
const isPackaged = app.isPackaged;

function pickDataDir() {
  if (process.env.ASSETVAULT_DATA) return process.env.ASSETVAULT_DATA;
  if (process.platform !== "win32") return join(app.getPath("userData"), "data");
  const exeDir = dirname(app.getPath("exe"));
  for (const c of [join(exeDir, "data"), join(exeDir, "..", "..", "data")]) { try { if (existsSync(c)) return c; } catch { /* ignore */ } }
  const portable = join(exeDir, "data");
  try { mkdirSync(portable, { recursive: true }); return portable; } catch { return join(app.getPath("userData"), "data"); }
}

const dataDir = pickDataDir();
const logsDir = join(process.platform === "win32" ? dirname(app.getPath("exe")) : app.getPath("userData"), "logs");
try { mkdirSync(logsDir, { recursive: true }); } catch { /* ignore */ }
const MAX_LOG_BYTES = 2 * 1024 * 1024;
function logLine(s) {
  const line = "[" + new Date().toISOString() + "] " + s;
  try {
    const logPath = join(logsDir, "desktop.log");
    try {
      if (statSync(logPath).size > MAX_LOG_BYTES) renameSync(logPath, join(logsDir, "desktop.log.1"));
    } catch { /* ignore */ }
    appendFileSync(logPath, line + "\n");
  } catch { /* ignore */ }
  if (process.env.ASSETVAULT_VERBOSE) console.log(line);
}

function redactProtocolUrl(raw) {
  const s = String(raw ?? "");
  const qIdx = s.indexOf("?");
  const hIdx = s.indexOf("#");
  const cut = qIdx === -1 ? hIdx : (hIdx === -1 ? qIdx : Math.min(qIdx, hIdx));
  return cut === -1 ? s : s.slice(0, cut) + "?[redacted]";
}

function redactArgv(argv) {
  return (argv || []).map((a) => {
    const s = String(a);
    const unquoted = s.replace(/^"+|"+$/g, "").trim();
    return unquoted.toLowerCase().startsWith(PROTOCOL + "://") ? redactProtocolUrl(unquoted) : s;
  });
}

/** 从命令行参数里挑出协议 URL（Windows 部分调用路径会带外围引号，先剥掉）。 */
function protocolUrlFromArgv(argv) {
  return (argv || []).map((a) => String(a).replace(/^"+|"+$/g, "").trim())
    .find((a) => a.toLowerCase().startsWith(PROTOCOL + "://")) ?? null;
}

// ① 单实例锁必须在起服务之前：第二实例只负责让系统把 URL 转发给已运行实例
const isFirstInstance = SERVER_ONLY ? true : app.requestSingleInstanceLock();
logLine("booting; packaged=" + isPackaged + " serverOnly=" + SERVER_ONLY + " firstInstance=" + isFirstInstance + " data=" + dataDir + " argv=" + JSON.stringify(redactArgv(process.argv.slice(1))));
if (!isFirstInstance) {
  logLine("second instance: handing off and exiting (no server, no db)");
  app.quit();
} else {
  if (isPackaged && !SERVER_ONLY) {
    try {
      if (process.defaultApp && process.argv.length >= 2) app.setAsDefaultProtocolClient(PROTOCOL, process.execPath, [here]);
      else app.setAsDefaultProtocolClient(PROTOCOL);
      logLine("protocol registered: " + PROTOCOL);
    } catch (e) { logLine("protocol registration failed: " + String((e && e.message) || e)); }
  }

  let win = null;
  let handle = null;
  const pendingUrls = [];
  let shuttingDown = false;
  let nativeDragActive = false;
  const dragIcon = nativeImage.createFromDataURL(
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABQAAAAUCAYAAACNiR0NAAAACXBIWXMAAAPoAAAD6AG1e1JrAAAAMUlEQVQ4jWNgGHLg7rv//0nBDKMGYoARHoampRux4sHjwrujXr476MLw7qA0kGGwAQDPJMWrevE5NQAAAABJRU5ErkJggg==",
  );

  async function startServer() {
    const mod = await import(pathToFileURL(join(here, "build", "server.mjs")).href);
    const appRoot = app.getAppPath();
    let lastErr = null;
    for (const port of [7317, 7318, 7319, 7320, 7321]) {
      try {
        const h = await mod.startAssetVault({
          port, host: "127.0.0.1", dataDir, version: app.getVersion(), onLog: logLine, logsDir,
          webDistDir: join(appRoot, "apps", "web", "dist"),
          seedFile: join(appRoot, "config", "avatars.seed.json"),
          schemaFile: join(here, "build", "schema.sql"),
        });
        return {
          ...h,
          archiveDrag: SERVER_ONLY ? null : mod.createArchiveDragStaging((id) => h.repo.getAsset(id)),
          archiveExtract: SERVER_ONLY ? null : mod.createArchiveTempExtractor((id) => h.repo.getAsset(id)),
        };
      } catch (e) { lastErr = e; logLine("port " + port + " failed: " + String((e && e.message) || e)); }
    }
    throw lastErr ?? new Error("no free port");
  }

  function isAppFrame(event) {
    const frame = event.senderFrame;
    if (!win || !handle || !frame || event.sender !== win.webContents || frame !== win.webContents.mainFrame) return false;
    try { return new URL(frame.url).origin === handle.url; } catch { return false; }
  }

  if (!SERVER_ONLY) {
    ipcMain.handle("library-file:reveal", (event, assetId) => {
      if (!isAppFrame(event) || !Number.isSafeInteger(assetId) || assetId <= 0) return false;
      const asset = handle.repo.getAsset(assetId);
      if (!asset || asset.status !== "present" || !isAbsolute(asset.path) || !existsSync(asset.path)) return false;
      shell.showItemInFolder(asset.path);
      return true;
    });
    ipcMain.handle("missing-asset:choose-file", async (event) => {
      if (!isAppFrame(event)) return null;
      const result = await dialog.showOpenDialog(win, {
        title: "选择丢失文件的新位置",
        properties: ["openFile"],
      });
      return result.canceled ? null : result.filePaths[0] ?? null;
    });
    ipcMain.handle("import-folder:choose", async (event, defaultPath) => {
      if (!isAppFrame(event)) return null;
      const result = await dialog.showOpenDialog(win, {
        title: "选择导入位置",
        defaultPath: typeof defaultPath === "string" && isAbsolute(defaultPath) ? defaultPath : undefined,
        properties: ["openDirectory"],
      });
      return result.canceled ? null : result.filePaths[0] ?? null;
    });
    ipcMain.handle("local-files:choose", async (event, options) => {
      if (!isAppFrame(event)) return [];
      const isImages = options?.kind === "images";
      const result = await dialog.showOpenDialog(win, {
        title: isImages ? "选择本地图片" : "选择本地文件",
        properties: isImages ? ["openFile", "multiSelections"] : ["openFile"],
        filters: isImages
          ? [{ name: "图片文件", extensions: ["png", "jpg", "jpeg", "webp", "gif", "bmp", "avif"] }, { name: "所有文件", extensions: ["*"] }]
          : undefined,
      });
      return result.canceled ? [] : result.filePaths;
    });
    ipcMain.handle("catalog:export", async (event, format, includeLocalPaths) => {
      if (!isAppFrame(event) || (format !== "json" && format !== "csv") || typeof includeLocalPaths !== "boolean") {
        throw new Error("无效的目录导出请求");
      }
      const date = new Date().toISOString().slice(0, 10);
      const result = await dialog.showSaveDialog(win, {
        title: "导出素材目录",
        defaultPath: join(app.getPath("downloads"), `assetvault-catalog-${date}.${format}`),
        filters: [{ name: format.toUpperCase(), extensions: [format] }],
      });
      if (result.canceled || !result.filePath) return false;
      const url = new URL("/api/export/catalog", handle.url);
      url.search = new URLSearchParams({ format, includeLocalPaths: includeLocalPaths ? "1" : "0" }).toString();
      const response = await fetch(url);
      if (!response.ok) throw new Error(`目录导出失败（HTTP ${response.status}）`);
      await writeFile(result.filePath, Buffer.from(await response.arrayBuffer()));
      return true;
    });
    ipcMain.handle("archive-extract:open", async (event, req) => {
      if (!isAppFrame(event)) return { ok: false, error: "此页面不能解压打开包内目录" };
      try {
        const res = await handle.archiveExtract.extract(req);
        const openErr = await shell.openPath(res.dir);
        if (openErr) return { ok: false, error: "已解压但无法打开资源管理器：" + openErr, dir: res.dir };
        return { ok: true, ...res };
      } catch (error) {
        return { ok: false, error: error instanceof Error ? error.message : "解压失败" };
      }
    });
    ipcMain.handle("archive-drag:prepare", async (event, entry) => {
      if (!isAppFrame(event)) return { error: "此页面不能拖出包内文件" };
      try {
        return { token: await handle.archiveDrag.prepare(entry) };
      } catch (error) {
        return { error: error instanceof Error ? error.message : "无法准备包内文件" };
      }
    });
    ipcMain.handle("archive-drag:start", (event, token) => {
      if (!isAppFrame(event)) return { ok: false, error: "此页面不能拖出包内文件" };
      if (nativeDragActive) return { ok: false, error: "已有一个文件正在拖动" };
      const file = handle.archiveDrag.fileForToken(token);
      if (!file) return { ok: false, retry: true, error: "文件需要重新准备" };
      nativeDragActive = true;
      try {
        event.sender.startDrag({ file, icon: dragIcon });
        return { ok: true };
      } catch {
        return { ok: false, error: "系统未能启动文件拖动" };
      } finally { nativeDragActive = false; }
    });
  }

  function createWindow(url) {
    if (shuttingDown) return;
    win = new BrowserWindow({
      width: 1560, height: 980, minWidth: 1100, minHeight: 700, backgroundColor: "#14192b",
      title: "AssetVault 资源库", webPreferences: { contextIsolation: true, nodeIntegration: false, preload: join(here, "preload.cjs") },
    });
    win.loadURL(url);
    win.on("closed", () => { win = null; });
    win.webContents.on("will-navigate", (event, targetUrl) => {
      if (targetUrl === BOOT_SPLASH_URL) return;
      try {
        if (handle && new URL(targetUrl).origin === new URL(handle.url).origin) return;
      } catch { /* deny invalid URL */ }
      event.preventDefault();
      logLine("blocked navigation to unexpected origin");
    });
    win.webContents.setWindowOpenHandler(({ url: u }) => {
      try {
        const parsed = new URL(u);
        if (parsed.protocol === "https:" || parsed.protocol === "http:") {
          shell.openExternal(u).catch((e) => logLine("openExternal failed: " + String((e && e.message) || e)));
        }
      } catch { /* ignore invalid URL */ }
      return { action: "deny" };
    });
    logLine("window created");
  }

  function buildMenu() {
    try {
      Menu.setApplicationMenu(Menu.buildFromTemplate([
        { label: "文件", submenu: [
          { label: "打开数据目录", click: () => void shell.openPath(dataDir) },
          { label: "打开下载目录", click: async () => { try { const r = await fetch(handle.url + "/api/settings"); const s = await r.json(); void shell.openPath(s.downloadRoot); } catch { /* ignore */ } } },
          { type: "separator" }, { role: "reload" }, { role: "toggleDevTools" }, { type: "separator" }, { role: "quit", label: "退出" },
        ] },
        { label: "帮助", submenu: [{ label: "关于", click: () => void dialog.showMessageBox({ message: "AssetVault", detail: "数据目录: " + dataDir + "\n服务: " + (handle ? handle.url : "-") }) }] },
      ]));
    } catch { /* ignore */ }
  }

  function notify(title, body) { try { new Notification({ title, body }).show(); } catch { /* ignore */ } logLine("notify: " + title + " | " + body); }

  async function handleProtocolImport(rawUrl) {
    if (!handle) { pendingUrls.push(rawUrl); return; }
    logLine("protocol import: " + redactProtocolUrl(rawUrl).slice(0, 140));
    try {
      const res = await fetch(handle.url + "/api/import/download", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ protocolUrl: rawUrl }) });
      const json = await res.json();
      if (!res.ok) { notify("导入失败", (json.error && json.error.message) || ("HTTP " + res.status)); return; }
      notify("已下载并入库", json.fileName + " (" + Math.round(json.bytes / 1048576) + " MB)");
      if (win) win.webContents.reload();
    } catch (e) { notify("导入失败", String((e && e.message) || e)); }
  }

  if (!SERVER_ONLY) {
    app.on("second-instance", (_e, argv) => {
      logLine("second-instance argv=" + JSON.stringify(redactArgv(argv)));
      const url = protocolUrlFromArgv(argv);
      if (win) { if (win.isMinimized()) win.restore(); win.focus(); }
      if (url) void handleProtocolImport(url);
    });
    app.on("open-url", (e, url) => { e.preventDefault(); void handleProtocolImport(url); });
  }

  // ② 先起服务（不依赖 GUI）
  const serverPromise = startServer();
  serverPromise.then((h) => {
    handle = h;
    logLine("server up: " + h.url);
    const queued = pendingUrls.splice(0);
    const bootUrl = protocolUrlFromArgv(process.argv);
    if (bootUrl && !queued.includes(bootUrl)) queued.unshift(bootUrl);
    for (const u of queued) void handleProtocolImport(u);
  }).catch((e) => { logLine("server startup failed: " + String((e && e.stack) || e)); if (!SERVER_ONLY) dialog.showErrorBox("AssetVault 启动失败", String((e && e.message) || e)); app.quit(); });

  // ③ 等 GUI ready 立即显示启动窗口，待本地服务就绪后自动切入主界面（避免冷启动长时间无反馈）
  if (!SERVER_ONLY) {
    const readyTimeout = setTimeout(() => logLine("WARN: app ready not reached in 20s (window not shown yet; server keeps running)"), 20000);
    app.whenReady().then(() => {
      clearTimeout(readyTimeout);
      logLine("app ready");
      if (!win) {
        try { createWindow(handle ? handle.url : BOOT_SPLASH_URL); } catch (e) { logLine("window failed: " + String((e && e.message) || e)); }
      }
      serverPromise.then(() => {
        if (shuttingDown) return;
        try {
          if (!win) createWindow(handle.url);
          else if (win.webContents.getURL() !== handle.url) void win.loadURL(handle.url);
          buildMenu();
        } catch (e) { logLine("window failed: " + String((e && e.message) || e)); }
      }).catch((e) => logLine("window server wait failed: " + String((e && e.message) || e)));
    }).catch((e) => logLine("whenReady rejected: " + String((e && e.stack) || e)));
  }

  app.on("window-all-closed", () => { void shutdown(); });
  app.on("before-quit", (event) => {
    if (shuttingDown) return;
    event.preventDefault();
    void shutdown();
  });
  async function shutdown() {
    if (shuttingDown) return; shuttingDown = true;
    try {
      const h = await serverPromise;
      try {
        await Promise.allSettled([
          h.archiveDrag?.dispose?.(),
          h.archiveExtract?.dispose?.(),
        ]);
      } finally { await h.close(); }
    } catch { /* ignore */ }
    app.quit();
  }
}
