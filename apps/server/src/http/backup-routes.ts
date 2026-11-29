import type { FastifyInstance } from "fastify";
import type Database from "better-sqlite3";
import { randomBytes } from "node:crypto";
import { cancelQueuedRestore, createBackup, listBackups, preflightBackup, queueRestore, restoreStatus } from "../services/backup";

export function registerBackupRoutes(app: FastifyInstance, deps: { db: Database.Database; dataDir: string; log: (m: string) => void; ownsDataDir: boolean }) {
  const confirmations = new Map<string, { id: string; fingerprint: string; expires: number }>();
  const localOrigin = (origin: string | undefined, host: string | undefined) => {
    if (!origin) return false;
    try {
      const u = new URL(origin), h = new URL("http://" + (host ?? ""));
      const loopback = new Set(["localhost", "127.0.0.1", "::1"]);
      return u.protocol === "http:" && loopback.has(u.hostname.replace(/^\[|\]$/g, "")) && u.host.toLowerCase() === h.host.toLowerCase();
    } catch { return false; }
  };
  app.addHook("preHandler", async (req, reply) => {
    if (req.method !== "GET" && req.url.startsWith("/api/backups") && !localOrigin(req.headers.origin, req.headers.host)) {
      return reply.status(403).send({ error: { code: "ORIGIN_DENIED", message: "Backup actions require a loopback origin" } });
    }
  });
  app.get("/api/backups", async () => listBackups(deps.dataDir));
  app.get("/api/backups/restore", async () => restoreStatus(deps.dataDir));
  app.post("/api/backups", async (_req, reply) => {
    if (!deps.ownsDataDir) return reply.status(409).send({ error: { code: "DATA_DIR_BUSY", message: "Another AssetVault instance owns this data directory" } });
    if (restoreStatus(deps.dataDir).queued) return reply.status(409).send({ error: { code: "RESTORE_QUEUED", message: "Cancel or apply the queued restore before creating another backup" } });
    try { const result = await createBackup(deps.db, deps.dataDir); deps.log("backup created: " + result.backup.id); return reply.send(result); }
    catch (e) { return reply.status(500).send({ error: { code: "BACKUP_FAILED", message: String((e as Error)?.message ?? e) } }); }
  });
  app.post<{ Body: { backupId?: unknown } }>("/api/backups/preflight", async (req, reply) => {
    try {
      const result = await preflightBackup(deps.dataDir, req.body?.backupId);
      for (const [key, value] of confirmations) if (value.expires < Date.now()) confirmations.delete(key);
      const confirmationToken = randomBytes(24).toString("hex");
      confirmations.set(confirmationToken, { id: result.backup.id, fingerprint: result.fingerprint, expires: Date.now() + 5 * 60_000 });
      while (confirmations.size > 500) confirmations.delete(confirmations.keys().next().value!);
      const { fingerprint: _fingerprint, ...publicResult } = result;
      return reply.send({ ...publicResult, confirmationToken });
    } catch (e) { return reply.status(400).send({ error: { code: "BACKUP_INVALID", message: String((e as Error)?.message ?? e) } }); }
  });
  app.post<{ Body: { backupId?: unknown; confirmationToken?: unknown } }>("/api/backups/restore", async (req, reply) => {
    try {
      if (!deps.ownsDataDir) return reply.status(409).send({ error: { code: "DATA_DIR_BUSY", message: "Restore requires exclusive data directory ownership" } });
      if (restoreStatus(deps.dataDir).queued) return reply.status(409).send({ error: { code: "RESTORE_QUEUED", message: "A restore is already queued" } });
      const id = String(req.body?.backupId ?? ""), token = String(req.body?.confirmationToken ?? ""), grant = confirmations.get(token);
      if (!grant || grant.id !== id || grant.expires < Date.now()) return reply.status(400).send({ error: { code: "CONFIRMATION_REQUIRED", message: "Run preflight again and confirm the selected backup" } });
      confirmations.delete(token);
      const result = await queueRestore(deps.dataDir, id, grant.fingerprint); deps.log("restore queued: " + id);
      return reply.send(result);
    } catch (e) { return reply.status(400).send({ error: { code: "RESTORE_QUEUE_FAILED", message: String((e as Error)?.message ?? e) } }); }
  });
  app.delete("/api/backups/restore", async (_req, reply) => {
    if (!deps.ownsDataDir) return reply.status(409).send({ error: { code: "DATA_DIR_BUSY", message: "Another AssetVault instance owns this data directory" } });
    try { return reply.send(cancelQueuedRestore(deps.dataDir)); }
    catch (e) { return reply.status(409).send({ error: { code: "RESTORE_CANCEL_FAILED", message: String((e as Error)?.message ?? e) } }); }
  });
}
