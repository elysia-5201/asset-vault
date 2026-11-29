import assert from "node:assert/strict";
import { test } from "node:test";
import Fastify from "fastify";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes, type RouteDeps } from "../../apps/server/src/http/routes";
import type { UnityMcp } from "../../apps/server/src/services/unity";
import { addAsset, addItem, addRoot, NOW, openTempDb } from "../schema/_db";

const firstGuid = "a".repeat(32);
const secondGuid = "b".repeat(32);
const thirdGuid = "c".repeat(32);
const unknownGuid = "e".repeat(32);

test("工程素材清单合并已有证据，实时核对和定位仅允许当前工程的已记录 GUID", async () => {
  const t = openTempDb();
  const app = Fastify();
  const repo = new Repo(t.db);
  const scripts: string[] = [];
  let unityResult = "";
  const unity = { async csharp(code: string) { scripts.push(code); return unityResult; } } as unknown as UnityMcp;
  registerRoutes(app, {
    repo, dbPath: t.file, dataDir: t.dir, version: "test", log: () => {}, unityForImport: () => unity,
    media: {} as RouteDeps["media"], booth: {} as RouteDeps["booth"], runner: {} as RouteDeps["runner"],
  });
  try {
    const path = "D:/Unity/Manuka";
    const projectId = repo.ensureProject("我的工程", "D:\\Unity\\Manuka\\");
    const rootId = addRoot(t.db, "D:/library");
    const itemId = addItem(t.db, { title: "测试素材" });
    const manualId = addItem(t.db, { title: "手动登记" });
    const otherId = addItem(t.db, { title: "另一工程" });
    const ignoredId = addItem(t.db, { title: "失败的导入" });
    repo.addProjectImport(projectId, manualId, null, null);
    const recordRun = (item: number, target: string, status: string, locations: unknown[], legacy = false) => {
      const source = "D:/library/" + item + ".unitypackage";
      let asset = repo.getAssetByPathNorm(source)?.id;
      if (!asset) {
        asset = addAsset(t.db, item, rootId, source);
        t.db.prepare("INSERT INTO asset_units(asset_id,item_id,rel_path,format,kind,name,created_at,updated_at) VALUES (?,?,'','unitypackage','unitypackage','测试包',?,?)")
          .run(asset, item, NOW, NOW);
      }
      const unit = repo.listUnits({ itemId: item })[0]!;
      const plan = repo.createImportPlan({ itemId: item, projectPath: target, status: "executed", precheck: {} });
      const pi = repo.addImportPlanItem({ planId: plan.id, unitId: Number(unit.id), assetId: asset, path: source });
      const run = repo.createImportRun({ planId: plan.id, projectPath: legacy ? null : target });
      const ri = repo.addImportRunItem({ runId: run.id, planItemId: pi.id, unitId: Number(unit.id) });
      repo.updateImportRunItem(ri.id, { status, detail_json: JSON.stringify({ locations }) });
      return run.id;
    };
    const reportRunId = recordRun(itemId, path.toUpperCase(), "verified", [{ guid: firstGuid, path: "Assets/Older.prefab" }]);
    recordRun(itemId, path, "partial_success", [
      { guid: firstGuid.toUpperCase(), path: "Assets/A.prefab" },
      { guid: secondGuid, path: "assets\\B.mat" },
      { guid: unknownGuid, path: "Assets/../Elsewhere.asset" },
    ], true);
    recordRun(otherId, path + "2", "verified", [{ guid: unknownGuid, path: "Assets/Unrelated.mat" }]);
    recordRun(ignoredId, path, "failed", [{ guid: unknownGuid, path: "Assets/Failed.mat" }]);
    const addRef = t.db.prepare("INSERT INTO project_refs(project_id,item_id,guid,file_path,scanned_at) VALUES (?,?,?,?,?)");
    addRef.run(projectId, itemId, firstGuid, "Assets/ScannedLater.prefab", NOW);
    addRef.run(projectId, itemId, thirdGuid, "Assets/C.png", NOW);

    const projects = (await app.inject("/api/project-inventory/projects")).json().projects;
    assert.equal(projects.length, 2);
    assert.deepEqual(projects.find((project: any) => project.name === "我的工程"), { path: "D:\\Unity\\Manuka\\", name: "我的工程" });
    const q = "?path=" + encodeURIComponent(path);
    const files = "/api/project-inventory/files" + q + "&itemId=" + itemId;
    const items = (await app.inject("/api/project-inventory" + q)).json().items;
    assert.deepEqual(items.map((item: any) => item.itemId).sort(), [itemId, manualId]);
    const item = items.find((item: any) => item.itemId === itemId);
    assert.ok(item.verifiedAt && item.partialAt && item.scannedAt);
    const report = await app.inject("/api/import-runs/" + reportRunId + "/report");
    assert.equal(report.statusCode, 200, report.body);
    assert.match(report.headers["content-disposition"]!, /assetvault-import-run-/);
    assert.equal(report.json().run.id, reportRunId);
    assert.equal(report.json().summary.byStatus.verified, 1);
    assert.equal(report.json().units[0].locations[0].guid, firstGuid);
    assert.ok(items.find((item: any) => item.itemId === manualId).recordedAt);
    const stored = await app.inject(files);
    assert.equal(stored.statusCode, 200, stored.body);
    assert.equal(stored.json().total, 3);
    assert.deepEqual(stored.json().files, [
      { guid: firstGuid, path: "Assets/A.prefab" },
      { guid: secondGuid, path: "Assets/B.mat" },
      { guid: thirdGuid, path: "Assets/C.png" },
    ]);
    assert.equal(scripts.length, 0, "普通浏览只读历史记录");

    unityResult = "Assets/Moved/A.prefab\nNOT_FOUND\nAssets/C.png";
    const checked = await app.inject(files + "&check=1");
    assert.equal(checked.statusCode, 200, checked.body);
    assert.deepEqual(checked.json().current, [
      { guid: firstGuid, state: "moved", path: "Assets/Moved/A.prefab" },
      { guid: secondGuid, state: "missing" },
      { guid: thirdGuid, state: "unchanged", path: "Assets/C.png" },
    ]);
    const bulk = await app.inject({ method: "POST", url: "/api/project-inventory/recheck", payload: { path } });
    assert.equal(bulk.statusCode, 200, bulk.body);
    assert.deepEqual({ total: bulk.json().total, unchanged: bulk.json().unchanged, moved: bulk.json().moved, missing: bulk.json().missing },
      { total: 3, unchanged: 1, moved: 1, missing: 1 });
    const exported = await app.inject("/api/project-inventory/export?path=" + encodeURIComponent(path));
    assert.equal(exported.statusCode, 200, exported.body);
    assert.match(exported.headers["content-disposition"]!, /assetvault-project-inventory/);
    assert.equal(exported.json().project.path.toLowerCase(), path.toLowerCase());
    assert.equal(exported.json().items.find((x: any) => x.itemId === itemId).files.length, 3);
    assert.match(scripts[0]!, /AssetPathToGUID\(path, AssetPathToGUIDOptions\.OnlyExistingAssets\) != guid/);
    assert.deepEqual((await app.inject(files)).json(), stored.json(), "实时核对保留记录路径");
    unityResult = "PROJECT_MISMATCH";
    assert.equal((await app.inject(files + "&check=1")).statusCode, 409);

    const locate = (guid: string) => app.inject({ method: "POST", url: "/api/project-inventory/locate", payload: { path, itemId, guid } });
    assert.equal((await locate(unknownGuid)).statusCode, 404);
    assert.equal(scripts.length, 3, "invalid recorded GUID must not invoke Unity");
    unityResult = "Assets/Moved/A.prefab";
    assert.deepEqual((await locate(firstGuid)).json(), { path: unityResult });
    assert.match(scripts[3]!, /PROJECT_MISMATCH/);

    for (let i = 0; i < 41; i++) addRef.run(projectId, manualId, i.toString(16).padStart(32, "0"), "Assets/test-" + i + ".png", NOW);
    const list = "/api/project-inventory/files" + q + "&itemId=" + manualId;
    const one = (await app.inject(list)).json();
    const two = (await app.inject(list + "&offset=" + one.nextOffset)).json();
    assert.equal(one.files.length, 40);
    assert.equal(two.files.length, 1);
    assert.equal(two.previousOffset, 0);
  } finally { await app.close(); t.close(); }
});
