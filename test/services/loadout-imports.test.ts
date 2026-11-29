import { test } from "node:test";
import assert from "node:assert/strict";
import { Repo } from "../../apps/server/src/db/repo";
import { addLoadoutItems, createLoadout } from "../../apps/server/src/db/loadouts";
import { associateLoadoutImportPlans, getOutfitImportStates, validateLoadoutImportRequest } from "../../apps/server/src/services/loadout-imports";
import { addAvatar, addItem, openTempDb } from "../schema/_db";

test("outfit import association requires current version, exact package snapshot, and project", () => {
  const fixture = openTempDb();
  try {
    const repo = new Repo(fixture.db);
    const avatarId = addAvatar(fixture.db, "Outfit avatar");
    const itemId = addItem(fixture.db, { title: "Coat" });
    const loadout = createLoadout(repo, avatarId, { name: "Set", avatarVersion: "1.2" });
    addLoadoutItems(repo, loadout.id, { itemIds: [itemId] });
    const pin = { assetId: 41, relPath: "coat.unitypackage", sha256: "a".repeat(64), size: 12, label: "Coat", versionKey: null, avatarVersion: "1.2" };
    fixture.db.prepare("UPDATE loadout_items SET package_pin_json=? WHERE loadout_id=? AND item_id=?").run(JSON.stringify(pin), loadout.id, itemId);
    const snapshot = { version: 1, algorithm: "sha256-full", createdAt: "2026-11-27T00:00:00.000Z",
      units: [{ unitId: 51, assetId: 41, containerPath: "/library/coat.zip", relPath: "coat.unitypackage" }],
      containers: [{ path: "/library/coat.zip", sha256: pin.sha256, ok: true, size: 12, error: null }] };
    const plan = repo.createImportPlan({ itemId, projectPath: "/unity/project", status: "ready", precheck: {}, sourceSnapshot: snapshot });
    assert.throws(() => validateLoadoutImportRequest(repo, { loadoutId: loadout.id, expectedVersion: loadout.version - 1 }), { code: "LOADOUT_VERSION_CONFLICT" });
    const result = associateLoadoutImportPlans(repo, { loadoutId: loadout.id, expectedVersion: loadout.version }, [plan.id]);
    assert.deepEqual(result, { associated: [plan.id], unmatched: [] });
    assert.deepEqual(getOutfitImportStates(repo, loadout.id, "/unity/project").items.map((row) => row.status), ["pending"]);
    assert.equal(getOutfitImportStates(repo, loadout.id, "/another/project").items.length, 0);
    const run = repo.createImportRun({ planId: plan.id, projectPath: "/unity/project" });
    repo.updateImportRun(run.id, { status: "verified", verification_scope: "sampled", checked_count: 2, expected_count: 12 });
    assert.deepEqual(getOutfitImportStates(repo, loadout.id, "/unity/project").items.map((row) => row.status), ["partial_success"]);
    repo.updateImportRun(run.id, { status: "verified", verification_scope: "all", checked_count: 12, expected_count: 12 });
    assert.deepEqual(getOutfitImportStates(repo, loadout.id, "/unity/project").items.map((row) => row.status), ["verified"]);
    const review = repo.createImportPlan({ itemId, projectPath: "/unity/project", status: "ready", precheck: {}, sourceSnapshot: snapshot });
    associateLoadoutImportPlans(repo, { loadoutId: loadout.id, expectedVersion: loadout.version }, [review.id]);
    assert.deepEqual(getOutfitImportStates(repo, loadout.id, "/unity/project").items.map((row) => row.status), ["verified"]);
    const changed = { ...snapshot, containers: [{ ...snapshot.containers[0], sha256: "b".repeat(64) }] };
    const stale = repo.createImportPlan({ itemId, projectPath: "/unity/project", status: "ready", precheck: {}, sourceSnapshot: changed });
    assert.throws(() => associateLoadoutImportPlans(repo, { loadoutId: loadout.id, expectedVersion: loadout.version }, [stale.id]), { code: "OUTFIT_PIN_MISMATCH" });
    fixture.db.prepare("UPDATE loadouts SET avatar_version=? WHERE id=?").run("2.0", loadout.id);
    assert.equal(getOutfitImportStates(repo, loadout.id, "/unity/project").items.length, 0);
  } finally {
    fixture.close();
  }
});
