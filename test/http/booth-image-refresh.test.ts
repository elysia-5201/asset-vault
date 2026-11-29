import assert from "node:assert/strict";
import { readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import Fastify from "fastify";
import sharp from "sharp";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes } from "../../apps/server/src/http/routes";
import { MediaStore } from "../../apps/server/src/services/media";
import { resolveLimits } from "../../apps/server/src/services/pipeline/limits";
import type { BoothClient } from "../../packages/core/src/source/booth";
import { openTempDb } from "../schema/_db";

test("BOOTH image refresh repairs cache and fills missing images without replacing a manual cover", async (t) => {
  const temp = openTempDb();
  const repo = new Repo(temp.db);
  const media = new MediaStore(join(temp.dir, "media"));
  const app = Fastify();
  t.after(async () => { await app.close(); temp.close(); });

  const productId = "8796397";
  const existingUrl = "https://booth.pximg.net/img/existing.png";
  const newUrl = "https://booth.pximg.net/img/new.png";
  const brokenUrl = "https://booth.pximg.net/img/broken.png";
  const makeImage = (background: string) => sharp({ create: { width: 3, height: 3, channels: 3, background } }).png().toBuffer();
  const [existingBytes, newBytes] = await Promise.all([makeImage("#14669a"), makeImage("#5d1c21")]);
  let failAll = false;
  let listingCalls = 0;
  const booth = {
    fetchItem: async (itemId: string) => {
      assert.equal(itemId, productId);
      listingCalls++;
      return { itemId, images: [existingUrl, newUrl, brokenUrl].map((original) => ({ original })) };
    },
    fetchImage: async (url: string) => {
      if (failAll || url === brokenUrl) throw new Error("image unavailable");
      return { bytes: url === existingUrl ? existingBytes : newBytes, contentType: "image/png" };
    },
  } as BoothClient;
  registerRoutes(app, {
    repo, media, booth, log: () => {}, version: "test", dbPath: temp.file, dataDir: temp.dir,
    runner: {} as Parameters<typeof registerRoutes>[1]["runner"], limits: resolveLimits({}),
  });

  const item = repo.createItem({ source_site: "booth", source_item_id: productId, status: "active", title: "手动改过的标题", notes: "保留备注" });
  const url = "/api/items/" + item.id + "/images/refresh";
  const send = () => app.inject({ method: "POST", url });
  const filled = await send();
  assert.equal(filled.statusCode, 200, filled.body);
  assert.equal(filled.json().added, 2);
  const official = repo.listImages(item.id);
  assert.equal(repo.getItem(item.id)?.coverImageId, official[0]?.id);
  assert.equal(official[0]?.source_url, existingUrl);
  assert.ok(official[0]?.thumb_path && official[0]?.file_path);
  const original = official[0];
  const originalPath = original.file_path!;
  unlinkSync(original.thumb_path!);
  writeFileSync(originalPath, "corrupt media");
  repo.deleteImage(item.id, official[1]!.id);

  const manualCover = repo.addImage(item.id, { origin: "user", role: "cover" });
  const before = repo.itemRow(item.id);
  const callsBefore = listingCalls;
  const responses = await Promise.all([send(), send()]);
  assert.equal(listingCalls, callsBefore + 1);
  for (const response of responses) {
    assert.equal(response.statusCode, 200, response.body);
    assert.deepEqual(response.json(), { requested: 3, downloaded: 2, added: 1, reused: 1, duplicates: 0, failed: 1 });
  }
  assert.deepEqual(repo.itemRow(item.id), before);
  assert.equal(repo.getItem(item.id)?.coverImageId, manualCover.id);
  assert.equal(repo.listImages(item.id).length, 3);
  assert.deepEqual(readFileSync(originalPath), existingBytes);
  const thumb = await app.inject("/api/media/" + original.id);
  assert.equal(thumb.statusCode, 200, thumb.body);
  assert.equal(thumb.headers["content-type"], "image/webp");
  assert.equal((await sharp(thumb.rawPayload).metadata()).format, "webp");

  const imagesAfter = repo.listImages(item.id);
  failAll = true;
  assert.equal((await send()).statusCode, 502);
  assert.deepEqual(repo.listImages(item.id), imagesAfter);
  assert.deepEqual(repo.itemRow(item.id), before);
});
