import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openDatabase } from "../../apps/server/src/db/migrate";
import { Repo } from "../../apps/server/src/db/repo";
import { addAsset, addItem, addRoot } from "../schema/_db";
import { applyLibraryMigration, previewLibraryMigration } from "../../apps/server/src/services/library-migration";

test("migration preview and apply rebind a unique missing file without moving it", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-migration-fixture-"));
  const database = openDatabase(join(root, "vault.db"));
  try {
    const oldDir = join(root, "old-library"), destination = join(root, "new-library");
    mkdirSync(destination, { recursive: true });
    const target = join(destination, "avatar.zip"), bytes = Buffer.from("portable library fixture");
    writeFileSync(target, bytes);
    const hash = createHash("sha256").update(bytes).digest("hex");
    const oldRootId = addRoot(database, oldDir.toLowerCase(), oldDir);
    const itemId = addItem(database, { title: "Fixture avatar" });
    const assetId = addAsset(database, itemId, oldRootId, join(oldDir, "avatar.zip"), {
      path: join(oldDir, "avatar.zip"), status: "missing", size: bytes.length, sha256: hash, sha256_state: "ok",
    });
    const repo = new Repo(database);
    const preview = await previewLibraryMigration(repo, oldRootId, destination);
    assert.equal(preview.candidates.length, 1);
    assert.equal(preview.candidates[0].assetId, assetId);
    const result = await applyLibraryMigration(repo, preview.previewId, [assetId]);
    assert.equal(result.applied, 1);
    assert.match(repo.getAsset(assetId)?.path ?? "", /[\\/]new-library[\\/]avatar\.zip$/i);
    assert.equal(readFileSync(target).compare(bytes), 0);
    assert.equal(repo.listRoots().some((entry: any) => /[\\/]new-library$/i.test(entry.path)), true);
  } finally { database.close(); rmSync(root, { recursive: true, force: true }); }
});

test("migration apply rejects assets outside its preview grant", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-migration-grant-"));
  const database = openDatabase(join(root, "vault.db"));
  try {
    const destination = join(root, "empty"); mkdirSync(destination);
    const oldDir = join(root, "old");
    const oldRootId = addRoot(database, oldDir.toLowerCase(), oldDir);
    const preview = await previewLibraryMigration(new Repo(database), oldRootId, destination);
    await assert.rejects(() => applyLibraryMigration(new Repo(database), preview.previewId, [123]), /not part of this migration preview/);
  } finally { database.close(); rmSync(root, { recursive: true, force: true }); }
});

test("migration supports copied files while leaving readable source files untouched", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-migration-copy-"));
  const database = openDatabase(join(root, "vault.db"));
  try {
    const source = join(root, "source"), destination = join(root, "destination");
    mkdirSync(join(source, "pack"), { recursive: true }); mkdirSync(join(destination, "pack"), { recursive: true });
    const bytes = Buffer.from("same relative path and verified contents"), oldPath = join(source, "pack", "asset.zip"), newPath = join(destination, "pack", "asset.zip");
    writeFileSync(oldPath, bytes); writeFileSync(newPath, bytes);
    const hash = createHash("sha256").update(bytes).digest("hex"), rootId = addRoot(database, source.toLowerCase(), source);
    const itemId = addItem(database, { title: "Copied asset" });
    const assetId = addAsset(database, itemId, rootId, oldPath.toLowerCase(), { path: oldPath, status: "present", size: bytes.length, sha256: hash, sha256_state: "ok" });
    const repo = new Repo(database), preview = await previewLibraryMigration(repo, rootId, destination);
    assert.equal(preview.candidates.length, 1);
    assert.equal(preview.candidates[0].sourceUnavailable, false);
    await applyLibraryMigration(repo, preview.previewId, [assetId]);
    assert.match(repo.getAsset(assetId)?.path ?? "", /[\\/]destination[\\/]pack[\\/]asset\.zip$/i);
    assert.equal(readFileSync(oldPath).compare(bytes), 0);
    assert.equal(readFileSync(newPath).compare(bytes), 0);
  } finally { database.close(); rmSync(root, { recursive: true, force: true }); }
});
