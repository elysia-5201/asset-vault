import { test } from "node:test";
import assert from "node:assert/strict";
import { openTempDb, addItem } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { maintainLibrary } from "../../apps/server/src/services/library-maintenance";

test("library maintenance is scoped, paginates stably, and preserves manual/confirmed categories", async () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  try {
    const manualId = addItem(t.db, { uid: "maint-manual", title: "A manual", cat_id: "clothing", cat_source: "manual" });
    const confirmedId = addItem(t.db, { uid: "maint-confirmed", title: "B confirmed", cat_id: "clothing", cat_source: "confirmed" });
    const uncategorizedId = addItem(t.db, { uid: "maint-none", title: "C uncategorized" });

    const first = await maintainLibrary(repo, { scope: "all", limit: 2 });
    assert.equal(first.scanned, 2);
    assert.equal(first.nextOffset, 2);
    assert.equal(repo.itemRow(manualId).cat_source, "manual");
    assert.equal(repo.itemRow(confirmedId).cat_source, "confirmed");

    const second = await maintainLibrary(repo, { scope: "all", limit: 2, offset: first.nextOffset! });
    assert.deepEqual(second.nextOffset, null);
    assert.equal(second.scanned, 1);
    const uncategorized = await maintainLibrary(repo, { scope: "uncategorized", limit: 10 });
    assert.equal(uncategorized.scanned, repo.listItems({ uncategorized: true }).total);
    assert.ok(uncategorized.scanned <= 1);
    assert.ok([manualId, confirmedId, uncategorizedId].includes(uncategorizedId));
  } finally { t.close(); }
});
