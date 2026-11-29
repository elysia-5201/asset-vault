import { createHash, randomUUID } from "node:crypto";
import { createReadStream, createWriteStream, promises as fs } from "node:fs";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import path from "node:path";
import { PROJECT_ROOTS, validateProjectEntryPath, type Progress, type ProjectSnapshotStore, type StoredProjectSnapshot } from "./project-snapshot-store";

const ROOTS = PROJECT_ROOTS;
const JOURNAL = ".assetvault-restore-journal.json";
interface RootState { root: string; hadOriginal: boolean; originalMoved: boolean; replacementMoved: boolean; rollback: "pending" | "restoring" | "restored" }
interface Journal { version: 1; id: string; staging: string; phase: "prepared" | "pending" | "rolling_back"; ownerPid?: number; roots: RootState[] }

function inside(base: string, child: string): boolean {
  const rel = path.relative(base, child);
  return rel === "" || (!rel.startsWith(`..${path.sep}`) && rel !== ".." && !path.isAbsolute(rel));
}
function safeProjectPath(projectPath: string): string {
  if (!path.isAbsolute(projectPath)) throw new Error("工程路径必须是绝对路径。");
  return path.resolve(projectPath);
}
async function exists(p: string): Promise<boolean> {
  try { await fs.lstat(p); return true; } catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") return false; throw error; }
}
async function assertPlainDir(p: string): Promise<void> {
  const s = await fs.lstat(p);
  if (!s.isDirectory()) throw new Error(`工程目录无效或为链接。${p}`);
}
async function assertUnityClosed(projectPath: string): Promise<void> {
  for (const candidate of [path.join(projectPath, "Temp", "UnityLockfile"), path.join(projectPath, "UnityLockfile")]) {
    if (await exists(candidate)) throw new Error("Unity 仍占用此工程，请关闭该工程后重试。");
  }
}
async function writeJournal(file: string, journal: Journal): Promise<void> {
  const current = await fs.lstat(file);
  if (!current.isFile() || current.isSymbolicLink()) throw new Error(`恢复日志路径不安全：${file}`);
  const tmp = `${file}.${randomUUID()}.tmp`;
  try { await fs.writeFile(tmp, JSON.stringify(journal), { flag: "wx", flush: true }); await fs.rename(tmp, file); }
  catch (error) { await fs.rm(tmp, { force: true }); throw error; }
}
async function readJournal(projectPath: string): Promise<Journal> {
  const file = path.join(projectPath, JOURNAL);
  const stat = await fs.lstat(file);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size > 1024 * 1024) throw new Error(`恢复日志不安全，需要人工检查：${file}`);
  const j = JSON.parse(await fs.readFile(file, "utf8")) as Journal;
  if (!j || j.version !== 1 || !/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/i.test(j.id)
    || j.staging !== `.assetvault-restore-${j.id}` || !["prepared", "pending", "rolling_back"].includes(j.phase)
    || !Array.isArray(j.roots) || j.roots.length !== ROOTS.length) throw new Error(`恢复日志无效，需要人工检查：${file}`);
  const staging = path.resolve(projectPath, j.staging);
  if (!inside(projectPath, staging) || path.dirname(staging) !== projectPath || path.basename(staging) !== `.assetvault-restore-${j.id}`) throw new Error(`恢复日志路径越界，需要人工检查：${file}`);
  const stageStat = await fs.lstat(staging);
  if (!stageStat.isDirectory() || stageStat.isSymbolicLink()) throw new Error(`恢复暂存目录不安全，需要人工检查：${staging}`);
  for (let i = 0; i < ROOTS.length; i++) {
    const r = j.roots[i];
    if (!r || r.root !== ROOTS[i] || typeof r.hadOriginal !== "boolean" || typeof r.originalMoved !== "boolean" || typeof r.replacementMoved !== "boolean" || !["pending", "restoring", "restored"].includes(r.rollback)) throw new Error(`恢复日志根目录记录无效，需要人工检查：${file}`);
  }
  for (const child of ["old", "new", "displaced"]) {
      const cp = path.join(staging, child);
      if (await exists(cp)) {
        const cs = await fs.lstat(cp);
        if (!cs.isDirectory() || cs.isSymbolicLink() || path.dirname(cp) !== staging) throw new Error(`恢复暂存目录包含不安全项：${cp}`);
        for (const root of ROOTS) { const rp = path.join(cp, root); if (await exists(rp)) { const rs = await fs.lstat(rp); if (!rs.isDirectory() || rs.isSymbolicLink() || path.dirname(rp) !== cp) throw new Error(`恢复暂存根目录不安全：${rp}`); } }
      }
  }
  return j;
}
async function removeTree(p: string): Promise<void> {
  if (!(await exists(p))) return;
  const s = await fs.lstat(p);
  if (s.isSymbolicLink()) throw new Error(`Refusing to remove symlink during restore recovery: ${p}`);
  await fs.rm(p, { recursive: true, force: false });
}

export async function hasInterruptedProjectRestore(projectPath: string): Promise<boolean> {
  return exists(path.join(safeProjectPath(projectPath), JOURNAL));
}

function isOtherRestoreActive(pid: number | undefined): boolean {
  if (typeof pid !== "number" || !Number.isSafeInteger(pid) || pid <= 0 || pid === process.pid) return false;
  try { process.kill(pid, 0); return true; }
  catch (error) { return (error as NodeJS.ErrnoException).code === "EPERM"; }
}

/** Roll back an interrupted root swap, preserving displaced live content in staging. */
export async function recoverInterruptedProjectRestore(projectPath: string, progress?: Progress): Promise<void> {
  const project = safeProjectPath(projectPath);
  if (!(await hasInterruptedProjectRestore(project))) return;
  await assertPlainDir(project);
  await assertUnityClosed(project);
  const journal = await readJournal(project);
  if (isOtherRestoreActive(journal.ownerPid)) throw new Error("另一个 AssetVault 进程正在恢复此工程。");
  const staging = path.join(project, journal.staging);
  if (journal.phase === "prepared") {
    await fs.rm(path.join(project, JOURNAL), { force: false });
    await removeTree(staging).catch(() => undefined);
    return;
  }
  journal.ownerPid = process.pid;
  journal.phase = "rolling_back";
  await writeJournal(path.join(project, JOURNAL), journal);
  try {
    await fs.mkdir(path.join(staging, "displaced"), { recursive: true });
    progress?.("recovery_rollback", 0);
    for (let i = journal.roots.length - 1; i >= 0; i--) {
      const state = journal.roots[i];
      await assertUnityClosed(project);
      const live = path.join(project, state.root);
      const backup = path.join(staging, "old", state.root);
      const backupPresent = await exists(backup);
      if (backupPresent) {
        if (await exists(live)) await fs.rename(live, path.join(staging, "displaced", state.root));
        state.rollback = "restoring";
        await writeJournal(path.join(project, JOURNAL), journal);
        await fs.rename(backup, live);
        state.rollback = "restored";
        await writeJournal(path.join(project, JOURNAL), journal);
      } else if (state.hadOriginal && state.rollback === "restoring" && await exists(live)) {
        state.rollback = "restored";
        await writeJournal(path.join(project, JOURNAL), journal);
      } else if (state.hadOriginal && state.rollback !== "restored" && state.originalMoved) {
        throw new Error(`缺少 ${state.root} 的原始备份；请检查 ${staging}`);
      } else if (!state.hadOriginal && await exists(live)) {
        await fs.rename(live, path.join(staging, "displaced", state.root));
      }
      progress?.("recovery_rollback", journal.roots.length - i);
    }
    progress?.("recovery_cleanup", 0);
    await fs.rm(path.join(project, JOURNAL), { force: false });
    const displaced = path.join(staging, "displaced");
    if (!(await exists(displaced)) || (await fs.readdir(displaced)).length === 0) await removeTree(staging).catch(() => undefined);
    else progress?.("recovery_displaced_preserved", (await fs.readdir(displaced)).length);
    progress?.("recovery_complete", journal.roots.length);
  } catch (error) { throw new Error(`恢复未完成，日志和暂存数据已保留：${String(error)}`); }
}

async function stageSnapshot(store: ProjectSnapshotStore, snapshot: StoredProjectSnapshot, destination: string, progress?: Progress): Promise<void> {
  const allowed = new Set<string>(ROOTS);
  const dirs = snapshot.tree.entries.filter((e) => e.kind === "dir");
  const files = snapshot.tree.entries.filter((e) => e.kind === "file");
  const seen = new Set<string>();
  for (const entry of snapshot.tree.entries) {
    const parts = entry.path.replace(/\\/g, "/").split("/");
    if (!allowed.has(parts[0]) || parts.some((part) => !part || part === "." || part === "..")) throw new Error(`Snapshot contains unsafe path: ${entry.path}`);
    if (seen.has(entry.path)) throw new Error(`快照中存在重复路径：${entry.path}`);
    seen.add(entry.path);
    if (parts.length === 1) {
      if (entry.kind !== "dir" || entry.size !== 0 || entry.sha256 !== undefined) throw new Error(`快照根目录记录无效：${entry.path}`);
    } else validateProjectEntryPath(entry.path);
  }
  let count = 0;
  for (const entry of dirs) {
    await fs.mkdir(path.join(destination, ...entry.path.split("/")), { recursive: true });
    progress?.("staging", ++count);
  }
  for (const entry of files) {
    if (!entry.sha256 || !Number.isSafeInteger(entry.size) || entry.size < 0) throw new Error(`Snapshot file metadata is invalid: ${entry.path}`);
    const source = await store.objectSource(entry.sha256, entry.size);
    const target = path.join(destination, ...entry.path.split("/"));
    await fs.mkdir(path.dirname(target), { recursive: true });
    const hasher = createHash("sha256"); let size = 0;
    const meter = new Transform({ transform(chunk, _encoding, callback) { size += chunk.length; hasher.update(chunk); callback(null, chunk); } });
    await pipeline(createReadStream(source), meter, createWriteStream(target, { flags: "wx" }));
    if (hasher.digest("hex") !== entry.sha256 || size !== entry.size) throw new Error(`快照文件校验失败：${entry.path}`);
    progress?.("staging", ++count);
  }
}

/** Restore only Unity's three project roots; project Library, Temp, and user data remain untouched. */
export async function restoreProjectSnapshot(
  store: ProjectSnapshotStore, projectId: number, projectPath: string, snapshot: StoredProjectSnapshot,
  expectedFingerprint: string, progress?: Progress,
): Promise<StoredProjectSnapshot> {
  const project = safeProjectPath(projectPath);
  await assertPlainDir(project);
  if (await hasInterruptedProjectRestore(project)) throw new Error("发现中断的恢复，请先撤销这次恢复。");
  await assertUnityClosed(project);
  progress?.("checking", 0);
  const id = randomUUID();
  const stagingName = `.assetvault-restore-${id}`;
  const staging = path.join(project, stagingName);
  await fs.mkdir(staging, { recursive: false });
  const journal: Journal = { version: 1, id, staging: stagingName, phase: "prepared", ownerPid: process.pid,
    roots: ROOTS.map((root) => ({ root, hadOriginal: false, originalMoved: false, replacementMoved: false, rollback: "pending" })) };
  let journalWritten = false;
  try {
    await assertUnityClosed(project);
    progress?.("capturing_before_restore", 0);
    const captured = await store.save(projectId, project, `恢复前 · ${snapshot.name}`, "自动保留执行恢复前的工程文件。", "before_restore", progress, expectedFingerprint);
    progress?.("staging", 0);
    await stageSnapshot(store, snapshot, path.join(staging, "new"), progress);
    await fs.mkdir(path.join(staging, "old"), { recursive: true });
    const journalFile = path.join(project, JOURNAL);
    await fs.writeFile(journalFile, JSON.stringify(journal), { flag: "wx", flush: true });
    journalWritten = true;
    await assertUnityClosed(project);
    const finalCheck = await store.scan(project, { store: false });
    if (finalCheck.fingerprint !== expectedFingerprint) throw new Error("工程自预览后已变化，请重新比较。");
    for (const state of journal.roots) state.hadOriginal = finalCheck.entries.some((entry) => entry.path === state.root);
    await assertUnityClosed(project);
    journal.phase = "pending";
    await writeJournal(journalFile, journal);
    progress?.("swapping", 0);
    for (let i = 0; i < journal.roots.length; i++) {
      await assertUnityClosed(project);
      const state = journal.roots[i];
      const live = path.join(project, state.root);
      const backup = path.join(staging, "old", state.root);
      const replacement = path.join(staging, "new", state.root);
      if (state.hadOriginal) { await fs.rename(live, backup); state.originalMoved = true; await writeJournal(path.join(project, JOURNAL), journal); }
      if (await exists(replacement)) { await fs.rename(replacement, live); state.replacementMoved = true; await writeJournal(path.join(project, JOURNAL), journal); }
      progress?.("swapping", i + 1);
    }
    progress?.("verifying", 0);
    const installed = await store.scan(project, { store: false });
    if (installed.fingerprint !== snapshot.tree.fingerprint) throw new Error("恢复后的工程校验失败。");
    progress?.("cleanup", 0);
    await fs.rm(path.join(project, JOURNAL), { force: false });
    await removeTree(staging).catch(() => undefined);
    progress?.("complete", journal.roots.length);
    return captured;
  } catch (error) {
    if (journalWritten && await exists(path.join(project, JOURNAL))) {
      try { await recoverInterruptedProjectRestore(project, progress); }
      catch (recoveryError) { throw new Error(`恢复失败。${String(error)}。自动撤销未完成，恢复数据保存在 ${stagingName}。${String(recoveryError)}`); }
    } else await removeTree(staging).catch(() => undefined);
    throw error;
  }
}
