import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import Fastify from "fastify";
import { openTempDb, addAsset, addItem, addRoot, type TempDb } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { registerUndoRoutes } from "../../apps/server/src/http/routes/undo";
import { appendUndo, recordUndo, undoOperation } from "../../apps/server/src/services/undo";

function setup() {
  const t = openTempDb();
  const repo = new Repo(t.db);
  const app = Fastify({ logger: false });
  registerUndoRoutes(app, repo);
  return { t, repo, app };
}

test("scan undo waits for job/index settlement, restores new/missing asset state, and leaves source files intact", async () => {
  const { t, repo, app } = setup();
  const folder = mkdtempSync(join(tmpdir(), "av-undo-source-"));
  try {
    const source = join(folder, "still-here.zip");
    writeFileSync(source, "original bytes");
    const root = addRoot(t.db, folder.toLowerCase(), folder);
    const item = addItem(t.db, { title: "scan item" });
    const existing = addAsset(t.db, item, root, join(folder, "old.zip").toLowerCase(), { path: join(folder, "old.zip"), status: "missing", size: 5, mtime: "old" });
    const added = addAsset(t.db, item, root, source.toLowerCase(), { path: source, status: "present", size: 14, mtime: "new", sha256: "deadbeef", sha256_state: "ok", index_state: "done", archive_listing: "old listing" });
    const vanished = addAsset(t.db, item, root, join(folder, "vanished.zip").toLowerCase(), { path: join(folder, "vanished.zip"), status: "present", size: 4, mtime: "seen" });
    const jobId = Number(t.db.prepare("INSERT INTO jobs(kind,state,created_at) VALUES ('scan','running',?)").run(new Date().toISOString()).lastInsertRowid);
    const changes = [
      { table: "assets" as const, key: { id: existing }, before: { status: "missing", size: 5, mtime: "old", path: join(folder, "old.zip"), path_norm: join(folder, "old.zip").toLowerCase(), root_id: root, discovered_by: "scan" }, after: { status: "present", size: 9, mtime: "fresh", path: join(folder, "old.zip"), path_norm: join(folder, "old.zip").toLowerCase(), root_id: root, discovered_by: "scan" }, columns: ["status", "size", "mtime", "path", "path_norm", "root_id", "discovered_by"] },
      { table: "assets" as const, key: { id: added }, before: { status: "trashed" }, after: { status: "present", size: 14, mtime: "new", path: source, path_norm: source.toLowerCase(), root_id: root, discovered_by: "scan" }, columns: ["status"] },
      { table: "assets" as const, key: { id: vanished }, before: { status: "present" }, after: { status: "missing" }, columns: ["status"] },
    ];
    t.db.transaction(() => {
      t.db.prepare("UPDATE assets SET status='present',size=9,mtime='fresh' WHERE id=?").run(existing);
      t.db.prepare("UPDATE assets SET status='missing' WHERE id=?").run(vanished);
      recordUndo(repo, { kind: "scan", label: "fixture scan", appliedBy: jobId, changes });
    }).immediate();
    const listedActive = await app.inject({ method: "GET", url: "/api/undo" });
    assert.deepEqual(JSON.parse(listedActive.body).operations, []);
    const rejectedActive = await app.inject({ method: "POST", url: "/api/undo/1", payload: { confirm: true } });
    assert.equal(rejectedActive.statusCode, 409);

    t.db.prepare("UPDATE jobs SET state='done' WHERE id=?").run(jobId);
    const listedDone = await app.inject({ method: "GET", url: "/api/undo" });
    assert.equal(JSON.parse(listedDone.body).operations.length, 1);
    const response = await app.inject({ method: "POST", url: "/api/undo/1", payload: { confirm: true } });
    assert.equal(response.statusCode, 200, response.body);
    assert.equal(repo.getAsset(existing)?.status, "missing");
    assert.equal(repo.getAsset(added)?.status, "trashed");
    assert.equal(repo.getAsset(vanished)?.status, "present");
    assert.equal(repo.getAsset(added)?.sha256, null);
    assert.equal((t.db.prepare("SELECT index_state FROM assets WHERE id=?").get(added) as any).index_state, "pending");
    assert.equal(readFileSync(source, "utf8"), "original bytes");
    assert.equal(t.db.prepare("SELECT 1 FROM items WHERE id=?").get(item) !== undefined, true);
  } finally { await app.close(); t.close(); rmSync(folder, { recursive: true, force: true }); }
});

test("category and tag journals refuse newer edits without changing them", () => {
  const t: TempDb = openTempDb();
  const repo = new Repo(t.db);
  try {
    const item = addItem(t.db, { cat_id: "before", notes: "keep" });
    const categoryColumns = ["cat_id", "cat_sub_id", "cat_source", "cat_confidence", "cat_reason", "cat_evidence", "cat_assigned_at", "cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason", "cat_suggest_evidence", "cat_suggest_at"];
    const before = Object.fromEntries(categoryColumns.map((c) => [c, (t.db.prepare(`SELECT ${c} FROM items WHERE id=?`).get(item) as any)[c]]));
    let categoryOp: number | null = null;
    t.db.transaction(() => {
      t.db.prepare("UPDATE items SET cat_id='after' WHERE id=?").run(item);
      const after = Object.fromEntries(categoryColumns.map((c) => [c, (t.db.prepare(`SELECT ${c} FROM items WHERE id=?`).get(item) as any)[c]]));
      categoryOp = recordUndo(repo, { kind: "category_batch", label: "fixture category", changes: [{ table: "items", key: { id: item }, before, after, columns: categoryColumns }] });
    }).immediate();
    assert.ok(categoryOp);
    t.db.prepare("UPDATE items SET notes='newer user note' WHERE id=?").run(item);
    undoOperation(repo, categoryOp!);
    assert.equal(repo.itemRow(item).cat_id, "before");
    assert.equal(repo.itemRow(item).notes, "newer user note");

    let changedCategoryOp: number | null = null;
    t.db.transaction(() => {
      const oldCategory = Object.fromEntries(categoryColumns.map((c) => [c, (t.db.prepare(`SELECT ${c} FROM items WHERE id=?`).get(item) as any)[c]]));
      t.db.prepare("UPDATE items SET cat_id='third' WHERE id=?").run(item);
      const appliedCategory = Object.fromEntries(categoryColumns.map((c) => [c, (t.db.prepare(`SELECT ${c} FROM items WHERE id=?`).get(item) as any)[c]]));
      changedCategoryOp = recordUndo(repo, { kind: "category_batch", label: "fixture category 2", changes: [{ table: "items", key: { id: item }, before: oldCategory, after: appliedCategory, columns: categoryColumns }] });
    }).immediate();
    t.db.prepare("UPDATE items SET cat_id='later choice' WHERE id=?").run(item);
    assert.throws(() => undoOperation(repo, changedCategoryOp!), (e: any) => e?.details?.code === "UNDO_STALE");
    assert.equal(repo.itemRow(item).cat_id, "later choice");

    const tag = repo.ensureTag("undo-fixture");
    let tagOp: number | null = null;
    t.db.transaction(() => {
      t.db.prepare("INSERT INTO item_tags(item_id,tag_id,source) VALUES (?,?,?)").run(item, tag, "manual");
      tagOp = recordUndo(repo, { kind: "tag_batch", label: "fixture tag", changes: [{ table: "item_tags", key: { item_id: item, tag_id: tag }, before: null, after: { source: "manual" }, columns: ["source"] }] });
    }).immediate();
    // Model a later user edit to this relation. Undo must refuse instead of deleting it.
    t.db.prepare("UPDATE item_tags SET source='auto' WHERE item_id=? AND tag_id=?").run(item, tag);
    assert.throws(() => undoOperation(repo, tagOp!), (e: any) => e?.details?.code === "UNDO_STALE");
    assert.equal((t.db.prepare("SELECT source FROM item_tags WHERE item_id=? AND tag_id=?").get(item, tag) as any).source, "auto");
  } finally { t.close(); }
});

test("undo endpoint requires explicit confirmation", async () => {
  const { t, app } = setup();
  try {
    const res = await app.inject({ method: "POST", url: "/api/undo/1", payload: {} });
    assert.equal(res.statusCode, 400);
  } finally { await app.close(); t.close(); }
});
