import assert from "node:assert/strict";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import {
  canonicalWatchPath,
  canonicalWatchPathSync,
  hasSymlinkSegment,
  isSameRealDirectory,
} from "../src/services/fs-path";

test("fs-path: canonicalWatchPath resolves real directory and falls back for missing paths", async () => {
  const dir = mkdtempSync(join(tmpdir(), "av-fspath-"));
  try {
    const expected = realpathSync.native(dir);
    assert.equal(await canonicalWatchPath(dir), expected);
    assert.equal(canonicalWatchPathSync(dir), expected);
    assert.equal(await hasSymlinkSegment(dir), false);
    assert.equal(await isSameRealDirectory(dir, expected), true);
    assert.equal(await isSameRealDirectory(dir, null), false);

    const missing = join(dir, "does-not-exist");
    assert.equal(await hasSymlinkSegment(missing), true);
    assert.equal(await canonicalWatchPath(missing), missing);
    assert.equal(canonicalWatchPathSync(missing), missing);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
