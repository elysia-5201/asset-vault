import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { statSync, utimesSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import Fastify from "fastify";
import type { LoadoutCheck } from "../../packages/core/src/loadout-outfit";
import { normalizePath } from "../../packages/core/src/pathnorm";
import { createLoadout, addLoadoutItems } from "../../apps/server/src/db/loadouts";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes, type RouteDeps } from "../../apps/server/src/http/routes";
import { addAsset, addAvatar, addItem, addRoot, NOW, openTempDb } from "../schema/_db";

test("outfit collection locks only an unambiguous package and never replaces a changed pin", async () => {
  const fixture = openTempDb();
  const repo = new Repo(fixture.db);
  const app = Fastify();
  registerRoutes(app, {
    repo, dbPath: fixture.file, dataDir: fixture.dir, version: "test", log: () => {},
    media: {} as RouteDeps["media"], booth: {} as RouteDeps["booth"], runner: {} as RouteDeps["runner"],
  });
  try {
    const avatarId = addAvatar(fixture.db, "Fixture Avatar");
    const rootId = addRoot(fixture.db, normalizePath(fixture.dir), fixture.dir);
    const outfit = createLoadout(repo, avatarId, { name: "冬季搭配", avatarVersion: "1.2" });
    function material(title: string, relPaths: string[]) {
      const itemId = addItem(fixture.db, { title, status: "active" });
      if (relPaths.length === 0) return { itemId, path: "", assetId: 0, unitId: 0 };
      const path = join(fixture.dir, title + "_v2.0.zip");
      const bytes = Buffer.from("outfit package " + title);
      writeFileSync(path, bytes);
      const assetId = addAsset(fixture.db, itemId, rootId, normalizePath(path), {
        path, size: bytes.length, mtime: statSync(path).mtime.toISOString(),
        sha256: createHash("sha256").update(bytes).digest("hex"), sha256_state: "ok", status: "present",
      });
      const insert = fixture.db.prepare(`INSERT INTO asset_units(asset_id,item_id,rel_path,format,kind,name,size,policy,importable,avatar_json,created_at,updated_at)
        VALUES (?,?,?,'unitypackage','package',?,5,'single_unitypackage',1,?,?,?)`);
      const ids = relPaths.map((relPath) => Number(insert.run(assetId, itemId, relPath, relPath,
        JSON.stringify([{ avatarId, level: "confirmed", via: "item_avatar", hits: [] }]), NOW, NOW).lastInsertRowid));
      return { itemId, path, assetId, unitId: ids[0] };
    }
    const coat = material("Coat", ["coat.unitypackage"]);
    const shoes = material("Shoes", ["style-one.unitypackage", "style-two.unitypackage"]);
    const hat = material("Hat", []);
    const hair = material("Hair", ["hair.unitypackage"]);
    fixture.db.prepare("INSERT INTO item_avatars(item_id,avatar_id,match) VALUES (?,?,'exclude')").run(hair.itemId, avatarId);
    addLoadoutItems(repo, outfit.id, { itemIds: [coat.itemId, shoes.itemId, hat.itemId, hair.itemId] });
    const url = `/api/loadouts/${outfit.id}`;
    async function report() {
      const response = await app.inject(url + "/check");
      assert.equal(response.statusCode, 200, response.body);
      return response.json<LoadoutCheck>();
    }
    async function collect(version: number) {
      const response = await app.inject({ method: "POST", url: url + "/collect", payload: { expectedVersion: version } });
      assert.equal(response.statusCode, 200, response.body);
      return response.json<LoadoutCheck>();
    }
    const initial = await report();
    assert.equal(initial.localReady, 3);
    assert.equal(initial.importReady, 0);
    const collected = await collect(initial.version);
    assert.equal(collected.collected, 1);
    assert.equal(collected.importReady, 1);
    const locked = collected.items.find((item) => item.itemId === coat.itemId)!;
    assert.equal(locked.unitId, coat.unitId);
    assert.equal(locked.pin?.assetId, coat.assetId);
    assert.equal(locked.pin?.size, statSync(coat.path).size, "pin records the outer archive size");
    assert.equal(locked.compatibility, "needs_confirmation");
    assert.equal(collected.items.find((item) => item.itemId === shoes.itemId)?.state, "needs_choice");
    assert.equal(collected.items.find((item) => item.itemId === hat.itemId)?.state, "missing");
    assert.equal(collected.items.find((item) => item.itemId === hair.itemId)?.compatibility, "incompatible");

    const stale = await app.inject({ method: "POST", url: url + "/collect", payload: { expectedVersion: initial.version } });
    assert.equal(stale.statusCode, 409, stale.body);

    const member = fixture.db.prepare("SELECT version FROM loadout_items WHERE loadout_id=? AND item_id=?")
      .get(outfit.id, coat.itemId) as { version: number };
    const saved = await app.inject({ method: "PATCH", url: url + "/items/" + coat.itemId,
      payload: { packageUnitId: coat.unitId, expectedVersion: member.version, confirmAvatarVersion: true } });
    assert.equal(saved.statusCode, 200, saved.body);
    const confirmed = await report();
    assert.equal(confirmed.items.find((item) => item.itemId === coat.itemId)?.compatibility, "confirmed");

    utimesSync(coat.path, new Date(NOW), new Date(NOW));
    const recheck = await collect(confirmed.version);
    const changed = recheck.items.find((item) => item.itemId === coat.itemId)!;
    assert.equal(changed.state, "changed");
    assert.equal(changed.unitId, null);
    assert.equal(changed.pin?.sha256, locked.pin?.sha256);
    assert.equal(recheck.collected, 0);
  } finally {
    await app.close();
    fixture.close();
  }
});
