/**
 * task-42：导入执行走 Job（202 {jobId,planId} / 重复 409 / 失败不自动重试 / 成功写 run）。
 */
import { test, describe, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import Fastify from "fastify";
import { openTempDb, addItem, addRoot, addAsset, type TempDb } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes } from "../../apps/server/src/http/routes";
import { resolveLimits } from "../../apps/server/src/services/pipeline/limits";
import { analyzeItemStructure, cancelImportRun, canTransitionRunItem, confirmImportPlan, createImportPlan, executeImportPlan, getPlanView, precheckImportPlan } from "../../apps/server/src/services/structure";
import { runJob, type JobDeps } from "../../apps/server/src/jobs/runner";
import type { UnityMcp } from "../../apps/server/src/services/unity";
import { checkProjectImportDiff, finishImportFolderRename, prepareImportFolderRename } from "../../apps/server/src/services/unity-import-location";
import { readArchiveEntry } from "../../packages/core/src/archive/list";
import { listUnityPackage } from "../../packages/core/src/unitypackage";
import { sha256Buffer } from "../../packages/core/src/hash";

let t: TempDb; let repo: Repo; let itemId: number; let rootId: number; let dir: string; let project: string;
beforeEach(() => {
  t = openTempDb(); repo = new Repo(t.db); rootId = addRoot(t.db, "/lib"); itemId = addItem(t.db, { title: "job import" });
  dir = mkdtempSync(join(tmpdir(), "av-execjob-"));
  project = join(dir, "UnityProject"); mkdirSync(join(project, "Assets"), { recursive: true });
});
afterEach(() => { t.close(); rmSync(dir, { recursive: true, force: true }); });

const GUID_HEX = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
function writeProjectAsset(name: string, guid: string) {
  const path = join(project, "Assets", name);
  writeFileSync(path, "fixture");
  writeFileSync(path + ".meta", "fileFormatVersion: 2\nguid: " + guid + "\n");
}
async function readyPlan(guid = GUID_HEX, pkgName = "pkg.unitypackage") {
  const pkg = join(dir, pkgName); writeFileSync(pkg, Buffer.alloc(12, 1));
  const a = addAsset(t.db, itemId, rootId, pkg, { kind: "unitypackage", container: "unitypackage", path: pkg, path_norm: pkg, size: 12, mtime: "2026-10-02T00:00:00.000Z", sha256: "abcdef0123456789" });
  repo.replaceUnityPackageAssets(a, [{ guid, assetPath: "Assets/Thing.fbx", type: "Model", size: 1, hasPreview: false }]);
  t.db.prepare("UPDATE assets SET index_state='done' WHERE id=?").run(a);
  await analyzeItemStructure(repo, itemId);
  const unit = repo.listUnits({ itemId }).find((u) => Number(u.asset_id) === a && u.importable)!;
  const view = await createImportPlan(repo, { unitIds: [Number(unit.id)], projectPath: project });
  assert.equal(view.plan.status, "ready");
  return { plan: view.plan, unit };
}
const fakeUnity = (opts: { fail?: boolean } = {}) => ({
  endpoint: "fake", serverName: "fake",
  async csharp(code: string) {
    if (opts.fail) throw Object.assign(new Error("connect refused"), { code: "UPSTREAM_ERROR" });
    if (code.includes("Application.dataPath")) return project + "/Assets|" + project + "|2022.3|0|0|";
    if (code.includes("AssetDatabase.ImportPackage")) return "QUEUED|fake|1";
    return "";
  },
  async call() { return { isError: false, text: "", structured: { data: [] } }; },
});
const deps = (unity: any): JobDeps => ({ repo, media: {} as any, booth: {} as any, log: () => {}, unity: unity as any, dataDir: dir, limits: resolveLimits({}) });
const routeApp = (unity?: ReturnType<typeof fakeUnity>) => {
  const app = Fastify({ logger: false });
  registerRoutes(app as any, {
    repo, media: {} as any, booth: {} as any, runner: {} as any, log: () => {}, version: "test",
    dbPath: join(dir, "t.db"), dataDir: dir, pipeline: null, limits: resolveLimits({}),
    ...(unity ? { unityForImport: () => unity as unknown as UnityMcp } : {}),
  } as any);
  return app;
};

test("复现恢复预检锁定报告原包，并且需完成工程冲突检查才能确认", async () => {
  const pkg = join(dir, "Manuka.unitypackage");
  const bytes = await readArchiveEntry(join("test", "fixtures", "structure", "out", "A_multi_container.zip"), "MANUKA_clothing/MANUKA.unitypackage");
  writeFileSync(pkg, bytes);
  const assetId = addAsset(t.db, itemId, rootId, pkg, { kind: "unitypackage", container: "unitypackage", path: pkg });
  const packageItems = (await listUnityPackage(pkg)).assets;
  repo.replaceUnityPackageAssets(assetId, packageItems);
  t.db.prepare("UPDATE assets SET index_state='done' WHERE id=?").run(assetId);
  await analyzeItemStructure(repo, itemId);
  const unit = repo.listUnits({ itemId }).find((u) => u.importable)!;
  assert.ok(unit);
  const recoverySource = { assetId, relPath: unit.rel_path, sha256: sha256Buffer(bytes) };
  const input = { unitIds: [unit.id], projectPath: project, recoverySource };
  const unity = fakeUnity();
  let calls = 0;
  let output = "PROJECT_MISMATCH";
  unity.csharp = async (code) => { assert.match(code, /PROJECT_MISMATCH/); calls++; return output; };
  const app = routeApp(unity);
  const planCount = () => Number(t.db.prepare("SELECT COUNT(*) FROM import_plans").pluck().get());
  const precheck = (payload: unknown) => app.inject({ method: "POST", url: "/api/import-plans", payload: JSON.stringify(payload), headers: { "content-type": "application/json" } });
  try {
    const badPath = await precheck({ ...input, recoverySource: { ...recoverySource, relPath: "other.unitypackage" } });
    assert.equal(badPath.statusCode, 409, badPath.body);
    assert.equal(badPath.json().error.code, "RECOVERY_SOURCE_MISMATCH");
    writeFileSync(pkg, Buffer.concat([bytes, Buffer.from("different bytes")]));
    const stale = await precheck(input);
    assert.equal(stale.statusCode, 409, stale.body);
    assert.equal(stale.json().error.code, "RECOVERY_SOURCE_CHANGED");
    assert.equal(calls, 0);
    assert.equal(planCount(), 0);
    writeFileSync(pkg, bytes);

    const unavailable = await precheck(input);
    assert.equal(unavailable.statusCode, 201, unavailable.body);
    assert.equal(unavailable.json().precheck.projectDiffs[0].state, "unavailable");
    assert.throws(() => confirmImportPlan(repo, unavailable.json().plan.id, { riskAck: true }), { code: "PROJECT_DIFF_UNAVAILABLE" });
    output = "existing";
    const assetPath = join(project, packageItems[0].assetPath);
    mkdirSync(dirname(assetPath), { recursive: true });
    writeFileSync(assetPath, "original");
    writeFileSync(assetPath + ".meta", "guid: " + packageItems[0].guid + "\n");
    const verified = await precheck(input);
    assert.equal(verified.statusCode, 201, verified.body);
    const { plan, precheck: evidence } = verified.json();
    assert.equal(evidence.projectDiffs[0].existing, 1);
    assert.deepEqual(evidence.recoverySource, recoverySource);
    assert.throws(() => confirmImportPlan(repo, plan.id), { code: "RISK_REQUIRES_ACK" });
    assert.equal(repo.getImportPlan(plan.id).user_confirmed, 0);
    assert.ok(!repo.latestImportRun(plan.id));
  } finally { await app.close(); }
});

test("改名预览显示路径与冲突，已验证导入可补做改名", async () => {
  const pkg = join(dir, "Manuka.unitypackage");
  const source = await readArchiveEntry(
    join("test", "fixtures", "structure", "out", "A_multi_container.zip"),
    "MANUKA_clothing/MANUKA.unitypackage",
  );
  writeFileSync(pkg, source);
  const listing = await listUnityPackage(pkg);
  const [entry] = listing.assets;
  assert.equal(entry?.assetPath, "Assets/Manuka/Manuka_body.fbx");
  const assetId = addAsset(t.db, itemId, rootId, pkg, { kind: "unitypackage", container: "unitypackage", path: pkg, path_norm: pkg });
  repo.replaceUnityPackageAssets(assetId, listing.assets);
  t.db.prepare("UPDATE assets SET index_state='done' WHERE id=?").run(assetId);
  await analyzeItemStructure(repo, itemId);
  const unit = repo.listUnits({ itemId }).find((u) => u.importable)!;
  const input = { unitIds: [Number(unit.id)], projectPath: project, rootFolderName: "新外套" };
  const original = join(project, "Assets", "Manuka");
  const renamed = join(project, "Assets", input.rootFolderName);
  let containsOtherAssets = false;
  let moves = 0;
  let imports = 0;
  let editorMismatch = false;
  let currentPath = "Assets/新外套/Manuka_body.fbx";
  const unity = fakeUnity();
  unity.csharp = async (code) => {
    if (code.includes("var paths = new System.Collections.Generic.List<string>()")) {
      assert.ok(code.includes("PROJECT_MISMATCH"));
      assert.ok(!code.includes("Selection.activeObject"), "status checks leave the current Unity selection alone");
      return editorMismatch ? "PROJECT_MISMATCH" : currentPath || "NOT_FOUND";
    }
    if (code.includes("EditorGUIUtility.PingObject")) return currentPath || "NOT_FOUND";
    if (code.includes("AssetDatabase.MoveAsset(")) {
      if (containsOtherAssets) return "UNEXPECTED_CONTENT";
      moves++;
      renameSync(original, renamed);
      return "AV_IMPORT_RENAMED";
    }
    if (code.includes("AV_IMPORT_RENAME_READY")) {
      assert.match(code, /if \(System\.IO\.Directory\.Exists\(source\)\) \{[\s\S]*?EnumerateFileSystemEntries\(dir\)[\s\S]*?UNEXPECTED_CONTENT/);
      assert.match(code, /if \(targetExists\) return "TARGET_OCCUPIED"/);
      return containsOtherAssets ? "UNEXPECTED_CONTENT" : "AV_IMPORT_RENAME_READY";
    }
    if (code.includes("AssetDatabase.ImportPackage")) {
      imports++;
      assert.ok(code.includes("PROJECT_MISMATCH"));
      mkdirSync(original, { recursive: true });
      writeFileSync(join(original, "Manuka_body.fbx"), "fixture");
      writeFileSync(join(original, "Manuka_body.fbx.meta"), "guid: " + entry!.guid + "\n");
      return "QUEUED|fixture|1";
    }
    if (code.includes("Application.dataPath")) return project + "/Assets|" + project + "|2022.3|0|0|";
    throw new Error("Unexpected C# call");
  };
  const app = routeApp(unity);
  try {
    const invalid = await app.inject({ method: "POST", url: "/api/import-plans", payload: { ...input, rootFolderName: "../other" } });
    assert.equal(invalid.statusCode, 400);
    const request = await app.inject({ method: "POST", url: "/api/import-plans", payload: input });
    assert.equal(request.statusCode, 201, request.body);
    assert.equal(request.json().precheck.rootFolderName, input.rootFolderName);
    assert.deepEqual(request.json().precheck.folderRenamePreview, {
      status: "ready", from: "Assets/Manuka", to: "Assets/新外套", message: "导入后核对目录并改名",
    });
    assert.equal(imports + moves, 0, "预览没有 Unity 写入");
    const run = await executeImportPlan({ repo, unity: unity as any, stagingDir: join(dir, "stage"), waitMs: 0 }, request.json().plan.id);
    assert.equal(run.run.status, "verified");
    assert.equal(moves, 1);
    assert.deepEqual(readFileSync(pkg), source);
    const detail = JSON.parse(run.items[0].detail_json);
    assert.equal(detail.folderRename.status, "renamed");
    assert.deepEqual(detail.locations, [{ guid: entry!.guid, path: "Assets/新外套/Manuka_body.fbx" }]);
    const unrelated = await app.inject({ method: "POST", url: "/api/import-runs/" + run.run.id + "/locate", payload: { guid: GUID_HEX } });
    assert.equal(unrelated.statusCode, 404);

    rmSync(renamed, { recursive: true });
    mkdirSync(original);
    const otherAsset = join(original, "other.prefab");
    writeFileSync(otherAsset, "another package");
    containsOtherAssets = true;
    const next = await app.inject({ method: "POST", url: "/api/import-plans", payload: input });
    assert.equal(next.statusCode, 201, next.body);
    assert.equal(next.json().precheck.folderRenamePreview.status, "skipped");
    assert.equal(next.json().precheck.folderRenamePreview.to, "Assets/新外套");
    assert.match(next.json().precheck.folderRenamePreview.message, /其他|之外/);
    rmSync(otherAsset);
    containsOtherAssets = false;
    const imported = await executeImportPlan({ repo, unity: unity as any, stagingDir: join(dir, "stage"), waitMs: 0 }, next.json().plan.id);
    const nextDetail = JSON.parse(imported.items[0].detail_json);
    assert.equal(imported.run.status, "verified");
    assert.equal(moves, 1);
    assert.equal(nextDetail.folderRename.status, "skipped");
    assert.match(nextDetail.folderRename.message, /其他|之外/);
    assert.deepEqual(nextDetail.locations, [{ guid: entry!.guid, path: entry!.assetPath }]);

    const runUrl = "/api/import-runs/" + imported.run.id;
    assert.equal((await app.inject(runUrl)).json().retryFolderName, input.rootFolderName);
    const retryUrl = runUrl + "/retry-folder-rename";
    writeFileSync(otherAsset, "another package");
    containsOtherAssets = true;
    const shared = await app.inject({ method: "POST", url: retryUrl });
    assert.equal(shared.statusCode, 200, shared.body);
    assert.equal(JSON.parse(shared.json().items[0].detail_json).folderRename.status, "skipped");
    assert.equal(readFileSync(otherAsset, "utf8"), "another package");
    rmSync(otherAsset);
    containsOtherAssets = false;
    writeFileSync(pkg, "changed source");
    const changed = await app.inject({ method: "POST", url: retryUrl });
    assert.equal(changed.statusCode, 409, changed.body);
    assert.equal(changed.json().error.code, "SOURCE_CHANGED");
    writeFileSync(pkg, source);
    const responses = await Promise.all([app.inject({ method: "POST", url: retryUrl }), app.inject({ method: "POST", url: retryUrl })]);
    for (const moved of responses) {
      assert.equal(moved.statusCode, 200, moved.body);
      assert.equal(moved.json().run.status, "verified");
      assert.equal(moved.json().retryFolderName, undefined);
      const updated = JSON.parse(moved.json().items[0].detail_json);
      assert.equal(updated.folderRename.status, "renamed");
      assert.deepEqual(updated.locations, [{ guid: entry!.guid, path: "Assets/新外套/Manuka_body.fbx" }]);
    }
    assert.equal(imports, 2, "补做改名不重导素材");
    assert.equal(moves, 2);

    const check = () => app.inject({ method: "POST", url: runUrl + "/location-status", payload: { unitId: String(unit.id) } });
    const expected = (state: string) => ({ locations: [{ guid: entry!.guid, state, ...(currentPath ? { path: currentPath } : {}) }] });
    assert.deepEqual((await check()).json(), expected("unchanged"));
    currentPath = "Assets/ManuallyMoved/Manuka_body.fbx";
    assert.deepEqual((await check()).json(), expected("moved"));
    const located = await app.inject({ method: "POST", url: runUrl + "/locate", payload: { guid: entry!.guid } });
    assert.deepEqual(located.json(), { path: currentPath });
    currentPath = "";
    assert.deepEqual((await check()).json(), expected("missing"));
    editorMismatch = true;
    assert.equal((await check()).statusCode, 409, "opening a different project is not a missing asset");
  } finally { await app.close(); }
});

test("嵌套素材改名选中 Assets 一级目录", async () => {
  const from = "Assets/GranchiochanShop";
  const to = "Assets/尾饰";
  const entries = [
    { guid: "a".repeat(32), path: from, isFolder: true },
    { guid: "b".repeat(32), path: from + "/Tail snowDome", isFolder: true },
    { guid: "c".repeat(32), path: from + "/Tail snowDome/Prefab/Tail.prefab", isFolder: false },
  ];
  const scripts: string[] = [];
  const unity = {
    async csharp(code: string) {
      scripts.push(code);
      return code.includes("AssetDatabase.MoveAsset(") ? "AV_IMPORT_RENAMED" : "AV_IMPORT_RENAME_READY";
    },
  } as UnityMcp;
  const move = await prepareImportFolderRename(unity, project, "尾饰", entries);
  if ("reason" in move) assert.fail(move.reason);
  assert.deepEqual(move, { from, to });
  const result = await finishImportFolderRename(unity, project, move, entries);
  assert.equal(result.status, "renamed");
  assert.equal(scripts.length, 2);
  for (const script of scripts) {
    assert.ok(script.includes(Buffer.from(from, "utf8").toString("base64")));
    assert.ok(script.includes(Buffer.from(to, "utf8").toString("base64")));
    assert.match(script, /AssetPathToGUID\(toPath, AssetPathToGUIDOptions\.OnlyExistingAssets\)/);
  }
  const split = await prepareImportFolderRename(unity, project, "尾饰", [...entries,
    { guid: "d".repeat(32), path: "Assets/OtherShop/Extra.prefab", isFolder: false },
  ]);
  assert.match("reason" in split ? split.reason : "", /一级目录/);
  assert.equal(scripts.length, 2, "多个根目录时不请求 Unity 改名");
});

test("工程差异区分新增与既有 GUID，且执行前出现的新冲突会拦截导入", async () => {
  const pkg = join(dir, "Manuka.unitypackage");
  writeFileSync(pkg, await readArchiveEntry(
    join("test", "fixtures", "structure", "out", "A_multi_container.zip"), "MANUKA_clothing/MANUKA.unitypackage",
  ));
  const listing = await listUnityPackage(pkg);
  const path = listing.assets[0]!.assetPath;
  const assetId = addAsset(t.db, itemId, rootId, pkg, { kind: "unitypackage", container: "unitypackage", path: pkg, path_norm: pkg });
  repo.replaceUnityPackageAssets(assetId, listing.assets);
  t.db.prepare("UPDATE assets SET index_state='done' WHERE id=?").run(assetId);
  await analyzeItemStructure(repo, itemId);
  const unit = repo.listUnits({ itemId }).find((entry) => entry.importable)!;
  const input = { unitIds: [Number(unit.id)], projectPath: project, previewProjectDiff: true };
  const unity = fakeUnity();
  let state = "new";
  let imports = 0;
  unity.csharp = async (code) => {
    if (code.includes("parentFile")) {
      assert.match(code, /PROJECT_MISMATCH/);
      assert.doesNotMatch(code, /ImportPackage|MoveAsset/);
      return state;
    }
    if (code.includes("AssetDatabase.ImportPackage")) imports++;
    return project + "/Assets|" + project + "|2022.3|0|0|";
  };
  const app = routeApp(unity);
  const create = () => app.inject({ method: "POST", url: "/api/import-plans", payload: input });
  try {
    const ready = await create();
    assert.equal(ready.statusCode, 201, ready.body);
    assert.deepEqual(ready.json().precheck.projectDiffs, [
      { unitId: Number(unit.id), state: "checked", added: 1, existing: 0, conflicts: 0, examples: [{ kind: "new", path }] },
    ]);
    const drift = (await create()).json();
    state = "existing";
    const onDisk = join(project, path);
    mkdirSync(dirname(onDisk), { recursive: true });
    writeFileSync(onDisk, "first version");
    writeFileSync(onDisk + ".meta", "guid: " + listing.assets[0].guid + "\n");
    const existing = (await create()).json();
    assert.equal(existing.precheck.projectDiffs[0].existing, 1);
    assert.notEqual(existing.plan.status, "blocked");
    assert.throws(() => confirmImportPlan(repo, existing.plan.id), /riskAck/);
    const driftRun = await executeImportPlan({ repo, unity: unity as unknown as UnityMcp, stagingDir: join(dir, "stage-drift"), waitMs: 0 }, drift.plan.id);
    assert.equal(driftRun.run.status, "failed");
    assert.match(driftRun.items[0].error, /待覆盖.*已变化/);
    assert.equal(imports, 0);
    for (const file of [onDisk, onDisk + ".meta"]) {
      const confirmed = (await create()).json();
      confirmImportPlan(repo, confirmed.plan.id, { riskAck: true });
      writeFileSync(file, Buffer.concat([readFileSync(file), Buffer.from("\nchanged after confirmation\n")]));
      const changed = await executeImportPlan({ repo, unity: unity as unknown as UnityMcp, stagingDir: join(dir, "changed"), waitMs: 0 }, confirmed.plan.id);
      assert.equal(changed.run.status, "failed");
      assert.match(changed.items[0].error, /待覆盖.*已变化/);
      assert.equal(imports, 0);
    }
    state = "moved\tAssets/Elsewhere/Manuka_body.fbx";
    const blocked = (await create()).json();
    assert.equal(blocked.plan.status, "blocked");
    assert.equal(blocked.precheck.projectDiffs[0].examples[0].currentPath, "Assets/Elsewhere/Manuka_body.fbx");
    const run = await executeImportPlan({ repo, unity: unity as any, stagingDir: join(dir, "stage"), waitMs: 0 }, ready.json().plan.id);
    assert.equal(run.run.status, "failed");
    assert.match(run.items[0].error, /冲突/);
    assert.equal(JSON.parse(run.items[0].detail_json).possible_side_effect, false);
    assert.equal(imports, 0);
    state = "PROJECT_MISMATCH";
    assert.equal((await create()).json().precheck.projectDiffs[0].state, "unavailable");
  } finally { await app.close(); }
});

test("工程差异分批核对大包，后续批次的冲突仍会阻止导入", async () => {
  const entries = Array.from({ length: 502 }, (_, index) => ({
    guid: index.toString(16).padStart(32, "0"),
    path: "Assets/Fixture/Item" + index + ".prefab",
    isFolder: false,
  }));
  const lengths: number[] = [];
  const client = { async csharp(code: string) {
    const manifest = /FromBase64String\("([^"]+)"\)\)\.Split/.exec(code)?.[1];
    assert.ok(manifest);
    const length = Buffer.from(manifest, "base64").toString("utf8").split("\n").length;
    lengths.push(length);
    return Array.from({ length }, (_, index) => lengths.length === 2 && index === 1 ? "occupied" : "new").join("\n");
  } } as UnityMcp;
  const diff = await checkProjectImportDiff(client, project, entries);
  assert.deepEqual(lengths, [500, 2]);
  assert.equal(diff.state, "checked");
  assert.equal(diff.conflicts, 1);
  assert.deepEqual(diff.examples[0], { kind: "occupied", path: entries[501]!.path });
});

  test("execution stops before Unity import when the fresh project diff is unavailable", async () => {
    const pkg = join(dir, "FreshDiff.unitypackage");
    writeFileSync(pkg, await readArchiveEntry(
      join("test", "fixtures", "structure", "out", "A_multi_container.zip"), "MANUKA_clothing/MANUKA.unitypackage",
    ));
    const listing = await listUnityPackage(pkg);
    const assetId = addAsset(t.db, itemId, rootId, pkg, { kind: "unitypackage", container: "unitypackage", path: pkg, path_norm: pkg });
    repo.replaceUnityPackageAssets(assetId, listing.assets);
    t.db.prepare("UPDATE assets SET index_state='done' WHERE id=?").run(assetId);
    await analyzeItemStructure(repo, itemId);
    const unit = repo.listUnits({ itemId }).find((entry) => entry.importable)!;
    let state = "new";
    let imports = 0;
    const unity: any = fakeUnity();
    unity.csharp = async (code: string) => {
      if (code.includes("parentFile")) return state;
      if (code.includes("AssetDatabase.ImportPackage")) imports++;
      return project + "/Assets|" + project + "|2022.3|0|0|";
    };
    const plan = await createImportPlan(repo, {
      unitIds: [Number(unit.id)], projectPath: project, previewProjectDiff: true,
    }, unity);
    assert.equal(plan.plan.status, "ready");
    state = "PROJECT_MISMATCH";

    const result = await executeImportPlan({ repo, unity, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.plan.id);

    assert.equal(result.run.status, "failed");
    assert.equal(JSON.parse(result.items[0].detail_json).possible_side_effect, false);
    assert.equal(imports, 0);
  });

describe("execute → job", () => {
  test("POST execute 返回 202 {jobId,planId}，job payload=planId；重复 execute 409", async () => {
    const { plan } = await readyPlan();
    const app = routeApp();
    const r1 = await app.inject({ method: "POST", url: "/api/import-plans/" + plan.id + "/execute" });
    assert.equal(r1.statusCode, 202);
    const body = JSON.parse(r1.body);
    assert.equal(body.planId, plan.id);
    assert.ok(body.jobId > 0);
    const job = repo.getJob(body.jobId)!;
    assert.equal(job.kind, "import");
    assert.equal(job.item_id, plan.item_id);
    assert.equal(JSON.parse(job.payload!).planId, plan.id);
    assert.equal(job.state, "queued");
    const r2 = await app.inject({ method: "POST", url: "/api/import-plans/" + plan.id + "/execute" });
    assert.equal(r2.statusCode, 409);
    assert.equal(JSON.parse(r2.body).error.code, "CONFLICT");
    assert.equal(repo.getImportPlan(plan.id).status, "ready", "路由不产生副作用（只建 job）");
    const gp = await app.inject({ method: "GET", url: "/api/import-plans/" + plan.id });
    const pv = JSON.parse(gp.body);
    assert.equal(pv.run_id, null, "未执行时 run_id=null");
    assert.equal(pv.latestRun, null);
  });

  test("执行中：plan.status=running，PlanView.run_id 指向当前 run", async () => {
    const { plan } = await readyPlan();
    writeProjectAsset("Thing.fbx", GUID_HEX);
    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    const unity: any = fakeUnity();
    unity.csharp = async (code: string) => {
      if (code.includes("Application.dataPath")) return project + "/Assets|" + project + "|2022.3|0|0|";
      if (code.includes("AssetDatabase.ImportPackage")) { await gate; return "QUEUED|fake|1"; }
      return "";
    };
    const exec = executeImportPlan({ repo, unity, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.id);
    const deadline = Date.now() + 3000;
    let view: any = null;
    while (Date.now() < deadline) {
      view = getPlanView(repo, plan.id);
      if (view && view.run_id && view.plan.status === "running") break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.ok(view && view.run_id, "执行中必须能拿到 run_id");
    assert.equal(view.plan.status, "running");
    assert.equal(view.latestRun.id, view.run_id);
    assert.equal(view.latestRun.status, "running");
    release();
    const result = await exec;
    assert.equal(result.run.status, "verified");
    assert.equal(repo.getImportPlan(plan.id).status, "executed");
  });

  test("runner 成功：run_items verified + plan executed（命令完成与验证分离）", async () => {
    const { plan } = await readyPlan();
    writeProjectAsset("Thing.fbx", GUID_HEX);
    const job = repo.createJob("import", plan.item_id, { planId: plan.id }, 40);
    const claimed = repo.claimNextJob("test-holder", { leaseMs: 60_000 })!;
    assert.equal(claimed.id, job.id);
    await runJob(deps(fakeUnity()), job.id, { lease: { holder: "test-holder", token: claimed.lease_token } });
    const after = repo.getJob(job.id)!;
    assert.equal(after.state, "done");
    assert.equal(after.attempts, 1, "attempts=1，不允许自动重试");
    assert.equal(repo.getImportPlan(plan.id).status, "executed");
    assert.throws(() => precheckImportPlan(repo, plan.id), /不可执行/, "已执行计划不得再次执行（防重复外部导入）");
    const run = repo.latestImportRun(plan.id)!;
    assert.equal(run.status, "verified");
    const items = repo.listImportRunItems(run.id);
    assert.equal(items.length, 1);
    assert.equal(items[0].status, "verified");
    const detail = JSON.parse(items[0].detail_json);
    assert.equal(detail.missing, 0, "GUID 验证必须无缺失");
    assert.ok(detail.found >= 1);
    const app = routeApp();
    const gp = await app.inject({ method: "GET", url: "/api/import-plans/" + plan.id });
    const pv = JSON.parse(gp.body);
    assert.equal(pv.run_id, run.id, "PlanView.run_id 指向最新 run");
    assert.equal(pv.latestRun.id, run.id);
    assert.equal(pv.latestRun.status, "verified");
    assert.equal(pv.plan.status, "executed");
  });

  test("runner 失败：job failed、plan failed，不自动创建重试作业", async () => {
    const { plan } = await readyPlan();
    const job = repo.createJob("import", plan.item_id, { planId: plan.id }, 40);
    await runJob(deps(fakeUnity({ fail: true })), job.id);
    assert.equal(repo.getJob(job.id)!.state, "failed");
    assert.equal(repo.getImportPlan(plan.id).status, "failed");
    const retries = (t.db.prepare("SELECT COUNT(*) c FROM jobs WHERE kind='import'").get() as any).c;
    assert.equal(retries, 1, "失败后不得自动生成新的 import 作业（外部副作用禁止自动重试）");
    // task-46：前置失败也必须留下 failed run + 逐项 run_item + 可读错误
    const run = repo.latestImportRun(plan.id);
    assert.ok(run, "Unity 离线也必须创建 failed run");
    assert.equal(run.status, "failed");
    const runItems = repo.listImportRunItems(run.id);
    assert.equal(runItems.length, 1, "每个 plan_item 都要有 failed run_item");
    assert.equal(runItems[0].status, "failed");
    assert.match(String(runItems[0].error), /^[A-Z_]+: .*connect refused|^UPSTREAM_ERROR:/);
    const view = getPlanView(repo, plan.id)!;
    assert.equal(view.run_id, run.id);
    assert.equal(view.lastError?.code, "UPSTREAM_ERROR");
    assert.match(String(view.lastError?.message), /connect refused/);
  });

  test("task-51：≤500 GUID 全量验证 → verified/all/checked=expected", async () => {
    const { plan } = await readyPlan();
    writeProjectAsset("Thing.fbx", GUID_HEX);
    const res = await executeImportPlan({ repo, unity: fakeUnity() as any, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.id);
    assert.equal(res.run.status, "verified");
    assert.equal(res.run.verification_scope, "all");
    assert.equal(res.run.checked_count, 1);
    assert.equal(res.run.expected_count, 1);
    const detail = JSON.parse(res.items[0].detail_json);
    assert.equal(detail.missing, 0);
    assert.equal(detail.checked, 1);
    assert.equal(detail.expected, 1);
  });

  test("task-51：>500 GUID 抽样 500 → verification_scope=sampled", async () => {
    const { plan } = await readyPlan();
    const assets = Array.from({ length: 600 }, (_, i) => ({ guid: String(i).padStart(8, "0") + "0".repeat(24), assetPath: "Assets/F" + i + ".fbx", type: "Model", size: 1, hasPreview: false }));
    const first = repo.listAssets(plan.item_id)[0];
    repo.replaceUnityPackageAssets(first.id, assets);
    for (let i = 0; i < 600; i++) writeProjectAsset("F" + i + ".fbx", assets[i].guid);
    const res = await executeImportPlan({ repo, unity: fakeUnity() as any, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.id);
    assert.equal(res.run.status, "verified");
    assert.equal(res.run.verification_scope, "sampled");
    assert.equal(res.run.checked_count, 500);
    assert.equal(res.run.expected_count, 600);
    const detail = JSON.parse(res.items[0].detail_json);
    assert.equal(detail.verificationScope, "sampled");
    assert.equal(detail.missing, 0);
  });

  test("task-51：缺 GUID → partial_success；工程不可读 → unknown", async () => {
    const { plan } = await readyPlan();
    // 3 个期望只落 2 个
    const a = repo.listAssets(plan.item_id)[0];
    repo.replaceUnityPackageAssets(a.id, [
      { guid: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", assetPath: "Assets/A.fbx", type: "Model", size: 1, hasPreview: false },
      { guid: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", assetPath: "Assets/B.fbx", type: "Model", size: 1, hasPreview: false },
      { guid: "cccccccccccccccccccccccccccccccc", assetPath: "Assets/C.fbx", type: "Model", size: 1, hasPreview: false },
    ]);
    writeProjectAsset("A.fbx", "a".repeat(32));
    writeProjectAsset("B.fbx", "b".repeat(32));
    const res = await executeImportPlan({ repo, unity: fakeUnity() as any, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.id);
    assert.equal(res.run.status, "partial_success");
    assert.equal(res.items[0].status, "partial_success");
    assert.equal(JSON.parse(res.items[0].detail_json).missing, 1);

    const { plan: p2 } = await readyPlan(GUID_HEX, "pkg2.unitypackage");
    rmSync(join(project, "Assets"), { recursive: true, force: true });
    const res2 = await executeImportPlan({ repo, unity: fakeUnity() as any, stagingDir: join(dir, "stage2"), waitMs: 0 }, p2.id);
    assert.equal(res2.run.status, "unknown");
    assert.equal(res2.items[0].status, "unknown");
    assert.equal(JSON.parse(res2.items[0].detail_json).possible_side_effect, true);
  });
  test("task-51：命令已发后 Unity 断线 → unknown（possible_side_effect），不自动重试", async () => {
    const { plan } = await readyPlan();
    const unity: any = fakeUnity();
    unity.call = async (name: string, args: any) => {
      if (name === "read_console" && args?.action === "clear") return { isError: false, text: "", structured: { data: [] } };
      throw Object.assign(new Error("session lost"), { code: "UPSTREAM_ERROR" });
    };
    const res = await executeImportPlan({ repo, unity, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.id);
    assert.equal(res.run.status, "unknown");
    assert.equal(res.items[0].status, "unknown");
    const detail = JSON.parse(res.items[0].detail_json);
    assert.equal(detail.possible_side_effect, true);
    assert.equal(repo.getImportPlan(plan.id).status, "unknown");
    assert.throws(() => precheckImportPlan(repo, plan.id), /不可执行/, "unknown 计划不得自动重试");
    assert.equal(canTransitionRunItem("unknown", "importing"), false, "unknown 是终态");
  });

  test("task-51：取消执行 → run/item cancelled 且记录 possible_side_effect", async () => {
    const { plan } = await readyPlan();
    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    const unity: any = fakeUnity();
    const baseCsharp = unity.csharp;
    unity.csharp = async (code: string) => {
      if (code.includes("AssetDatabase.ImportPackage")) { await gate; return "QUEUED|fake|1"; }
      return baseCsharp(code);
    };
    const exec = executeImportPlan({ repo, unity, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.id);
    const deadline = Date.now() + 3000;
    let run: any = null;
    while (Date.now() < deadline) {
      run = repo.latestImportRun(plan.id);
      if (run && String(run.status) === "running" && repo.listImportRunItems(run.id).some((i: any) => i.status === "importing")) break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.ok(run, "必须进入 importing 阶段");
    const cancelled = cancelImportRun(repo, run.id);
    assert.equal(cancelled.run.status, "cancelled");
    release();
    const res = await exec;
    assert.equal(res.run.status, "cancelled");
    const item = res.items[0];
    assert.equal(item.status, "cancelled");
    const detail = JSON.parse(item.detail_json);
    assert.equal(detail.possible_side_effect, true, "已进入 importing 的取消必须标记可能副作用");
    assert.equal(repo.getImportPlan(plan.id).status, "cancelled");
  });

  test("task-46：执行时指纹变化 → 仍记录 failed run/run_items 与 lastError", async () => {
    const { plan } = await readyPlan();
    t.db.prepare("UPDATE assets SET mtime='2026-10-09T00:00:00.000Z' WHERE id=?").run(Number(plan.item_id) ? (t.db.prepare("SELECT asset_id FROM import_plan_items WHERE plan_id=?").get(plan.id) as any).asset_id : 0);
    await assert.rejects(() => executeImportPlan({ repo, unity: fakeUnity() as any, stagingDir: join(dir, "stage"), waitMs: 0 }, plan.id), /指纹/);
    const run = repo.latestImportRun(plan.id);
    assert.ok(run, "指纹变化也要创建 failed run");
    assert.equal(run.status, "failed");
    const items = repo.listImportRunItems(run.id);
    assert.equal(items.length, 1);
    assert.equal(items[0].status, "failed");
    assert.match(String(items[0].error), /^FINGERPRINT_CHANGED: /);
    const view = getPlanView(repo, plan.id)!;
    assert.equal(view.lastError?.code, "FINGERPRINT_CHANGED");
  });
});
