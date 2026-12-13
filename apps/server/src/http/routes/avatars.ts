import type { FastifyInstance } from "fastify";
import type { Repo } from "../../db/repo";
import { toInt } from "../../util";
import { fail } from "../routes";

export function registerAvatarRoutes(app: FastifyInstance, repo: Repo): void {
  app.get("/api/avatars", async (req, reply) => {
    try {
      const q = req.query as any;
      return { avatars: repo.listAvatars({ ownedOnly: q.ownedOnly === "1" || q.ownedOnly === "true", q: q.q }) };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/avatars/:id", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const av = repo.getAvatar(id);
      if (!av) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "avatar 不存在" } });
      const q = req.query as any;
      const items = repo.listItems({ avatarIds: [id], avatarMatch: "any", limit: toInt(q.limit, 60), offset: toInt(q.offset, 0), sort: "updated" });
      return { avatar: av, aliases: repo.listAliases(id), ...items };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/avatars", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      if (!b?.name) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "name 必填" } });
      const existing = repo.findAvatarByAlias(String(b.name).toLowerCase().replace(/[\s\u3000·・.,]/g, ""));
      if (existing && !b.force) return reply.status(409).send({ error: { code: "CONFLICT", message: `已存在同名/同别名 avatar: ${existing.name}` } });
      return repo.createAvatar({ name: String(b.name), kind: b.kind, owned: !!b.owned, boothItemId: b.boothItemId ?? null, aliases: b.aliases });
    } catch (e) { return fail(reply, e); }
  });

  app.patch("/api/avatars/:id", async (req, reply) => {
    try { return repo.updateAvatar(toInt((req.params as any).id, 0), (req.body ?? {}) as any); }
    catch (e) { return fail(reply, e); }
  });

  app.delete("/api/avatars/:id", async (req, reply) => {
    try { repo.deleteAvatar(toInt((req.params as any).id, 0)); return { ok: true }; }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/avatars/:id/aliases", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const b = (req.body ?? {}) as any;
      if (!b?.alias) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "alias 必填" } });
      try { return repo.addAlias(id, String(b.alias), b.lang ?? null, b.source ?? "user"); }
      catch (err: any) {
        if (String(err?.message ?? "").includes("UNIQUE")) {
          const other = repo.findAvatarByAlias(String(b.alias).normalize("NFKC").toLowerCase().replace(/[\s\u3000·・.,]/g, ""));
          return reply.status(409).send({ error: { code: "CONFLICT", message: `别名已被 ${other?.name ?? "其他"} 占用（待确认，不静默合并）` } });
        }
        throw err;
      }
    } catch (e) { return fail(reply, e); }
  });

  app.delete("/api/avatars/:id/aliases/:aliasId", async (req, reply) => {
    try { repo.deleteAlias(toInt((req.params as any).id, 0), toInt((req.params as any).aliasId, 0)); return { ok: true }; }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/avatars/merge", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const fromId = toInt(b.fromId, 0), intoId = toInt(b.intoId, 0);
      if (!fromId || !intoId || fromId === intoId) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "fromId/intoId 非法" } });
      repo.mergeAvatars(fromId, intoId);
      return repo.getAvatar(intoId);
    } catch (e) { return fail(reply, e); }
  });
}
