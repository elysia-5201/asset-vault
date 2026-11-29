import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { mkdir, readFile, writeFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import Fastify from "fastify";
import type { ProjectTimelineFilePreview, ProjectTimelineHistory, ProjectTimelineJob, ProjectTimelineOperation } from "../../packages/core/src/project-timeline";
import { Repo } from "../../apps/server/src/db/repo";
import { registerProjectTimelineRoutes } from "../../apps/server/src/http/routes/project-timeline";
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
