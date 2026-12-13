import { test } from "node:test";
import assert from "node:assert/strict";
import { AppError } from "../../../packages/core/src/contracts";
import { addAsset, addItem, addRoot, NOW, openTempDb } from "../../../test/schema/_db";
import { Repo } from "../src/db/repo";
import { toHostPath, type UnityMcp } from "../src/services/unity";
import { locateItemInUnity } from "../src/services/unity-selection-sources";

const GUID_A = "a1234567890123456789012345678901";
const GUID_B = "b1234567890123456789012345678901";

const projectPath = "D:/Unity/Avatar";
function fixtureRepo(status = "active", withEvidence = true) {
  const temp = openTempDb();
  const repo = new Repo(temp.db);
  const itemId = addItem(temp.db, { status });
  if (withEvidence) {
    const projectId = repo.ensureProject("Avatar", projectPath);
    const rootId = addRoot(temp.db, "D:/library");
    const assetId = addAsset(temp.db, itemId, rootId, "D:/library/avatar.unitypackage", { kind: "unitypackage", container: "unitypackage" });
    repo.replaceUnityPackageAssets(assetId, [{ guid: GUID_B, assetPath: "Assets/Body.mat", type: "Material", size: 1, hasPreview: false }]);
    temp.db.prepare("INSERT INTO project_refs(project_id,item_id,asset_id,guid,file_path,scanned_at) VALUES (?,?,?,?,?,?)")
      .run(projectId, itemId, assetId, GUID_A, "Assets/Models/Hero.prefab", NOW);
  }
  return { repo, itemId, close: temp.close };
}

test("locateItemInUnity uses only item's verified GUIDs and guards the active project before pinging", async (t) => {
  let code = "";
  const unity = { csharp: async (value: string) => { code = value; return "Assets/Models/Hero.prefab"; } } as UnityMcp;
  const fixture = fixtureRepo();
  t.after(fixture.close);
  const result = await locateItemInUnity(fixture.repo, unity, fixture.itemId, projectPath);
  assert.deepEqual(result, { path: "Assets/Models/Hero.prefab" });
  assert.ok(code.includes("expectedPath"));
  assert.ok(code.includes(Buffer.from(toHostPath(projectPath)).toString("base64")));
  assert.ok(code.includes(Buffer.from(GUID_A + "\n" + GUID_B).toString("base64")));
  assert.ok(code.indexOf("PROJECT_MISMATCH") < code.indexOf("GUIDToAssetPath"));
  assert.ok(code.includes("EditorGUIUtility.PingObject(asset)"));
});

test("locateItemInUnity rejects trashed items and items without GUID evidence before calling Unity", async (t) => {
  let calls = 0;
  const unity = { csharp: async () => { calls++; return "NOT_FOUND"; } } as unknown as UnityMcp;
  for (const status of ["trashed", "active"]) {
    const fixture = fixtureRepo(status, false);
    t.after(fixture.close);
    await assert.rejects(() => locateItemInUnity(fixture.repo, unity, fixture.itemId, projectPath),
      (error: unknown) => error instanceof AppError && error.status === 404);
  }
  assert.equal(calls, 0);
});

test("locateItemInUnity rejects invalid Unity output paths", async (t) => {
  const unity = { csharp: async () => "../Library/secret" } as unknown as UnityMcp;
  const fixture = fixtureRepo();
  t.after(fixture.close);
  await assert.rejects(() => locateItemInUnity(fixture.repo, unity, fixture.itemId, projectPath),
    (error: unknown) => error instanceof AppError && error.status === 502);
});
