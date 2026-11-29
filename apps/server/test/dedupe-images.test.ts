import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import sharp from "sharp";
import { openTempDb, addAsset, addImage, addItem, addRoot } from "../../../test/schema/_db";
import { Repo } from "../src/db/repo";
import { findSimilarImageGroups } from "../src/services/dedupe-images";
import { listDuplicateGroups } from "../src/services/dedupe";

test("bounded image dedupe matches transformed and recompressed copies", async () => {
  const temp = mkdtempSync(join(tmpdir(), "av-dedupe-images-"));
  const mediaRoot = join(temp, "media");
  mkdirSync(mediaRoot);
  const tempDb = openTempDb();
  try {
    const svg = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="160" height="120"><rect width="160" height="120" fill="#f0e6d2"/><circle cx="38" cy="36" r="23" fill="#db2737"/><rect x="77" y="22" width="58" height="31" fill="#263f90"/><path d="M10 102 L55 62 L92 108 Z" fill="#17864c"/><path d="M104 78 h39 v25 h-39z" fill="#e39b1d"/></svg>`);
    const original = await sharp(svg).jpeg({ quality: 94 }).toBuffer();
    const transformed = await sharp(original).resize(128, 96).jpeg({ quality: 55 }).toBuffer();
    assert.notDeepEqual(transformed, original, "fixture must differ at the byte level");
    const a = addItem(tempDb.db, { title: "Original image", source_site: "local" });
    const b = addItem(tempDb.db, { title: "Recompressed image", source_site: "local" });
    const aDir = join(mediaRoot, String(a)); const bDir = join(mediaRoot, String(b));
    mkdirSync(aDir); mkdirSync(bDir);
    const aPath = join(aDir, "original.jpg"); const bPath = join(bDir, "converted.jpg");
    writeFileSync(aPath, original); writeFileSync(bPath, transformed);
    addImage(tempDb.db, a, { file_path: aPath, bytes: original.length, sha256: "original-sha" });
    addImage(tempDb.db, b, { file_path: bPath, bytes: transformed.length, sha256: "converted-sha" });

    const result = await findSimilarImageGroups(new Repo(tempDb.db), mediaRoot, { minSimilarity: 0.9 });
    assert.equal(result.scanned, 2);
    assert.equal(result.candidates, 2);
    assert.equal(result.groups.length, 1);
    assert.equal(result.groups[0]?.kind, "similar-image");
    assert.ok((result.groups[0]?.similarity ?? 0) >= 0.9);
    assert.deepEqual(new Set(result.groups[0]?.items.map((item) => item.itemId)), new Set([a, b]));
  } finally {
    tempDb.close();
    rmSync(temp, { recursive: true, force: true });
  }
});

test("BOOTH version candidates survive content changes and stay within matching filename families", async () => {
  const tempDb = openTempDb();
  try {
    const itemId = addItem(tempDb.db, { title: "Avatar product", source_site: "booth", source_item_id: "booth-123" });
    const rootId = addRoot(tempDb.db, "c:/asset-root");
    const rows = [
      { name: "Avatar_v1.0.zip", version: "1.0", entries: 5 },
      { name: "Avatar_v2.0.zip", version: "2.0", entries: 31 },
      { name: "Texture_v3.0.zip", version: "3.0", entries: 6 },
    ];
    for (const [idx, row] of rows.entries()) {
      const path = `C:/asset-root/${row.name}`;
      const assetId = addAsset(tempDb.db, itemId, rootId, path.toLowerCase(), { path, kind: "archive", container: "zip", size: 1000 + idx });
      tempDb.db.prepare(`INSERT INTO asset_signatures(asset_id,file_sha,struct_hash,guid_hash,entry_count,total_size,version_key,computed_at)
        VALUES (?, ?, ?, NULL, ?, ?, ?, '2026-01-01T00:00:00.000Z')`).run(assetId, `sha-${idx}`, `struct-${idx}`, row.entries, 1000 + idx, row.version);
    }
    const groups = await listDuplicateGroups(new Repo(tempDb.db), { minSimilarity: 0.98, includeSameItem: true });
    assert.equal(groups.length, 1);
    assert.equal(groups[0]?.kind, "booth-version");
    assert.equal(groups[0]?.similarity, 0, "version relation is separate from content similarity score");
    assert.deepEqual(groups[0]?.items.map((x) => x.versionKey), ["1.0", "2.0"]);
  } finally { tempDb.close(); }
});

test("exact matches use current content hashes even before structural signatures exist", async () => {
  const tempDb = openTempDb();
  try {
    const itemId = addItem(tempDb.db, { title: "Fixture file", source_site: "local", status: "active" });
    const rootId = addRoot(tempDb.db, "c:/asset-root");
    const hash = "a".repeat(64);
    const a = addAsset(tempDb.db, itemId, rootId, "c:/asset-root/first.zip", { sha256: hash, sha256_state: "ok", size: 10 });
    const b = addAsset(tempDb.db, itemId, rootId, "c:/asset-root/right/copy.zip", { sha256: hash, sha256_state: "ok", size: 10 });
    addAsset(tempDb.db, itemId, rootId, "c:/asset-root/unverified.zip", { sha256: hash, sha256_state: "pending", size: 10 });
    const groups = await listDuplicateGroups(new Repo(tempDb.db), { includeSameItem: true });
    assert.equal(groups.length, 1);
    assert.equal(groups[0].kind, "exact-file");
    assert.deepEqual(groups[0].items.map((item) => item.assetId), [a, b]);
  } finally { tempDb.close(); }
});
