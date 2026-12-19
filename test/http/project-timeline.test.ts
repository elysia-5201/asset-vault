import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { lstat, mkdir, readFile, unlink, writeFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { gunzipSync } from "node:zlib";
import Fastify from "fastify";
import type { ProjectTimelineFilePreview, ProjectTimelineHistory, ProjectTimelineJob, ProjectTimelineOperation } from "../../packages/core/src/project-timeline";
import { Repo } from "../../apps/server/src/db/repo";
import { registerProjectTimelineRoutes } from "../../apps/server/src/http/routes/project-timeline";
import { ProjectSnapshotStore } from "../../apps/server/src/services/project-snapshot-store";
import { openTempDb } from "../schema/_db";

test("Unity timeline captures, compares, gates restore, and preserves a recovery snapshot", async () => {
  const fixture = openTempDb();
  const app = Fastify();
  const repo = new Repo(fixture.db);
  const dataDir = join(fixture.dir, "data");
  const project = join(fixture.dir, "Unity");
  const mat = join(project, "Assets", "Hand.mat");
  const meta = mat + ".meta";
  const cache = join(project, "Library", "cache.txt");
  const extra = join(project, "Assets", "Extra.prefab");
  const headers = { host: "127.0.0.1:7317", origin: "http://127.0.0.1:7317" };
  try {
    for (const dir of ["Assets", "Packages", "ProjectSettings", "Library", "Temp"]) await mkdir(join(project, dir), { recursive: true });
    await mkdir(dataDir);
    await writeFile(join(project, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 2022.3.22f1\n");
    await writeFile(mat, "old shader settings");
    await writeFile(meta, "guid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n");
    await writeFile(cache, "transient");
    const projectId = repo.ensureProject("Test Unity", project);
    registerProjectTimelineRoutes(app, { repo, dataDir, ownsDataDir: true, log: () => {} });
    const url = "/api/projects/" + projectId + "/timeline";

    async function start(payload: ProjectTimelineOperation, statusCode = 202) {
      const response = await app.inject({ method: "POST", url: url + "/jobs", headers, payload });
      assert.equal(response.statusCode, statusCode, response.body);
      return response.json<ProjectTimelineJob>();
    }
    async function finish(job: ProjectTimelineJob) {
      for (let step = 0; step < 200; step += 1) {
        const response = await app.inject({ url: url + "/jobs/" + job.id, headers });
        assert.equal(response.statusCode, 200, response.body);
        const current = response.json<ProjectTimelineJob>();
        if (current.state === "done" || current.state === "failed") return current;
        await delay(10);
      }
      assert.fail("timeline job did not finish");
    }
    async function run(payload: ProjectTimelineOperation) {
      const completed = await finish(await start(payload));
      assert.equal(completed.state, "done", completed.error);
      return completed.result!;
    }
    const crossOrigin = await app.inject({
      method: "POST", url: url + "/jobs", headers: { ...headers, origin: "https://example.test" },
      payload: { type: "capture", name: "Foreign page" },
    });
    assert.equal(crossOrigin.statusCode, 403);
    assert.equal((await app.inject({ url, headers: { host: "unknown.test" } })).statusCode, 403);

    const first = (await run({ type: "capture", name: "调阴影前", note: "手部材质" })).snapshot!;
    assert.equal(first.files, 3);
    assert.equal(first.note, "手部材质");
    assert.equal(first.storedBytes, first.bytes);
    const duplicate = (await run({ type: "capture", name: "重复内容" })).snapshot!;
    assert.equal(duplicate.storedBytes, 0);
    assert.equal((await run({ type: "compare", from: first.id, to: duplicate.id })).diff!.total, 0);
    await start({ type: "restore", snapshotId: first.id, token: randomUUID() }, 409);

    await writeFile(mat, "changed shader settings");
    await writeFile(extra, "prefab");
    await rm(meta);
    const compare = async () => (await run({ type: "compare", from: first.id, to: "current" })).diff!;
    const comparison = await finish(await start({ type: "compare", from: first.id, to: "current" }));
    assert.equal(comparison.state, "done", comparison.error);
    const initial = comparison.result!.diff!;
    assert.deepEqual([initial.added, initial.modified, initial.removed], [1, 1, 1]);
    assert.equal(initial.entries.find((row) => row.path === "Assets/Hand.mat")?.kind, "modified");
    const previewUrl = url + "/jobs/" + comparison.id + "/file?path=";
    const preview = await app.inject({ url: previewUrl + "Assets%2FHand.mat", headers });
    assert.equal(preview.statusCode, 200, preview.body);
    assert.deepEqual(preview.json<ProjectTimelineFilePreview>(), {
      path: "Assets/Hand.mat", before: "old shader settings", after: "changed shader settings",
    });
    assert.equal((await app.inject({ url: previewUrl + "Library%2Fcache.txt", headers })).statusCode, 404);
    await writeFile(mat, "different changes after the preview");
    const outdated = (await app.inject({ url: previewUrl + "Assets%2FHand.mat", headers })).json<ProjectTimelineFilePreview>();
    assert.match(outdated.unavailable ?? "", /变化/);
    const stale = await finish(await start({ type: "restore", snapshotId: first.id, token: initial.token! }));
    assert.equal(stale.state, "failed");
    assert.equal(await readFile(mat, "utf8"), "different changes after the preview");

    const lockedPreview = await compare();
    const lock = join(project, "Temp", "UnityLockfile");
    await writeFile(lock, "");
    const locked = await finish(await start({ type: "restore", snapshotId: first.id, token: lockedPreview.token! }));
    assert.equal(locked.state, "failed");
    assert.equal(await readFile(extra, "utf8"), "prefab");
    await rm(lock);
    const final = await compare();
    const result = await run({ type: "restore", snapshotId: first.id, token: final.token! });
    assert.equal(result.backup?.kind, "before_restore");
    assert.equal(await readFile(mat, "utf8"), "old shader settings");
    assert.match(await readFile(meta, "utf8"), /guid:/);
    assert.equal(await readFile(cache, "utf8"), "transient");
    await assert.rejects(readFile(extra), { code: "ENOENT" });
    await start({ type: "restore", snapshotId: first.id, token: final.token! }, 409);
    const history = (await app.inject({ url, headers })).json<ProjectTimelineHistory>();
    assert.equal(history.snapshots.length, 3);
    assert.equal(history.recoveryRequired, false);
    assert.equal((await compare()).total, 0);
    assert.equal((await app.inject({ method: "POST", url: url + "/jobs", headers,
      payload: { type: "delete", snapshotId: first.id } })).statusCode, 400);
    const deletion = await run({ type: "delete", snapshotId: duplicate.id, confirmed: true });
    assert.equal(deletion.deletion?.snapshot.id, duplicate.id);
    assert.equal(deletion.deletion?.reclaimedBytes, 0);
    const afterDeletion = (await app.inject({ url, headers })).json<ProjectTimelineHistory>();
    assert.deepEqual(new Set(afterDeletion.snapshots.map((snapshot) => snapshot.id)), new Set([first.id, result.backup!.id]));
    assert.equal(await readFile(mat, "utf8"), "old shader settings");
  } finally {
    await app.close();
    fixture.close();
  }
});

test("text-heavy snapshots store gzip objects, keep preview/restore/delete exact, and support legacy raw objects", async () => {
  const fixture = openTempDb();
  const app = Fastify();
  const repo = new Repo(fixture.db);
  const dataDir = join(fixture.dir, "data");
  const project = join(fixture.dir, "Unity");
  const scene = join(project, "Assets", "Main.unity");
  const tex = join(project, "Assets", "Noise.png");
  const headers = { host: "127.0.0.1:7317", origin: "http://127.0.0.1:7317" };
  try {
    for (const dir of ["Assets", "Packages", "ProjectSettings"]) await mkdir(join(project, dir), { recursive: true });
    await mkdir(dataDir);
    const largeV1 = Array.from({ length: 120 }, (_, i) => `m_Line${i}: old-yaml-value-repeated-for-gzip\n`).join("");
    const largeV2 = Array.from({ length: 120 }, (_, i) => `m_Line${i}: new-yaml-value-repeated-for-gzip\n`).join("");
    const pngBytes = Buffer.from(Array.from({ length: 2048 }, (_, i) => (i * 73 + (i >> 3) * 19) & 0xff));
    await writeFile(join(project, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 2022.3.22f1\n");
    await writeFile(scene, largeV1);
    await writeFile(tex, pngBytes);
    const projectId = repo.ensureProject("Gzip Unity", project);
    registerProjectTimelineRoutes(app, { repo, dataDir, ownsDataDir: true, log: () => {} });
    const store = new ProjectSnapshotStore(dataDir);
    const url = "/api/projects/" + projectId + "/timeline";

    async function start(payload: ProjectTimelineOperation) {
      const response = await app.inject({ method: "POST", url: url + "/jobs", headers, payload });
      assert.equal(response.statusCode, 202, response.body);
      return response.json<ProjectTimelineJob>();
    }
    async function finish(job: ProjectTimelineJob) {
      for (let step = 0; step < 200; step += 1) {
        const response = await app.inject({ url: url + "/jobs/" + job.id, headers });
        assert.equal(response.statusCode, 200, response.body);
        const current = response.json<ProjectTimelineJob>();
        if (current.state === "done" || current.state === "failed") return current;
        await delay(10);
      }
      assert.fail("timeline job did not finish");
    }
    async function run(payload: ProjectTimelineOperation) {
      const completed = await finish(await start(payload));
      assert.equal(completed.state, "done", completed.error);
      return completed.result!;
    }

    const first = (await run({ type: "capture", name: "gzip-v1" })).snapshot!;
    assert.ok(first.storedBytes < first.bytes, `expected compressed storedBytes (${first.storedBytes}) < raw bytes (${first.bytes})`);

    const sceneHash = createHash("sha256").update(largeV1).digest("hex");
    const sceneGzPath = store.objectCompressedPath(sceneHash);
    const sceneRawPath = store.objectPath(sceneHash);
    const gzStat = await lstat(sceneGzPath);
    assert.ok(gzStat.size < Buffer.byteLength(largeV1));
    assert.equal(gunzipSync(await readFile(sceneGzPath)).toString("utf8"), largeV1);
    await assert.rejects(lstat(sceneRawPath), { code: "ENOENT" });

    // PNG extension is excluded from compression and stored raw.
    const pngHash = createHash("sha256").update(pngBytes).digest("hex");
    assert.equal((await lstat(store.objectPath(pngHash))).size, pngBytes.length);
    await assert.rejects(lstat(store.objectCompressedPath(pngHash)), { code: "ENOENT" });

    // Modify scene and capture v2 (also gzipped).
    await writeFile(scene, largeV2);
    const second = (await run({ type: "capture", name: "gzip-v2" })).snapshot!;
    const sceneHash2 = createHash("sha256").update(largeV2).digest("hex");
    const gzStat2 = await lstat(store.objectCompressedPath(sceneHash2));
    assert.equal(second.storedBytes, gzStat2.size);

    // Preview diff across two compressed snapshots.
    const compareJob = await finish(await start({ type: "compare", from: first.id, to: second.id }));
    assert.equal(compareJob.state, "done", compareJob.error);
    const preview = await app.inject({ url: url + "/jobs/" + compareJob.id + "/file?path=Assets%2FMain.unity", headers });
    assert.equal(preview.statusCode, 200, preview.body);
    assert.deepEqual(preview.json<ProjectTimelineFilePreview>(), {
      path: "Assets/Main.unity", before: largeV1, after: largeV2,
    });

    // Replace v1 gzip object with a legacy uncompressed object and verify preview + restore still work.
    await unlink(sceneGzPath);
    await writeFile(sceneRawPath, largeV1);
    const legacyCompare = await finish(await start({ type: "compare", from: first.id, to: "current" }));
    assert.equal(legacyCompare.state, "done", legacyCompare.error);
    const legacyPreview = await app.inject({ url: url + "/jobs/" + legacyCompare.id + "/file?path=Assets%2FMain.unity", headers });
    assert.equal(legacyPreview.statusCode, 200, legacyPreview.body);
    assert.deepEqual(legacyPreview.json<ProjectTimelineFilePreview>(), {
      path: "Assets/Main.unity", before: largeV1, after: largeV2,
    });

    const restored = await run({ type: "restore", snapshotId: first.id, token: legacyCompare.result!.diff!.token! });
    assert.equal(restored.backup?.kind, "before_restore");
    assert.equal(await readFile(scene, "utf8"), largeV1);

    // Delete v2 (whose object is referenced only by v2 and the before_restore backup — wait, backup also points to v2).
    // Delete backup first, then delete v2 and confirm real reclaimed gzip bytes.
    const delBackup = await run({ type: "delete", snapshotId: restored.backup!.id, confirmed: true });
    assert.equal(delBackup.deletion?.reclaimedBytes, 0);
    const delV2 = await run({ type: "delete", snapshotId: second.id, confirmed: true });
    assert.equal(delV2.deletion?.reclaimedBytes, gzStat2.size);
    assert.equal(delV2.deletion?.cleanupFailures, 0);
    await assert.rejects(lstat(store.objectCompressedPath(sceneHash2)), { code: "ENOENT" });
  } finally {
    await app.close();
    fixture.close();
  }
});

test("compactObjects compresses legacy objects, removes orphans and duplicate raw files, and preserves restore integrity", async () => {
  const fixture = openTempDb();
  const dataDir = join(fixture.dir, "data");
  const project = join(fixture.dir, "Unity");
  const script = join(project, "Assets", "Controller.cs");
  const small = join(project, "Assets", "small.txt");
  try {
    for (const dir of ["Assets", "Packages", "ProjectSettings"]) await mkdir(join(project, dir), { recursive: true });
    await mkdir(dataDir);
    const text = Array.from({ length: 100 }, (_, i) => `public int Field${i} = ${i}; // repeated comment\n`).join("");
    const textHash = createHash("sha256").update(text).digest("hex");
    await writeFile(join(project, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 2022.3.22f1\n");
    await writeFile(script, text);
    await writeFile(small, "tiny");
    const store = new ProjectSnapshotStore(dataDir);
    const snap = await store.save(1, project, "legacy", "", "manual");

    // Convert stored gzip object back to legacy raw file to simulate pre-compression data.
    const gzPath = store.objectCompressedPath(textHash);
    const rawPath = store.objectPath(textHash);
    await unlink(gzPath);
    await writeFile(rawPath, text);

    // Add a duplicate .gz + raw pair for a second referenced file? Let's test via a second snapshot file:
    const dupText = Array.from({ length: 80 }, (_, i) => `// duplicate raw and gz line ${i}\n`).join("");
    const dupHash = createHash("sha256").update(dupText).digest("hex");
    await writeFile(join(project, "Assets", "Dup.cs"), dupText);
    const snap2 = await store.save(1, project, "with-dup", "", "manual");
    const dupRaw = store.objectPath(dupHash);
    const dupGz = store.objectCompressedPath(dupHash);
    const dupGzBytes = (await lstat(dupGz)).size;
    await writeFile(dupRaw, dupText);

    // Add an orphan object file (both valid hash format, unreferenced).
    const orphanHash = "f".repeat(64);
    const orphanDir = join(dataDir, "project-snapshots", "objects", "ff");
    await mkdir(orphanDir, { recursive: true });
    const orphanPath = join(orphanDir, orphanHash);
    await writeFile(orphanPath, "orphan-payload-bytes");
    const orphanSize = Buffer.byteLength("orphan-payload-bytes");

    const stats = await store.compactObjects();
    assert.equal(stats.compressed, 1);
    assert.equal(stats.orphansRemoved, 1);
    assert.equal(stats.bytesBefore - stats.bytesAfter, stats.bytesSaved);
    const newTextGzSize = (await lstat(gzPath)).size;
    assert.ok(newTextGzSize < Buffer.byteLength(text));
    await assert.rejects(lstat(rawPath), { code: "ENOENT" });
    await assert.rejects(lstat(dupRaw), { code: "ENOENT" });
    assert.equal((await lstat(dupGz)).size, dupGzBytes);
    await assert.rejects(lstat(orphanPath), { code: "ENOENT" });
    assert.equal(
      stats.bytesSaved,
      (Buffer.byteLength(text) - newTextGzSize) + Buffer.byteLength(dupText) + orphanSize,
    );

    // Verify both compressed objects still stream and match exact SHA-256 and content.
    assert.equal((await store.readObjectBuffer(textHash, Buffer.byteLength(text))).toString("utf8"), text);
    assert.equal((await store.readObjectBuffer(dupHash, Buffer.byteLength(dupText))).toString("utf8"), dupText);
    assert.equal((await store.read(1, project, snap.id)).tree.fingerprint, snap.tree.fingerprint);
    assert.equal((await store.read(1, project, snap2.id)).tree.fingerprint, snap2.tree.fingerprint);
  } finally {
    fixture.close();
  }
});
