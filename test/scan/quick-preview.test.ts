import assert from "node:assert/strict";
import { mkdirSync, renameSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { test } from "node:test";
import { Repo } from "../../apps/server/src/db/repo";
import { ScanChanges } from "../../apps/server/src/services/scan-changes";
import { registerAssets, scannedFileOf } from "../../apps/server/src/services/scan";
import { buildApplyPlan, generateScanPreview } from "../../apps/server/src/services/scanpreview";
import { recordUndo, undoOperation } from "../../apps/server/src/services/undo";
import { normalizePath } from "../../packages/core/src/pathnorm";
import { addAsset, addItem, openTempDb } from "../schema/_db";

test("a passively rediscovered cleanup record stays retired until restored", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  try {
    const root = join(t.dir, "library");
    mkdirSync(root);
    const rootId = Number(repo.ensureRoot(root).id);
    const itemId = addItem(t.db);
    const path = join(root, "duplicate.zip");
    writeFileSync(path, "same contents");
    const file = scannedFileOf(path)!;
    const assetId = addAsset(t.db, itemId, rootId, normalizePath(path), {
      path, size: file.size, mtime: file.mtime, status: "trashed",
    });
    const undoId = recordUndo(repo, { kind: "safe_cleanup", label: "Fixture cleanup", changes: [{
      table: "assets", key: { id: assetId }, before: { status: "present" }, after: { status: "trashed" }, columns: ["status"],
    }] });
    repo.logAudit("asset.safe_cleanup", "asset", String(assetId), { status: "present" }, { status: "trashed", undoId });

    const preview = repo.createScanPreview({ rootId, path: root, deep: false });
    await generateScanPreview(repo, preview.id);
    assert.deepEqual(repo.listScanPreviewItems(preview.id, { limit: 10 }).items, []);
    assert.deepEqual(registerAssets(repo, rootId, root, itemId, file, "scan"), { id: assetId, created: false, changed: false });
    assert.equal(repo.getAsset(assetId)?.status, "trashed");
    assert.equal(undoOperation(repo, undoId!).restored, 1);
    assert.equal(repo.getAsset(assetId)?.status, "present");
  } finally { t.close(); }
});

test("quick preview uses live changes, limits absence checks to affected paths, and keeps unapplied changes", async () => {
  const t = openTempDb();
  const tracker = new ScanChanges();
  const repo = new Repo(t.db);
  const root = join(t.dir, "library");
  mkdirSync(root);
  const rootId = repo.ensureRoot(root).id;
  const itemId = addItem(t.db);
  const broken = join(root, "unavailable");
  const linkTarget = join(t.dir, "link-target");
  let hasLink = false;
  const seed = (path: string) => {
    const file = scannedFileOf(path)!;
    return addAsset(t.db, itemId, rootId, normalizePath(path), {
      path, size: file.size, mtime: file.mtime, status: "present",
    });
  };
  const run = async (strategy: "quick" | "full" = "quick") => {
    const p = repo.createScanPreview({ rootId, path: root, deep: false, refresh: true });
    const result = await generateScanPreview(repo, p.id, undefined, { strategy, changes: tracker });
    const record = repo.getScanPreview(p.id);
    return { ...result, id: p.id, strategy: JSON.parse(record.scan_json).strategy, complete: record.complete,
      items: repo.listScanPreviewItems(p.id, { limit: 50 }).items };
  };
  async function waitFor(paths: string[]) {
    const journal = await tracker.open(root, 6);
    assert.ok(journal);
    assert.ok(journal.pending());
    for (let check = 0; check < 100; check++) {
      const pending = journal.pending()?.map(normalizePath);
      if (paths.every((path) => pending?.includes(normalizePath(path)))) return;
      await delay(15);
    }
    assert.fail("expected filesystem notifications for the affected paths");
  }
  try {
    const edited = join(root, "edited.zip");
    const later = join(root, "new-unapplied.zip");
    const unchanged = join(root, "unchanged.zip");
    const oldDir = join(root, "old-dir");
    const renamedDir = join(root, "renamed-dir");
    const nested = join(oldDir, "nested.zip");
    mkdirSync(oldDir);
    for (const file of [edited, unchanged, later, nested]) writeFileSync(file, "bytes");
    const [editedId, unchangedId, removedId] = [edited, unchanged, nested].map(seed);
    const baseline = await run();
    assert.equal(baseline.strategy, "full");
    assert.equal(baseline.complete, 1);
    assert.equal(baseline.counts.unchanged, 3);
    assert.equal(baseline.counts.new, 1);

    const cleanDelta = await run();
    assert.equal(cleanDelta.strategy, "quick");
    assert.equal(cleanDelta.complete, 0);
    assert.notEqual(cleanDelta.id, baseline.id);
    assert.deepEqual(cleanDelta.items.map((row) => normalizePath(row.path)), [normalizePath(later)]);

    writeFileSync(edited, "modified content");
    renameSync(oldDir, renamedDir);
    await waitFor([edited, oldDir, renamedDir]);
    const delta = await run();
    assert.equal(delta.strategy, "quick");
    assert.equal(delta.counts.unchanged, 0);
    assert.equal(delta.counts.changed, 1);
    assert.equal(delta.counts.missing, 1);
    assert.equal(delta.counts.duplicate_suspected, 1);
    assert.equal(delta.counts.new, 1);
    assert(!delta.items.some((row) => row.asset_id === unchangedId));
    assert.equal(repo.getAsset(removedId)?.status, "present", "preview must not apply changes");
    assert.equal(repo.getAsset(editedId)?.size, 5);

    const missing = delta.items.find((row) => row.change === "missing")!;
    repo.setScanPreviewDecisions(delta.id, [missing.item_key], "accept");
    assert.deepEqual(buildApplyPlan(repo, delta.id).missingIds.map((row) => row.id), [removedId]);
    renameSync(renamedDir, oldDir);
    assert.equal(buildApplyPlan(repo, delta.id).missingIds.length, 0, "returned path invalidates the earlier preview");

    // An unresolvable directory link forces a full check that withholds missing claims.
    symlinkSync(linkTarget, broken, process.platform === "win32" ? "junction" : "dir");
    hasLink = true;
    await waitFor([broken]);
    const partial = await run();
    assert.equal(partial.strategy, "full");
    assert.equal(partial.state, "partial");
    assert.equal(partial.gate.allowed, false);
    assert.equal(partial.counts.missing, 0);
  } finally {
    tracker.close();
    if (hasLink) {
      mkdirSync(linkTarget);
      unlinkSync(broken);
    }
    t.close();
  }
});

test("quick scanning establishes a new full baseline when the watched root is replaced", async () => {
  const t = openTempDb();
  const tracker = new ScanChanges();
  const repo = new Repo(t.db);
  const root = join(t.dir, "original");
  mkdirSync(root);
  const rootId = repo.ensureRoot(root).id;
  try {
    const before = repo.createScanPreview({ rootId, path: root, deep: false, refresh: true });
    await generateScanPreview(repo, before.id, undefined, { strategy: "quick", changes: tracker });
    renameSync(root, join(t.dir, "moved"));
    mkdirSync(root);
    writeFileSync(join(root, "different.zip"), "different file");
    const after = repo.createScanPreview({ rootId, path: root, deep: false, refresh: true });
    const result = await generateScanPreview(repo, after.id, undefined, { strategy: "quick", changes: tracker });
    assert.equal(JSON.parse(repo.getScanPreview(after.id).scan_json).strategy, "full");
    assert.equal(result.counts.new, 1);
  } finally { tracker.close(); t.close(); }
});
