import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { verifyCoverage } from "../../apps/server/src/services/structure";

const GUID = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

test("duplicate project .meta GUIDs make post-import coverage inconclusive", () => {
  const project = mkdtempSync(join(tmpdir(), "av-verify-"));
  const assets = join(project, "Assets");
  mkdirSync(assets);
  try {
    writeFileSync(join(assets, "First.fbx"), "first");
    writeFileSync(join(assets, "Second.fbx"), "second");
    writeFileSync(join(assets, "First.fbx.meta"), `fileFormatVersion: 2\nguid: ${GUID}\n`);
    writeFileSync(join(assets, "Second.fbx.meta"), `fileFormatVersion: 2\nguid: ${GUID}\n`);

    const result = verifyCoverage(project, [GUID]);

    assert.equal(result.ok, false);
    assert.deepEqual(result.ambiguousGuids, [GUID]);
    assert.match(result.detail ?? "", /重复.*GUID/);
  } finally {
    rmSync(project, { recursive: true, force: true });
  }
});

test("an orphan project .meta file cannot verify the asset", () => {
  const project = mkdtempSync(join(tmpdir(), "av-verify-orphan-"));
  const assets = join(project, "Assets");
  mkdirSync(assets);
  try {
    writeFileSync(join(assets, "Removed.fbx.meta"), `guid: ${GUID}\n`);
    const result = verifyCoverage(project, [GUID]);
    assert.equal(result.found, 0);
    assert.deepEqual(result.missingGuids, [GUID]);
  } finally { rmSync(project, { recursive: true, force: true }); }
});
