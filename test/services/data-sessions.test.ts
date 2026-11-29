import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { openDataSession } from "../../apps/server/src/services/data-sessions";

test("a secondary database session blocks exclusive recovery until it closes", () => {
  const dir = mkdtempSync(join(tmpdir(), "av-data-sessions-"));
  const first = openDataSession(dir);
  const second = openDataSession(dir);
  try {
    assert.equal(first.hasOtherSession(), true);
    assert.equal(second.hasOtherSession(), true);
    second.release();
    assert.equal(first.hasOtherSession(), false);
  } finally {
    second.release();
    first.release();
    rmSync(dir, { recursive: true, force: true });
  }
});
