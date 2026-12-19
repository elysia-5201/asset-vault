import { createHash } from "node:crypto";
import { lstat, open, realpath } from "node:fs/promises";
import { join } from "node:path";
import type { ProjectTimelineFilePreview } from "../../../../packages/core/src/project-timeline";
import { validateProjectEntryPath, type ProjectFileEntry, type ProjectSnapshotStore } from "./project-snapshot-store";

const MAX_TEXT_BYTES = 256 * 1024;

export async function previewSnapshotFile(
  store: ProjectSnapshotStore, projectPath: string, path: string,
  before: ProjectFileEntry | undefined, after: ProjectFileEntry | undefined, fromLive: boolean, toLive: boolean,
): Promise<ProjectTimelineFilePreview> {
  validateProjectEntryPath(path);
  if ([before, after].some((entry) => entry && entry.size > MAX_TEXT_BYTES)) {
    return { path, before: null, after: null, unavailable: "单个版本超过 256 KB，仅显示文件变化。" };
  }
  async function read(entry: ProjectFileEntry | undefined, live: boolean): Promise<string | null> {
    if (!entry || !entry.sha256 || entry.kind !== "file") return null;
    let data: Buffer;
    if (live) {
      if (await realpath(projectPath) !== projectPath) throw new Error("工程路径已变化，请重新比较。");
      const parts = path.split("/");
      let source = projectPath;
      for (const part of parts.slice(0, -1)) {
        source = join(source, part);
        if (!(await lstat(source)).isDirectory()) throw new Error("工程路径已变化，请重新比较。");
      }
      source = join(source, parts.at(-1)!);
      if (!(await lstat(source)).isFile()) throw new Error("文件已变化或无法读取，请重新比较。");
      const handle = await open(source, "r");
      try {
        if ((await handle.stat()).size !== entry.size) throw new Error("文件大小已变化，请重新比较。");
        const buffer = Buffer.alloc(entry.size + 1);
        let bytesRead = 0;
        while (bytesRead < buffer.length) {
          const part = await handle.read(buffer, bytesRead, buffer.length - bytesRead, bytesRead);
          if (!part.bytesRead) break;
          bytesRead += part.bytesRead;
        }
        data = buffer.subarray(0, bytesRead);
        if (bytesRead !== entry.size || createHash("sha256").update(data).digest("hex") !== entry.sha256) {
          throw new Error("文件内容已变化或校验失败，请重新比较。");
        }
      } finally {
        await handle.close();
      }
    } else {
      data = await store.readObjectBuffer(entry.sha256, entry.size, MAX_TEXT_BYTES);
    }
    try {
      const text = new TextDecoder("utf-8", { fatal: true }).decode(data);
      if (!text.includes("\0")) return text;
    } catch { /* Binary assets and other encodings only show file-level changes. */ }
    throw new Error("此文件没有可预览的 UTF-8 文本。");
  }
  try {
    const [older, newer] = await Promise.all([read(before, fromLive), read(after, toLive)]);
    return { path, before: older, after: newer };
  } catch (error) {
    return { path, before: null, after: null, unavailable: error instanceof Error ? error.message : String(error) };
  }
}
