import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { normalizePath } from "../../packages/core/src/pathnorm";
import { openTempDb, addItem, addAsset, addRoot } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { executeSafeCleanup, previewOrphanFiles, previewSafeCleanup } from "../../apps/server/src/services/safe-cleanup";
import { undoOperation } from "../../apps/server/src/services/undo";

test("safe cleanup trashes only dependency-free verified duplicates and supports undo", async () => {
  const t = openTempDb();
  const dir = mkdtempSync(join(tmpdir(), "av-safe-cleanup-"));
  const repo = new Repo(t.db);
  try {
    const bytes = Buffer.from("same exact package bytes");
    const sha = createHash("sha256").update(bytes).digest("hex");
    const rootId = addRoot(t.db, dir, dir);
    const a = addItem(t.db, { title: "A" });
    const b = addItem(t.db, { title: "B" });
    const pathA = join(dir, "a.zip"); const pathB = join(dir, "b.zip");
    writeFileSync(pathA, bytes); writeFileSync(pathB, bytes);
    const assetA = addAsset(t.db, a, rootId, pathA, { size: bytes.length, mtime: statSync(pathA).mtime.toISOString(), sha256: sha, sha256_state: "ok", status: "present" });
    const assetB = addAsset(t.db, b, rootId, pathB, { size: bytes.length, mtime: statSync(pathB).mtime.toISOString(), sha256: sha, sha256_state: "ok", status: "present" });

    const report = await previewSafeCleanup(repo);
    const candidate = report.candidates.find((row: any) => row.assetId === assetB);
    assert.ok(candidate);
    assert.equal(candidate.canTrash, true);
    const result = await executeSafeCleanup(repo, report.token, [assetB]);
    assert.equal(result.results[0].ok, true);
    assert.equal(repo.getAsset(assetA)?.status, "present");
    assert.equal(repo.getAsset(assetB)?.status, "trashed");
    const operation = t.db.prepare("SELECT id FROM undo_operations WHERE kind='safe_cleanup'").get() as { id: number };
    assert.equal(undoOperation(repo, operation.id).undone, true);
    assert.equal(repo.getAsset(assetB)?.status, "present");
  } finally { t.close(); rmSync(dir, { recursive: true, force: true }); }
});

test("orphan survey is read-only and only reports regular files not registered under the selected root", async () => {
  const t = openTempDb();
  const dir = mkdtempSync(join(tmpdir(), "av-orphan-survey-"));
  const repo = new Repo(t.db);
  try {
    const rootId = addRoot(t.db, dir, dir);
    const itemId = addItem(t.db);
    const registered = join(dir, "known.zip"); const orphan = join(dir, "maybe-material.bin");
    writeFileSync(registered, "catalogued"); writeFileSync(orphan, "not registered");
    const registeredId = addAsset(t.db, itemId, rootId, registered, { size: statSync(registered).size, status: "present" });
    t.db.prepare("UPDATE assets SET path_norm=? WHERE id=?").run(normalizePath(registered), registeredId);
    const result = await previewOrphanFiles(repo, rootId);
    assert.equal(result.complete, true);
    assert.equal(result.files.length, 1);
    assert.equal(result.files[0].path, orphan);
    assert.equal(result.files[0].size, statSync(orphan).size);
    assert.equal(repo.getAssetByPathNorm(normalizePath(registered))?.status, "present");
    assert.equal(repo.getAssetByPathNorm(normalizePath(orphan)), null);
  } finally { t.close(); rmSync(dir, { recursive: true, force: true }); }
});

test("safe cleanup blocks assets with project references and rejects stale preview state", async () => {
  const t = openTempDb();
  const dir = mkdtempSync(join(tmpdir(), "av-safe-cleanup-"));
  const repo = new Repo(t.db);
  try {
    const bytes = Buffer.from("same exact package bytes");
    const sha = createHash("sha256").update(bytes).digest("hex");
    const rootId = addRoot(t.db, dir, dir);
    const a = addItem(t.db); const b = addItem(t.db);
    const pathA = join(dir, "a.zip"); const pathB = join(dir, "b.zip");
    writeFileSync(pathA, bytes); writeFileSync(pathB, bytes);
    const assetA = addAsset(t.db, a, rootId, pathA, { size: bytes.length, mtime: statSync(pathA).mtime.toISOString(), sha256: sha, sha256_state: "ok", status: "present" });
    const assetB = addAsset(t.db, b, rootId, pathB, { size: bytes.length, mtime: statSync(pathB).mtime.toISOString(), sha256: sha, sha256_state: "ok", status: "present" });
    const project = Number(t.db.prepare("INSERT INTO projects(name,path,path_norm,created_at) VALUES ('P',?,?,?)").run(dir, dir.toLowerCase(), new Date().toISOString()).lastInsertRowid);
    t.db.prepare("INSERT INTO project_refs(project_id,item_id,asset_id,guid,file_path,scanned_at) VALUES (?,?,?,?,?,?)").run(project, b, assetB, "abc", "Assets/a", new Date().toISOString());
    const report = await previewSafeCleanup(repo);
    const candidate = report.candidates.find((row: any) => row.assetId === assetA);
    assert.equal(candidate.keeperAssetId, assetB, "prefer retaining the copy with a project dependency");
    assert.equal(candidate.canTrash, true);
    assert.equal((await executeSafeCleanup(repo, report.token, [assetB])).results[0].ok, false);
    assert.equal(repo.getAsset(assetB)?.status, "present");

    const clean = await previewSafeCleanup(repo);
    t.db.prepare("INSERT INTO project_imports(project_id,item_id,asset_id,imported_at) VALUES (?,?,NULL,?)")
      .run(project, a, new Date().toISOString());
    const withItemImport = await executeSafeCleanup(repo, clean.token, [assetA]);
    assert.equal(withItemImport.results[0].reasonCode, "dependency_appeared");
    assert.equal(repo.getAsset(assetA)?.status, "present");
    t.db.prepare("DELETE FROM project_imports WHERE item_id=?").run(a);
    // Remove a file after preview: execution must not trust stale metadata or cached hash.
    rmSync(pathA);
    const result = await executeSafeCleanup(repo, clean.token, [assetA]);
    assert.equal(result.results[0].ok, false);
    assert.equal(repo.getAsset(assetA)?.status, "present");
  } finally { t.close(); rmSync(dir, { recursive: true, force: true }); }
});
