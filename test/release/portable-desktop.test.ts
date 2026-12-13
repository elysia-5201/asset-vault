import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("../../scripts/portable-desktop.mjs", import.meta.url));
const server = "apps/desktop/build/server.mjs";
const index = "apps/web/dist/index.html";
const oldAsset = "apps/web/dist/assets/old.js";
const newAsset = "apps/web/dist/assets/new.js";
const hash = (text: string) => createHash("sha256").update(text).digest("hex");

function put(root: string, file: string, text: string) {
  const target = join(root, file);
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(target, text);
}

function payload(version: "old" | "new") {
  return {
    "apps/desktop/main.mjs": version,
    "apps/desktop/preload.cjs": version,
    [server]: version + " server",
    "apps/desktop/build/schema.sql": version,
    "apps/desktop/build/build-info.json": JSON.stringify({ version }),
    [index]: `<script src="/assets/${version}.js"></script>`,
    [version === "old" ? oldAsset : newAsset]: version,
  };
}

test("portable update verifies its payload and restores the previous program and web entry point", {
  skip: process.platform !== "win32",
}, () => {
  const dir = mkdtempSync(join(tmpdir(), "av-portable-update-"));
  const install = join(dir, "install");
  const app = join(install, "resources", "app");
  const stage = join(dir, "stage");
  const scratch = join(dir, "tmp");
  const mock = join(dir, "process-list.cjs");
  // Supply a synthetic process list only for this fixture installation.
  writeFileSync(mock, `
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const install = join(__dirname, "install");
    if (process.argv[3] !== install ||
        readFileSync(join(install, "AssetVault.exe"), "utf8") !== "fixture only") {
      throw new Error("The process mock requires the temporary fixture");
    }
    const cp = require("node:child_process");
    const original = cp.execFileSync;
    cp.execFileSync = (file, args, options) => {
      if (args?.at(-1)?.includes("Get-Process -Name AssetVault ")) return process.env.AV_FIXTURE_RUNNING || "";
      return original(file, args, options);
    };
    require("node:module").syncBuiltinESMExports();
  `);
  mkdirSync(scratch);
  const run = (args: string[], running = "") => spawnSync(process.execPath, ["--require", mock, script, ...args], {
    encoding: "utf8", windowsHide: true, env: { ...process.env, TEMP: scratch, TMP: scratch, AV_FIXTURE_RUNNING: running },
  });
  try {
    const oldFiles = payload("old");
    const newFiles = payload("new");
    for (const [path, text] of Object.entries(oldFiles)) put(app, path, text);
    for (const [path, text] of Object.entries(newFiles)) put(stage, path, text);
    put(install, "AssetVault.exe", "fixture only");
    put(install, "data/db-sentinel", "user data");
    put(stage, "portable-manifest.json", JSON.stringify({
      format: 1,
      files: Object.fromEntries(Object.entries(newFiles).map(([path, text]) => [path, hash(text)])),
    }));
    const args = ["apply", install, stage, "--expect-server", hash(oldFiles[server])];
    put(stage, newAsset, "tampered");
    const tampered = run(args);
    assert.notEqual(tampered.status, 0);
    assert.match(tampered.stderr, /Payload checksum mismatch/);
    assert.equal(readFileSync(join(app, index), "utf8"), oldFiles[index]);
    put(stage, newAsset, newFiles[newAsset]);

    const blocked = run(args, "1234");
    assert.notEqual(blocked.status, 0);
    assert.match(blocked.stderr, /Close AssetVault/);
    assert.equal(readFileSync(join(app, index), "utf8"), oldFiles[index]);

    const apply = run(args);
    assert.equal(apply.status, 0, apply.stderr);
    const { backup } = JSON.parse(apply.stdout);
    assert.equal(readFileSync(join(app, index), "utf8"), newFiles[index]);
    assert.equal(readFileSync(join(app, newAsset), "utf8"), newFiles[newAsset]);
    assert.equal(existsSync(join(app, oldAsset)), false, "stale chunks are removed after the new entry point is installed");
    const receipt = JSON.parse(readFileSync(join(backup, "receipt.json"), "utf8"));
    assert.equal(receipt.before[oldAsset], hash(oldFiles[oldAsset]));
    assert.equal(receipt.after[oldAsset], null);

    const revert = run(["revert", install, backup.split(/[\\/]/).at(-1)!]);
    assert.equal(revert.status, 0, revert.stderr);
    for (const [path, text] of Object.entries(oldFiles)) assert.equal(readFileSync(join(app, path), "utf8"), text);
    assert.equal(existsSync(join(app, newAsset)), false);
    assert.equal(readFileSync(join(install, "data/db-sentinel"), "utf8"), "user data");

    const update = run(["update", install, "--expect-server", hash(oldFiles[server]), "--label", "fixture", "--keep-backups", "1"]);
    assert.equal(update.status, 0, update.stderr);
    assert.equal(readdirSync(join(install, ".assetvault-code-backups")).length, 1);
    assert.equal(existsSync(backup), false, "older backup pruned when --keep-backups 1 is set");
    assert.equal(readdirSync(scratch).some((name) => name.startsWith("assetvault-portable-update-")), false);
    assert.equal(existsSync(join(app, oldAsset)), false);
    assert.equal(readFileSync(join(install, "data/db-sentinel"), "utf8"), "user data");

    // Verify prune-backups retains the newest N releases and ignores non-release entries.
    const backupsRoot = join(install, ".assetvault-code-backups");
    for (const [id, iso] of [
      ["release-AAA111", "2026-01-01T00:00:00.000Z"],
      ["release-BBB222", "2026-01-02T00:00:00.000Z"],
      ["release-CCC333", "2026-01-03T00:00:00.000Z"],
    ]) {
      put(backupsRoot, `${id}/receipt.json`, JSON.stringify({ format: 1, createdAt: iso }));
    }
    const prune = run(["prune-backups", install, "--keep-backups", "2"]);
    assert.equal(prune.status, 0, prune.stderr);
    const pruneOut = JSON.parse(prune.stdout);
    assert.equal(pruneOut.kept.length, 2);
    assert.equal(pruneOut.removed.includes("release-AAA111"), true);
    assert.equal(pruneOut.removed.includes("release-BBB222"), true);
    assert.equal(existsSync(join(backupsRoot, "release-AAA111")), false);
    assert.equal(existsSync(join(backupsRoot, "release-CCC333")), true);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
