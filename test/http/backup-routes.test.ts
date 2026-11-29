import test from "node:test";
import assert from "node:assert/strict";
import Fastify from "fastify";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openDatabase } from "../../apps/server/src/db/migrate";
import { createBackup } from "../../apps/server/src/services/backup";
import { registerBackupRoutes } from "../../apps/server/src/http/backup-routes";

test("backup restore HTTP contract requires a loopback origin and preflight token", async () => {
  const dataDir = mkdtempSync(join(tmpdir(), "assetvault-backup-routes-"));
  const db = openDatabase(join(dataDir, "vault.db"));
  const created = await createBackup(db, dataDir);
  const app = Fastify();
  registerBackupRoutes(app, { db, dataDir, log: () => {}, ownsDataDir: true });
  try {
    const host = { host: "127.0.0.1:7317", origin: "http://127.0.0.1:7317" };
    const preflight = await app.inject({ method: "POST", url: "/api/backups/preflight", headers: host, payload: { backupId: created.backup.id } });
    assert.equal(preflight.statusCode, 200);
    const token = preflight.json().confirmationToken as string;
    const noOrigin = await app.inject({ method: "POST", url: "/api/backups/restore", payload: { backupId: created.backup.id, confirmationToken: token } });
    assert.equal(noOrigin.statusCode, 403);
    const wrongBinding = await app.inject({ method: "POST", url: "/api/backups/restore", headers: host, payload: { backupId: "00000000-0000-0000-0000-000000000000", confirmationToken: token } });
    assert.equal(wrongBinding.statusCode, 400);
    const queued = await app.inject({ method: "POST", url: "/api/backups/restore", headers: host, payload: { backupId: created.backup.id, confirmationToken: token } });
    assert.equal(queued.statusCode, 200);
    assert.equal((await app.inject({ method: "GET", url: "/api/backups/restore" })).json().queued, true);
    const cancelled = await app.inject({ method: "DELETE", url: "/api/backups/restore", headers: host });
    assert.equal(cancelled.json().cancelled, true);
  } finally {
    await app.close(); db.close(); rmSync(dataDir, { recursive: true, force: true });
  }
});
