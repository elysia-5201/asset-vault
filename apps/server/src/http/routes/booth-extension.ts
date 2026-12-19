import type { FastifyInstance } from "fastify";
import type { Repo } from "../../db/repo";

const PROTOCOL = "booth-status-v1";
const BOOTH_ID = /^[1-9][0-9]{0,15}$/;
const EXTENSION_ORIGIN = /^chrome-extension:\/\/[a-p]{32}$/;
const LOOPBACK_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::[0-9]{1,5})?$/i;
const LOOPBACK_IPS = new Set(["127.0.0.1", "::1", "::ffff:127.0.0.1"]);

export function registerBoothExtensionRoutes(app: FastifyInstance, repo: Repo): void {
  const authorize = (req: any): boolean => {
    const origin = req.headers.origin;
    return LOOPBACK_IPS.has(req.ip) && LOOPBACK_HOST.test(req.headers.host ?? "")
      && req.headers["x-assetvault-extension"] === PROTOCOL
      && (origin === undefined || EXTENSION_ORIGIN.test(origin));
  };

  app.get("/api/booth-extension/ping", async (req, reply) => {
    reply.header("Cache-Control", "no-store");
    if (!authorize(req)) {
      return reply.status(403).send({ error: { code: "FORBIDDEN", message: "此接口只支持本机 BOOTH 扩展查询" } });
    }
    const counts = repo.connection.prepare(
      "SELECT COUNT(*) AS totalItems, SUM(CASE WHEN source_site = 'booth' THEN 1 ELSE 0 END) AS boothItems FROM items WHERE status <> 'trashed'",
    ).get() as { totalItems?: number; boothItems?: number } | undefined;
    return {
      protocol: PROTOCOL,
      ok: true,
      totalItems: Number(counts?.totalItems ?? 0),
      boothItems: Number(counts?.boothItems ?? 0),
    };
  });

  app.post("/api/booth-extension/status", { bodyLimit: 4096 }, async (req, reply) => {
    reply.header("Cache-Control", "no-store");
    // Extension workers have their own host permission. Leave browser pages under CORS.
    if (!authorize(req)) {
      return reply.status(403).send({ error: { code: "FORBIDDEN", message: "此接口只支持本机 BOOTH 扩展查询" } });
    }
    const itemIds = (req.body as { itemIds?: unknown } | null)?.itemIds;
    if (!Array.isArray(itemIds) || itemIds.length < 1 || itemIds.length > 100
      || itemIds.some((id) => typeof id !== "string" || !BOOTH_ID.test(id))) {
      return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "每次查询需提供 1 到 100 个 BOOTH 商品编号" } });
    }
    const ids = [...new Set<string>(itemIds)];
    const found = new Map(repo.boothExtensionStatuses(ids).map((row) => [row.itemId, row.hasLocalFile === 1]));
    return {
      protocol: PROTOCOL,
      items: Object.fromEntries(ids.map((id) => [id, { inLibrary: found.has(id), hasLocalFile: found.get(id) === true }])),
    };
  });

  // The extension can only create an inbox record after an explicit page action.
  app.post("/api/booth-extension/inbox", { bodyLimit: 2048 }, async (req, reply) => {
    reply.header("Cache-Control", "no-store");
    if (!authorize(req) || !EXTENSION_ORIGIN.test(String(req.headers.origin ?? ""))) return reply.status(403).send({ error: { code: "FORBIDDEN", message: "仅允许受信任的浏览器扩展请求" } });
    const body = (req.body ?? {}) as { itemId?: unknown; title?: unknown };
    if (typeof body.itemId !== "string" || !BOOTH_ID.test(body.itemId)
      || typeof body.title !== "string" || !body.title.trim() || body.title.length > 300) {
      return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "需要有效的 BOOTH 商品编号和标题" } });
    }
    const sourceUrl = `https://booth.pm/items/${body.itemId}`;
    const existing = repo.getItemBySource("booth", body.itemId);
    if (existing?.status === "trashed") return reply.status(409).send({ error: { code: "TRASHED", message: "该商品已在 AssetVault 回收站中，请先从回收站恢复" } });
    if (existing) return { created: false, alreadyInLibrary: true };
    try {
      const item = repo.createItem({ title: body.title.trim(), source_site: "booth", source_item_id: body.itemId, source_url: sourceUrl, canonical_url: sourceUrl, status: "inbox" });
      return reply.status(201).send({ created: true, itemId: item.id });
    } catch (e) {
      if (String((e as { code?: string })?.code ?? "").startsWith("SQLITE_CONSTRAINT_UNIQUE")) {
        const racer = repo.getItemBySource("booth", body.itemId);
        if (racer?.status === "trashed") return reply.status(409).send({ error: { code: "TRASHED", message: "该商品已在 AssetVault 回收站中，请先从回收站恢复" } });
        if (racer) return { created: false, alreadyInLibrary: true };
      }
      throw e;
    }
  });

  app.post("/api/booth-extension/open", { bodyLimit: 1024 }, async (req, reply) => {
    reply.header("Cache-Control", "no-store");
    if (!authorize(req) || !EXTENSION_ORIGIN.test(String(req.headers.origin ?? ""))) return reply.status(403).send({ error: { code: "FORBIDDEN", message: "仅允许受信任的浏览器扩展请求" } });
    const itemId = (req.body as { itemId?: unknown } | null)?.itemId;
    if (typeof itemId !== "string" || !BOOTH_ID.test(itemId)) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "需要有效的 BOOTH 商品编号" } });
    const item = repo.getItemBySource("booth", itemId);
    if (!item || item.status === "trashed") return reply.status(404).send({ error: { code: "NOT_FOUND", message: "AssetVault 中找不到该 BOOTH 商品" } });
    return { itemId: item.id };
  });
}
