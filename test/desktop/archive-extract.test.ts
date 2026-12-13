import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createArchiveTempExtractor } from "../../apps/server/src/services/archive-extract";
import { buildZip } from "../../packages/core/test/content/fixtures";

let root: string;
let archive: string;
let tempRoot: string;

before(() => {
  root = mkdtempSync(join(tmpdir(), "av-extract-test-"));
  tempRoot = join(root, "extracts");
  archive = join(root, "Manuka_Dress.zip");
  writeFileSync(archive, buildZip([
    { name: "README.txt", data: Buffer.from("readme-hello") },
    { name: "Textures/PSD/body.psd", data: Buffer.from("psd-body-data") },
    { name: "Textures/PSD/face_顔.psd", data: Buffer.from("psd-face-data") },
    { name: "Textures/albedo.png", data: Buffer.from("png-albedo") },
    { name: "Extras/inner.zip", data: buildZip([{ name: "Bonus/mask.png", data: Buffer.from("bonus-mask") }]) },
    { name: "../escape.txt", data: Buffer.from("evil") },
  ]));
});

after(() => {
  try { rmSync(root, { recursive: true, force: true }); } catch { /* best effort */ }
});

test("extracts entire archive to readable temp dir and skips unsafe paths", async () => {
  const extractor = createArchiveTempExtractor(
    () => ({ path: archive, status: "present", container: "zip" }),
    { tempDir: tempRoot },
  );
  const res = await extractor.extract({ assetId: 1 });
  assert.equal(res.reused, false);
  assert.equal(res.files, 5);
  assert.equal(readFileSync(join(res.dir, "README.txt"), "utf8"), "readme-hello");
  assert.equal(readFileSync(join(res.dir, "Textures", "PSD", "body.psd"), "utf8"), "psd-body-data");
  assert.equal(readFileSync(join(res.dir, "Textures", "PSD", "face_顔.psd"), "utf8"), "psd-face-data");
  assert.equal(existsSync(join(res.dir, "..", "escape.txt")), false);

  // Repeat call in same session reuses extracted folder
  const again = await extractor.extract({ assetId: 1 });
  assert.equal(again.reused, true);
  assert.equal(again.dir, res.dir);
});

test("extracts a single subfolder and strips prefix into dest root", async () => {
  const extractor = createArchiveTempExtractor(
    () => ({ path: archive, status: "present", container: "zip" }),
    { tempDir: tempRoot },
  );
  const res = await extractor.extract({ assetId: 1, entryPrefix: "Textures/PSD" });
  assert.equal(res.files, 2);
  assert.equal(readFileSync(join(res.dir, "body.psd"), "utf8"), "psd-body-data");
  assert.equal(readFileSync(join(res.dir, "face_顔.psd"), "utf8"), "psd-face-data");
  assert.equal(existsSync(join(res.dir, "README.txt")), false);
});

test("extracts a nested archive into temp dir", async () => {
  const extractor = createArchiveTempExtractor(
    () => ({ path: archive, status: "present", container: "zip" }),
    { tempDir: tempRoot },
  );
  const res = await extractor.extract({ assetId: 1, nested: "Extras/inner.zip" });
  assert.equal(res.files, 1);
  assert.equal(readFileSync(join(res.dir, "Bonus", "mask.png"), "utf8"), "bonus-mask");
});

test("rejects traversal entryPrefix and enforces maxTotalBytes", async () => {
  const extractor = createArchiveTempExtractor(
    () => ({ path: archive, status: "present", container: "zip" }),
    { tempDir: tempRoot, maxTotalBytes: 10 },
  );
  await assert.rejects(() => extractor.extract({ assetId: 1, entryPrefix: "../secret" }), /不安全/);
  await assert.rejects(() => extractor.extract({ assetId: 1 }), /上限/);
});
