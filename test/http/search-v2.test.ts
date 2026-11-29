import assert from "node:assert/strict";
import { test } from "node:test";
import Fastify from "fastify";
import { addAsset, addRoot, NOW, openTempDb } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { migrate, SCHEMA_VERSION } from "../../apps/server/src/db/migrate";
import { registerRoutes } from "../../apps/server/src/http/routes";
import { resolveLimits } from "../../apps/server/src/services/pipeline/limits";
import { drainSearchIndex, enqueueSearchBackfill, searchIndexStatus, searchToken } from "../../apps/server/src/services/search-index";
import { parseSearchQuery } from "../../packages/core/src/search-query";

test("search parser preserves residual text, scoped negatives, and quoted values", () => {
  const parsed = parseSearchQuery('Manuka 黑色哥特长裙 未知词 -type:shoes author:"Foo Studio" size:50MB..1GB');
  assert.deepEqual(parsed.terms.map((v) => v.text), ["manuka", "黑色", "哥特", "长裙", "未知词"]);
  assert.deepEqual(parsed.filters.map(({ field, value, exclude }) => [field, value, exclude]), [
    ["type", "shoes", true], ["author", "foo studio", false], ["size", "50mb..1gb", false],
  ]);
  const clauses = parseSearchQuery("支持多个 Avatar 的衣服 超过 1GB 的素材");
  assert.deepEqual(clauses.filters.map((v) => [v.field, v.value]), [["size", ">1GB"], ["supports", "multiple"]]);
  assert.ok(clauses.terms.some((v) => v.text === "衣服"));
  assert.equal(parseSearchQuery("https://example-shop.booth.pm/items/1234567").exactId, "1234567");
  for (const invalid of ['"incomplete', "badfield:value", "size:1VB", "added:2026-02-31", "color:", "foo\u0000bar"]) {
    assert.throws(() => parseSearchQuery(invalid), { code: "INVALID_INPUT" });
  }
});

test("search migration, ranked recall, facets, deep evidence, and incremental update", async (t) => {
  const temp = openTempDb();
  const { db } = temp;
  migrate(db);
  const repo = new Repo(db);
  const app = Fastify();
  registerRoutes(app, {
    repo, media: {} as never, booth: {} as never, runner: {} as never,
    version: "test", dbPath: temp.file, dataDir: temp.dir, log: () => {}, limits: resolveLimits({}),
  });
  t.after(async () => { await app.close(); temp.close(); });
  const root = addRoot(db, "/fixture");
  const manuka = repo.createAvatar({ name: "Manuka", aliases: ["マヌカ"] });
  const kikyo = repo.createAvatar({ name: "Kikyo", aliases: ["桔梗"] });
  const dress = repo.createItem({ title: "Nocturne ワンピース", description: "夜の衣装", source_site: "booth", source_item_id: "2222221", status: "active" });
  const shoes = repo.createItem({ title: "Nocturne Boots", source_site: "booth", source_item_id: "2222222", status: "active" });
  const audio = repo.createItem({ title: "星空のなでなで サウンドシステム", source_site: "booth", source_item_id: "2222223", status: "active" });
  const hair = repo.createItem({ title: "夜明けのロングヘア", status: "active" });
  const makeup = repo.createItem({ title: "Quiet Harbor メイク", status: "active" });
  repo.setItemCategory(dress.id, { categoryId: "clothing.dress", source: "manual" });
  repo.setItemCategory(shoes.id, { categoryId: "clothing.shoes_socks", source: "manual" });
  repo.setItemCategory(audio.id, { categoryId: "audio.sfx", source: "manual" });
  repo.setItemCategory(hair.id, { categoryId: "hair.long", source: "manual" });
  repo.setItemTags(dress.id, ["黑色", "ゴシック"], "manual");
  repo.setItemAvatars(dress.id, [manuka.id], "manual");
  repo.setItemAvatars(shoes.id, [manuka.id], "auto");
  repo.setItemAvatars(hair.id, [kikyo.id], "manual");
  repo.setItemAvatars(makeup.id, [manuka.id], "manual");
  const fullPath = "/fixture/Nocturne_Manuka.zip";
  const asset = addAsset(db, dress.id, root, fullPath.toLowerCase(), { path: fullPath, size: 2_400_000_000, index_state: "done" });
  const entry = db.prepare("INSERT INTO archive_entries(asset_id,entry_path,entry_size,is_dir,ext) VALUES (?,?,64,0,?)");
  entry.run(asset, "Assets/Clothing/StarRibbon.fbx", "fbx");
  db.prepare("INSERT INTO unitypackage_assets(asset_id,guid,asset_path,type) VALUES (?,'b','Assets/Meshes/NocturneBeauty.mat','Material')").run(asset);

  db.prepare("UPDATE schema_meta SET value='13' WHERE key='version'").run();
  migrate(db);
  assert.equal(db.prepare("SELECT value FROM schema_meta WHERE key='version'").pluck().get(), String(SCHEMA_VERSION));
  enqueueSearchBackfill(db);
  while (drainSearchIndex(db)) { /* Fixture-only synchronous drain. */ }
  assert.deepEqual(searchIndexStatus(db), { version: 1, lexiconVersion: 1, total: 5, indexed: 5, pending: 0, failed: 0,
    contentPending: 0, contentFailed: 0, contentLimited: 0, pathLimitedItems: 0 });
  const ids = (q: string) => repo.listItems({ q, limit: 60, searchDebug: true }).items.map((i) => i.id);
  for (const q of ["Nocturne", "黑色", "noctune"]) {
    const ordinary = repo.listItems({ q });
    const debug = repo.listItems({ q, searchDebug: true });
    assert.deepEqual(ordinary.items.map((item) => [item.id, item.search?.reasons]),
      debug.items.map((item) => [item.id, item.search?.reasons]));
    assert.equal(ordinary.total, debug.total);
  }
  assert.deepEqual(ids("2222221"), [dress.id]);
  assert.equal(ids("Ｎｏｃｔｕｒｎｅ ワンピース")[0], dress.id);
  assert.deepEqual(ids("黑色"), [dress.id]);
  assert.deepEqual(ids("桔梗长发"), [hair.id]);
  assert.deepEqual(ids("long hair"), [hair.id]);
  assert.deepEqual(ids("玛努卡 妆容"), [makeup.id]);
  assert.deepEqual(ids("抚摸音效插件"), [audio.id]);
  assert.equal(ids("noctune")[0], shoes.id);
  assert.deepEqual(ids("avatar:manuka type:clothes -type:shoes size:>1GB"), [dress.id]);
  assert.deepEqual(ids("超过 1GB 的素材"), [dress.id]);
  assert.deepEqual(ids("file:*.fbx"), [dress.id]);
  db.prepare("UPDATE search_documents SET path_limited=1 WHERE item_id=?").run(dress.id);
  assert.equal(repo.listItems({ q: "file:*.fbx" }).total, 1, "do not double-count a limited document with a fresh posting");
  assert.equal(repo.listItems({ q: "file:*.fbx", offset: 1 }).total, 1, "out-of-range pages still report the exact total");
  db.prepare("UPDATE search_documents SET path_limited=0 WHERE item_id=?").run(dress.id);
  assert.deepEqual(ids("file:StarRibbon.fbx"), [dress.id]);
  assert.deepEqual(ids(fullPath), [dress.id]);
  assert.equal(repo.listItems({ q: "file:NocturneBeauty.mat" }).items[0]?.search?.paths?.[0]?.kind, "unitypackage");
  assert.equal(repo.listItems({ q: "Nocturne", limit: 1, offset: 1 }).items[0]?.id, ids("Nocturne")[1]);
  assert.deepEqual(ids("' OR 1=1 --"), []);
  assert.equal((await app.inject("/api/items?q=" + encodeURIComponent('size:"bad"'))).statusCode, 400);
  const facet = await app.inject("/api/search/facets?dimension=avatar&q=" + encodeURIComponent("avatar:kikyo type:clothes"));
  assert.equal(facet.statusCode, 200, facet.body);
  assert.deepEqual(facet.json().options, [{ value: "Manuka", count: 2 }]);
  const colors = await app.inject("/api/search/facets?dimension=color");
  assert.equal(colors.statusCode, 200, colors.body);
  assert.deepEqual(colors.json().options, [{ value: "black", count: 1 }]);
  const formats = await app.inject("/api/search/facets?dimension=format");
  assert.equal(formats.statusCode, 200, formats.body);
  assert.ok(formats.json().options.some((v: { value: string; count: number }) => v.value === "fbx" && v.count === 1));
  const debug = await app.inject("/api/items?q=Nocturne&debug=1");
  assert.equal(debug.statusCode, 200, debug.body);
  assert.equal(debug.json().items[0].search.contributions[0].term, "nocturne");
  assert.ok(debug.json().items[0].search.contributions[0].channels.includes("title"));
  const relaxed = await app.inject("/api/search/alternatives?q=" + encodeURIComponent("avatar:kikyo type:clothes"));
  assert.equal(relaxed.statusCode, 200, relaxed.body);
  assert.deepEqual(relaxed.json().relaxations, [{ query: "avatar:kikyo", removed: "type:clothes", count: 1 }]);
  enqueueSearchBackfill(db, true);
  assert.deepEqual(ids("抚摸音效插件"), [audio.id]);
  while (drainSearchIndex(db)) { /* Preserve the same visible rows through rebuild. */ }
  repo.setItemTags(dress.id, ["银色"], "manual");
  assert.deepEqual(ids("黑色"), []);
  assert.deepEqual(ids("银色"), [dress.id]);
  db.prepare("UPDATE archive_entries SET entry_path='Assets/Clothing/MoonRibbon.fbx' WHERE asset_id=?").run(asset);
  while (drainSearchIndex(db)) { /* Reindex DB metadata only. */ }
  assert.deepEqual(ids("StarRibbon"), []);
  assert.deepEqual(ids("MoonRibbon"), [dress.id]);
  db.prepare("UPDATE archive_entries SET entry_path='Assets/Clothing/MoonRibbon.prefab', ext='prefab' WHERE asset_id=?").run(asset);
  assert.deepEqual(ids("file:*.fbx"), [], "dirty package must not match its stale format posting");
  assert.deepEqual(ids("file:*.prefab"), [dress.id], "dirty package can match its current archive catalogue");
  assert.deepEqual(ids("-file:*.prefab").includes(dress.id), false);
  while (drainSearchIndex(db)) { /* Restore the fresh posting. */ }
  assert.deepEqual(ids("format:prefab"), [dress.id]);
  assert.equal(repo.itemRow(dress.id).cat_source, "manual");
  assert.equal(repo.listItemAvatars(dress.id)[0]?.source, "manual");
  assert.equal(db.pragma("quick_check", { simple: true }), "ok");
  const control = await app.inject({ method: "POST", url: "/api/search/index", payload: { action: "rebuild" } });
  assert.equal(control.statusCode, 200, control.body);
  assert.equal(repo.getJob(control.json().jobId)?.created_at.length! >= NOW.length, true);
  const cancel = await app.inject({ method: "POST", url: "/api/search/index", payload: { action: "cancel-rebuild" } });
  assert.equal(cancel.statusCode, 200, cancel.body);
  assert.equal(repo.getJob(control.json().jobId)?.state, "cancelled");
});

test("a frequent single term counts all matches and keeps late matches within hard filters", (t) => {
  const temp = openTempDb();
  t.after(() => temp.close());
  const { db } = temp;
  const repo = new Repo(db);
  const avatar = repo.createAvatar({ name: "Manuka" });
  const count = 12_003;
  const add = db.prepare("INSERT INTO items(id,uid,title,status,created_at,updated_at) VALUES (?,?,?,'active',?,?)");
  const post = db.prepare("INSERT INTO search_terms_fts(rowid,title) VALUES (?,?)");
  db.transaction(() => {
    for (let id = 1; id <= count; id++) {
      add.run(id, "fixture-" + id, "黑色 " + id, NOW, NOW);
      post.run(id, searchToken("黑色"));
    }
    db.exec("DELETE FROM search_dirty");
  })();
  repo.setItemAvatars(count, [avatar.id], "manual");
  const first = repo.listItems({ q: "黑色", limit: 2 });
  const next = repo.listItems({ q: "黑色", limit: 2, offset: 2 });
  assert.equal(first.total, count);
  assert.deepEqual(first.items.map((item) => item.id), [count, count - 1]);
  assert.deepEqual(next.items.map((item) => item.id), [count - 2, count - 3]);
  assert.equal(repo.listItems({ q: "黑色", limit: 2, offset: count }).total, count);
  assert.deepEqual(repo.listItems({ q: "黑色 avatar:manuka" }).items.map((item) => item.id), [count]);
  assert.deepEqual(repo.searchFacets({ q: "黑色" }, "avatar"), [{ value: "Manuka", count: 1 }]);
});

test("combined search keeps later postings for inline filters, sidebar filters and facet counts", async (t) => {
  const temp = openTempDb();
  const { db } = temp;
  migrate(db);
  const repo = new Repo(db);
  const app = Fastify();
  registerRoutes(app, {
    repo, media: {} as never, booth: {} as never, runner: {} as never,
    version: "test", dbPath: temp.file, dataDir: temp.dir, log: () => {}, limits: resolveLimits({}),
  });
  t.after(async () => { await app.close(); temp.close(); });

  const manuka = repo.createAvatar({ name: "Manuka" }).id;
  const kikyo = repo.createAvatar({ name: "Kikyo" }).id;
  const add = db.prepare("INSERT INTO items(id,uid,title,status,cat_id,cat_sub_id,created_at,updated_at) VALUES (?,?,?,'active',?,?,?,?)");
  const post = db.prepare("INSERT INTO search_text_fts(rowid,title) VALUES (?,?)");
  const link = db.prepare("INSERT INTO item_avatars(item_id,avatar_id,source) VALUES (?,?,'manual')");
  const addItem = (id: number, title: string, avatar: number, sub = "clothing.dress") => {
    add.run(id, "compound-" + id, title, "clothing", sub, NOW, NOW);
    post.run(id, title);
    link.run(id, avatar);
  };
  db.transaction(() => {
    for (let id = 1; id <= 12_000; id++) addItem(id, "obsidian " + id, kikyo);
    addItem(12_001, "obsidian velvet night coat", manuka);
    addItem(12_002, "obsidian velvet night edition", manuka);
    addItem(12_003, "obsidian velvet night", kikyo);
    addItem(12_004, "obsidian velvet night boots", manuka, "clothing.shoes_socks");
    db.exec("DELETE FROM search_dirty");
  })();

  const get = async (path: string, params: Record<string, string>) => {
    const response = await app.inject(path + "?" + new URLSearchParams(params));
    assert.equal(response.statusCode, 200, response.body);
    return response.json();
  };
  const words = "obsidian velvet";
  const sidebar = { q: words, avatar: String(manuka), catIds: "clothing.dress" };
  const firstPage = await get("/api/items", { ...sidebar, limit: "1" });
  const secondPage = await get("/api/items", { ...sidebar, limit: "1", offset: "1" });
  assert.equal(firstPage.total, 2);
  assert.equal(secondPage.total, 2);
  assert.deepEqual([firstPage.items[0].id, secondPage.items[0].id], [12_002, 12_001]);
  assert.equal((await get("/api/items", { ...sidebar, offset: "2" })).total, 2);
  const inline = await get("/api/items", { q: words + " avatar:manuka type:clothing.dress", debug: "1" });
  assert.deepEqual(inline.items.map((item: { id: number }) => item.id), [12_002, 12_001]);
  assert.equal(inline.items[0].search.contributions.length, 2);

  const categories = await get("/api/categories/counts", sidebar);
  assert.deepEqual(categories.subs, { "clothing.dress": 2, "clothing.shoes_socks": 1 });
  const avatars = await get("/api/search/facets", { ...sidebar, dimension: "avatar" });
  assert.deepEqual(avatars.options, [{ value: "Manuka", count: 2 }, { value: "Kikyo", count: 1 }]);
  assert.equal((await get("/api/items", { q: words })).total, 4);

  const exact = await get("/api/items", { ...sidebar, q: "obsidian velvet night", avatar: String(kikyo) });
  assert.deepEqual(exact.items.map((item: { id: number }) => item.id), [12_003]);
  const extended = await get("/api/items", { ...sidebar, q: "obsidian velvet night" });
  assert.deepEqual(extended.items.map((item: { id: number }) => item.id), [12_002, 12_001]);
});
