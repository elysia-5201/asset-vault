import { strict as assert } from "node:assert";
import { lstatSync, mkdtempSync, mkdirSync, rmSync, symlinkSync, utimesSync, writeFileSync, type BigIntStats } from "node:fs";
import { readFile, unlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileFingerprintStamp } from "../src/services/project-snapshot-fingerprints";
import { diffProjectTrees, ProjectSnapshotStore, validateProjectEntryPath } from "../src/services/project-snapshot-store";

function fixture() { const base=mkdtempSync(join(tmpdir(),"asset-snapshot-")), project=join(base,"unity"),data=join(base,"data"); for(const d of ["Assets","Packages","ProjectSettings"])mkdirSync(join(project,d),{recursive:true}); return {base,project,data}; }
test("stores immutable snapshots with content deduplication and project binding",async()=>{const f=fixture();try{writeFileSync(join(f.project,"Assets","a.txt"),"one");const store=new ProjectSnapshotStore(f.data),scan=await store.scan(f.project);const first=await store.save(7,f.project,"first","","manual");assert.equal(first.tree.fingerprint,scan.fingerprint);assert.equal(first.storedBytes,3);const second=await store.save(7,f.project,"second","","manual");assert.equal(second.storedBytes,0);assert.equal((await store.read(7,f.project,first.id)).tree.fingerprint,scan.fingerprint);assert.equal((await store.list(7,f.project)).length,2);await assert.rejects(()=>store.list(7,join(f.base,"elsewhere")));}finally{rmSync(f.base,{recursive:true,force:true});}});
test("rejects links and unsafe manifest paths",async()=>{const f=fixture();try{const outside=join(f.base,"outside");writeFileSync(outside,"x");let linked=true;try{symlinkSync(outside,join(f.project,"Assets","link"));}catch{linked=false;}if(linked)await assert.rejects(()=>new ProjectSnapshotStore(f.data).scan(f.project));}finally{rmSync(f.base,{recursive:true,force:true});}for(const p of ["Assets/../x","Assets/a:b","C:/x","Assets/CON.txt","Assets/a."])assert.throws(()=>validateProjectEntryPath(p));});
test("diff reports added, modified and removed files",()=>{const tree=(files:any[])=>{const entries:any[]=["Assets","Packages","ProjectSettings"].map(path=>({path,kind:"dir",size:0}));entries.push(...files);entries.sort((a,b)=>a.path.localeCompare(b.path));return {entries,fingerprint:"x",bytes:entries.reduce((n,e)=>n+(e.kind==="file"?e.size:0),0)};};const a=tree([{path:"Assets/a",kind:"file",sha256:"a".repeat(64),size:1},{path:"Assets/b",kind:"file",sha256:"b".repeat(64),size:1}]);const b=tree([{path:"Assets/a",kind:"file",sha256:"c".repeat(64),size:2},{path:"Assets/c",kind:"file",sha256:"d".repeat(64),size:1}]);assert.deepEqual(diffProjectTrees(a,b),{added:1,modified:1,removed:1,total:3,entries:[{path:"Assets/a",kind:"modified",beforeBytes:1,afterBytes:2},{path:"Assets/b",kind:"removed",beforeBytes:1},{path:"Assets/c",kind:"added",afterBytes:1}],truncated:false});});

test("captures and live comparisons reuse verified file records after restart and fall back when a file or object changes", async () => {
  const f = fixture();
  try {
    const path = join(f.project, "Assets", "skin.mat");
    const originalTime = new Date("2026-01-01T00:00:00Z");
    writeFileSync(path, "red");
    utimesSync(path, originalTime, originalTime);
    await delay(4);
    const originalStat = lstatSync(path, { bigint: true });
    const usable = !!fileFingerprintStamp(originalStat, BigInt(Date.now()) * 1_000_000n);
    const first = await new ProjectSnapshotStore(f.data).save(7, f.project, "initial", "", "manual");

    const restarted = new ProjectSnapshotStore(f.data);
    const reads: string[] = [];
    const observed = restarted as unknown as {
      readContent(path: string, stat: BigIntStats, relativePath: string, store: boolean): Promise<{ hash: string; stored: boolean }>;
    };
    const readContent = observed.readContent.bind(restarted);
    observed.readContent = (pathArg, stat, relativePath, store) => {
      reads.push(relativePath);
      return readContent(pathArg, stat, relativePath, store);
    };
    assert.equal((await restarted.scanCurrent(7, f.project)).fingerprint, first.tree.fingerprint);
    assert.equal((await restarted.save(7, f.project, "repeat", "", "manual")).storedBytes, 0);
    assert.deepEqual(reads, usable ? [] : ["Assets/skin.mat", "Assets/skin.mat"]);

    reads.length = 0;
    await restarted.save(7, f.project, "strict backup", "", "before_restore", undefined, first.tree.fingerprint);
    assert.deepEqual(reads, ["Assets/skin.mat"]);

    reads.length = 0;
    const object = restarted.objectPath(first.tree.entries.find((entry) => entry.kind === "file")!.sha256!);
    await unlink(object);
    const repaired = await restarted.save(7, f.project, "object repopulated", "", "manual");
    assert.equal(repaired.storedBytes, 3);
    assert.deepEqual(reads, ["Assets/skin.mat"]);
    assert.equal(await readFile(object, "utf8"), "red");

    reads.length = 0;
    writeFileSync(path, "tan");
    utimesSync(path, originalTime, originalTime);
    assert.equal(lstatSync(path, { bigint: true }).mtimeNs, originalStat.mtimeNs);
    const changed = await restarted.scanCurrent(7, f.project);
    assert.equal(diffProjectTrees(first.tree, changed).modified, 1);
    assert.deepEqual(reads, ["Assets/skin.mat"]);

    writeFileSync(path, "red");
    const cache = join(f.data, "project-snapshots", "project-7", "file-fingerprints-v1.json");
    writeFileSync(cache, '{"digest":"invalid","payload":"malformed"}');
    assert.equal((await restarted.scanCurrent(7, f.project)).fingerprint, first.tree.fingerprint);
  } finally { rmSync(f.base, { recursive: true, force: true }); }
});

test("deletion reclaims content only after the last referencing snapshot across projects", async () => {
  const f = fixture();
  try {
    const remoteProject = join(f.base, "other-unity");
    for (const dir of ["Assets", "ProjectSettings"]) mkdirSync(join(remoteProject, dir), { recursive: true });
    const source = join(f.project, "Assets", "shared.txt");
    writeFileSync(source, "same");
    writeFileSync(join(f.project, "Assets", "only-here.txt"), "unique");
    writeFileSync(join(remoteProject, "Assets", "another-name.txt"), "same");
    const store = new ProjectSnapshotStore(f.data);
    const first = await store.save(7, f.project, "first", "", "manual");
    const other = await store.save(8, remoteProject, "other project", "", "manual");
    const object = store.objectPath(other.tree.entries.find((entry) => entry.kind === "file")!.sha256!);

    const removed = await store.deleteSnapshot(7, f.project, first.id);
    assert.equal(removed.reclaimedBytes, 6);
    assert.equal(removed.cleanupFailures, 0);
    assert.deepEqual(await store.list(7, f.project), []);
    assert.equal(await readFile(object, "utf8"), "same");
    assert.equal((await store.read(8, remoteProject, other.id)).id, other.id);

    assert.equal((await store.deleteSnapshot(8, remoteProject, other.id)).reclaimedBytes, 4);
    await assert.rejects(readFile(object), { code: "ENOENT" });
    assert.equal(await readFile(source, "utf8"), "same");
  } finally { rmSync(f.base, { recursive: true, force: true }); }
});
