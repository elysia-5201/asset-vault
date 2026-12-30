import { fold, type CategoryEvidenceInput, type CategoryRecommendation } from "./classify";

export const COMPOSITION = "组合形式";
export const CONTENTS = "包含";
export const FEATURE = "功能";
export const COMPOSITIONS = ["套装", "合集"] as const;
export const COMPONENTS = [
  { id: "clothing.tops", label: "上衣", aliases: ["上衣", "tシャツ", "トップス", "shirt"] },
  { id: "clothing.bottoms", label: "下装", aliases: ["下装", "长裤", "短裤", "スカート", "ズボン", "ショートパンツ", "pants", "skirt"] },
  { id: "clothing.dress", label: "连衣裙", aliases: ["连衣裙", "ワンピース", "dress"] },
  { id: "clothing.coat", label: "外套", aliases: ["外套", "ジャケット", "コート", "jacket", "coat"] },
  { id: "clothing.shoes_socks", label: "鞋袜", aliases: ["鞋袜", "鞋子", "袜子", "靴下", "靴", "ソックス", "スニーカー", "shoes", "boots", "socks"] },
  { id: "makeup.eyeshadow", label: "眼影", aliases: ["眼影", "アイシャドウ", "eyeshadow"] },
  { id: "makeup.blush", label: "腮红", aliases: ["腮红", "チーク", "blush"] },
  { id: "makeup.lips", label: "唇妆", aliases: ["唇妆", "リップメイク", "lip makeup"] },
  { id: "textures.skin", label: "皮肤贴图", aliases: ["皮肤贴图", "皮肤", "肌テクスチャ", "skin texture", "body texture"] },
  { id: "textures.eye", label: "眼睛贴图", aliases: ["眼睛贴图", "眼睛", "瞳", "アイテクスチャ", "eye texture"] },
] as const;

export interface CategoryFacet {
  namespace: typeof COMPOSITION | typeof CONTENTS | typeof FEATURE;
  name: string;
  reason: string;
}

export interface CategoryReviewRow {
  itemId: number;
  title: string;
  current: string | null;
  proposed: string | null;
  alternative: string | null;
  protected: boolean;
  level: "auto" | "suggest" | "none";
  reason: string;
  tags: CategoryFacet[];
  revision: string;
}

export interface CategoryReviewChoice {
  itemId: number;
  revision: string;
  category: boolean;
  tags: string[];
}

export const facetKey = (tag: Pick<CategoryFacet, "namespace" | "name">): string => tag.namespace + ":" + tag.name;

export function splitFacetKey(key: string): Pick<CategoryFacet, "namespace" | "name"> | null {
  for (const namespace of [COMPOSITION, CONTENTS, FEATURE] as const) {
    if (!key.startsWith(namespace + ":")) continue;
    const name = key.slice(namespace.length + 1).trim();
    if (name) return { namespace, name };
  }
  return null;
}

export function findComponent(query: string) {
  const key = fold(query).trim();
  return COMPONENTS.find((part) => part.id === key || part.aliases.some((alias) => alias === key));
}

const includedHeader = /^(?:[【「■◆●▶・#*\s-])*\s*(?:内容物|同梱物|セット内容|衣装内容|商品内容|包内内容|套装内容|套装包含|package contents?|included (?:items|assets|files)|what(?:'s| is) included)\s*(?:[】」:：]|$)/i;
const excluded = /(?:含まれ(?:てい)?ません|付属しません|同梱されません|別売|not included|sold separately|does not include|不包含|不含|另售|仅展示)/i;
const outfitSet = /(?:衣装(?:フル)?セット|outfit set|outfit bundle|outfit collection|完整穿搭|服饰套装|衣装合集|衣装合辑)/i;
const collection = /(?:詰め合わせ|(?:[2-9]|\d{2,})\s*(?:種類?|着|点|款|套).{0,12}(?:セット|せっと|合集|收录)|(?:衣装|outfit)\s*(?:bundle|collection)|\bcollection of \d+\b|合集|合辑)/i;
const petting = /(?:なでなで|撫で音|なで音|撫でられ|nadenade|\bheadpats?\b|抚摸|摸头)/i;

function containsPart(name: string, aliases: readonly string[]): boolean {
  const words = name.split(/[^\p{L}\p{N}]+/u);
  return aliases.some((alias) => /^[a-z]+$/i.test(alias) ? words.includes(alias) : name.includes(alias));
}

export function recommendCategoryFacets(input: CategoryEvidenceInput, rec: Pick<CategoryRecommendation, "categoryId" | "subCategoryId" | "level">): CategoryFacet[] {
  const title = fold([input.title, input.titleJa].filter(Boolean).join(" "));
  const description = fold(input.description ?? "").slice(0, 12_000);
  const tags = (input.tags ?? []).filter((t) => ![COMPOSITION, CONTENTS, FEATURE].some((ns) => t.startsWith(ns + ":")));
  const out: CategoryFacet[] = [];
  const add = (namespace: CategoryFacet["namespace"], name: string, reason: string) => out.push({ namespace, name, reason });
  const isSet = rec.level !== "none" && (
    (rec.subCategoryId === "clothing.suit" && (outfitSet.test(title) || outfitSet.test(description) || tags.some((tag) => outfitSet.test(fold(tag)))))
    || rec.subCategoryId === "textures.multi_part" || rec.subCategoryId === "makeup.set"
  );
  if (isSet) add(COMPOSITION, "套装", "商品资料显示素材成套提供");
  if (collection.test(title) || (isSet && collection.test(description))) add(COMPOSITION, "合集", "商品资料标明收录多款或多套");
  if (petting.test(title) || tags.some((tag) => petting.test(tag))) add(FEATURE, "抚摸", "商品标题或标签提到抚摸");

  const claims: string[] = [];
  let remaining = 0;
  for (const line of description.split(/\r?\n/)) {
    const head = includedHeader.exec(line);
    if (head) {
      remaining = 10;
      claims.push(line.slice(head[0].length));
    } else if (/^(?:【|#{1,3} |■|[-─━]{4})/.test(line.trim())) {
      remaining = 0;
    } else if (remaining > 0) {
      remaining--;
      claims.push(line);
    }
  }
  if (rec.subCategoryId === "textures.multi_part" && rec.level !== "none") {
    add(CONTENTS, "皮肤贴图", "商品资料明确说明包含皮肤贴图");
    add(CONTENTS, "眼睛贴图", "商品资料明确说明包含眼睛贴图");
  }
  const indexed = [...(input.archivePaths ?? []), ...(input.unitypackagePaths ?? [])];
  for (const part of COMPONENTS) {
    if (part.id === rec.subCategoryId || out.some((entry) => entry.namespace === CONTENTS && entry.name === part.label)) continue;
    const claim = claims.find((line) => !excluded.test(line) && containsPart(line, part.aliases));
    if (claim) {
      add(CONTENTS, part.label, "商品内容清单中列有「" + part.label + "」");
      continue;
    }
    // Indexed wearable models are stronger evidence than textures, previews or an avatar's folder name.
    if (!isSet || !part.id.startsWith("clothing.") || rec.categoryId !== "clothing") continue;
    if (indexed.some((path) => {
      const file = fold(path.split(/[\\/]/).at(-1) ?? "");
      return /\.(?:fbx|obj|prefab)$/.test(file) && containsPart(file, part.aliases);
    })) add(CONTENTS, part.label, "已索引的包内模型或 Prefab 文件名包含该部件");
  }
  return out;
}
