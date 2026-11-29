import { test } from "node:test";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openTempDb, addItem, addRoot, addAsset } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { collectEvidence } from "../../apps/server/src/services/categories";
import { unityPackagePathsOf } from "../../apps/server/src/services/unity";
import { listUnityPackageCandidates } from "../../apps/server/src/services/unity";
import { buildTarGz, buildZip } from "../../packages/core/test/content/fixtures";
import { listArchive } from "../../packages/core/src/archive/list";

test("classification reuses nested unitypackage path cache without extracting again", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  const dir = mkdtempSync(join(tmpdir(), "av-nested-evidence-"));
  const innerPath = join(dir, "inner.zip");
  const outerPath = join(dir, "outer.zip");
  const guid = "a".repeat(32);
  const assetBytes = randomBytes(8192);
  const unityPackage = buildTarGz([
    { name: `${guid}/asset`, data: assetBytes },
    { name: `${guid}/pathname`, data: Buffer.from("Assets/UniversalChair/Chair.prefab") },
  ]);
  writeFileSync(innerPath, buildZip([{ name: "nested.unitypackage", data: unityPackage }]));
  writeFileSync(outerPath, buildZip([{ name: "packages/avatars.zip", data: readFileSync(innerPath) }]));
  const rootId = addRoot(t.db, "/lib");
  const itemId = addItem(t.db, { uid: "nested-evidence", title: "Nested package" });
  const assetId = addAsset(t.db, itemId, rootId, "/lib/outer.zip", {
    path: outerPath, container: "zip", kind: "archive", size: statSync(outerPath).size,
  });
  repo.replaceArchiveEntries(assetId, [{ path: "packages/avatars.zip", size: statSync(innerPath).size, isDir: false, ext: ".zip" }]);
    assert.ok(statSync(innerPath).size > 4096, `inner size=${statSync(innerPath).size}`);
    assert.ok(statSync(outerPath).size > 0);
  try {
    const asset = repo.getActiveAsset(assetId)!;
    assert.deepEqual((await listArchive(outerPath)).entries.map((e) => [e.path, e.size]), [["packages/avatars.zip", statSync(innerPath).size]]);
    assert.deepEqual((await listArchive(innerPath)).entries.map((e) => [e.path, e.size]), [["nested.unitypackage", unityPackage.length]]);
    const candidates = await listUnityPackageCandidates(repo, itemId);
    assert.equal(candidates.packages.length, 1, JSON.stringify(candidates));
    const paths = await unityPackagePathsOf(repo, asset);
    assert.deepEqual(paths, ["Assets/UniversalChair/Chair.prefab"]);
    const evidence = collectEvidence(repo, itemId);
    assert.deepEqual(evidence.unitypackagePaths, paths);
  } finally {
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
