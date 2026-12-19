import assert from "node:assert/strict";
import { test } from "node:test";
import Fastify from "fastify";
import { Repo } from "../../apps/server/src/db/repo";
import { registerItemRoutes } from "../../apps/server/src/http/routes/items";
import { addAsset, addAvatar, addItem, addRoot, openTempDb } from "../schema/_db";

function buildApp(repo: Repo) {
  const app = Fastify();
  registerItemRoutes(app, {
    repo,
    media: {} as any,
    booth: {} as any,
    log: () => {},
    readSearch: async () => ({ items: [], total: 0 }),
    parseItemQuery: () => ({}),
  });
  return app;
}

test("单条删除：默认移入回收站、有依赖时需 force、回收站条目可彻底删除记录", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  const app = buildApp(repo);
  try {
    const root = addRoot(t.db, "/lib");
    const itemId = addItem(t.db, { title: "测试素材", status: "active" });
    const assetId = addAsset(t.db, itemId, root, "/lib/a.zip");
    const img = repo.addImage(itemId, { role: "cover", origin: "user", file_path: "a.png", thumb_path: "a_t.png", width: 100, height: 100, bytes: 10, sha256: "a".repeat(64) }, { setCover: true });
    assert.ok(img.id > 0);
    const projectId = repo.ensureProject("Demo", "/proj");
    repo.addProjectImport(projectId, itemId, assetId, null);

    // 有依赖时默认删除返回 409
    const blocked = await app.inject({ method: "DELETE", url: `/api/items/${itemId}` });
    assert.equal(blocked.statusCode, 409);
    assert.equal(blocked.json().error.details.code, "ITEM_HAS_DEPENDENCIES");

    // force=1 可强制移入回收站
    const trashed = await app.inject({ method: "DELETE", url: `/api/items/${itemId}?force=1` });
    assert.equal(trashed.statusCode, 200);
    assert.equal(trashed.json().status, "trashed");

    // 回收站条目仍有依赖时，不带 force 仍返回 409
    const purgeBlocked = await app.inject({ method: "DELETE", url: `/api/items/${itemId}?permanent=1` });
    assert.equal(purgeBlocked.statusCode, 409);
    assert.equal(purgeBlocked.json().error.details.code, "ITEM_HAS_DEPENDENCIES");
    assert.ok(repo.itemRow(itemId));

    // force=1 可彻底删除（正确处理 cover_image_id 与 project_imports.asset_id 的 RESTRICT 约束，并写审计日志）
    const purged = await app.inject({ method: "DELETE", url: `/api/items/${itemId}?permanent=1&force=1` });
    assert.equal(purged.statusCode, 200);
    assert.deepEqual(purged.json(), { deleted: true, id: itemId });
    assert.equal(repo.itemRow(itemId), undefined);
    const audits = repo.listAudit(10) as any[];
    assert.ok(audits.some((a) => a.action === "item.purge" && a.entity === "item" && a.entity_id === String(itemId)));
  } finally {
    await app.close();
    t.close();
  }
});

test("批量删除与批量恢复：按条反馈依赖拦截，并支持 force 与 permanent", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  const app = buildApp(repo);
  try {
    const root = addRoot(t.db, "/lib");
    const plainId = addItem(t.db, { title: "普通素材", status: "active" });
    const usedId = addItem(t.db, { title: "工程引用素材", status: "active" });
    const assetId = addAsset(t.db, usedId, root, "/lib/used.zip");
    const projectId = repo.ensureProject("Demo2", "/proj2");
    repo.addProjectImport(projectId, usedId, assetId, null);

    const first = await app.inject({
      method: "POST", url: "/api/items/batch-delete",
      payload: { itemIds: [plainId, usedId] },
    });
    assert.equal(first.statusCode, 200);
    assert.equal(first.json().deleted, 1);
    assert.equal(first.json().failed.length, 1);
    assert.equal(first.json().failed[0].itemId, usedId);
    assert.equal(first.json().failed[0].code, "ITEM_HAS_DEPENDENCIES");
    assert.equal(repo.itemRow(plainId)?.status, "trashed");
    assert.equal(repo.itemRow(usedId)?.status, "active");

    const forced = await app.inject({
      method: "POST", url: "/api/items/batch-delete",
      payload: { itemIds: [usedId], force: true },
    });
    assert.equal(forced.statusCode, 200);
    assert.equal(forced.json().deleted, 1);
    assert.equal(repo.itemRow(usedId)?.status, "trashed");

    const restored = await app.inject({
      method: "POST", url: "/api/items/batch-restore",
      payload: { itemIds: [plainId] },
    });
    assert.equal(restored.statusCode, 200);
    assert.equal(restored.json().restored, 1);
    assert.equal(repo.itemRow(plainId)?.status, "active");

    const purgeBlocked = await app.inject({
      method: "POST", url: "/api/items/batch-delete",
      payload: { itemIds: [usedId], permanent: true },
    });
    assert.equal(purgeBlocked.statusCode, 200);
    assert.equal(purgeBlocked.json().deleted, 0);
    assert.equal(purgeBlocked.json().failed.length, 1);
    assert.equal(purgeBlocked.json().failed[0].itemId, usedId);
    assert.equal(purgeBlocked.json().failed[0].code, "ITEM_HAS_DEPENDENCIES");
    assert.ok(repo.itemRow(usedId));

    const purged = await app.inject({
      method: "POST", url: "/api/items/batch-delete",
      payload: { itemIds: [usedId], permanent: true, force: true },
    });
    assert.equal(purged.statusCode, 200);
    assert.equal(purged.json().deleted, 1);
    assert.equal(repo.itemRow(usedId), undefined);
  } finally {
    await app.close();
    t.close();
  }
});

test("恢复接口拒绝非回收站与不存在条目；setCover 拒绝跨条目与缺失图片", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  const app = buildApp(repo);
  try {
    const activeId = addItem(t.db, { title: "正常素材", status: "active" });
    const inboxId = addItem(t.db, { title: "收件箱素材", status: "inbox" });
    const trashedId = addItem(t.db, { title: "回收站素材", status: "trashed" });
    const missingId = 999999;

    const rMissing = await app.inject({ method: "POST", url: `/api/items/${missingId}/restore` });
    assert.equal(rMissing.statusCode, 404);

    const rActive = await app.inject({ method: "POST", url: `/api/items/${activeId}/restore` });
    assert.equal(rActive.statusCode, 409);
    assert.equal(rActive.json().error.details.code, "NOT_TRASHED");

    const rInbox = await app.inject({ method: "POST", url: `/api/items/${inboxId}/restore` });
    assert.equal(rInbox.statusCode, 409);
    assert.equal(rInbox.json().error.details.code, "NOT_TRASHED");

    const batch = await app.inject({
      method: "POST", url: "/api/items/batch-restore",
      payload: { itemIds: [activeId, inboxId, missingId, trashedId] },
    });
    assert.equal(batch.statusCode, 200);
    assert.equal(batch.json().restored, 1);
    assert.equal(batch.json().failed.length, 3);
    assert.equal(repo.itemRow(trashedId)?.status, "active");
    assert.equal(repo.itemRow(inboxId)?.status, "inbox");

    const imgA = repo.addImage(activeId, { role: "cover", origin: "user", file_path: "a.png", thumb_path: "a_t.png", width: 10, height: 10, bytes: 1, sha256: "b".repeat(64) }, { setCover: true });
    assert.throws(() => repo.setCover(inboxId, imgA.id), (err: any) => err.status === 400 && err.code === "INVALID_INPUT");
    assert.throws(() => repo.setCover(activeId, 999999), (err: any) => err.status === 404 && err.code === "NOT_FOUND");
  } finally {
    await app.close();
    t.close();
  }
});

test("purgeItem 清理跨条目封面引用、递增 loadout 版本、删除按 asset_id 关联的 project_imports 并记录审计", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  try {
    const root = addRoot(t.db, "/lib");
    const ownerId = addItem(t.db, { title: "被删条目", status: "trashed" });
    const otherId = addItem(t.db, { title: "引用封面条目", status: "active" });
    const assetId = addAsset(t.db, ownerId, root, "/lib/owner.zip");
    const img = repo.addImage(ownerId, { role: "cover", origin: "user", file_path: "o.png", thumb_path: "o_t.png", width: 10, height: 10, bytes: 1, sha256: "c".repeat(64) }, { setCover: true });
    // 模拟跨条目封面脏引用
    t.db.prepare("UPDATE items SET cover_image_id = ? WHERE id = ?").run(img.id, otherId);
    // 模拟 loadout 引用该封面
    const av = addAvatar(t.db, "TestAv");
    const ts = "2020-01-01T00:00:00.000Z";
    const loadoutId = Number(t.db.prepare("INSERT INTO loadouts(avatar_id, name, cover_image_id, version, created_at, updated_at) VALUES (?, 'L1', ?, 1, ?, ?)").run(av, img.id, ts, ts).lastInsertRowid);
    // 模拟 project_imports.item_id 指向 otherId 但 asset_id 指向 ownerId 的资产
    const projectId = repo.ensureProject("Demo3", "/proj3");
    repo.addProjectImport(projectId, otherId, assetId, null);

    const res = repo.purgeItem(ownerId);
    assert.deepEqual(res, { deleted: true, id: ownerId });
    assert.equal(repo.itemRow(ownerId), undefined);
    assert.equal((repo.itemRow(otherId) as any).cover_image_id, null);
    const lo = t.db.prepare("SELECT cover_image_id, version, updated_at FROM loadouts WHERE id = ?").get(loadoutId) as any;
    assert.equal(lo.cover_image_id, null);
    assert.equal(lo.version, 2);
    assert.notEqual(lo.updated_at, ts);
    const piCount = (t.db.prepare("SELECT COUNT(*) c FROM project_imports WHERE asset_id = ?").get(assetId) as any).c;
    assert.equal(piCount, 0);
    const audit = (repo.listAudit(10) as any[]).find((a) => a.action === "item.purge" && a.entity_id === String(ownerId));
    assert.ok(audit, "应记录 item.purge 审计日志");
  } finally {
    t.close();
  }
});
