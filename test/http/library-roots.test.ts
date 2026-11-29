import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import Fastify from "fastify";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes, type RouteDeps } from "../../apps/server/src/http/routes";
import { normalizePath } from "../../packages/core/src/pathnorm";
import { addAsset, addItem, openTempDb } from "../schema/_db";

test("removing a library root hides it while preserving assets and allows restoring the same root", async () => {
  const temp = openTempDb();
  const repo = new Repo(temp.db);
  const app = Fastify();
  registerRoutes(app, {
    repo, version: "test", dbPath: temp.file, dataDir: temp.dir,
    media: {} as RouteDeps["media"], booth: {} as RouteDeps["booth"], runner: {} as RouteDeps["runner"], log: () => {},
  });
  try {
    const root = repo.ensureRoot(temp.dir);
    const item = addItem(temp.db);
    const file = join(temp.dir, "example.zip");
    writeFileSync(file, "fixture");
    const present = addAsset(temp.db, item, root.id, normalizePath(file), { path: file });
    const historical = addAsset(temp.db, item, root.id, "assetvault:removed:test", {
      path: join(temp.dir, "removed.zip"), status: "trashed",
    });

    const remove = await app.inject({ method: "DELETE", url: "/api/roots/" + root.id });
    assert.equal(remove.statusCode, 200);
    assert.deepEqual((await app.inject("/api/roots")).json().roots, []);
    assert.equal(repo.getRootByPathNorm(normalizePath(temp.dir)).enabled, 0);
    assert.equal(repo.getAsset(present)?.root_id, root.id);
    assert.equal(repo.getAsset(historical)?.root_id, root.id);
    assert.equal(readFileSync(file, "utf8"), "fixture");
    assert.equal(repo.ensureRoot(temp.dir).enabled, 0);

    const restored = await app.inject({ method: "POST", url: "/api/roots", payload: { path: temp.dir } });
    assert.equal(restored.statusCode, 200);
    assert.equal(restored.json().id, root.id);
    assert.equal(restored.json().enabled, 1);
    assert.equal((await app.inject("/api/roots")).json().roots.length, 1);
    assert.deepEqual(temp.db.pragma("foreign_key_check"), []);
  } finally {
    await app.close();
    temp.close();
  }
});
