import { test } from "node:test";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import Fastify from "fastify";
import { mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openTempDb, addItem, addRoot, addAsset } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes } from "../../apps/server/src/http/routes";
import { resolveLimits } from "../../apps/server/src/services/pipeline/limits";
import { buildTarGz, buildZip } from "../../packages/core/test/content/fixtures";

test("quick tree GET returns a bounded metadata preview without persisting the listing", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  const dir = mkdtempSync(join(tmpdir(), "av-tree-quick-"));
  const zipPath = join(dir, "a.zip");
  writeFileSync(zipPath, buildZip([
    { name: "Assets/Avatar.prefab", data: Buffer.from("payload") },
    { name: "Assets/Avatar.png", data: Buffer.from("image") },
  ]));
  const rootId = addRoot(t.db, "/lib");
  const itemId = addItem(t.db, { title: "quick" });
  const assetId = addAsset(t.db, itemId, rootId, "/lib/a.zip", {
    path: zipPath, container: "zip", kind: "archive", size: statSync(zipPath).size,
  });
  const app = Fastify({ logger: false });
  registerRoutes(app as any, {
    repo, media: {} as any, booth: {} as any, runner: {} as any, watcher: undefined,
    log: () => {}, version: "0.0.0-test", dbPath: "/tmp/test.db", dataDir: "/tmp",
    pipeline: null, limits: resolveLimits({}),
  } as any);
  try {
    const changes = Number((t.db.prepare("SELECT total_changes() c").get() as any).c);
    const res = await app.inject({ method: "GET", url: `/api/assets/${assetId}/tree?quick=1` });
    assert.equal(res.statusCode, 200);
    const body = JSON.parse(res.body);
    assert.equal(body.quick, true);
    assert.equal(body.ready, true);
    assert.equal(body.listing.mode, "metadata");
    assert.deepEqual(body.entries.map((e: any) => e.path), ["Assets/Avatar.prefab", "Assets/Avatar.png"]);
    assert.equal(Number((t.db.prepare("SELECT total_changes() c").get() as any).c), changes);
    assert.equal(repo.countArchiveEntries(assetId), 0);
    assert.equal((repo.getActiveAsset(assetId) as any).archive_listing, null);
  } finally {
    await app.close();
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("Unity package listing and entry preview leave no import staging files", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  const dir = mkdtempSync(join(tmpdir(), "av-package-preview-"));
  const zipPath = join(dir, "preview.zip");
  const path = "Assets/Fixture.png";
  const guid = "0123456789abcdef0123456789abcdef";
  const image = randomBytes(4096);
  const pkg = buildTarGz([
    { name: guid + "/pathname", data: Buffer.from(path) },
    { name: guid + "/asset", data: image },
  ]);
  writeFileSync(zipPath, buildZip([{ name: "preview.unitypackage", data: pkg }]));
  const rootId = addRoot(t.db, "/lib");
  const itemId = addItem(t.db, { title: "preview" });
  const assetId = addAsset(t.db, itemId, rootId, "/lib/preview.zip", {
    path: zipPath, container: "zip", kind: "archive", size: statSync(zipPath).size,
  });
  const app = Fastify({ logger: false });
  registerRoutes(app as any, {
    repo, media: {} as any, booth: {} as any, runner: {} as any,
    log: () => {}, version: "0.0.0-test", dbPath: join(dir, "test.db"), dataDir: dir,
    pipeline: null, limits: resolveLimits({}),
  } as any);
  try {
    const prefix = `/api/assets/${assetId}`;
    const listing = await app.inject({ method: "GET", url: prefix + "/unitypackage" });
    assert.equal(listing.statusCode, 200, listing.body);
    assert.deepEqual(listing.json().assets.map((entry: { assetPath: string }) => entry.assetPath), [path]);
    const entry = await app.inject({ method: "GET", url: prefix + "/entry?path=" + encodeURIComponent(path) });
    assert.equal(entry.statusCode, 200, entry.body);
    assert.deepEqual(entry.rawPayload, image);
    assert.deepEqual(readdirSync(join(dir, "unity-staging")), []);
    assert.equal(repo.listStagingFiles().length, 0);
  } finally {
    await app.close();
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
