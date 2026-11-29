import { test } from "node:test";
import assert from "node:assert/strict";
import { openTempDb, addRoot, addItem, addAsset } from "./_db";
import { migrate, SCHEMA_VERSION } from "../../apps/server/src/db/migrate";

test("v11 to current adds idempotent version history and records relationship changes", () => {
  const t = openTempDb();
  const root = addRoot(t.db, "/lib");
  const item = addItem(t.db, { title: "Versions" });
  const a = addAsset(t.db, item, root, "/lib/a.unitypackage");
  const b = addAsset(t.db, item, root, "/lib/b.unitypackage");
  t.db.exec("DROP TRIGGER IF EXISTS trg_avlink_history_ins; DROP TRIGGER IF EXISTS trg_avlink_history_upd; DROP TABLE IF EXISTS asset_version_link_history;");
  t.db.prepare("UPDATE schema_meta SET value='11' WHERE key='version'").run();
  migrate(t.db);
  assert.equal(t.db.prepare("SELECT value FROM schema_meta WHERE key='version'").pluck().get(), String(SCHEMA_VERSION));
  const link = t.db.prepare(`INSERT INTO asset_version_links(item_id,asset_a_id,asset_b_id,relation,basis,state,version,created_at,updated_at)
    VALUES(?,?,?,?,?,?,1,?,?)`).run(item, a, b, "a_newer", "manual", "candidate", "2026-01-01T00:00:00.000Z", "2026-01-01T00:00:00.000Z");
  const id = Number(link.lastInsertRowid);
  assert.equal((t.db.prepare("SELECT event_type FROM asset_version_link_history WHERE link_id=?").get(id) as any).event_type, "created");
  t.db.prepare("UPDATE asset_version_links SET state='confirmed',version=2,updated_at='2026-01-02T00:00:00.000Z',decided_at='2026-01-02T00:00:00.000Z' WHERE id=?").run(id);
  assert.deepEqual((t.db.prepare("SELECT event_type FROM asset_version_link_history WHERE link_id=? ORDER BY id").all(id) as any[]).map((x) => x.event_type), ["created", "updated"]);
  migrate(t.db);
  assert.equal((t.db.prepare("SELECT COUNT(*) AS n FROM asset_version_link_history WHERE link_id=?").get(id) as any).n, 2);
  t.close();
});
