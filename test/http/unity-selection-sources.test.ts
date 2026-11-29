import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test } from "node:test";
import Fastify from "fastify";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { normalizePath } from "../../packages/core/src/pathnorm";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes, type RouteDeps } from "../../apps/server/src/http/routes";
import { addAsset, addItem, addRoot, openTempDb } from "../schema/_db";

const GUID = "a1b2c3d4e5f6478890abcdef12345678";
const otherGuid = "ffffffffffffffffffffffffffffffff";
const utf8 = (s: string) => Buffer.from(s, "utf8").toString("base64");

/** The API is exercised through the real MCP client, with every network request
 * intercepted. Unexpected requests fail, so this test cannot contact Unity. */
function fakeUnity(result: string | Error, options: { connected?: boolean } = {}) {
  const originalFetch = globalThis.fetch;
  const requests: Array<{ url: string; body: any }> = [];
  const respond = (body: unknown, headers: Record<string, string> = {}) =>
    new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json", ...headers } });
  globalThis.fetch = (async (input: any, init?: any) => {
    const url = String(input);
    const body = JSON.parse(String(init?.body ?? "{}"));
    requests.push({ url, body });
    if (!options.connected) throw new Error("fixture editor is disconnected");
    if (body.method === "initialize") return respond({ jsonrpc: "2.0", id: body.id, result: { protocolVersion: "2025-06-18", serverInfo: { name: "fixture-unity", version: "1" } } }, { "mcp-session-id": "fixture-session" });
    if (body.method === "notifications/initialized") return new Response(null, { status: 202 });
    if (body.method === "tools/list") return respond({ jsonrpc: "2.0", id: body.id, result: { tools: [{ name: "execute_code" }] } });
    if (body.method === "tools/call") {
      const code = String(body.params?.arguments?.code ?? "");
      if (!code.includes("AV_SELECTION_EMPTY") || !code.includes("AV_SELECTION_UNSUPPORTED") || !code.includes("AV_SELECTION|")) {
        throw new Error("selection request did not use the fixed safe C# probe");
      }
      if (result instanceof Error) return respond({ jsonrpc: "2.0", id: body.id, result: { isError: true, content: [{ type: "text", text: result.message }] } });
      assert.equal(body.params?.name, "execute_code");
      assert.equal(body.params?.arguments?.safety_checks, true);
      return respond({
        jsonrpc: "2.0", id: body.id,
        result: { structuredContent: { success: true, data: { result } } },
      });
    }
    throw new Error("unexpected MCP request: " + body.method);
  }) as typeof fetch;
  return { requests, restore: () => { globalThis.fetch = originalFetch; } };
}

function setup() {
  const temp = openTempDb();
  const repo = new Repo(temp.db);
  const dataDir = mkdtempSync(join(tmpdir(), "av-selection-sources-"));
  const app = Fastify({ logger: false });
  registerRoutes(app, {
    repo, media: {} as RouteDeps["media"], booth: {} as RouteDeps["booth"], runner: {} as RouteDeps["runner"],
    log: () => {}, version: "test", dbPath: temp.file, dataDir, pipeline: null,
  } as any);
  return { temp, repo, app, dataDir };
}

test("Unity selection sources resolve every active package match and project reference read-only", async () => {
  const { temp, repo, app, dataDir } = setup();
  const rootId = addRoot(temp.db, "C:/library");
  const itemA = addItem(temp.db, { title: "Material collection", source_url: "https://booth.pm/en/items/10101", source_item_id: "10101" });
  const itemB = addItem(temp.db, { title: "Prefab collection", source_item_id: "20202" });
  const itemWrong = addItem(temp.db, { title: "Wrong GUID", source_item_id: "30303" });
  const itemArchive = addItem(temp.db, { title: "Referenced archive", source_site: "local" });
  const activePkg = addAsset(temp.db, itemA, rootId, "C:/library/material.unitypackage", { kind: "unitypackage", container: "unitypackage", status: "present" });
  const secondActivePkg = addAsset(temp.db, itemA, rootId, "C:/library/material-variant.unitypackage", { kind: "unitypackage", container: "unitypackage", status: "present" });
  const missingPkg = addAsset(temp.db, itemB, rootId, "C:/offline/prefabs.unitypackage", { kind: "unitypackage", container: "unitypackage", status: "missing" });
  const trashedPkg = addAsset(temp.db, itemWrong, rootId, "C:/library/old.unitypackage", { kind: "unitypackage", container: "unitypackage", status: "trashed" });
  const archive = addAsset(temp.db, itemArchive, rootId, "C:/library/bundle.zip");
  const wrongProjectArchive = addAsset(temp.db, itemArchive, rootId, "C:/library/not-in-current-project.zip");
  for (const [assetId, guid, assetPath] of [
    [activePkg, GUID, "Assets/Materials/Blue.mat"],
    [secondActivePkg, GUID.toUpperCase(), "Assets/Materials/Blue Variant.mat"],
    [missingPkg, GUID, "Assets/Props/Chair.prefab"],
    [trashedPkg, GUID, "Assets/Trash.mat"],
    [activePkg, otherGuid, "Assets/Other.mat"],
  ] as Array<[number, string, string]>) {
    temp.db.prepare("INSERT INTO unitypackage_assets(asset_id,guid,asset_path,type,size,has_preview) VALUES (?,?,?,?,?,?)")
      .run(assetId, guid, assetPath, "Material", 20, 0);
  }
  const projectPath = join(dataDir, "Project with spaces");
  mkdirSync(projectPath, { recursive: true });
  const projectId = repo.ensureProject("Project with spaces", projectPath);
  const otherProjectId = repo.ensureProject("Other Project", join(dataDir, "Other Project"));
  const addRef = temp.db.prepare("INSERT INTO project_refs(project_id,item_id,asset_id,guid,file_path,scanned_at) VALUES (?,?,?,?,?,?)");
  addRef.run(projectId, itemB, missingPkg, GUID, "Assets/Imported/Chair.prefab", "2026-01-01");
  addRef.run(projectId, itemArchive, archive, GUID, "Assets/Imported/Chair.prefab", "2026-01-01");
  addRef.run(otherProjectId, itemArchive, wrongProjectArchive, GUID, "Assets/Imported/Chair.prefab", "2026-01-01");
  repo.setSetting("unity_mcp_url", "http://127.0.0.1:9876/mcp?token=SECRET");
  const before = {
    changes: temp.db.prepare("SELECT total_changes() AS n").get() as { n: number },
    writes: temp.db.prepare("SELECT (SELECT COUNT(*) FROM unitypackage_assets) up,(SELECT COUNT(*) FROM project_refs) refs,(SELECT COUNT(*) FROM jobs) jobs").get(),
  };
  const assetPath = "Assets/材质/蓝色.mat";
  const fixture = fakeUnity(`AV_SELECTION|${GUID.toUpperCase()}|${utf8(assetPath)}|${utf8(projectPath)}`, { connected: true });
  try {
    const res = await app.inject({ method: "POST", url: "/api/unity/selection-sources" });
    assert.equal(res.statusCode, 200, res.body);
    const body = res.json<any>();
    assert.equal(body.state, "selected");
    assert.deepEqual(body.selection, { guid: GUID, assetPath, projectName: "Project with spaces" });
    assert.deepEqual(body.matches, [
      { itemId: itemA, assetId: activePkg, title: "Material collection", boothUrl: "https://booth.pm/ja/items/10101", packagePath: "C:/library/material.unitypackage", packageEntry: null, packageAssetPath: "Assets/Materials/Blue.mat", status: "present", evidence: "package_index" },
      { itemId: itemA, assetId: secondActivePkg, title: "Material collection", boothUrl: "https://booth.pm/ja/items/10101", packagePath: "C:/library/material-variant.unitypackage", packageEntry: null, packageAssetPath: "Assets/Materials/Blue Variant.mat", status: "present", evidence: "package_index" },
      { itemId: itemArchive, assetId: archive, title: "Referenced archive", boothUrl: null, packagePath: "C:/library/bundle.zip", packageEntry: null, packageAssetPath: null, status: "present", evidence: "project_reference" },
      { itemId: itemB, assetId: missingPkg, title: "Prefab collection", boothUrl: "https://booth.pm/ja/items/20202", packagePath: "C:/offline/prefabs.unitypackage", packageEntry: null, packageAssetPath: "Assets/Props/Chair.prefab", status: "missing", evidence: "package_index" },
    ]);
    assert.ok(!res.body.includes(projectPath));
    assert.ok(!res.body.includes("SECRET"));
    assert.equal(fixture.requests.every((r) => r.url.startsWith("http://127.0.0.1:9876/mcp")), true);
    assert.deepEqual(fixture.requests.map(r => r.body.method), ["initialize", "notifications/initialized", "tools/call"]);
    const after = temp.db.prepare("SELECT (SELECT COUNT(*) FROM unitypackage_assets) up,(SELECT COUNT(*) FROM project_refs) refs,(SELECT COUNT(*) FROM jobs) jobs").get();
    assert.deepEqual(after, before.writes);
    assert.equal((temp.db.prepare("SELECT total_changes() AS n").get() as any).n, before.changes.n);
  } finally { fixture.restore(); await app.close(); temp.close(); rmSync(dataDir, { recursive: true, force: true }); }
});

test("lookup reads the package entry from nested import history and deduplicates the broader project reference", async () => {
  const { temp, repo, app, dataDir } = setup();
  const projectPath = join(dataDir, "Nested Project");
  const originalPath = "Assets/Manuka/Manuka_body.fbx";
  const guid = createHash("md5").update(originalPath).digest("hex");
  const fixture = fakeUnity(`AV_SELECTION|${guid}|${utf8("Assets/Imported/Renamed.fbx")}|${utf8(projectPath)}`, { connected: true });
  try {
    const zip = join(dataDir, "nested.zip");
    copyFileSync(new URL("../fixtures/structure/out/E5_nested3.zip", import.meta.url), zip);
    const root = addRoot(temp.db, normalizePath(dataDir), dataDir);
    const itemId = addItem(temp.db, { title: "Nested package" });
    const assetId = addAsset(temp.db, itemId, root, normalizePath(zip), { path: zip, size: statSync(zip).size });
    const projectId = repo.ensureProject("Nested Project", projectPath);
    temp.db.prepare("INSERT INTO project_refs(project_id,item_id,asset_id,guid,file_path,scanned_at) VALUES (?,?,?,?,?,?)")
      .run(projectId, itemId, assetId, guid, "Assets/Imported/Renamed.fbx", "2026-01-01");
    const entry = "layer1/middle.zip::inner.zip::deep/inner.unitypackage";
    const unitId = repo.replaceAssetUnits(assetId, itemId, [{
      relPath: entry, format: "unitypackage", kind: "unitypackage", name: "inner.unitypackage", size: 1000,
      fingerprint: null, policy: "single_unitypackage", importable: true, parseState: "ok",
    }]).get(entry)!;
    const plan = repo.createImportPlan({ itemId, projectPath: projectPath.replace(/\\/g, "/") + "/", status: "ready", precheck: {} });
    const planItem = repo.addImportPlanItem({ planId: plan.id, unitId, assetId, path: zip });
    const run = repo.createImportRun({ planId: plan.id, projectPath: projectPath.replace(/\\/g, "/") + "/" });
    const runItem = repo.addImportRunItem({ runId: run.id, planItemId: planItem.id, unitId });
    repo.updateImportRunItem(runItem.id, { status: "verified" });
    const changes = () => temp.db.prepare("SELECT total_changes() AS n").pluck().get();
    const before = changes();
    const res = await app.inject({ method: "POST", url: "/api/unity/selection-sources" });
    assert.equal(res.statusCode, 200, res.body);
    assert.deepEqual(res.json().matches, [{
      itemId, assetId, title: "Nested package", boothUrl: null, packagePath: zip, packageEntry: entry, packageAssetPath: originalPath,
      status: "present", evidence: "imported_package",
    }]);
    assert.equal(res.json().limited, false);
    assert.equal(changes(), before);
  } finally { fixture.restore(); await app.close(); temp.close(); rmSync(dataDir, { recursive: true, force: true }); }
});

test("selection endpoint distinguishes empty and unsupported Unity selections", async () => {
  const { temp, app, dataDir } = setup();
  const fixture = fakeUnity("AV_SELECTION_EMPTY", { connected: true });
  try {
    const empty = await app.inject({ method: "POST", url: "/api/unity/selection-sources" });
    assert.equal(empty.statusCode, 200, empty.body);
    assert.deepEqual(empty.json(), { state: "empty", selection: null, matches: [], limited: false });
    fixture.restore();
    const unsupported = fakeUnity("AV_SELECTION_UNSUPPORTED", { connected: true });
    try {
      const res = await app.inject({ method: "POST", url: "/api/unity/selection-sources" });
      assert.equal(res.statusCode, 200, res.body);
      assert.deepEqual(res.json(), { state: "unsupported", selection: null, matches: [], limited: false });
    } finally { unsupported.restore(); }
  } finally { fixture.restore(); await app.close(); temp.close(); rmSync(dataDir, { recursive: true, force: true }); }
});

test("a selected file outside Assets is unsupported and an unsourced Assets file stays selected", async () => {
  const { temp, app, dataDir } = setup();
  const project = utf8(join(dataDir, "Test Project"));
  let fixture = fakeUnity(`AV_SELECTION|${GUID}|${utf8("Packages/bridge/default.mat")}|${project}`, { connected: true });
  try {
    const unsupported = await app.inject({ method: "POST", url: "/api/unity/selection-sources" });
    assert.equal(unsupported.statusCode, 200, unsupported.body);
    assert.equal(unsupported.json().state, "unsupported");
    fixture.restore();
    const assetPath = "Assets/Unknown.prefab";
    fixture = fakeUnity(`AV_SELECTION|${GUID}|${utf8(assetPath)}|${project}`, { connected: true });
    const noMatch = await app.inject({ method: "POST", url: "/api/unity/selection-sources" });
    assert.equal(noMatch.statusCode, 200, noMatch.body);
    assert.deepEqual(noMatch.json(), {
      state: "selected", selection: { guid: GUID, assetPath, projectName: "Test Project" }, matches: [], limited: false,
    });
  } finally { fixture.restore(); await app.close(); temp.close(); rmSync(dataDir, { recursive: true, force: true }); }
});

test("selection endpoint sanitizes a disconnected editor failure", async () => {
  const { temp, repo, app, dataDir } = setup();
  repo.setSetting("unity_mcp_url", "http://127.0.0.1:9876/mcp?token=DO_NOT_LEAK");
  const fixture = fakeUnity(new Error("internal path token=DO_NOT_LEAK"), { connected: false });
  try {
    const res = await app.inject({ method: "POST", url: "/api/unity/selection-sources" });
    assert.ok(res.statusCode >= 400, res.body);
    assert.ok(!res.body.includes("DO_NOT_LEAK"), res.body);
    assert.ok(!res.body.includes("internal path"), res.body);
  } finally { fixture.restore(); await app.close(); temp.close(); rmSync(dataDir, { recursive: true, force: true }); }
});
