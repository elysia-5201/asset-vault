import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openTempDb, addRoot, addItem, addAsset, count } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { sha256Buffer } from "../../packages/core/src/hash";
import { normalizePath } from "../../packages/core/src/pathnorm";
import { precheckPaths } from "../../apps/server/src/services/precheck";

test("exact 只由 stat 一致 + 本次重算相等得出", async () => {
  const t = openTempDb(); const repo = new Repo(t.db); const rootId = addRoot(t.db, "/lib");
  const dir = mkdtempSync(join(tmpdir(), "av-pre-"));
  const f = join(dir, "a.zip"); writeFileSync(f, "AAA");
  const st = statSync(f);
  const itemId = addItem(t.db, { title: "A" });
  const assetId = addAsset(t.db, itemId, rootId, f, { path: f, path_norm: f, size: 3, mtime: st.mtime.toISOString(), sha256: sha256Buffer(Buffer.from("AAA")), sha256_state: "ok" });
  const before = { items: count(t.db, "items"), assets: count(t.db, "assets") };
  const r = await precheckPaths({ repo }, { paths: [f] });
  assert.equal(r.results[0].match.exact?.assetId, assetId);
  assert.equal(r.results[0].match.exact?.rehashVerified, true);
  assert.equal(r.results[0].summary, "exact");
  assert.deepEqual({ items: count(t.db, "items"), assets: count(t.db, "assets") }, before);
  const src = readFileSync(new URL("../../apps/server/src/services/precheck.ts", import.meta.url), "utf8");
  assert.ok(!/computeSignature|fingerprintOf|findDuplicatesForItem|mergeItems/.test(src));
  rmSync(dir, { recursive: true, force: true }); t.close();
});

test("陈旧/保持时间戳/预算不足都不 exact", async () => {
  const t = openTempDb(); const repo = new Repo(t.db); const rootId = addRoot(t.db, "/lib");
  const dir = mkdtempSync(join(tmpdir(), "av-pre2-"));
  const f = join(dir, "b.zip"); writeFileSync(f, "AAA");
  const st = statSync(f);
  const itemId = addItem(t.db, { title: "B" });
  addAsset(t.db, itemId, rootId, f, { path: f, path_norm: f, size: 3, mtime: st.mtime.toISOString(), sha256: sha256Buffer(Buffer.from("AAA")), sha256_state: "ok" });
  utimesSync(f, st.atime, new Date(st.mtimeMs + 5000));
  assert.equal((await precheckPaths({ repo }, { paths: [f] })).results[0].match.weak?.reason, "existing_hash_stale");
  writeFileSync(f, "BBB"); utimesSync(f, st.atime, st.mtime);
  assert.equal((await precheckPaths({ repo }, { paths: [f] })).results[0].match.weak?.reason, "existing_hash_mismatch");
  assert.equal((await precheckPaths({ repo }, { paths: [f], budget: { maxBytes: 4 } })).results[0].match.weak?.reason, "existing_hash_unverified");
  const ac = new AbortController(); ac.abort();
  assert.equal((await precheckPaths({ repo }, { paths: [f] }, ac.signal)).results[0].hash.state, "unknown");
  rmSync(dir, { recursive: true, force: true }); t.close();
});

test("同商品版本候选、不可解析、路径冲突", async () => {
  const t = openTempDb(); const repo = new Repo(t.db); const rootId = addRoot(t.db, "/lib");
  const dir = mkdtempSync(join(tmpdir(), "av-pre3-"));
  const old = join(dir, "6115428_v1.2.zip"); writeFileSync(old, "OLD");
  const itemId = addItem(t.db, { title: "6115428", source_site: "booth", source_item_id: "6115428" });
  addAsset(t.db, itemId, rootId, old, { path: old, path_norm: old, size: 3, mtime: statSync(old).mtime.toISOString() });
  const inc = join(dir, "6115428_v1.3.zip"); writeFileSync(inc, "NEW");
  const r = await precheckPaths({ repo }, { paths: [inc] });
  assert.equal(r.results[0].match.sameProduct?.itemId, itemId);
  assert.equal(r.results[0].match.version?.relation, "newer");
  assert.equal(r.results[0].match.version?.proven, false);
  const odd = join(dir, "6115428_2025.zip"); writeFileSync(odd, "X");
  assert.equal((await precheckPaths({ repo }, { paths: [odd] })).results[0].match.version?.relation, "unknown");
  // A17：未识别 sameProduct 时，路径属于别的 item → sameItem:false（不是幂等）。
  // 固定子目录名，避免 mkdtemp 随机后缀偶然出现 5..9 位数字串。
  const plainDir = join(dir, "plain"); mkdirSync(plainDir);
  const owned = join(plainDir, "owned.zip"); writeFileSync(owned, "OWN");
  addAsset(t.db, itemId, rootId, owned, { path: owned, path_norm: owned, size: 3 });
  const c = await precheckPaths({ repo }, { paths: [owned] });
  assert.equal(c.results[0].match.sameProduct, null);
  assert.equal(c.results[0].match.pathCollision?.itemId, itemId);
  assert.equal(c.results[0].match.pathCollision?.sameItem, false);

  // 正例：识别到 sameProduct 且 owner 就是该 item → sameItem:true（幂等）。
  const same = join(dir, "6115428_same.zip"); writeFileSync(same, "SAME");
  addAsset(t.db, itemId, rootId, same, { path: same, path_norm: same, size: 4 });
  const s = await precheckPaths({ repo }, { paths: [same] });
  assert.equal(s.results[0].match.sameProduct?.itemId, itemId);
  assert.equal(s.results[0].match.pathCollision?.sameItem, true);

  // 反例：识别到 sameProduct，但路径 owner 是另一个 item → sameItem:false。
  const otherItemId = addItem(t.db, { title: "Other", source_site: "booth", source_item_id: "9999999" });
  const other = join(dir, "6115428_other.zip"); writeFileSync(other, "OTHER");
  addAsset(t.db, otherItemId, rootId, other, { path: other, path_norm: other, size: 5 });
  const o = await precheckPaths({ repo }, { paths: [other] });
  assert.equal(o.results[0].match.sameProduct?.itemId, itemId);
  assert.equal(o.results[0].match.pathCollision?.itemId, otherItemId);
  assert.equal(o.results[0].match.pathCollision?.sameItem, false);
  rmSync(dir, { recursive: true, force: true }); t.close();
});

test("日期父目录不会抢占文件名商品号，也不会独立形成商品关联", async () => {
  const t = openTempDb();
  const dir = mkdtempSync(join(tmpdir(), "av-pre-date-"));
  try {
    const repo = new Repo(t.db);
    const itemId = addItem(t.db, { title: "真实候选", source_site: "booth", source_item_id: "6115428" });
    addItem(t.db, { title: "碰巧与日期相同的商品号", source_site: "booth", source_item_id: "20261124" });
    const date = join(dir, "Downloads-20261124", "20261124");
    mkdirSync(date, { recursive: true });
    const named = join(date, "6115428_v1.3.zip");
    const plain = join(date, "sample.zip");
    writeFileSync(named, "NEW");
    writeFileSync(plain, "PLAIN");
    const { results } = await precheckPaths({ repo }, { paths: [named, plain] });
    assert.equal(results[0]!.match.sameProduct?.itemId, itemId);
    assert.equal(results[1]!.match.sameProduct, null);
  } finally {
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("导入前比对：未哈希库内副本、同名不同版本、以及 source.itemId 都能提示已存在", async () => {
  const t = openTempDb();
  const dir = mkdtempSync(join(tmpdir(), "av-pre-cmp-"));
  try {
    const repo = new Repo(t.db);
    const rootId = addRoot(t.db, dir);
    const libDir = join(dir, "lib");
    const dlDir = join(dir, "downloads");
    mkdirSync(libDir);
    mkdirSync(dlDir);

    // 1) 库内已有但 sha256_state='pending'（尚未索引）的完全相同副本
    const existingPending = join(libDir, "SaltOutfit.zip");
    const incomingCopy = join(dlDir, "SaltOutfit_copy.zip");
    writeFileSync(existingPending, "SAME-CONTENT-BYTES");
    writeFileSync(incomingCopy, "SAME-CONTENT-BYTES");
    const itemA = addItem(t.db, { title: "Salt 服装套装" });
    addAsset(t.db, itemA, rootId, existingPending, {
      path: existingPending, path_norm: existingPending.replace(/\\/g, "/"),
      size: statSync(existingPending).size, sha256: null, sha256_state: "pending",
    });

    // 2) 非 BOOTH 同名不同大小（可能是不同版本）
    const existingName = join(libDir, "CustomShaderPack.unitypackage");
    const incomingName = join(dlDir, "CustomShaderPack.unitypackage");
    writeFileSync(existingName, "OLD-SHADER-V1");
    writeFileSync(incomingName, "NEW-SHADER-V2-LONGER");
    const itemB = addItem(t.db, { title: "自定义 Shader 包" });
    addAsset(t.db, itemB, rootId, existingName, {
      path: existingName, path_norm: existingName.replace(/\\/g, "/"),
      size: statSync(existingName).size, sha256: null, sha256_state: "pending",
    });

    // 3) 通过 source.itemId 识别同 BOOTH 商品
    const boothItem = addItem(t.db, { title: "已入库 BOOTH 商品", source_site: "booth", source_item_id: "778899" });
    const plainForBooth = join(dlDir, "archive_without_id.zip");
    writeFileSync(plainForBooth, "BOOTH-ARCHIVE");

    const r1 = await precheckPaths({ repo }, { paths: [incomingCopy] });
    assert.equal(r1.results[0].summary, "weak");
    assert.equal(r1.results[0].match.weak?.reason, "existing_hash_unverified");
    assert.equal(r1.results[0].match.weak?.contentMatched, true);
    assert.equal(r1.results[0].match.weak?.itemId, itemA);
    assert.equal(r1.results[0].match.weak?.itemTitle, "Salt 服装套装");

    const r2 = await precheckPaths({ repo }, { paths: [incomingName] });
    assert.equal(r2.results[0].match.sameName?.itemId, itemB);
    assert.equal(r2.results[0].match.sameName?.itemTitle, "自定义 Shader 包");

    const r3 = await precheckPaths({ repo }, { paths: [plainForBooth], source: { site: "booth", itemId: "778899" } });
    assert.equal(r3.results[0].summary, "same-product");
    assert.equal(r3.results[0].match.sameProduct?.itemId, boothItem);
    assert.equal(r3.results[0].match.sameProduct?.title, "已入库 BOOTH 商品");
  } finally {
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("已有路径的 DB 哈希与磁盘一致但不同于 incoming 时，不误报 existing_hash_mismatch", async () => {
  const t = openTempDb();
  const dir = mkdtempSync(join(tmpdir(), "av-pre-collision-valid-"));
  try {
    const repo = new Repo(t.db);
    const rootId = addRoot(t.db, dir);
    const existing = join(dir, "existing.zip");
    const incoming = join(dir, "incoming.zip");
    writeFileSync(existing, "AAA");
    writeFileSync(incoming, "BBB");
    const st = statSync(existing);
    const itemId = addItem(t.db, { title: "Existing" });
    // Simulate a path_norm collision row whose on-disk file is intact and matches DB sha256 ("AAA").
    addAsset(t.db, itemId, rootId, existing, {
      path: existing,
      path_norm: normalizePath(incoming),
      size: st.size,
      mtime: st.mtime.toISOString(),
      sha256: sha256Buffer(Buffer.from("AAA")),
      sha256_state: "ok",
    });
    const r = await precheckPaths({ repo }, { paths: [incoming] });
    assert.equal(r.results[0].match.pathCollision?.itemId, itemId);
    assert.equal(r.results[0].match.exact, null);
    assert.equal(r.results[0].match.weak, null);
  } finally {
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("预检多文件时 AbortSignal 在首个文件后停止并标记 truncated", async () => {
  const t = openTempDb();
  const dir = mkdtempSync(join(tmpdir(), "av-pre-abort-"));
  try {
    const repo = new Repo(t.db);
    const f1 = join(dir, "one.zip");
    const f2 = join(dir, "two.zip");
    writeFileSync(f1, "ONE");
    writeFileSync(f2, "TWO");
    const ac = new AbortController();
    ac.abort();
    const r = await precheckPaths({ repo }, { paths: [f1, f2] }, ac.signal);
    assert.equal(r.results.length, 1);
    assert.equal(r.results[0].hash.state, "unknown");
    assert.equal(r.budget.truncated, true);
  } finally {
    t.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
