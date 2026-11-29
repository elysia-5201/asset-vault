import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import sharp from "sharp";
import { path7za } from "7zip-bin";
import { openPipelineDb } from "./_helpers";
import { addAsset } from "../schema/_db";
import { stageThumbs } from "../../apps/server/src/services/pipeline/stages";
import { resolveLimits } from "../../apps/server/src/services/pipeline/limits";
import { crc32 } from "../../packages/core/test/content/fixtures";

test("thumbs stage reads a bounded image member from a synthetic 7z archive", async () => {
  const { t, repo, rootId, itemId } = openPipelineDb();
  const dir = mkdtempSync(join(tmpdir(), "av-7z-thumbs-"));
  const imagePath = join(dir, "icon.png");
  const archivePath = join(dir, "fixture.7z");
  const pixels = Buffer.alloc(96 * 96 * 3);
  for (let i = 0; i < pixels.length; i++) pixels[i] = (i * 37 + (i >> 4)) & 255;
  const png = await sharp(pixels, { raw: { width: 96, height: 96, channels: 3 } }).png().toBuffer();
  writeFileSync(imagePath, png);
  execFileSync(path7za, ["a", "-bd", archivePath, "icon.png"], { cwd: dir, stdio: "pipe" });
  const assetId = addAsset(t.db, itemId, rootId, archivePath, {
    path: archivePath, container: "7z", kind: "archive", size: statSync(archivePath).size,
  });
  repo.replaceArchiveEntries(assetId, [{ path: "icon.png", size: png.length, isDir: false, ext: ".png" }]);
  const saved: Buffer[] = [];
  const ctx: any = {
    repo,
    cache: {},
    limits: { ...resolveLimits({}), maxThumbsPerAsset: 2 },
    signal: new AbortController().signal,
    progress: () => {},
    log: () => {},
    media: { saveImage: async (_id: number, bytes: Buffer) => {
      saved.push(Buffer.from(bytes));
      return { filePath: "/test/original.png", thumbPath: "/test/thumb.webp", sha256: "a".repeat(64), width: 96, height: 96, bytes: bytes.length };
    } },
  };
  try {
    const result = await stageThumbs(ctx, repo.getActiveAsset(assetId)!);
    assert.equal(result.itemsTotal, 1);
    assert.equal(saved.length, 1);
    assert.deepEqual(saved[0], png);
    assert.equal(repo.listImages(itemId).length, 1);
    assert.equal(repo.listImages(itemId)[0]?.origin, "archive");
  } finally {
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("thumbs stage reads a bounded image member from a synthetic RAR4 archive", async () => {
  const { t, repo, rootId, itemId } = openPipelineDb();
  const dir = mkdtempSync(join(tmpdir(), "av-rar-thumbs-"));
  const archivePath = join(dir, "fixture.rar");
  const pixels = Buffer.alloc(96 * 96 * 3);
  for (let i = 0; i < pixels.length; i++) pixels[i] = (i * 37 + (i >> 4)) & 255;
  const png = await sharp(pixels, { raw: { width: 96, height: 96, channels: 3 } }).png().toBuffer();
  const name = Buffer.from("preview.png");
  const seal = (block: Buffer) => { block.writeUInt16LE(crc32(block.subarray(2)) & 0xffff, 0); return block; };
  const main = Buffer.alloc(13); main[2] = 0x73; main.writeUInt16LE(main.length, 5);
  const file = Buffer.alloc(32 + name.length);
  file[2] = 0x74; file.writeUInt16LE(0x8000, 3); file.writeUInt16LE(file.length, 5);
  file.writeUInt32LE(png.length, 7); file.writeUInt32LE(png.length, 11); file[15] = 2;
  file.writeUInt32LE(crc32(png), 16); file.writeUInt32LE(0x58210000, 20);
  file[24] = 20; file[25] = 0x30; file.writeUInt16LE(name.length, 26); file.writeUInt32LE(0x20, 28); name.copy(file, 32);
  const end = Buffer.alloc(7); end[2] = 0x7b; end.writeUInt16LE(end.length, 5);
  writeFileSync(archivePath, Buffer.concat([Buffer.from("526172211a0700", "hex"), seal(main), seal(file), png, seal(end)]));
  const assetId = addAsset(t.db, itemId, rootId, archivePath, {
    path: archivePath, container: "rar", kind: "archive", size: statSync(archivePath).size,
  });
  repo.replaceArchiveEntries(assetId, [{ path: "preview.png", size: png.length, isDir: false, ext: ".png" }]);
  const saved: Buffer[] = [];
  const ctx: any = {
    repo, cache: {}, limits: { ...resolveLimits({}), maxThumbsPerAsset: 2 },
    signal: new AbortController().signal, progress: () => {}, log: () => {},
    media: { saveImage: async (_id: number, bytes: Buffer) => {
      saved.push(Buffer.from(bytes));
      return { filePath: "/test/original.png", thumbPath: "/test/thumb.webp", sha256: "b".repeat(64), width: 96, height: 96, bytes: bytes.length };
    } },
  };
  try {
    const result = await stageThumbs(ctx, repo.getActiveAsset(assetId)!);
    assert.equal(result.itemsTotal, 1);
    assert.equal(saved.length, 1);
    assert.deepEqual(saved[0], png);
  } finally {
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
