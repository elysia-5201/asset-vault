import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import { planFromFiles, walkCandidates } from "../../apps/server/src/services/scan.ts";
import { listArchive } from "../../packages/core/src/archive/list.ts";
import { sha256FileChunked } from "../../packages/core/src/hash.ts";
import { buildZip } from "../../packages/core/test/content/fixtures.ts";

// Run with node --import tsx scripts/bench-native-candidates.mjs.
// Each stage is measured independently, with the OS file cache warmed.
const files = 5_000;
const archiveEntries = 5_000;
const hashBytes = 96 * 1024 * 1024;
const rounds = 5;
const root = mkdtempSync(join(tmpdir(), "av-native-bench-"));

function median(values) {
  return Math.round(values.slice().sort((a, b) => a - b)[Math.floor(values.length / 2)] * 10) / 10;
}

async function measure(run) {
  const initial = await run();
  const wall = [];
  const cpu = [];
  for (let i = 0; i < rounds; i++) {
    const cpuStart = process.cpuUsage();
    const start = performance.now();
    await run();
    wall.push(performance.now() - start);
    const usage = process.cpuUsage(cpuStart);
    cpu.push((usage.user + usage.system) / 1000);
  }
  return { count: initial, wallMs: median(wall), cpuMs: median(cpu) };
}

try {
  const library = join(root, "library");
  mkdirSync(library);
  for (let group = 0; group < 50; group++) {
    const dir = join(library, "group-" + group);
    mkdirSync(dir);
    for (let i = 0; i < files / 50; i++) writeFileSync(join(dir, `Product-${group}-${i}.zip`), "discovery fixture");
  }
  const zip = join(root, "entries.zip");
  writeFileSync(zip, buildZip(Array.from({ length: archiveEntries }, (_, i) => ({
    name: `Assets/Creator/Avatar/${i}.prefab`,
    data: Buffer.from("fixture"),
  }))));
  const blob = join(root, "hash-fixture.bin");
  writeFileSync(blob, Buffer.alloc(hashBytes));

  const scan = await walkCandidates(library, { limit: files + 1 });
  assert.equal(scan.files, files);
  const results = {
    discover: await measure(async () => {
      const result = await walkCandidates(library, { limit: files + 1 });
      assert.equal(result.files, files);
      return result.files;
    }),
    plan: await measure(() => planFromFiles(library, scan.filesOut).length),
    zipMetadata: await measure(async () => {
      const result = await listArchive(zip, { metadataOnly: true, maxEntries: archiveEntries + 1 });
      assert.equal(result.entries.length, archiveEntries);
      return result.entries.length;
    }),
    sha256: await measure(async () => {
      const result = await sha256FileChunked(blob);
      assert.equal(result.bytes, hashBytes);
      return result.bytes;
    }),
  };
  console.log(JSON.stringify({ platform: process.platform, arch: process.arch, node: process.version, rounds, results }, null, 2));
} finally {
  rmSync(root, { recursive: true, force: true });
}
