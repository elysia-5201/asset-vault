import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import Fastify from "fastify";
import { addAsset, addAvatar, addRoot, NOW, openTempDb } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { migrate } from "../../apps/server/src/db/migrate";
import { registerLibraryHealthRoutes } from "../../apps/server/src/http/routes/library-health";
import { registerUndoRoutes } from "../../apps/server/src/http/routes/undo";
import type { OwnershipReport, OwnershipResult } from "../../packages/core/src/asset-ownership";
import { shouldSkipForOwnerConflict } from "../../apps/server/src/services/import-files";
import { runJob, type JobDeps } from "../../apps/server/src/jobs/runner";

function setup(t: TestContext) {
  const temp = openTempDb();
  migrate(temp.db);
  const repo = new Repo(temp.db);
  const app = Fastify();
  registerLibraryHealthRoutes(app, repo);
  registerUndoRoutes(app, repo);
  t.after(async () => { await app.close(); temp.close(); });
  const source = repo.createItem({ title: "otakuma 衣装セット", status: "active" });
  const root = addRoot(temp.db, "/lib");
  const keep = addAsset(temp.db, source.id, root, "/lib/otakuma_salt.zip");
  const moved = addAsset(temp.db, source.id, root, "/lib/backbeats_manuka.zip");
  const psd = addAsset(temp.db, source.id, root, "/lib/backbeats_psd.zip");
  const salt = addAvatar(temp.db, "Salt");
  const manuka = addAvatar(temp.db, "Manuka");
  repo.setItemAvatars(source.id, [salt], "manual");
  repo.setItemAvatars(source.id, [manuka], "auto");
  repo.setAssetAvatar(keep, salt, "Salt", 0.9, "Salt prefab");
  repo.setAssetAvatar(moved, manuka, "Manuka", 0.9, "Manuka prefab");
  return { app, repo, db: temp.db, source, keep, moved, psd, salt, manuka };
}

test("ownership preview, split, reference history, guard on rescan, and undo", async (t) => {
  const { app, db, repo, source, keep, moved, psd, salt, manuka } = setup(t);
  const originalCover = repo.addImage(source.id, { origin: "booth", role: "cover", source_url: "https://booth.pximg.net/i/8661426/original.jpg" });
  const project = Number(db.prepare("INSERT INTO projects(name,path,path_norm,created_at) VALUES ('test','/unity','/unity',?)").run(NOW).lastInsertRowid);
  const importId = Number(db.prepare("INSERT INTO project_imports(project_id,item_id,asset_id,imported_at,note) VALUES (?,?,?,?,?)")
    .run(project, source.id, moved, NOW, "retained note").lastInsertRowid);
  db.prepare("INSERT INTO project_refs(project_id,item_id,guid,asset_id,file_path,scanned_at) VALUES (?,?,?,?,?,?)")
    .run(project, source.id, "test-guid", moved, "Assets/backbeats.prefab", NOW);
  const unit = Number(db.prepare(`INSERT INTO asset_units(asset_id,item_id,rel_path,format,kind,name,size,created_at,updated_at)
    VALUES (?,?,'Manuka.unitypackage','unitypackage','unitypackage','Manuka',140,?,?)`).run(moved, source.id, NOW, NOW).lastInsertRowid);
  const link = Number(db.prepare(`INSERT INTO asset_version_links(item_id,asset_a_id,asset_b_id,relation,basis,created_at,updated_at)
    VALUES (?,?,?,'companion','manual',?,?)`).run(source.id, moved, psd, NOW, NOW).lastInsertRowid);
  const report = (await app.inject("/api/library-health/ownership")).json<OwnershipReport>();
  assert.equal(report.candidates.length, 1);
  const candidate = report.candidates[0]!;
  assert.deepEqual(candidate.files.find((f) => f.assetId === moved)?.evidence, ["Manuka.unitypackage"]);
  assert.equal(repo.getAsset(moved)?.item_id, source.id);
  const payload = { itemId: source.id, revision: candidate.revision, assetIds: [moved, psd],
    destination: { title: "backbeats", boothUrl: "https://booth.pm/ja/items/8796397", categoryName: "3D衣装" } };
  const linked = await app.inject({ method: "POST", url: "/api/library-health/ownership", payload: { ...payload, assetIds: [moved] } });
  assert.equal(linked.statusCode, 409, linked.body);
  assert.equal(repo.getItemBySource("booth", "8796397"), null);
  const applied = await app.inject({ method: "POST", url: "/api/library-health/ownership", payload });
  assert.equal(applied.statusCode, 200, applied.body);
  const result = applied.json<OwnershipResult>();
  assert.ok(result.galleryJobId);
  const coverUrl = "https://booth.pximg.net/i/8796397/cover.jpg";
  const galleryUrl = "https://booth.pximg.net/i/8796397/gallery.jpg";
  const deps: JobDeps = { repo, log: () => {}, booth: {
    fetchItem: async (id: string) => {
      assert.equal(id, "8796397");
      return { itemId: id, images: [{ original: coverUrl }, { original: galleryUrl }] };
    },
    fetchImage: async (url: string) => ({ bytes: Buffer.from(url) }),
  } as JobDeps["booth"], media: {
    saveImage: async (_itemId: number, bytes: Buffer) => ({
      filePath: "/cache/" + (String(bytes) === coverUrl ? "cover" : "gallery") + ".jpg", thumbPath: null,
      width: 2, height: 2, bytes: bytes.length, sha256: bytes.toString("hex"), ext: "jpg",
    }),
  } as JobDeps["media"] };
  await runJob(deps, result.galleryJobId);
  assert.equal(repo.getJob(result.galleryJobId)?.state, "done");
  assert.deepEqual(repo.listImages(result.itemId).map((image) => image.source_url), [coverUrl, galleryUrl]);
  assert.equal(repo.getItem(result.itemId)?.coverImageId, repo.listImages(result.itemId)[0].id);
  assert.equal(repo.getItem(source.id)?.coverImageId, originalCover.id);
  assert.deepEqual(repo.listAssets(source.id).map((a) => a.id), [keep]);
  assert.equal(repo.getAsset(moved)?.item_id, result.itemId);
  assert.equal(repo.getAsset(moved)?.path, "/lib/backbeats_manuka.zip");
  assert.equal(repo.getItemBySource("booth", "8796397")?.id, result.itemId);
  assert.deepEqual(repo.getItem(source.id)?.avatars.map((avatar) => avatar.id), [salt]);
  assert.deepEqual(repo.getItem(result.itemId)?.avatars.map((avatar) => avatar.id), [manuka]);
  assert.equal(repo.listItemAvatars(source.id)[0]?.source, "manual");
  const owner = (table: string, id: number) => (db.prepare(`SELECT item_id FROM ${table} WHERE id=?`).get(id) as { item_id: number }).item_id;
  assert.equal(owner("asset_units", unit), result.itemId);
  assert.equal(owner("asset_version_links", link), result.itemId);
  assert.equal(owner("project_imports", importId), result.itemId);
  assert.deepEqual(db.prepare("SELECT item_id, file_path FROM project_refs").get(), { item_id: result.itemId, file_path: "Assets/backbeats.prefab" });
  assert.equal(shouldSkipForOwnerConflict(repo, source.id, "/lib/backbeats_manuka.zip").skip, true);
  assert.equal(shouldSkipForOwnerConflict(repo, result.itemId, "/lib/otakuma_salt.zip").skip, true);
  const stale = await app.inject({ method: "POST", url: "/api/library-health/ownership", payload });
  assert.equal(stale.statusCode, 409);
  const undo = await app.inject({ method: "POST", url: "/api/undo/" + result.undoId, payload: { confirm: true } });
  assert.equal(undo.statusCode, 200, undo.body);
  assert.equal(repo.getAsset(moved)?.item_id, source.id);
  assert.equal(owner("asset_units", unit), source.id);
  assert.equal(owner("asset_version_links", link), source.id);
  assert.equal(owner("project_imports", importId), source.id);
  assert.deepEqual(db.prepare("SELECT item_id, file_path FROM project_refs").get(), { item_id: source.id, file_path: "Assets/backbeats.prefab" });
  assert.equal(repo.itemRow(result.itemId).status, "trashed");
  assert.equal(repo.getItemBySource("booth", "8796397"), null);
  assert.equal(repo.listImages(result.itemId).length, 0);
  assert.equal(repo.getItem(source.id)?.coverImageId, originalCover.id);
  assert.equal(repo.isAssetOwnershipCorrected(keep, source.id), false);
  assert.deepEqual(db.pragma("foreign_key_check"), []);
});

test("resolve to an existing item, and refuse undo after a moved file changes", async (t) => {
  const { app, db, repo, source, moved } = setup(t);
  const destination = repo.createItem({ title: "backbeats", status: "active" });
  const candidate = (await app.inject("/api/library-health/ownership?q=" + source.id)).json<OwnershipReport>().candidates[0]!;
  const applied = await app.inject({ method: "POST", url: "/api/library-health/ownership", payload: {
    itemId: source.id, revision: candidate.revision, assetIds: [moved], destination: { itemId: destination.id },
  } });
  assert.equal(applied.statusCode, 200, applied.body);
  db.prepare("UPDATE assets SET size=size+1 WHERE id=?").run(moved);
  const undo = await app.inject({ method: "POST", url: "/api/undo/" + applied.json<OwnershipResult>().undoId, payload: { confirm: true } });
  assert.equal(undo.statusCode, 409, undo.body);
  assert.equal(repo.getAsset(moved)?.item_id, destination.id);
});
