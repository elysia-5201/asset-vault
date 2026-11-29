import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { ProjectSnapshotStore } from "../../apps/server/src/services/project-snapshot-store";
import { hasInterruptedProjectRestore, recoverInterruptedProjectRestore } from "../../apps/server/src/services/project-snapshot-restore";

async function projectFixture() {
  const temp = await mkdtemp(path.join(tmpdir(), "av-project-restore-"));
  const project = path.join(temp, "project"), data = path.join(temp, "data");
  for (const root of ["Assets", "Packages", "ProjectSettings"]) await mkdir(path.join(project, root), { recursive: true });
  await writeFile(path.join(project, "Assets", "scene.txt"), "old");
  return { temp, project, store: new ProjectSnapshotStore(data) };
}

test("interrupted project restore rolls back roots and preserves displaced files; stale reservation is harmless", async () => {
  const f = await projectFixture();
  try {
    const id = "123e4567-e89b-42d3-a456-426614174000";
    const stage = path.join(f.project, `.assetvault-restore-${id}`);
    await mkdir(path.join(stage, "old", "Assets"), { recursive: true });
    await mkdir(path.join(stage, "new", "Assets"), { recursive: true });
    await mkdir(path.join(stage, "displaced"), { recursive: true });
    await writeFile(path.join(stage, "old", "Assets", "scene.txt"), "original");
    await writeFile(path.join(f.project, "Assets", "scene.txt"), "target plus later edit");
    const roots = ["Assets", "Packages", "ProjectSettings"].map((root) => ({ root, hadOriginal: true, originalMoved: root === "Assets", replacementMoved: root === "Assets", rollback: "pending" }));
    await writeFile(path.join(f.project, ".assetvault-restore-journal.json"), JSON.stringify({ version: 1, id, staging: path.basename(stage), phase: "pending", roots }));
    await writeFile(path.join(f.project, ".assetvault-restore-reservation"), "stale process marker");
    assert.equal(await hasInterruptedProjectRestore(f.project), true);
    await recoverInterruptedProjectRestore(f.project);
    assert.equal(await readFile(path.join(f.project, "Assets", "scene.txt"), "utf8"), "original");
    const retained = await readFile(path.join(stage, "displaced", "Assets", "scene.txt"), "utf8");
    assert.equal(retained, "target plus later edit");
    assert.equal(await hasInterruptedProjectRestore(f.project), false);
  } finally { await rm(f.temp, { recursive: true, force: true }); }
});

test("corrupt restore journal is rejected without touching project roots", async () => {
  const f = await projectFixture();
  try {
    await writeFile(path.join(f.project, ".assetvault-restore-journal.json"), JSON.stringify({ version: 1, id: "bad", staging: "../outside", phase: "pending", roots: [] }));
    await assert.rejects(recoverInterruptedProjectRestore(f.project), /恢复日志无效/);
    assert.equal(await readFile(path.join(f.project, "Assets", "scene.txt"), "utf8"), "old");
  } finally { await rm(f.temp, { recursive: true, force: true }); }
});
