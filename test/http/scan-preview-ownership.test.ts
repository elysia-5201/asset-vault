import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import Fastify from "fastify";
import { Repo } from "../../apps/server/src/db/repo";
import { migrate } from "../../apps/server/src/db/migrate";
import { registerRoutes, type RouteDeps } from "../../apps/server/src/http/routes";
import { runJob } from "../../apps/server/src/jobs/runner";
import { DEFAULT_LIMITS } from "../../apps/server/src/services/pipeline/limits";
import type { ScanOwnership } from "../../packages/core/src/scan-ownership";
import { openTempDb } from "../schema/_db";
import { makeMinimalZip } from "../smoke/_lib";

function fixture(t: TestContext) {
  const temp = openTempDb();
  const dir = join(temp.dir, "downloads");
  mkdirSync(dir);
  const repo = new Repo(temp.db);
  const app = Fastify();
  const deps = {
    repo, media: {} as RouteDeps["media"], booth: {} as RouteDeps["booth"], runner: {} as RouteDeps["runner"],
    log: () => {}, version: "test", dbPath: temp.file, dataDir: temp.dir,
    limits: { ...DEFAULT_LIMITS, registerBatchSize: 1 },
  };
  registerRoutes(app, deps);
  t.after(async () => { await app.close(); temp.close(); });
  const post = (url: string, body: Record<string, unknown>) => app.inject({ method: "POST", url, payload: body });
  const pack = (name: string) => writeFileSync(join(dir, name + ".zip"), makeMinimalZip([{ name: name + ".unitypackage", data: Buffer.from("fixture") }]));
  const preview = async () => {
    const rese = await post("/api/scan/previews", { path: dir, deep: false, strategy: "full" });
    assert.equal(rese.statusCode, 202, rese.body);
    const { previewId, jobId } = rese.json();
    await runJob(deps, jobId);
    assert.equal(repo.getScanPreview(previewId).state, "ready");
    return { previewId, url: "/api/scan/previews/" + previewId };
  };
  const entries = (id: number) => repo.listScanPreviewItems(id, { change: "ownership" }).items.map((row: { item_key: string; path: string; detail_json: string }) => ({
    key: row.item_key, path: row.path, ownership: JSON.parse(row.detail_json).ownership as ScanOwnership,
  }));
  return { app, repo, db: temp.db, post, pack, preview, entries, run: (id: number) => runJob(deps, id) };
}

test("mixed downloads wait for confirmation while explicit matching BOOTH numbers can be applied in one group", async (t) => {
  const f = fixture(t);
  f.db.exec("DROP INDEX ux_apply_idem; CREATE UNIQUE INDEX ux_apply_idem ON scan_apply_runs(preview_id, IFNULL(idempotency_key,''))");
  migrate(f.db);
  const old = f.repo.createItem({ title: "backbeats", source_site: "booth", source_item_id: "8796397" });
  f.pack("otakuma_Salt.v.1.0.0");
  f.pack("backbeats_manuka");
  f.pack("backbeats_milfy");
  f.pack("Salt_8661426_model");
  f.pack("Salt_8661426_color");
  const { previewId, url } = await f.preview();
  const groups = f.entries(previewId);
  const backbeats = groups.filter((row) => row.path.includes("backbeats_"));
  assert.equal(backbeats.length, 2);
  assert.equal(new Set(backbeats.map((row) => row.ownership.group)).size, 1);
  assert.ok(backbeats.every((row) => row.ownership.review));
  assert.equal(f.repo.scanPreviewItemCounts(previewId).ownershipReview, 2);
  const evidence = await f.app.inject({ url: url + "/ownership/evidence?key=" + encodeURIComponent(backbeats[0].key) });
  assert.equal(evidence.statusCode, 200, evidence.body);
  assert.match(evidence.json().entries[0], /backbeats_.*\.unitypackage$/);
  assert.equal(f.repo.listAssets(old.id).length, 0);

  const first = await f.post(url + "/apply", { mode: "all" });
  assert.equal(first.statusCode, 202, first.body);
  assert.equal(first.json().files, 3);
  await f.run(first.json().jobId);
  assert.equal(f.repo.listAssets(f.repo.getItemBySource("booth", "8661426")!.id).length, 2);
  assert.equal(f.repo.listAssets(old.id).length, 0);
  const edited = await f.post(url + "/ownership", { action: "existing", itemId: old.id, keys: backbeats.map((row) => row.key) });
  assert.equal(edited.statusCode, 200, edited.body);
  const second = await f.post(url + "/apply", { mode: "all" });
  assert.equal(second.statusCode, 202, second.body);
  assert.equal(second.json().files, 2);
  await f.run(second.json().jobId);
  assert.equal(f.repo.listAssets(old.id).length, 2);
  assert.ok(f.repo.listAssets(old.id).every((row) => f.repo.isAssetOwnershipCorrected(row.id, old.id)));
  const otakuma = groups.find((row) => row.path.includes("otakuma"))!;
  assert.notEqual(f.repo.getAssetByPathNorm(otakuma.key)?.item_id, old.id);
});

test("merge is stable across registration batches and an edited assignment invalidates the old selection token", async (t) => {
  const f = fixture(t);
  f.pack("Salt_v1.0.0");
  f.pack("Salt_Eye_Hair_ColorPack");
  const { previewId, url } = await f.preview();
  const keys = f.entries(previewId).map((row) => row.key);
  assert.equal((await f.post(url + "/ownership", { action: "separate", keys })).statusCode, 200);
  const checked = await f.post(url + "/items", { decision: "accept", keys });
  const token = checked.json().itemCounts.selectionToken;
  assert.equal((await f.post(url + "/ownership", { action: "merge", title: "Salt 本体及色包", keys })).statusCode, 200);
  const stale = await f.post(url + "/apply", { selectionToken: token });
  assert.equal(stale.statusCode, 409);
  const version = f.repo.scanPreviewItemCounts(previewId).selectionToken;
  const applied = await f.post(url + "/apply", { selectionToken: version });
  assert.equal(applied.statusCode, 202, applied.body);
  await f.run(applied.json().jobId);
  const owners = keys.map((key) => f.repo.getAssetByPathNorm(key)?.item_id);
  assert.ok(owners[0]);
  assert.equal(new Set(owners).size, 1);
  assert.equal(f.repo.itemRow(owners[0]!).title, "Salt 本体及色包");
});

test("a source changed after enqueue cannot be registered under its earlier assignment", async (t) => {
  const f = fixture(t);
  const old = f.repo.createItem({ title: "original target" });
  f.pack("backbeats_manuka");
  const { previewId, url } = await f.preview();
  const [row] = f.entries(previewId);
  const decision = await f.post(url + "/ownership", { action: "existing", itemId: old.id, keys: [row.key] });
  assert.equal(decision.statusCode, 200, decision.body);
  const applied = await f.post(url + "/apply", { mode: "all" });
  assert.equal(applied.statusCode, 202, applied.body);
  writeFileSync(row.path, "changed");
  await f.run(applied.json().jobId);
  assert.equal(f.repo.listAssets(old.id).length, 0);
  assert.match(f.repo.listScanPreviewItems(previewId).items[0].error, /stale:/);
});
