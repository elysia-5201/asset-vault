import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import Fastify from "fastify";
import type { ProjectAssetSyncPage } from "../../packages/core/src/contracts";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes, type RouteDeps } from "../../apps/server/src/http/routes";
import { addAsset, addItem, addRoot, NOW, openTempDb } from "../schema/_db";

test("project sync indexes real file pairs and tracks additions, moves and deletions incrementally", async () => {
  const t = openTempDb();
  const app = Fastify();
  const repo = new Repo(t.db);
  registerRoutes(app, {
    repo, dbPath: t.file, dataDir: t.dir, version: "test", log: () => {},
    media: {} as RouteDeps["media"], booth: {} as RouteDeps["booth"], runner: {} as RouteDeps["runner"],
  });
  try {
    const project = join(t.dir, "Unity Project");
    const assets = join(project, "Assets");
    mkdirSync(assets, { recursive: true });
    mkdirSync(join(project, "ProjectSettings"));
    writeFileSync(join(project, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 2022.3.22f1\n");
    const guid = "a".repeat(32);
    const orphan = "b".repeat(32);
    writeFileSync(join(assets, "Avatar.prefab"), "asset fixture");
    writeFileSync(join(assets, "Avatar.prefab.meta"), "guid: " + guid);
    writeFileSync(join(assets, "orphan.mat.meta"), "guid: " + orphan);
    const asset = addAsset(t.db, addItem(t.db, { title: "My item" }), addRoot(t.db, join(t.dir, "library")),
      join(t.dir, "My item.unitypackage"), { kind: "unitypackage", container: "unitypackage" });
    repo.replaceUnityPackageAssets(asset, [{ guid, assetPath: "Assets/Avatar.prefab", type: "Prefab", size: 1, hasPreview: false }]);

    const url = "/api/project-inventory/sync";
    const q = "?path=" + encodeURIComponent(project);
    const start = await app.inject({ method: "POST", url, payload: { path: project, enabled: true } });
    assert.equal(start.statusCode, 200, start.body);
    const poll = async (condition: (page: ProjectAssetSyncPage) => boolean) => {
      const until = Date.now() + 6000;
      let result: ProjectAssetSyncPage;
      do {
        const response = await app.inject(url + q);
        assert.equal(response.statusCode, 200, response.body);
        result = response.json();
        if (condition(result)) return result;
        await delay(40);
      } while (Date.now() < until);
      assert.fail("同步状态未变更：" + JSON.stringify(result));
    };
    const refs = () => t.db.prepare("SELECT file_path FROM project_refs ORDER BY guid").all();
    const initial = await poll((page) => page.state === "watching" && page.fileCount === 1);
    assert.deepEqual(refs(), [{ file_path: "Assets/Avatar.prefab" }]);
    assert.deepEqual(initial.files, [{ path: "Assets/Avatar.prefab", guid, ambiguous: false }]);

    renameSync(join(assets, "Avatar.prefab"), join(assets, "衣服.prefab"));
    renameSync(join(assets, "Avatar.prefab.meta"), join(assets, "衣服.prefab.meta"));
    await poll((page) => page.files.some((file) => file.path === "Assets/衣服.prefab"));
    assert.deepEqual(refs(), [{ file_path: "Assets/衣服.prefab" }]);

    writeFileSync(join(assets, "orphan.mat"), "material fixture");
    await poll((page) => page.fileCount === 2);
    const filtered = (await app.inject(url + q + "&q=" + encodeURIComponent(".mat"))).json() as ProjectAssetSyncPage;
    assert.deepEqual(filtered.files, [{ path: "Assets/orphan.mat", guid: orphan, ambiguous: false }]);
    rmSync(join(assets, "衣服.prefab"));
    await poll((page) => page.fileCount === 1);
    assert.deepEqual(refs(), []);

    const stop = await app.inject({ method: "POST", url, payload: { path: project, enabled: false } });
    assert.equal(stop.json().state, "idle");
    assert.equal((await app.inject({ method: "POST", url, payload: { path: t.dir, enabled: true } })).statusCode, 400);
  } finally {
    await app.close();
    t.close();
  }
});

test("item recycling rechecks recorded project references on both deletion entry points", async () => {
  const t = openTempDb();
  const app = Fastify();
  const repo = new Repo(t.db);
  registerRoutes(app, {
    repo, dbPath: t.file, dataDir: t.dir, version: "test", log: () => {},
    media: {} as RouteDeps["media"], booth: {} as RouteDeps["booth"], runner: {} as RouteDeps["runner"],
  });
  try {
    const itemId = addItem(t.db, { title: "Referenced garment", status: "active" });
    const path = join(t.dir, "Unity");
    const projectId = t.db.prepare("INSERT INTO projects(name,path,path_norm,created_at) VALUES (?,?,?,?)")
      .run("Fixture project", path, path, NOW).lastInsertRowid;
    const url = `/api/items/${itemId}`;
    const before = await app.inject(url + "/dependencies");
    assert.equal(before.statusCode, 200, before.body);
    assert.deepEqual(before.json().projectRefs, []);

    // A reference that appeared after the user checked still blocks the mutation.
    t.db.prepare("INSERT INTO project_refs(project_id,item_id,guid,file_path,scanned_at) VALUES (?,?,?,?,?)")
      .run(projectId, itemId, "a".repeat(32), "Assets/Clothing.prefab", NOW);
    const report = await app.inject(url + "/dependencies");
    assert.equal(report.json().projectRefs[0].filePath, "Assets/Clothing.prefab");
    const deletion = await app.inject({ method: "DELETE", url });
    assert.equal(deletion.statusCode, 409, deletion.body);
    assert.equal(deletion.json().error.details.code, "ITEM_HAS_DEPENDENCIES");
    const patch = await app.inject({ method: "PATCH", url, payload: { status: "trashed" } });
    assert.equal(patch.statusCode, 409, patch.body);
    assert.equal(repo.itemRow(itemId)?.status, "active");

    t.db.prepare("DELETE FROM project_refs WHERE item_id=?").run(itemId);
    assert.equal((await app.inject({ method: "DELETE", url })).statusCode, 200);
    assert.equal(repo.itemRow(itemId)?.status, "trashed");
    assert.equal((await app.inject({ method: "POST", url: url + "/restore" })).statusCode, 200);
    assert.equal(repo.itemRow(itemId)?.status, "active");
  } finally {
    await app.close();
    t.close();
  }
});
