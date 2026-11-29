import assert from "node:assert/strict";
import { test } from "node:test";
import Database from "better-sqlite3";
import { migrate, readTaxonomyVersion } from "../../apps/server/src/db/migrate";
import { Repo } from "../../apps/server/src/db/repo";
import { applyCategoryReview, previewCategoryReview } from "../../apps/server/src/services/category-review";
import { undoOperation } from "../../apps/server/src/services/undo";
import { recommendCategory } from "../../packages/core/src/categories/classify";
import { facetKey, recommendCategoryFacets } from "../../packages/core/src/categories/facets";

test("product purpose takes precedence over included files and dependencies", () => {
  const cases = [
    { input: { title: "なで音ギミック", description: "影シェーダーも付属。Modular Avatar対応。" }, expected: "avatar_features.touch_audio" },
    { input: { title: "撫で音素材 効果音パック", fileNames: ["headpat.wav"] }, expected: "audio.sfx" },
    { input: { title: "Twinkle makeup texture", description: "肌テクスチャ body texture" }, expected: "makeup" },
    { input: { title: "オリジナル3Dモデル「マヌカ」", tags: ["VRM", "VRChat"] }, expected: "models.avatar" },
    { input: { title: "オリジナル3Dモデル「机」", tags: ["家具"] }, expected: "models.prop" },
    { input: { title: "Tシャツ詰め合わせ", description: "トップスのバリエーション。" }, expected: "clothing.tops" },
  ];
  for (const { input, expected } of cases) {
    const rec = recommendCategory(input);
    assert.equal(rec.subCategoryId ?? rec.categoryId, expected, input.title);
  }
});

test("coordinated clothing can be a collection while components need evidence", () => {
  const input = {
    title: "【11種】応援せっと！",
    tags: ["衣装セット"],
    description: "衣装セットです。\n内容物：Tシャツ、ズボン\n靴は含まれません",
    archivePaths: ["Docs/shoes.png", "Models/Long Coat.fbx"],
  };
  const rec = recommendCategory(input);
  assert.equal(rec.subCategoryId, "clothing.suit");
  const keys = recommendCategoryFacets(input, rec).map(facetKey);
  assert.deepEqual(keys.sort(), ["包含:上衣", "包含:下装", "包含:外套", "组合形式:合集", "组合形式:套装"].sort());
});

test("review is read-only until selected changes are applied, searchable and reversible", (t) => {
  const db = new Database(":memory:");
  t.after(() => db.close());
  db.pragma("foreign_keys=ON");
  migrate(db);
  assert.equal(readTaxonomyVersion(db), "4");
  const repo = new Repo(db);
  const pack = repo.createItem({ title: "衣装セット", description: "内容物：靴" });
  const single = repo.createItem({ title: "スニーカー単品" });
  repo.setItemCategory(pack.id, { categoryId: "clothing.tops", source: "manual" });
  repo.setItemCategory(single.id, { categoryId: "clothing.shoes_socks", source: "manual" });
  const row = previewCategoryReview(repo, 0).rows.find((x) => x.itemId === pack.id)!;
  assert.equal(row.protected, true);
  assert.equal(row.proposed, "服饰 › 套装");
  assert.equal(repo.getItem(pack.id)?.suggestion, null);
  assert.deepEqual(repo.listItemTagNames(pack.id), []);
  assert.equal(repo.itemRow(pack.id).cat_sub_id, "clothing.tops");

  const { undoId } = applyCategoryReview(repo, [{
    itemId: row.itemId, revision: row.revision, category: true, tags: row.tags.map(facetKey),
  }]);
  assert.equal(repo.itemRow(pack.id).cat_source, "confirmed");
  assert.equal(repo.listItems({ component: "clothing.shoes_socks" }).total, 2);
  assert.equal(repo.listItems({ q: "鞋子" }).total, 2);
  assert.equal(repo.categoryCounts({ composition: "套装" }).all, 1);
  repo.setItemTags(pack.id, [...repo.listItemTagNames(pack.id), "自定义"], "manual");
  assert.equal(repo.listItems({ composition: "套装" }).total, 1);
  assert.throws(() => applyCategoryReview(repo, [{ itemId: row.itemId, revision: row.revision, category: true, tags: [] }]), { status: 409 });
  undoOperation(repo, undoId!);
  assert.equal(repo.itemRow(pack.id).cat_source, "manual");
  assert.equal(repo.listItems({ component: "clothing.shoes_socks" }).total, 1);
  assert.deepEqual(repo.listItemTagNames(pack.id), ["自定义"]);
});
