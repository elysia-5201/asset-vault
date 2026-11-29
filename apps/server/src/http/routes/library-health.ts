import type { FastifyInstance, FastifyReply } from "fastify";
import { AppError, type LibraryRecoverySelection } from "../../../../../packages/core/src/contracts";
import type { Repo } from "../../db/repo";
import { applyOwnershipSplit, inspectOwnership } from "../../services/asset-ownership";
import { libraryHealthReport, previewLibraryRecovery, recoverLibraryFiles } from "../../services/library-health";
import { fail } from "../routes";

const invalid = (field: string) => new AppError("INVALID_INPUT", field + " 格式不正确。", 400);

function record(value: unknown, field: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw invalid(field);
  return value as Record<string, unknown>;
}

function path(value: unknown) {
  if (typeof value !== "string" || !value.trim() || value.includes("\0")) throw invalid("文件或目录");
  return value;
}

function id(value: unknown) {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value <= 0) throw invalid("记录编号");
  return value;
}

function draftText(value: unknown, field: string, limit: number, required = false): string | undefined {
  if (value === undefined && !required) return undefined;
  if (typeof value !== "string" || value.includes("\0") || value.trim().length > limit || (required && !value.trim())) throw invalid(field);
  return value.trim() || undefined;
}

function selection(value: unknown): LibraryRecoverySelection {
  const row = record(value, "恢复选项");
  const target = record(row.target, "目标文件");
  const existing = target.registered === undefined ? undefined : record(target.registered, "已登记文件");
  if (typeof row.sha256 !== "string" || !/^[0-9a-f]{64}$/.test(row.sha256)) throw invalid("内容指纹");
  if (row.acceptUnavailableSource !== undefined && typeof row.acceptUnavailableSource !== "boolean") throw invalid("旧位置确认");
  return {
    assetId: id(row.assetId), expectedItemId: id(row.expectedItemId), expectedPath: path(row.expectedPath),
    sha256: row.sha256, acceptUnavailableSource: row.acceptUnavailableSource,
    target: {
      path: path(target.path),
      registered: existing && { assetId: id(existing.assetId), itemId: id(existing.itemId), path: path(existing.path), title: "" },
    },
  };
}

async function withAbort<T>(reply: FastifyReply, run: (signal: AbortSignal) => Promise<T>) {
  const abort = new AbortController();
  const onClose = () => { if (!reply.raw.writableEnded) abort.abort(); };
  reply.raw.once("close", onClose);
  try { return await run(abort.signal); }
  catch (err) { return fail(reply, err); }
  finally { reply.raw.off("close", onClose); }
}

export function registerLibraryHealthRoutes(app: FastifyInstance, repo: Repo) {
  app.get<{ Querystring: { offset?: string; q?: string } }>("/api/library-health/ownership", async (req, reply) => {
    try {
      const { offset = "0", q } = req.query;
      if (!/^\d+$/.test(offset) || !Number.isSafeInteger(Number(offset))) throw invalid("分页位置");
      return inspectOwnership(repo, Number(offset), draftText(q, "检索", 200));
    } catch (err) { return fail(reply, err); }
  });
  app.post("/api/library-health/ownership", async (req, reply) => {
    try {
      const body = record(req.body, "素材归属");
      const destination = record(body.destination, "目标条目");
      if (typeof body.revision !== "string" || !/^[0-9a-f]{64}$/.test(body.revision)) throw invalid("预览版本");
      if (!Array.isArray(body.assetIds) || body.assetIds.length < 1 || body.assetIds.length > 100) throw invalid("文件选择");
      const assetIds = body.assetIds.map(id);
      if (new Set(assetIds).size !== assetIds.length) throw invalid("重复文件");
      return applyOwnershipSplit(repo, {
        itemId: id(body.itemId), revision: body.revision, assetIds,
        destination: destination.itemId !== undefined ? { itemId: id(destination.itemId) } : {
          title: draftText(destination.title, "商品标题", 300, true)!,
          boothUrl: draftText(destination.boothUrl, "BOOTH 商品链接", 1000),
          shopName: draftText(destination.shopName, "店铺名称", 200),
          categoryName: draftText(destination.categoryName, "商品分类", 120),
        },
      });
    } catch (err) { return fail(reply, err); }
  });
  app.get<{ Querystring: { view?: string; offset?: string } }>("/api/library-health", async (req, reply) => {
    try {
      const { view = "missing", offset = "0" } = req.query;
      if (view !== "missing" && view !== "duplicates" && view !== "unlinked") throw invalid("体检视图");
      if (!/^\d+$/.test(offset) || !Number.isSafeInteger(Number(offset))) throw invalid("分页位置");
      return libraryHealthReport(repo, view, Number(offset));
    } catch (err) { return fail(reply, err); }
  });
  app.post("/api/library-health/recovery/preview", (req, reply) => withAbort(reply, async (signal) => {
    return previewLibraryRecovery(repo, path(record(req.body, "请求").directory), signal);
  }));
  app.post("/api/library-health/recovery/apply", (req, reply) => withAbort(reply, async (signal) => {
    const body = record(req.body, "请求");
    if (!Array.isArray(body.selections) || !body.selections.length || body.selections.length > 100) throw invalid("恢复选项");
    return { results: await recoverLibraryFiles(repo, path(body.directory), body.selections.map(selection), signal) };
  }));
}
