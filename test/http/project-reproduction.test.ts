import assert from "node:assert/strict";
import { mkdir, rename, unlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import Fastify from "fastify";
import { Repo } from "../../apps/server/src/db/repo";
import { registerInventoryReportRoutes } from "../../apps/server/src/http/routes/inventory-reports";
import { sha256Buffer } from "../../packages/core/src/hash";
import { normalizePath } from "../../packages/core/src/pathnorm";
import type { ProjectReproductionManifest, ProjectReproductionReport } from "../../packages/core/src/project-reproduction";
import { addAsset, addItem, addRoot, NOW, openTempDb } from "../schema/_db";

const guid = (letter: string) => letter.repeat(32);
const sha = (text: string) => sha256Buffer(Buffer.from(text));
const packagePath = "outer.zip::nested/asset.unitypackage";

async function unityProject(root: string, version: string, sdk: string) {
  for (const dir of ["Assets", "ProjectSettings", "Packages"]) await mkdir(join(root, dir), { recursive: true });
  await writeFile(join(root, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: " + version + "\n");
  await writeFile(join(root, "Packages", "vpm-manifest.json"), JSON.stringify({ locked: { "com.vrchat.avatars": { version: sdk } } }));
}

async function asset(project: string, name: string, id: string, content: string, metaSuffix = "") {
  await writeFile(join(project, "Assets", name), content);
  await writeFile(join(project, "Assets", name + ".meta"), "fileFormatVersion: 2\nguid: " + id + "\n" + metaSuffix);
}

test("project reproduction saves source provenance and compares a standalone target by GUID and bytes", async () => {
  const t = openTempDb();
  const app = Fastify();
  const repo = new Repo(t.db);
  registerInventoryReportRoutes(app, { repo, unity() { throw new Error("Unity must not be used"); } });
  const headers = { host: "127.0.0.1:7317", origin: "http://127.0.0.1:7317" };
  const run = (path: string, manifest?: ProjectReproductionManifest) => app.inject({
    method: "POST", url: "/api/project-inventory/reproduction", headers, payload: { path, manifest },
  });

  try {
    const original = join(t.dir, "Original");
    const target = join(t.dir, "Target");
    const library = join(t.dir, "Library");
    const source = join(library, "version.zip");
    const relocated = join(library, "renamed.zip");
    const sourceHash = sha("original package");
    await mkdir(library);
    await writeFile(source, "original package");
    await unityProject(original, "2022.3.22f1", "3.7.0");
    await unityProject(target, "2022.3.34f1", "3.8.0");
    await asset(original, "Dress.prefab", guid("a"), "modified before baseline");
    await asset(original, "Material.mat", guid("b"), "material");
    await asset(original, "Texture.png", guid("c"), "texture");
    await asset(original, "Animation.anim", guid("d"), "animation");
    await asset(original, "Input.asset", guid("e"), "input");
    const projectId = repo.ensureProject("Old Project", original);
    const rootId = addRoot(t.db, library);
    const itemId = addItem(t.db, { title: "Dress", source_item_id: "8796397" });
    const legacyId = addItem(t.db, { title: "Legacy" });
    const record = (id: number, container: string, locations: { guid: string; path: string }[], fingerprint: boolean) => {
      const assetId = addAsset(t.db, id, rootId, normalizePath(container), { path: container, sha256: fingerprint ? sourceHash : null });
      const unit = t.db.prepare(
        "INSERT INTO asset_units(asset_id,item_id,rel_path,format,kind,name,created_at,updated_at) VALUES (?,?,?,'unitypackage','unitypackage','Test',?,?)",
      ).run(assetId, id, packagePath, NOW, NOW);
      const unitId = Number(unit.lastInsertRowid);
      const plan = repo.createImportPlan({
        itemId: id, projectPath: original, status: "executed", precheck: {},
        sourceSnapshot: fingerprint ? {
          version: 1, algorithm: "sha256-full",
          units: [{ unitId, assetId, containerPath: normalizePath(container), relPath: packagePath }],
          containers: [{ path: container, ok: true, sha256: sourceHash }],
        } : undefined,
      });
      const row = repo.addImportPlanItem({ planId: plan.id, unitId, assetId, path: container });
      const importRun = repo.createImportRun({ planId: plan.id, projectPath: original });
      const importItem = repo.addImportRunItem({ runId: importRun.id, planItemId: row.id, unitId });
      repo.updateImportRunItem(importItem.id, { status: "verified", detail_json: JSON.stringify({ locations }) });
      return assetId;
    };
    const assetId = record(itemId, source, [
      { guid: guid("a"), path: "Assets/OldDress.prefab" }, { guid: guid("b"), path: "Assets/Material.mat" },
      { guid: guid("c"), path: "Assets/Texture.png" }, { guid: guid("d"), path: "Assets/Animation.anim" },
    ], true);
    t.db.prepare("INSERT INTO project_refs(project_id,item_id,guid,file_path,scanned_at) VALUES (?,?,?,?,?)")
      .run(projectId, itemId, guid("e"), "Assets/Input.asset", NOW);
    record(legacyId, join(library, "legacy.zip"), [], false);
    const before = await run(original);
    assert.equal(before.statusCode, 200, before.body);
    const captured = before.json<ProjectReproductionReport>();
    assert.equal(captured.created, true);
    assert.equal(captured.scanComplete, true);
    assert.deepEqual(captured.environment, { unityVersion: "2022.3.22f1", sdk: { "com.vrchat.avatars": "3.7.0" } });
    const index = captured.manifest.items.findIndex((item) => item.boothId === "8796397");
    const item = captured.manifest.items[index];
    assert.deepEqual(item.packages.map(({ name, innerPath, sha256 }) => ({ name, innerPath, sha256 })), [
      { name: "version.zip", innerPath: packagePath, sha256: sourceHash },
    ]);
    assert.deepEqual(captured.items[index].packages, [{ state: "exact", local: { assetId, itemId, path: source } }]);
    const dress = item.files.find((file) => file.guid === guid("a"))!;
    assert.equal(dress.path, "Assets/Dress.prefab");
    assert.equal(dress.sha256, sha("modified before baseline"));
    assert.equal(dress.packageIndex, 0);
    assert.equal(item.files.find((file) => file.guid === guid("e"))?.packageIndex, null);
    const legacyIndex = captured.manifest.items.findIndex((item) => item.title === "Legacy");
    assert.equal(captured.manifest.items[legacyIndex].packages[0].sha256, null);
    assert.deepEqual(captured.items[legacyIndex].packages, [{ state: "unknown" }]);
    assert.equal(JSON.stringify(captured.manifest).includes(t.dir), false);

    await asset(target, "Moved.prefab", guid("a"), "modified before baseline");
    await asset(target, "Material.mat", guid("b"), "material", "userData: changed\n");
    await asset(target, "Duplicate1.anim", guid("d"), "animation");
    await asset(target, "Duplicate2.anim", guid("d"), "animation");
    await asset(target, "Input.asset", guid("e"), "modified asset contents");
    await rename(source, relocated);
    t.db.prepare("UPDATE assets SET path=?, path_norm=? WHERE id=?").run(relocated, normalizePath(relocated), assetId);
    t.db.prepare("UPDATE items SET uid='different-local-uid' WHERE id=?").run(itemId);
    const result = await run(target, captured.manifest);
    assert.equal(result.statusCode, 200, result.body);
    const compared = result.json<ProjectReproductionReport>();
    assert.equal(compared.created, false);
    assert.equal(compared.items[index].itemId, itemId, "BOOTH ID survives catalog migration");
    assert.deepEqual(compared.manifest, captured.manifest);
    assert.deepEqual(compared.environment, { unityVersion: "2022.3.34f1", sdk: { "com.vrchat.avatars": "3.8.0" } });
    const checks = new Map(item.files.map((file, position) => [file.guid, compared.items[index].files[position]]));
    assert.deepEqual(checks.get(guid("a")), { state: "unchanged", moved: true, actualPath: "Assets/Moved.prefab" });
    assert.equal(checks.get(guid("b"))?.state, "changed");
    assert.equal(checks.get(guid("c"))?.state, "missing");
    assert.equal(checks.get(guid("d"))?.state, "ambiguous");
    assert.equal(checks.get(guid("e"))?.state, "changed");
    assert.equal(compared.items[index].packages[0].local?.path, relocated);

    await rename(relocated, source);
    await writeFile(source, "different package");
    t.db.prepare("UPDATE assets SET path=?, path_norm=? WHERE id=?").run(source, normalizePath(source), assetId);
    const stale = (await run(target, captured.manifest)).json<ProjectReproductionReport>();
    assert.equal(stale.items[index].packages[0].state, "different", "cached hash must not override different bytes");
    await unlink(source);
    const missing = (await run(target, captured.manifest)).json<ProjectReproductionReport>();
    assert.deepEqual(missing.items[index].packages, [{ state: "missing" }]);
    const malicious = structuredClone(captured.manifest);
    malicious.items[index].files[0].path = "Assets/../../outside.asset";
    assert.equal((await run(target, malicious)).statusCode, 400);
    malicious.items[index].files[0].path = item.files[0].path;
    malicious.items[index].packages[0].innerPath = "outer.zip::../outside.unitypackage";
    assert.equal((await run(target, malicious)).statusCode, 400);
    assert.equal((await run(library, captured.manifest)).statusCode, 400);
    const remote = await app.inject({ method: "POST", url: "/api/project-inventory/reproduction",
      headers: { ...headers, origin: "https://example.com" }, payload: { path: original } });
    assert.equal(remote.statusCode, 403);
  } finally { await app.close(); t.close(); }
});
