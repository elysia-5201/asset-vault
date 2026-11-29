import assert from "node:assert/strict";
import { test } from "node:test";
import Fastify from "fastify";
import { Repo } from "../../apps/server/src/db/repo";
import { registerBoothExtensionRoutes } from "../../apps/server/src/http/routes/booth-extension";
import { addAsset, addItem, addRoot, openTempDb } from "../schema/_db";

test("BOOTH 扩展按商品编号返回入库和挂接状态，排除回收站与非 BOOTH 条目", async () => {
  const temp = openTempDb();
  const app = Fastify();
  registerBoothExtensionRoutes(app, new Repo(temp.db));
  try {
    const root = addRoot(temp.db, "/asset-fixture");
    const active = addItem(temp.db, { source_item_id: "123", status: "active" });
    const linkOnly = addItem(temp.db, { source_item_id: "124", status: "inbox" });
    const deleted = addItem(temp.db, { source_item_id: "125", status: "trashed" });
    const other = addItem(temp.db, { source_site: "local", source_item_id: "126" });
    addAsset(temp.db, active, root, "/asset-fixture/1.zip", { status: "present" });
    addAsset(temp.db, linkOnly, root, "/asset-fixture/2.zip", { status: "missing" });
    addAsset(temp.db, deleted, root, "/asset-fixture/3.zip", { status: "present" });
    addAsset(temp.db, other, root, "/asset-fixture/4.zip", { status: "present" });
    const response = await app.inject({
      method: "POST", url: "/api/booth-extension/status",
      headers: { host: "127.0.0.1:7319", origin: "chrome-extension://" + "a".repeat(32), "x-assetvault-extension": "booth-status-v1" },
      payload: { itemIds: ["123", "124", "125", "126", "127", "123"] },
    });
    assert.equal(response.statusCode, 200);
    assert.equal(response.headers["cache-control"], "no-store");
    assert.equal(response.headers["access-control-allow-origin"], undefined);
    const absent = { inLibrary: false, hasLocalFile: false };
    assert.deepEqual(response.json(), {
      protocol: "booth-status-v1",
      items: { "123": { inLibrary: true, hasLocalFile: true }, "124": { inLibrary: true, hasLocalFile: false }, "125": absent, "126": absent, "127": absent },
    });
  } finally { await app.close(); temp.close(); }
});

test("BOOTH extension inbox requires a click-safe product ID, deduplicates, and does not restore trashed items", async () => {
  const temp = openTempDb();
  const app = Fastify();
  registerBoothExtensionRoutes(app, new Repo(temp.db));
  const headers = { host: "127.0.0.1:7319", origin: "chrome-extension://" + "b".repeat(32), "x-assetvault-extension": "booth-status-v1" };
  try {
    const added = await app.inject({ method: "POST", url: "/api/booth-extension/inbox", headers, payload: { itemId: "9001", title: "My BOOTH product" } });
    assert.equal(added.statusCode, 201);
    assert.equal(added.json().created, true);
    const duplicate = await app.inject({ method: "POST", url: "/api/booth-extension/inbox", headers, payload: { itemId: "9001", title: "Changed title" } });
    assert.equal(duplicate.json().alreadyInLibrary, true);

    addItem(temp.db, { source_site: "booth", source_item_id: "9002", status: "trashed" });
    const trashed = await app.inject({ method: "POST", url: "/api/booth-extension/inbox", headers, payload: { itemId: "9002", title: "Trashed product" } });
    assert.equal(trashed.statusCode, 409);
    assert.equal(trashed.json().error.code, "TRASHED");

    const opened = await app.inject({ method: "POST", url: "/api/booth-extension/open", headers, payload: { itemId: "9001" } });
    assert.equal(opened.statusCode, 200);
    assert.equal(Number.isSafeInteger(opened.json().itemId), true);
  } finally { await app.close(); temp.close(); }
});

test("BOOTH 扩展状态拒绝网页来源、非回环和无效编号", async () => {
  const temp = openTempDb();
  const app = Fastify();
  registerBoothExtensionRoutes(app, new Repo(temp.db));
  const url = "/api/booth-extension/status";
  const headers = { "x-assetvault-extension": "booth-status-v1" };
  const payload = { itemIds: ["1"] };
  try {
    const response = await app.inject({ method: "OPTIONS", url, headers: { origin: "https://booth.pm" } });
    assert.equal(response.statusCode, 404);
    assert.equal(response.headers["access-control-allow-origin"], undefined);
    for (const overrides of [
      { headers: {} },
      { headers: { ...headers, origin: "https://booth.pm" } },
      { headers: { ...headers, host: "example.test" } },
      { remoteAddress: "192.0.2.10" },
    ]) {
      assert.equal((await app.inject({ method: "POST", url, headers, payload, ...overrides })).statusCode, 403);
    }
    for (const itemIds of [[], [1], ["01"], ["1' OR 1=1"], Array(101).fill("1")]) {
      assert.equal((await app.inject({ method: "POST", url, headers, payload: { itemIds } })).statusCode, 400);
    }
  } finally { await app.close(); temp.close(); }
});
