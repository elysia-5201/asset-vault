import { randomBytes } from "node:crypto";
import { statSync } from "node:fs";
import { mkdir, readdir, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, extname, join } from "node:path";
import type { AssetRow } from "../../../../packages/core/src/contracts";
import { extractArchiveEntryToFile, extractArchiveToDir, safeEntryPath } from "../../../../packages/core/src/archive/list";

const ARCHIVES = new Set(["zip", "7z", "rar"]);
const MIB = 1024 * 1024;
const GIB = 1024 * MIB;
const DEFAULT_MAX_TOTAL_BYTES = 4 * GIB;
const DEFAULT_MAX_FILES = 5000;
const EXTRACT_TIMEOUT_MS = 180_000;
const DISPOSE_TIMEOUT_MS = 3_000;
const MAX_PENDING = 3;
const STALE_TTL_MS = 24 * 60 * 60_000;

function formatLimitLabel(bytes: number): string {
  if (bytes >= GIB && bytes % GIB === 0) return `${bytes / GIB} GiB`;
  if (bytes >= MIB && bytes % MIB === 0) return `${bytes / MIB} MiB`;
  return `${bytes} B`;
}

type AssetRef = Pick<AssetRow, "path" | "status" | "container">;
type Source = { path: string; signature: string };

export interface ArchiveExtractRequest {
  assetId: number;
  entryPrefix?: string;
  nested?: string;
}

export interface ArchiveExtractResult {
  dir: string;
  files: number;
  bytes: number;
  reused: boolean;
}

export interface ArchiveTempExtractorOptions {
  tempDir?: string;
  maxTotalBytes?: number;
  maxFiles?: number;
  staleTtlMs?: number;
}

function normalizeOptionalPath(value: unknown, allowEmpty: boolean): string | undefined {
  if (value === undefined || value === null || value === "") {
    if (allowEmpty) return undefined;
    throw new Error("包内路径无效");
  }
  if (typeof value !== "string" || value.length > 4096) throw new Error("包内路径无效");
  const trimmed = value.trim().replace(/[\\/]+$/, "");
  if (!trimmed) return allowEmpty ? undefined : (() => { throw new Error("包内路径无效"); })();
  const p = safeEntryPath(trimmed);
  if (!p.ok) throw new Error("包内路径不安全，无法解压");
  return p.path;
}

function parseReq(value: unknown): ArchiveExtractRequest {
  if (!value || typeof value !== "object") throw new Error("解压请求无效");
  const { assetId, entryPrefix, nested } = value as Record<string, unknown>;
  if (typeof assetId !== "number" || !Number.isSafeInteger(assetId) || assetId <= 0) {
    throw new Error("资产 ID 无效");
  }
  return {
    assetId,
    entryPrefix: normalizeOptionalPath(entryPrefix, true),
    nested: normalizeOptionalPath(nested, true),
  };
}

function sanitizeFolderLabel(raw: string): string {
  const cleaned = raw
    .replace(/[<>:"/\\|?*\u0000-\u001F]/g, "_")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/[. ]+$/g, "");
  return (cleaned || "archive").slice(0, 48);
}

function isExistingDir(path: string): boolean {
  try { return statSync(path).isDirectory(); } catch { return false; }
}

function sameSource(a: Source, b: Source): boolean {
  return a.path === b.path && a.signature === b.signature;
}

function mapExtractError(error: unknown, maxTotalBytes: number, maxFiles: number): Error {
  const code = (error as { code?: string } | null)?.code;
  if (code === "BYTES") return new Error(`解压内容超过 ${formatLimitLabel(maxTotalBytes)} 上限`);
  if (code === "ENTRIES") return new Error(`解压文件数超过 ${maxFiles} 个上限`);
  if (code === "TIMEOUT") return new Error("解压超时，请重试或仅解压单个子文件夹");
  if (code === "ARCHIVE_PASSWORD") return new Error("压缩包已加密，无法自动解压");
  if (code === "NOT_FOUND") return new Error("未在压缩包中找到可解压的文件");
  if (error instanceof Error && !("errno" in error)) return error;
  return new Error("解压失败，请检查压缩包完整性与临时目录空间");
}

/**
 * 临时目录解压管理器：将压缩包整包、子文件夹或嵌套压缩包解压到可读命名的临时目录。
 * - 同会话内重复点击相同源包与路径直接复用已解压目录；
 * - 每次解压顺手清理超过 24h 的旧临时目录（忽略正被 Photoshop/Substance 占用的文件）。
 */
export function createArchiveTempExtractor(
  getAsset: (id: number) => AssetRef | null,
  options: ArchiveTempExtractorOptions = {},
) {
  const maxTotalBytes = options.maxTotalBytes ?? DEFAULT_MAX_TOTAL_BYTES;
  const maxFiles = options.maxFiles ?? DEFAULT_MAX_FILES;
  const staleTtlMs = options.staleTtlMs ?? STALE_TTL_MS;
  const baseRoot = options.tempDir ?? join(tmpdir(), "asset-vault-extracts");

  type CachedExtract = { dir: string; files: number; bytes: number; source: Source; touched: number };
  const cache = new Map<string, CachedExtract>();
  const pending = new Map<string, Promise<ArchiveExtractResult>>();
  let disposed = false;
  let queue = Promise.resolve();

  function currentSource(assetId: number): Source {
    const asset = getAsset(assetId);
    if (!asset || asset.status !== "present") throw new Error("源文件不存在或已离线");
    if (!ARCHIVES.has(asset.container)) throw new Error("仅支持 ZIP、7z 或 RAR 压缩包一键解压");
    const st = statSync(asset.path, { throwIfNoEntry: false });
    if (!st?.isFile()) throw new Error("源压缩包当前不可访问");
    return { path: asset.path, signature: [st.dev, st.ino, st.size, st.mtimeMs, st.ctimeMs].join(":") };
  }

  async function pruneStaleDirs() {
    try {
      const entries = await readdir(baseRoot, { withFileTypes: true });
      const now = Date.now();
      for (const entry of entries) {
        if (!entry.isDirectory()) continue;
        const full = join(baseRoot, entry.name);
        const st = await stat(full).catch(() => null);
        if (st && now - st.mtimeMs > staleTtlMs) {
          await rm(full, { recursive: true, force: true }).catch(() => {});
        }
      }
    } catch { /* ignore */ }
  }

  async function perform(req: ArchiveExtractRequest, source: Source, key: string): Promise<ArchiveExtractResult> {
    if (disposed) throw new Error("解压服务已关闭");
    if (!sameSource(source, currentSource(req.assetId))) {
      throw new Error("源压缩包已更改，请重试");
    }
    await mkdir(baseRoot, { recursive: true });
    void pruneStaleDirs();

    const archiveStem = sanitizeFolderLabel(basename(source.path, extname(source.path)));
    const leafRaw = req.entryPrefix?.split("/").at(-1) ?? req.nested?.split("/").at(-1)?.replace(/\.(zip|7z|rar)$/i, "");
    const folderLabel = leafRaw ? `${archiveStem}-${sanitizeFolderLabel(leafRaw)}` : archiveStem;
    const destDir = join(baseRoot, `${folderLabel}-${randomBytes(3).toString("hex")}`);
    await mkdir(destDir, { recursive: true });

    let nestedTemp: string | null = null;
    try {
      let inputArchive = source.path;
      if (req.nested) {
        const ext = extname(req.nested).slice(1).toLowerCase();
        if (!ARCHIVES.has(ext)) throw new Error("仅支持 ZIP、7z 或 RAR 内层压缩包");
        nestedTemp = join(baseRoot, `.av-nested-${randomBytes(6).toString("hex")}.${ext}`);
        await extractArchiveEntryToFile(source.path, req.nested, nestedTemp, maxTotalBytes, { timeoutMs: EXTRACT_TIMEOUT_MS });
        inputArchive = nestedTemp;
      }

      const res = await extractArchiveToDir(inputArchive, destDir, {
        entryPrefix: req.entryPrefix,
        stripPrefix: true,
        maxTotalBytes,
        maxFiles,
        timeoutMs: EXTRACT_TIMEOUT_MS,
      });

      if (!sameSource(source, currentSource(req.assetId))) {
        throw new Error("源压缩包在解压期间发生变更，请重试");
      }

      cache.set(key, { dir: destDir, files: res.files, bytes: res.bytes, source, touched: Date.now() });
      return { dir: destDir, files: res.files, bytes: res.bytes, reused: false };
    } catch (error) {
      await rm(destDir, { recursive: true, force: true }).catch(() => {});
      throw mapExtractError(error, maxTotalBytes, maxFiles);
    } finally {
      if (nestedTemp) await rm(nestedTemp, { force: true }).catch(() => {});
    }
  }

  return {
    async extract(value: unknown): Promise<ArchiveExtractResult> {
      if (disposed) throw new Error("解压服务已关闭");
      const req = parseReq(value);
      const source = currentSource(req.assetId);
      const key = JSON.stringify([req.assetId, source.path, source.signature, req.nested ?? "", req.entryPrefix ?? ""]);
      const hit = cache.get(key);
      if (hit && sameSource(hit.source, source) && isExistingDir(hit.dir)) {
        hit.touched = Date.now();
        return { dir: hit.dir, files: hit.files, bytes: hit.bytes, reused: true };
      }
      const existing = pending.get(key);
      if (existing) return existing;
      if (pending.size >= MAX_PENDING) throw new Error("当前已有多个解压任务在进行中，请稍候");
      const task = queue.then(() => perform(req, source, key)).finally(() => { pending.delete(key); });
      queue = task.then(() => {}, () => {});
      pending.set(key, task);
      return task;
    },
    async dispose() {
      disposed = true;
      let timer: ReturnType<typeof setTimeout> | null = null;
      await Promise.race([
        queue,
        new Promise<void>((resolve) => {
          timer = setTimeout(resolve, DISPOSE_TIMEOUT_MS);
          timer.unref?.();
        }),
      ]).finally(() => { if (timer) clearTimeout(timer); });
      cache.clear();
      pending.clear();
      await rm(baseRoot, { recursive: true, force: true }).catch(() => {});
    },
  };
}
