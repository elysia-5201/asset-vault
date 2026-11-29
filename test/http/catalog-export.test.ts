import test from "node:test";
import assert from "node:assert/strict";
import Fastify from "fastify";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openDatabase } from "../../apps/server/src/db/migrate";
import { Repo } from "../../apps/server/src/db/repo";
import { registerCatalogExportRoutes } from "../../apps/server/src/http/catalog-export-routes";
import { addAsset, addItem, addRoot } from "../schema/_db";

test("catalog exports omit local paths by default and include them only by opt-in", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-catalog-export-")), db = openDatabase(join(root, "vault.db"));
  const app = Fastify();
  try {
    const rootId = addRoot(db, root.toLowerCase(), root), itemId = addItem(db, { title: "=2+3" });
    addAsset(db, itemId, rootId, join(root, "local.zip"), { path: join(root, "local.zip"), size: 7, sha256: "a".repeat(64), sha256_state: "ok" });
    registerCatalogExportRoutes(app, new Repo(db));
    const portable = await app.inject({ method: "GET", url: "/api/export/catalog?format=json" });
    assert.equal(portable.statusCode, 200);
    assert.equal(portable.headers["content-disposition"]?.toString().includes("attachment"), true);
    assert.equal(portable.body.includes(root), false);
    const data = portable.json();
    assert.equal(data.includesLocalPaths, false);
    assert.equal(data.assets[0].path, undefined);

    const local = await app.inject({ method: "GET", url: "/api/export/catalog?format=json&includeLocalPaths=1" });
    assert.equal(local.json().assets[0].path, join(root, "local.zip"));

    const csv = await app.inject({ method: "GET", url: "/api/export/catalog?format=csv" });
    assert.match(csv.body, /'=2\+3/);
    assert.equal(csv.body.includes(root), false);
    const withPaths = await app.inject({ method: "GET", url: "/api/export/catalog?format=csv&includeLocalPaths=1" });
    assert.equal(withPaths.body.includes(join(root, "local.zip")), true);
  } finally { await app.close(); db.close(); rmSync(root, { recursive: true, force: true }); }
});
