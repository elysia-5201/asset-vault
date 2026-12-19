import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import {
  closeSync, copyFileSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync,
  readdirSync, renameSync, unlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { buildDesktopServer, repoRoot, sha256 } from "../apps/desktop/build.mjs";

const index = "apps/web/dist/index.html";
const server = "apps/desktop/build/server.mjs";
const info = "apps/desktop/build/build-info.json";
const assetsDir = "apps/web/dist/assets";
const desktopFiles = [
  "apps/desktop/main.mjs", "apps/desktop/preload.cjs", server, "apps/desktop/build/schema.sql", info,
];
const programFiles = [...desktopFiles, index];
const assetName = /^[a-zA-Z0-9][a-zA-Z0-9_.-]*\.[a-zA-Z0-9]+$/;
const shaPattern = /^[a-f\d]{64}$/;
const backupDir = ".assetvault-code-backups";
const defaultKeepBackups = 5;
const backupName = /^release-[a-zA-Z0-9]{6}$/;

function stat(path) {
  try { return lstatSync(path); } catch (error) {
    if (error.code === "ENOENT") return null;
    throw error;
  }
}

function directory(path) {
  if (!stat(path)?.isDirectory()) throw new Error("Expected a regular directory: " + path);
  return path;
}

function isAsset(path) {
  return path.startsWith(assetsDir + "/") && assetName.test(path.slice(assetsDir.length + 1));
}

function safeFile(root, path) {
  if (!programFiles.includes(path) && !isAsset(path)) throw new Error("Unexpected program path: " + path);
  directory(root);
  const parts = path.split("/");
  let parent = root;
  for (const segment of parts.slice(0, -1)) parent = directory(join(parent, segment));
  const file = join(parent, parts.at(-1));
  const entry = stat(file);
  if (entry && !entry.isFile()) throw new Error("Expected a regular file: " + file);
  return file;
}

function hashAt(root, path) {
  const file = safeFile(root, path);
  return stat(file) ? sha256(file) : null;
}

function loadJson(path) { return JSON.parse(readFileSync(path, "utf8")); }
function writeJson(path, value) { writeFileSync(path, JSON.stringify(value, null, 2) + "\n", { flag: "wx" }); }

function indexAssets(root) {
  const html = readFileSync(safeFile(root, index), "utf8");
  const assets = [...html.matchAll(/(?:src|href)="\/assets\/([^"]+)"/g)].map((match) => assetsDir + "/" + match[1]);
  if (!assets.length || assets.some((path) => !isAsset(path))) throw new Error("Invalid web assets in " + index);
  return [...new Set(assets)];
}

// Treat every ordinary asset file as managed. Vite emits content-addressed
// names, so files absent from the new payload are stale chunks from an older
// release and can be removed safely after they have been recorded for rollback.
function installedAssets(root) {
  return readdirSync(directory(join(root, assetsDir)))
    .filter((name) => assetName.test(name))
    .map((name) => assetsDir + "/" + name);
}

function validateManifest(root, files) {
  if (!files || typeof files !== "object" ||
      [...programFiles, ...indexAssets(root)].some((path) => !files[path])) {
    throw new Error("Incomplete portable desktop manifest");
  }
  for (const [path, hash] of Object.entries(files)) {
    if (typeof hash !== "string" || !shaPattern.test(hash) || hashAt(root, path) !== hash) {
      throw new Error("Payload checksum mismatch: " + path);
    }
  }
  return files;
}

async function stage(out, label) {
  if (label && !/^[A-Za-z0-9][A-Za-z0-9_.-]{0,79}$/.test(label)) throw new Error("Invalid release label");
  mkdirSync(out, { recursive: true });
  const root = mkdtempSync(join(directory(out), "payload-"));
  try {
    const { build } = await import("vite");
    await build({
      configFile: join(repoRoot, "apps/web/vite.config.ts"),
      configLoader: "runner",
      build: { outDir: join(root, "apps/web/dist"), emptyOutDir: true },
    });
    const buildInfo = await buildDesktopServer(join(root, "apps/desktop/build"), label);
    for (const path of desktopFiles.slice(0, 2)) copyFileSync(join(repoRoot, path), safeFile(root, path));
    const assetFiles = readdirSync(directory(join(root, assetsDir))).map((name) => assetsDir + "/" + name);
    const files = Object.fromEntries([...programFiles, ...assetFiles].map((path) => [path, hashAt(root, path)]));
    validateManifest(root, files);
    writeJson(join(root, "portable-manifest.json"), { format: 1, files });
    return { stage: root, build: buildInfo };
  } catch (error) {
    rmSync(root, { recursive: true, force: true });
    throw error;
  }
}

function installedApp(root) {
  directory(root);
  if (!stat(join(root, "AssetVault.exe"))?.isFile()) throw new Error("Select the Windows folder containing AssetVault.exe");
  return directory(join(directory(join(root, "resources")), "app"));
}

function closeCheck() {
  if (process.platform !== "win32") throw new Error("Windows portable updater requires Windows");
  const powershell = join(process.env.SystemRoot ?? "C:/Windows", "System32/WindowsPowerShell/v1.0/powershell.exe");
  const running = execFileSync(powershell, ["-NoProfile", "-NonInteractive", "-Command", "(Get-Process -Name AssetVault -ErrorAction SilentlyContinue).Id"], { encoding: "utf8", windowsHide: true }).trim();
  if (running) throw new Error("Close AssetVault before changing its portable program files");
}

function applyFiles(source, target, files) {
  // Serve the new entry point only once its content-hashed assets are in place.
  const paths = Object.keys(files);
  const order = [
    ...paths.filter((path) => path !== index && files[path] !== null),
    index,
    ...paths.filter((path) => files[path] === null),
  ];
  for (const path of order) {
    const hash = files[path];
    if (hash === undefined || hashAt(target, path) === hash) continue;
    const destination = safeFile(target, path);
    if (hash === null) {
      unlinkSync(destination);
    } else {
      const pending = join(dirname(destination), "." + basename(destination) + "." + randomUUID() + ".pending");
      try {
        copyFileSync(safeFile(source, path), pending);
        if (sha256(pending) !== hash) throw new Error("Copy checksum mismatch: " + path);
        renameSync(pending, destination);
      } finally {
        if (stat(pending)) unlinkSync(pending);
      }
    }
  }
  for (const [path, hash] of Object.entries(files)) {
    if (hashAt(target, path) !== hash) throw new Error("Installed checksum mismatch: " + path);
  }
}

function withUpdateLock(root, fn) {
  closeCheck();
  const lock = join(root, ".assetvault-code-update.lock");
  let fd;
  try {
    fd = openSync(lock, "wx");
  } catch (error) {
    if (error?.code === "EEXIST") {
      let pid = "";
      try { pid = readFileSync(lock, "utf8").trim(); } catch {}
      const owner = pid ? ` (PID ${pid})` : "";
      throw new Error(`Another portable update is already in progress${owner}; if no update is running, remove the stale lock file: ${lock}`);
    }
    throw error;
  }
  try {
    writeFileSync(fd, String(process.pid));
    return fn();
  } finally {
    closeSync(fd);
    unlinkSync(lock);
  }
}

function parseKeepBackups(raw) {
  if (raw === undefined) return defaultKeepBackups;
  if (!/^\d+$/.test(raw) || Number(raw) < 1) throw new Error("--keep-backups must be a positive integer");
  return Number(raw);
}

function pruneBackups(root, keep = defaultKeepBackups) {
  installedApp(root);
  const backups = join(root, backupDir);
  if (!stat(backups)?.isDirectory()) return { kept: [], removed: [] };
  const entries = readdirSync(backups)
    .filter((name) => backupName.test(name))
    .map((name) => {
      const full = join(backups, name);
      const infoStat = stat(full);
      if (!infoStat?.isDirectory()) return null;
      let receipt;
      try {
        receipt = loadJson(join(full, "receipt.json"));
      } catch {
        return null;
      }
      if (!receipt || typeof receipt !== "object" || receipt.format !== 1) return null;
      const parsed = Date.parse(receipt.createdAt ?? "");
      const ts = Number.isFinite(parsed) ? parsed : infoStat.mtimeMs;
      return { name, full, ts };
    })
    .filter(Boolean)
    .sort((a, b) => b.ts - a.ts || b.name.localeCompare(a.name));
  const kept = entries.slice(0, keep);
  const removed = entries.slice(keep);
  for (const item of removed) rmSync(item.full, { recursive: true, force: true, maxRetries: 3 });
  return { kept: kept.map((x) => x.name), removed: removed.map((x) => x.name) };
}

function apply(root, payload, expectedServer, keepBackups = defaultKeepBackups) {
  const target = installedApp(root);
  const manifest = loadJson(join(payload, "portable-manifest.json"));
  if (manifest.format !== 1) throw new Error("Unknown portable payload format");
  const after = validateManifest(payload, manifest.files);
  return withUpdateLock(root, () => {
    if (!shaPattern.test(expectedServer ?? "") || hashAt(target, server) !== expectedServer) {
      throw new Error("Installed server does not match --expect-server from inspect");
    }
    const web = installedAssets(target);
    const paths = [...new Set([...Object.keys(after), ...web])];
    const before = Object.fromEntries(paths.map((path) => [path, hashAt(target, path)]));
    if ([...programFiles, ...web].some((path) => !before[path])) throw new Error("Installed program is incomplete");
    const backups = join(root, backupDir);
    mkdirSync(backups, { recursive: true });
    const desired = Object.fromEntries(paths.map((path) => [path, after[path] ?? null]));
    Object.assign(desired, after);
    const backup = mkdtempSync(join(directory(backups), "release-"));
    try {
      for (const [path, hash] of Object.entries(before)) {
        if (hash === null) continue;
        const destination = join(backup, path);
        mkdirSync(dirname(destination), { recursive: true });
        copyFileSync(safeFile(target, path), destination);
        if (sha256(destination) !== hash) throw new Error("Backup checksum mismatch: " + path);
      }
      writeJson(join(backup, "receipt.json"), { format: 1, createdAt: new Date().toISOString(), before, after: desired });
    } catch (error) {
      rmSync(backup, { recursive: true, force: true });
      throw error;
    }
    closeCheck();
    try {
      applyFiles(payload, target, desired);
    } catch (error) {
      console.error("Update receipt: " + backup);
      applyFiles(backup, target, before);
      throw error;
    }
    const pruned = pruneBackups(root, keepBackups).removed;
    return { backup, serverSha256: after[server], pruned };
  });
}

async function update(root, expectedServer, label, keepBackups = defaultKeepBackups) {
  const target = installedApp(root);
  closeCheck();
  if (!shaPattern.test(expectedServer ?? "") || hashAt(target, server) !== expectedServer) {
    throw new Error("Installed server does not match --expect-server from inspect");
  }
  const work = mkdtempSync(join(tmpdir(), "assetvault-portable-update-"));
  try {
    const built = await stage(work, label);
    return { ...apply(root, built.stage, expectedServer, keepBackups), build: built.build };
  } finally {
    rmSync(work, { recursive: true, force: true, maxRetries: 3 });
  }
}

function revert(root, id) {
  if (!backupName.test(id)) throw new Error("Provide the backup folder name from apply");
  const target = installedApp(root);
  const backup = directory(join(directory(join(root, backupDir)), id));
  const receipt = loadJson(join(backup, "receipt.json"));
  if (receipt.format !== 1 || !receipt.before || !receipt.after) throw new Error("Unknown update receipt format");
  return withUpdateLock(root, () => {
    const { before, after } = receipt;
    const required = [...programFiles, ...indexAssets(backup)];
    if (required.some((path) => !shaPattern.test(before[path] ?? "") || !(path in after) && !isAsset(path))) {
      throw new Error("Incomplete update receipt");
    }
    for (const [path, hash] of Object.entries(before)) {
      if (hashAt(backup, path) !== hash) throw new Error("Backup checksum mismatch: " + path);
      const installed = hashAt(target, path);
      if (installed !== hash && installed !== after[path]) throw new Error("Installed file changed since this update: " + path);
    }
    if (Object.keys(after).some((path) => !(path in before))) throw new Error("Incomplete update receipt");
    closeCheck();
    applyFiles(backup, target, before);
    return { backup, serverSha256: before[server] };
  });
}

const { positionals, values } = parseArgs({
  allowPositionals: true,
  options: { label: { type: "string" }, "expect-server": { type: "string" }, "keep-backups": { type: "string" } },
});
const [command, first, second] = positionals;
const keepBackups = parseKeepBackups(values["keep-backups"]);
let result;
if (command === "stage" && first && !second) result = await stage(resolve(first), values.label);
else if (command === "inspect" && first && !second) {
  const app = installedApp(resolve(first));
  result = { serverSha256: hashAt(app, server), build: loadJson(safeFile(app, info)) };
} else if (command === "apply" && first && second) result = apply(resolve(first), resolve(second), values["expect-server"], keepBackups);
else if (command === "update" && first && !second) result = await update(resolve(first), values["expect-server"], values.label, keepBackups);
else if (command === "revert" && first && second) result = revert(resolve(first), second);
else if (command === "prune-backups" && first && !second) result = pruneBackups(resolve(first), keepBackups);
else throw new Error("Usage: portable-desktop.mjs stage OUT [--label NAME] | inspect INSTALL | apply INSTALL PAYLOAD --expect-server SHA256 [--keep-backups N] | update INSTALL --expect-server SHA256 [--label NAME] [--keep-backups N] | revert INSTALL BACKUP_NAME | prune-backups INSTALL [--keep-backups N]");
console.log(JSON.stringify(result, null, 2));
