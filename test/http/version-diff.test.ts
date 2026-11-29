import { test } from "node:test";
import assert from "node:assert/strict";
import fastify from "fastify";
import { join } from "node:path";
import { writeFileSync } from "node:fs";
import { openTempDb, addRoot, addItem, addAsset } from "../schema/_db";
import { tmpDir, cleanup, buildTarGz, buildZip } from "../../packages/core/test/content/fixtures";
import { Repo } from "../../apps/server/src/db/repo";
import { registerVersionDiffRoutes } from "../../apps/server/src/http/routes/version-diff";

test("version diff detects same-size material byte changes under the same GUID and path", async () => {
  const dir = tmpDir("version-diff");
  const db = openTempDb();
  const app = fastify();
  try {
    const root = addRoot(db.db, dir);
    const item = addItem(db.db, { title: "Material package" });
    const guid = "f".repeat(32);
    const archive = (name: string, bytes: Buffer) => {
      const file = join(dir, name);
      writeFileSync(file, buildTarGz([
        { name: `${guid}/asset`, data: bytes },
        { name: `${guid}/pathname`, data: Buffer.from("Assets/Materials/Body.mat") },
      ]));
      return file;
    };
    const a = addAsset(db.db, item, root, archive("a.unitypackage", Buffer.from("mat-A")));
    const b = addAsset(db.db, item, root, archive("b.unitypackage", Buffer.from("mat-B")));
    registerVersionDiffRoutes(app, new Repo(db.db));
    const response = await app.inject({ method: "GET", url: `/api/items/${item}/version-diff?assetAId=${a}&assetBId=${b}` });
    assert.equal(response.statusCode, 200, response.body);
    const report = response.json();
    assert.equal(report.content.counts.contentChanged, 1);
    assert.equal(report.content.counts.byType.Material.contentChanged, 1);
    assert.equal(report.content.entries[0].state, "content_changed");
    assert.equal(report.content.entries[0].contentChanged, true);
  } finally {
    await app.close();
    db.close();
    cleanup(dir);
  }
});

test("ordinary archive version diff compares paths, sizes, target bytes and bounded nested Unity packages", async () => {
  const dir = tmpDir("archive-version-diff");
  const db = openTempDb();
  const app = fastify();
  try {
    const root = addRoot(db.db, dir);
    const item = addItem(db.db, { title: "BOOTH archive" });
    const guid = "d".repeat(32);
    const nested = (payload: string) => buildTarGz([
      { name: `${guid}/asset`, data: Buffer.from(payload) },
      { name: `${guid}/pathname`, data: Buffer.from("Assets/Materials/Nested.mat") },
    ]);
    const build = (name: string, mat: string, packageBytes: Buffer) => {
      const file = join(dir, name);
      writeFileSync(file, buildZip([
        { name: "Assets/Materials/Body.mat", data: Buffer.from(mat) },
        { name: "Assets/Textures/Icon.png", data: Buffer.from("png") },
        { name: "Nested/Product.unitypackage", data: packageBytes },
        ...(name === "b.zip" ? [{ name: "Assets/New.asset", data: Buffer.from("new") }] : []),
      ]));
      return file;
    };
    const a = addAsset(db.db, item, root, build("a.zip", "mat-A", nested("nested-A")));
    const b = addAsset(db.db, item, root, build("b.zip", "mat-B", nested("nested-B")));
    registerVersionDiffRoutes(app, new Repo(db.db));
    const response = await app.inject({ method: "GET", url: `/api/items/${item}/version-diff?assetAId=${a}&assetBId=${b}` });
    assert.equal(response.statusCode, 200, response.body);
    const report = response.json();
    assert.equal(report.content.kind, "archive");
    assert.equal(report.content.counts.added, 1);
    assert.equal(report.content.counts.byCategory.material.changed, 1);
    assert.equal(report.content.nestedPackages.length, 1);
    assert.equal(report.content.nestedPackages[0].counts.contentChanged, 1);
  } finally {
    await app.close();
    db.close();
    cleanup(dir);
  }
});
