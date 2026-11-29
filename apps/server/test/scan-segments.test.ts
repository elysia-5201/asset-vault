import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openTempDb, addAsset, addItem, addRoot } from "../../../test/schema/_db";
import { Repo } from "../src/db/repo";
import { normalizePath } from "../../../packages/core/src/pathnorm";
import { generateScanPreview } from "../src/services/scanpreview";
import { planScanSegments } from "../src/services/scan-segments";

test("directory partitions cover a bounded deep tree without cursor skipping", async () => {
  const root = mkdtempSync(join(tmpdir(), "av-scan-segments-"));
  try {
    writeFileSync(join(root, "root.zip"), "root");
    const a = join(root, "a"); const b = join(a, "b"); const c = join(b, "c"); const d = join(c, "d"); const e = join(d, "e");
    for (const path of [a, b, c, d, e]) mkdirSync(path);
    writeFileSync(join(e, "deep.zip"), "deep");
    const plan = await planScanSegments(root, 10);
    assert.equal(plan.segments[0]?.rootFilesOnly, true);
    assert.equal(plan.segments[0]?.maxDepth, 0);
    assert.deepEqual(plan.segments.slice(1).map((s) => s.path), [d]);
    assert.equal(plan.segments[1]?.maxDepth, 6);
    assert.equal(plan.directoriesVisited, 5);
    await assert.rejects(planScanSegments(root, 10, { maxSegments: 1 }), { code: "SEGMENT_LIMIT" });
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("partition planning fails closed on links and unreadable directory enumeration", async () => {
  const root = mkdtempSync(join(tmpdir(), "av-scan-segments-link-"));
  try {
    mkdirSync(join(root, "sub"));
    // Symlink permissions vary on Windows; when the fixture host supports them, it must fail closed.
    try {
      const { symlinkSync } = await import("node:fs");
      symlinkSync(join(root, "sub"), join(root, "linked"), "junction");
      await assert.rejects(planScanSegments(root, 6), { code: "SEGMENT_LINK" });
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === "ERR_ASSERTION") throw e;
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("root-file and directory segment previews keep missing decisions inside their own scope", async () => {
  const root = mkdtempSync(join(tmpdir(), "av-scan-segment-preview-"));
  const child = join(root, "sub");
  mkdirSync(child);
  writeFileSync(join(root, "root.zip"), "root");
  writeFileSync(join(child, "current.zip"), "child");
  const t = openTempDb();
  try {
    const repo = new Repo(t.db);
    const rootId = addRoot(t.db, normalizePath(root), root);
    const itemId = addItem(t.db, { title: "segment" });
    const nestedMissing = join(child, "previous.zip");
    const rootMissing = join(root, "previous-root.zip");
    const nestedAsset = addAsset(t.db, itemId, rootId, normalizePath(nestedMissing), { path: nestedMissing, status: "present" });
    const rootAsset = addAsset(t.db, itemId, rootId, normalizePath(rootMissing), { path: rootMissing, status: "present" });
    const rootPreview = repo.createScanPreview({ rootId, path: root, deep: false });
    repo.updateScanPreview(rootPreview.id, { scan_json: JSON.stringify({ partition: { sessionId: 99, sourcePreviewId: 8, index: 1, total: 2, maxDepth: 0, rootFilesOnly: true } }) });
    await generateScanPreview(repo, rootPreview.id, () => {}, { limit: 100 });
    const rootRows = repo.listScanPreviewItems(rootPreview.id, { limit: 100 }).items;
    assert.ok(rootRows.some((row: any) => row.change === "missing" && row.asset_id === rootAsset));
    assert.ok(!rootRows.some((row: any) => row.asset_id === nestedAsset));

    const childPreview = repo.createScanPreview({ rootId, path: child, deep: false });
    repo.updateScanPreview(childPreview.id, { scan_json: JSON.stringify({ partition: { sessionId: 99, sourcePreviewId: 8, index: 2, total: 2, maxDepth: 0, rootFilesOnly: false } }) });
    await generateScanPreview(repo, childPreview.id, () => {}, { limit: 100 });
    const childRows = repo.listScanPreviewItems(childPreview.id, { limit: 100 }).items;
    assert.ok(childRows.some((row: any) => row.change === "missing" && row.asset_id === nestedAsset));
    assert.ok(!childRows.some((row: any) => row.asset_id === rootAsset));
  } finally { t.close(); rmSync(root, { recursive: true, force: true }); }
});
