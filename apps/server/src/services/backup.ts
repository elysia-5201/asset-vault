import Database from "better-sqlite3";
import { createHash, randomUUID } from "node:crypto";
import { createReadStream, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { cp, copyFile } from "node:fs/promises";
import { basename, join } from "node:path";
import { SCHEMA_VERSION } from "../db/migrate";
import { withMediaRootLock } from "./media";

const BACKUP_DIR = "backups";
const MANIFEST = "assetvault-backup.json";
const SUMMARY = "assetvault-backup-summary.json";
const JOURNAL = "restore-transaction.json";
const DB_FILES = ["vault.db-wal", "vault.db-shm", "vault.db-journal", "vault.db"] as const;
type FileHash = { path: string; bytes: number; sha256: string };
type Manifest = { format: 1; id: string; createdAt: string; database: string; databaseBytes: number; databaseSha256: string; mediaFiles: number; mediaBytes: number; media: FileHash[] };
type Component = { state: "pending" | "backing-up" | "old-moved" | "installed"; incoming: boolean };
type Journal = { format: 1; id: string; createdAt: string; stageName: string; retainedName: string; stageReady: boolean; components: Record<string, Component> };
const sha = (p: string) => new Promise<string>((resolve, reject) => {
  const hash = createHash("sha256"), stream = createReadStream(p);
  stream.on("data", chunk => hash.update(chunk)); stream.on("error", reject);
  stream.on("end", () => resolve(hash.digest("hex")));
});
function safeId(id: unknown): string { if (typeof id !== "string" || !/^[a-f0-9-]{36}$/.test(id)) throw new Error("invalid backup id"); return id; }
function ensureDirectory(p: string) {
  if (existsSync(p)) { if (!lstatSync(p).isDirectory() || lstatSync(p).isSymbolicLink()) throw new Error("Expected a regular directory: " + p); }
  else mkdirSync(p, { recursive: true });
}
function backupPath(dataDir: string, id: string) { return join(dataDir, BACKUP_DIR, safeId(id)); }
async function mediaInventory(root: string): Promise<FileHash[]> {
  const out: FileHash[] = [];
  const walk = async (dir: string, rel: string): Promise<void> => {
    if (!existsSync(dir)) return;
    const st = lstatSync(dir);
    if (st.isSymbolicLink() || !st.isDirectory()) throw new Error("Backup media contains a link or non-directory");
    for (const ent of readdirSync(dir, { withFileTypes: true })) {
      const abs = join(dir, ent.name), path = rel ? `${rel}/${ent.name}` : ent.name;
      if (ent.isSymbolicLink()) throw new Error("Backup media contains a symbolic link");
      if (ent.isDirectory()) await walk(abs, path);
      else if (ent.isFile()) out.push({ path, bytes: statSync(abs).size, sha256: await sha(abs) });
      else throw new Error("Backup media contains an unsupported file");
    }
  };
  await walk(root, "");
  return out.sort((a, b) => a.path.localeCompare(b.path));
}
function checkDb(path: string) {
  for (const suffix of ["-wal", "-shm", "-journal"]) {
    if (existsSync(path + suffix)) throw new Error("Backup database has an unexpected SQLite sidecar: " + basename(path + suffix));
  }
  const db = new Database(path, { readonly: true, fileMustExist: true });
  try {
    if (db.pragma("integrity_check", { simple: true }) !== "ok") throw new Error("Backup database integrity check failed");
    const fk = db.pragma("foreign_key_check") as unknown[];
    if (fk.length) throw new Error("Backup database has foreign-key violations");
    const version = Number((db.prepare("SELECT value FROM schema_meta WHERE key='version'").get() as { value?: string } | undefined)?.value ?? 0);
    if (!Number.isFinite(version) || version > SCHEMA_VERSION) throw new Error(`Backup schema version ${version} is newer than this AssetVault version`);
  } finally { db.close(); }
}
function normalizeSnapshot(path: string) {
  const db = new Database(path);
  try {
    db.pragma("wal_checkpoint(TRUNCATE)");
    db.pragma("journal_mode = DELETE");
  } finally { db.close(); }
  for (const suffix of ["-wal", "-shm", "-journal"]) if (existsSync(path + suffix)) rmSync(path + suffix, { force: true });
}
async function readManifest(dataDir: string, id: string): Promise<Manifest> {
  const dir = backupPath(dataDir, id), path = join(dir, MANIFEST);
  if (lstatSync(dir).isSymbolicLink()) throw new Error("Backup directory is a symbolic link");
  if (!existsSync(path) || lstatSync(path).isSymbolicLink() || !lstatSync(path).isFile()) throw new Error("Backup was not found or is incomplete");
  const m = JSON.parse(readFileSync(path, "utf8")) as Manifest;
  if (m.format !== 1 || m.id !== id || m.database !== "vault.db" || !Array.isArray(m.media)) throw new Error("Unsupported or invalid backup manifest");
  const dbPath = join(dir, "vault.db");
  if (lstatSync(dbPath).isSymbolicLink() || !lstatSync(dbPath).isFile() || statSync(dbPath).size !== m.databaseBytes || await sha(dbPath) !== m.databaseSha256) throw new Error("Backup database checksum does not match");
  checkDb(dbPath);
  const mediaRoot = join(dir, "media"), actual = await mediaInventory(mediaRoot);
  if (actual.length !== m.mediaFiles || actual.reduce((n, x) => n + x.bytes, 0) !== m.mediaBytes || JSON.stringify(actual) !== JSON.stringify([...m.media].sort((a, b) => a.path.localeCompare(b.path)))) throw new Error("Backup media contents or checksums do not match manifest");
  return m;
}
function summary(m: Manifest) { return { id: m.id, createdAt: m.createdAt, mediaFiles: m.mediaFiles, mediaBytes: m.mediaBytes, databaseBytes: m.databaseBytes }; }
function atomicJson(path: string, value: unknown) {
  const temp = path + ".tmp-" + randomUUID();
  writeFileSync(temp, JSON.stringify(value, null, 2), { flag: "wx" });
  renameSync(temp, path);
}

export async function createBackup(db: Database.Database, dataDir: string) {
  const id = randomUUID(), root = join(dataDir, BACKUP_DIR), dest = backupPath(dataDir, id), temp = dest + ".tmp-" + randomUUID();
  ensureDirectory(root); mkdirSync(temp, { recursive: false });
  try {
    const liveMedia = join(dataDir, "media");
    await withMediaRootLock(liveMedia, async () => {
      await db.backup(join(temp, "vault.db"));
      normalizeSnapshot(join(temp, "vault.db"));
      if (existsSync(liveMedia)) { await mediaInventory(liveMedia); await cp(liveMedia, join(temp, "media"), { recursive: true, errorOnExist: true, force: false, preserveTimestamps: true }); }
      else mkdirSync(join(temp, "media"));
    });
    checkDb(join(temp, "vault.db"));
    const media = await mediaInventory(join(temp, "media"));
    const manifest: Manifest = { format: 1, id, createdAt: new Date().toISOString(), database: "vault.db", databaseBytes: statSync(join(temp, "vault.db")).size, databaseSha256: await sha(join(temp, "vault.db")), mediaFiles: media.length, mediaBytes: media.reduce((n, x) => n + x.bytes, 0), media };
    writeFileSync(join(temp, MANIFEST), JSON.stringify(manifest, null, 2), { flag: "wx" });
    writeFileSync(join(temp, SUMMARY), JSON.stringify(summary(manifest)), { flag: "wx" });
    renameSync(temp, dest);
    return { backup: summary(manifest) };
  } catch (e) { rmSync(temp, { recursive: true, force: true }); throw e; }
}

/** Listing is intentionally metadata-only; the selected backup receives full checksum and SQLite validation at preflight. */
export function listBackups(dataDir: string) {
  const root = join(dataDir, BACKUP_DIR); if (!existsSync(root)) return { backups: [] };
  if (lstatSync(root).isSymbolicLink()) throw new Error("Backup storage directory is a symbolic link");
  const backups = readdirSync(root, { withFileTypes: true }).filter(x => x.isDirectory() && /^[a-f0-9-]{36}$/.test(x.name))
    .map(x => { try { const p = join(root, x.name, SUMMARY); if (lstatSync(join(root, x.name)).isSymbolicLink() || lstatSync(p).isSymbolicLink()) return null; const m = JSON.parse(readFileSync(p, "utf8")) as ReturnType<typeof summary>; return m.id === x.name ? m : null; } catch { return null; } }).filter(Boolean);
  return { backups };
}

export async function preflightBackup(dataDir: string, rawId: unknown) {
  const id = safeId(rawId), m = await readManifest(dataDir, id), db = new Database(join(backupPath(dataDir, id), "vault.db"), { readonly: true });
  try {
    const count = (table: string) => { try { return Number((db.prepare(`SELECT count(*) AS n FROM "${table}"`).get() as { n?: number } | undefined)?.n ?? 0); } catch { return 0; } };
    const fingerprint = createHash("sha256").update(JSON.stringify({ id: m.id, databaseSha256: m.databaseSha256, media: m.media })).digest("hex");
    return { valid: true as const, fingerprint, backup: summary(m), summary: { items: count("items"), assets: count("assets"), avatars: count("avatars"), settings: count("settings") } };
  } finally { db.close(); }
}

export async function queueRestore(dataDir: string, rawId: unknown, expectedFingerprint?: string) {
  const check = await preflightBackup(dataDir, rawId), journalPath = join(dataDir, JOURNAL);
  if (expectedFingerprint && expectedFingerprint !== check.fingerprint) throw new Error("Backup changed after preflight; validate it again before confirming restore");
  if (existsSync(journalPath)) throw new Error("A restore is already queued or in progress");
  const stageName = "restore-stage-" + randomUUID(), retainedName = "pre-restore-" + randomUUID();
  const components: Journal["components"] = {};
  for (const name of [...DB_FILES, "media"]) components[name] = { state: "pending", incoming: false };
  atomicJson(journalPath, { format: 1, id: check.backup.id, createdAt: new Date().toISOString(), stageName, retainedName, stageReady: false, components } satisfies Journal);
  return { queued: true, restartRequired: true, backup: check.backup, summary: check.summary };
}

export function restoreStatus(dataDir: string) {
  const path = join(dataDir, JOURNAL);
  if (!existsSync(path)) return { queued: false as const };
  try { const j = loadJournal(path); return { queued: true as const, backupId: j.id, queuedAt: j.createdAt }; }
  catch { return { queued: true as const, backupId: null, queuedAt: null }; }
}

export function cancelQueuedRestore(dataDir: string) {
  const path = join(dataDir, JOURNAL);
  if (!existsSync(path)) return { cancelled: false };
  const j = loadJournal(path), root = join(dataDir, BACKUP_DIR), stage = join(root, j.stageName);
  if (j.stageReady || Object.values(j.components).some(component => component.state !== "pending") || existsSync(stage) || existsSync(stage + ".tmp")) {
    throw new Error("Restore preparation or recovery has started; keep the journal and restart AssetVault to resume safely");
  }
  rmSync(path, { force: true });
  return { cancelled: true };
}

function loadJournal(path: string): Journal {
  const j = JSON.parse(readFileSync(path, "utf8")) as Journal;
  if (j.format !== 1 || typeof j.stageName !== "string" || !/^restore-stage-[a-f0-9-]{36}$/.test(j.stageName) || typeof j.retainedName !== "string" || !/^pre-restore-[a-f0-9-]{36}$/.test(j.retainedName)) throw new Error("Restore transaction journal is invalid");
  safeId(j.id); return j;
}

/** Called before SQLite is opened while this process owns the data directory. */
export async function applyPendingRestore(dataDir: string, log: (m: string) => void, hooks: { afterComponent?: (name: string) => void } = {}) {
  const journalPath = join(dataDir, JOURNAL); if (!existsSync(journalPath)) return false;
  const journal = loadJournal(journalPath), source = backupPath(dataDir, journal.id), manifest = await readManifest(dataDir, journal.id);
  const backupsRoot = join(dataDir, BACKUP_DIR), stage = join(backupsRoot, journal.stageName), temp = stage + ".tmp", retained = join(backupsRoot, journal.retainedName);
  ensureDirectory(backupsRoot);
  if (!journal.stageReady) {
    if (!existsSync(stage)) {
      rmSync(temp, { recursive: true, force: true }); mkdirSync(temp, { recursive: false });
      await copyFile(join(source, "vault.db"), join(temp, "vault.db"));
      await cp(join(source, "media"), join(temp, "media"), { recursive: true });
      checkDb(join(temp, "vault.db"));
      const copied = await mediaInventory(join(temp, "media"));
      if (JSON.stringify(copied) !== JSON.stringify(manifest.media)) throw new Error("Prepared restore media failed checksum validation");
      renameSync(temp, stage);
    } else {
      checkDb(join(stage, "vault.db"));
      if (JSON.stringify(await mediaInventory(join(stage, "media"))) !== JSON.stringify(manifest.media)) throw new Error("Prepared restore stage failed validation");
    }
    for (const name of DB_FILES) journal.components[name].incoming = existsSync(join(stage, name));
    journal.components.media.incoming = existsSync(join(stage, "media"));
    journal.stageReady = true; atomicJson(journalPath, journal);
  }
  ensureDirectory(retained);
  for (const name of [...DB_FILES, "media"]) {
    const state = journal.components[name];
    const target = join(dataDir, name), incoming = join(stage, name), old = join(retained, name);
    if (state.state === "installed") continue;
    if (state.state === "pending" || state.state === "backing-up") {
      if (existsSync(target) && !existsSync(old)) {
        state.state = "backing-up"; atomicJson(journalPath, journal);
        renameSync(target, old);
      } else if (existsSync(target) && existsSync(old)) throw new Error(`Restore is paused: both current and retained ${name} exist`);
      state.state = "old-moved"; atomicJson(journalPath, journal);
    }
    if (state.state === "old-moved") {
      if (state.incoming) {
        if (existsSync(incoming)) {
          if (existsSync(target)) throw new Error(`Restore is paused: unexpected current ${name} exists`);
          renameSync(incoming, target);
        } else if (!existsSync(target)) throw new Error(`Restore is paused: staged and published ${name} are both missing`);
        if (name === "vault.db" && await sha(target) !== manifest.databaseSha256) throw new Error("Published restore database checksum does not match");
        if (name === "media" && JSON.stringify(await mediaInventory(target)) !== JSON.stringify(manifest.media)) throw new Error("Published restore media checksum does not match");
      } else if (existsSync(target)) throw new Error(`Restore is paused: unexpected ${name} was not retained`);
      state.state = "installed"; atomicJson(journalPath, journal);
      hooks.afterComponent?.(name);
    }
  }
  checkDb(join(dataDir, "vault.db"));
  if (JSON.stringify(await mediaInventory(join(dataDir, "media"))) !== JSON.stringify(manifest.media)) throw new Error("Published restore media failed validation");
  rmSync(stage, { recursive: true, force: true }); rmSync(journalPath, { force: true });
  log(`restore applied from backup ${journal.id}; previous data retained in ${basename(retained)}`);
  return true;
}
