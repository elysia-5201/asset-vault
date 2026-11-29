import { test } from "node:test";
import assert from "node:assert/strict";
import { openTempDb, addRoot, addItem, addAsset, NOW } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { listVersionHistory, rollbackVersionHistory } from "../../apps/server/src/services/version-history";

test("version relationship history is persistent and rollback only restores metadata", () => {
  const t = openTempDb();
  const root = addRoot(t.db, "/lib");
  const item = addItem(t.db, { title: "Versions" });
  const a = addAsset(t.db, item, root, "/lib/a.unitypackage");
  const b = addAsset(t.db, item, root, "/lib/b.unitypackage");
  const info = t.db.prepare(`INSERT INTO asset_version_links(item_id,asset_a_id,asset_b_id,relation,basis,state,version,created_at,updated_at)
    VALUES(?,?,?,?,?,?,1,?,?)`).run(item, a, b, "a_newer", "manual", "candidate", NOW, NOW);
  const id = Number(info.lastInsertRowid);
  t.db.prepare("UPDATE asset_version_links SET state='confirmed',version=2,updated_at=?,decided_at=? WHERE id=?").run(NOW, NOW, id);
  const repo = new Repo(t.db);
  const before = listVersionHistory(repo, item).events as any[];
  assert.deepEqual(before.map((event) => event.eventType), ["updated", "created"]);
  const result = rollbackVersionHistory(repo, item, before[0].id, 2);
  assert.equal(result.rolledBack, true);
  assert.equal((t.db.prepare("SELECT state,version FROM asset_version_links WHERE id=?").get(id) as any).state, "candidate");
  assert.equal((t.db.prepare("SELECT version FROM asset_version_links WHERE id=?").get(id) as any).version, 3);
  assert.equal(listVersionHistory(repo, item).events.length, 4); // trigger update plus labeled rollback event
  assert.equal(t.db.prepare("SELECT path FROM assets WHERE id=?").get(a) !== undefined, true);
  t.close();
});
