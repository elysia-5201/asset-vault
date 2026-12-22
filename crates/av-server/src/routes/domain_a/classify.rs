//! Rule-based **Category Classifier** and **6-Source Alias-Aware Avatar Matcher**
//! ported from TypeScript:
//! - `packages/core/src/categories/classify.ts`
//! - `packages/core/src/avatars/detect.ts`
//! - `packages/core/src/avatars/normalize.ts`
//! - `apps/server/src/services/match.ts`

use super::common::{category_defs, get_setting, norm_key, CatDef};
use av_core::error::AppError;
use av_db::repo::now_iso;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

// ============================================================================
// Constants & Types — Category Classifier
// ============================================================================

const CONFIDENCE_SATURATION: f64 = 2.0;
const AMBIGUITY_MARGIN: f64 = 0.35;
const AMBIGUITY_PENALTY: f64 = 0.6;
const MAX_EVIDENCE: usize = 12;
const PATH_GAIN_CAP: f64 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum EvidenceField {
    Title,
    Tag,
    Description,
    Filename,
    ArchivePath,
    UnitypackagePath,
    BoothCategory,
    Shop,
    Notes,
}

impl EvidenceField {
    fn as_str(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Tag => "tag",
            Self::Description => "description",
            Self::Filename => "filename",
            Self::ArchivePath => "archive_path",
            Self::UnitypackagePath => "unitypackage_path",
            Self::BoothCategory => "booth_category",
            Self::Shop => "shop",
            Self::Notes => "notes",
        }
    }

    fn weight(self) -> f64 {
        match self {
            Self::Title => 1.0,
            Self::Tag => 0.8,
            Self::Description => 0.5,
            Self::Filename => 0.9,
            Self::ArchivePath => 0.6,
            Self::UnitypackagePath => 0.7,
            Self::BoothCategory => 0.9,
            Self::Shop => 0.3,
            Self::Notes => 0.4,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Title => "标题",
            Self::Tag => "标签",
            Self::Description => "描述",
            Self::Filename => "文件名",
            Self::ArchivePath => "包内路径",
            Self::UnitypackagePath => "unitypackage 路径",
            Self::BoothCategory => "BOOTH 分类",
            Self::Shop => "店铺",
            Self::Notes => "备注",
        }
    }

    fn is_path(self) -> bool {
        matches!(self, Self::ArchivePath | Self::UnitypackagePath)
    }
}

const ALL_FIELDS: &[EvidenceField] = &[
    EvidenceField::Title,
    EvidenceField::Tag,
    EvidenceField::Description,
    EvidenceField::Filename,
    EvidenceField::ArchivePath,
    EvidenceField::UnitypackagePath,
    EvidenceField::BoothCategory,
];

const PURPOSE_FIELDS: &[EvidenceField] = &[
    EvidenceField::Title,
    EvidenceField::Description,
    EvidenceField::Filename,
];

const EXT_FIELDS: &[EvidenceField] = &[
    EvidenceField::Title,
    EvidenceField::Tag,
    EvidenceField::Description,
    EvidenceField::Filename,
];

struct CategoryRule {
    id: &'static str,
    category_id: &'static str,
    sub_category_id: Option<&'static str>,
    weight: f64,
    keywords: &'static [&'static str],
    fields: &'static [EvidenceField],
    negations: &'static [&'static str],
    purpose: bool,
}

const fn rule(
    id: &'static str,
    category_id: &'static str,
    sub_category_id: Option<&'static str>,
    weight: f64,
    keywords: &'static [&'static str],
) -> CategoryRule {
    CategoryRule {
        id,
        category_id,
        sub_category_id,
        weight,
        keywords,
        fields: ALL_FIELDS,
        negations: &[],
        purpose: false,
    }
}

const fn rule_ext(
    id: &'static str,
    category_id: &'static str,
    sub_category_id: Option<&'static str>,
    weight: f64,
    keywords: &'static [&'static str],
    fields: &'static [EvidenceField],
    negations: &'static [&'static str],
    purpose: bool,
) -> CategoryRule {
    CategoryRule {
        id,
        category_id,
        sub_category_id,
        weight,
        keywords,
        fields,
        negations,
        purpose,
    }
}

/// Complete rule table ported from `packages/core/src/categories/classify.ts`
/// (all purpose rules + all 14 top-level categories and subcategories).
const CATEGORY_RULES: &[CategoryRule] = &[
    // ---------- Purpose rules ----------
    rule_ext(
        "avatar_features.touch_audio",
        "avatar_features",
        Some("avatar_features.touch_audio"),
        2.8,
        &[
            "撫で音ギミック", "なで音ギミック", "なでなでサウンドシステム",
            "nadenade sound system", "headpat sound system", "headpat audio prefab",
            "抚摸音效插件", "摸头音效触发", "触碰音效系统",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "avatar_features.touch_feedback",
        "avatar_features",
        Some("avatar_features.touch_feedback"),
        2.8,
        &[
            "自動表情変化ギミック", "撫でられ発光", "接触反応ギミック",
            "contact reaction prefab", "headpat particle trigger",
            "触碰反馈", "触碰变表情", "抚摸发光", "摸头粒子",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "avatar_features.visibility",
        "avatar_features",
        Some("avatar_features.visibility"),
        2.8,
        &[
            "fadeout system", "フェイドアウトシステム", "着せ替えギミック",
            "衣装切り替えシステム", "outfit toggle system", "avatar visibility toggle",
            "换装系统", "换装插件", "显隐系统",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "avatar_features.menu",
        "avatar_features",
        Some("avatar_features.menu"),
        2.8,
        &[
            "メニュー操作ギミック", "expression menu controller",
            "avatar menu controller", "表情菜单控制器", "快捷菜单控制",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "avatar_features.integration",
        "avatar_features",
        Some("avatar_features.integration"),
        2.8,
        &[
            "heart rate system", "heartrate system", "心拍数システム",
            "osc連携", "osc bridge", "osc联动", "心率联动", "心率系统",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "avatar_features.primary",
        "avatar_features",
        None,
        1.0,
        &["アバターギミック", "avatar gimmick", "avatar interaction", "avatar 交互"],
        &[EvidenceField::Title, EvidenceField::BoothCategory],
        &[],
        false,
    ),
    rule_ext(
        "models.avatar_extension",
        "models",
        Some("models.avatar_extension"),
        2.6,
        &[
            "cheek bone", "bone add-on prefab", "ボーン追加プレハブ",
            "追加されるbone", "骨骼扩展", "部件扩展",
            "r18part", "性器", "sps", "pussy", "penis",
        ],
        EXT_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "textures.multi_part",
        "textures",
        Some("textures.multi_part"),
        2.8,
        &[
            "肌・眼テクスチャ", "肌と瞳のテクスチャ", "skin/eye texture",
            "skin & eye texture", "skin and eye texture", "皮肤和眼睛贴图", "多部位贴图套装",
        ],
        &[EvidenceField::Title, EvidenceField::Description],
        &[],
        true,
    ),
    rule_ext(
        "textures.decals",
        "textures",
        Some("textures.decals"),
        2.4,
        &["tattoo", "タトゥー", "入れ墨", "纹身", "デカール素材", "decal pack", "贴花贴图"],
        &[EvidenceField::Title, EvidenceField::Tag],
        &[],
        true,
    ),
    rule_ext(
        "shaders.lighting",
        "shaders",
        Some("shaders.lighting"),
        2.7,
        &[
            "リアル影システム", "pcss for vrc", "lilssrt", "ssrtao", "xegtao",
            "shadow shader", "光照与阴影", "实时阴影着色器",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "tools.shape_keys",
        "tools",
        Some("tools.shape_keys"),
        2.8,
        &[
            "シェイプメーカー", "kuikomi shape maker", "avatar blink fix",
            "blendshape editor", "shape key editor", "シェイプキーを作成するツール",
            "形态键编辑", "形态键生成器",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "tools.package_management",
        "tools",
        Some("tools.package_management"),
        2.8,
        &[
            "unitypackage簡単解凍", "unitypackage解凍", "unitypackage unpacker",
            "unitypackage extractor", "unitypackage 解包", "包管理与解包",
        ],
        PURPOSE_FIELDS,
        &[],
        true,
    ),
    rule_ext(
        "clothing.suit.complete_outfit",
        "clothing",
        Some("clothing.suit"),
        2.2,
        &[
            "衣装セット", "衣装詰め合わせ", "outfit set", "outfit bundle",
            "outfit collection", "服饰套装", "衣装合集", "衣装合辑", "完整穿搭",
        ],
        &[EvidenceField::Title, EvidenceField::Tag, EvidenceField::Description],
        &[],
        true,
    ),
    rule_ext(
        "makeup.product",
        "makeup",
        None,
        2.2,
        &["メイクテクスチャ", "makeup texture", "makeuptexture", "妆容贴图"],
        &[EvidenceField::Title, EvidenceField::Description],
        &[],
        true,
    ),
    rule_ext(
        "models.avatar.original",
        "models",
        Some("models.avatar"),
        2.5,
        &["オリジナル3dモデル", "original 3d avatar", "オリジナルアバター", "原创3d角色"],
        &[EvidenceField::Title],
        &["対応", "用", "compatible", "向け"],
        true,
    ),
    // ---------- 1 服饰 ----------
    rule_ext(
        "clothing.primary",
        "clothing",
        None,
        1.0,
        &[
            "衣装", "服", "ウェア", "outfit", "clothes", "clothing", "コスチューム",
            "costume", "衣類", "洋服", "ドレスアップ", "きせかえ", "着せ替え",
            "水着", "swimsuit", "swimwear", "ビキニ", "bikini", "競泳", "スクール水着",
            "マイクロビキニ", "タンキニ",
        ],
        ALL_FIELDS,
        &["服飾小物", "衣服", "不服"],
        false,
    ),
    rule(
        "clothing.tops",
        "clothing",
        Some("clothing.tops"),
        1.0,
        &[
            "トップス", "シャツ", "shirt", "ブラウス", "blouse", "ニット", "knit",
            "セーター", "sweater", "パーカー", "hoodie", "tシャツ", "tshirt",
            "タンク", "tank top", "ベスト", "vest", "チューブトップ",
        ],
    ),
    rule(
        "clothing.bottoms",
        "clothing",
        Some("clothing.bottoms"),
        1.0,
        &[
            "ボトムス", "スカート", "skirt", "パンツ", "pants", "ズボン",
            "ショートパンツ", "shorts", "ジーンズ", "jeans", "レギンス", "leggings",
            "ホットパンツ", "スパッツ",
        ],
    ),
    rule(
        "clothing.dress",
        "clothing",
        Some("clothing.dress"),
        1.0,
        &["ワンピース", "onepiece", "ワンピ", "dress", "ドレス", "サンドレス", "ロングドレス"],
    ),
    rule(
        "clothing.suit",
        "clothing",
        Some("clothing.suit"),
        1.0,
        &[
            "セットアップ", "setup", "スーツ", "suit", "制服", "ユニフォーム", "uniform",
            "セーラー服", "巫女服", "体操服", "着物", "浴衣", "メイド服", "ナース服",
            "コーデ", "バニー", "bunny", "バニースーツ",
        ],
    ),
    rule(
        "clothing.coat",
        "clothing",
        Some("clothing.coat"),
        1.0,
        &[
            "コート", "coat", "ジャケット", "jacket", "マント", "cloak", "ケープ",
            "cape", "ポンチョ", "poncho", "ブルゾン", "羽織", "パーカー",
        ],
    ),
    rule_ext(
        "clothing.underwear",
        "clothing",
        Some("clothing.underwear"),
        1.0,
        &[
            "下着", "ブラジャー", "ブラ", "bra", "パンティ", "ぱんつ", "ショーツ",
            "ランジェリー", "lingerie", "インナー", "underwear", "キャミソール",
            "camisole", "ベビードール",
        ],
        ALL_FIELDS,
        &["ブラシ", "ブランド", "ブラウス", "ブラウン"],
        false,
    ),
    rule(
        "clothing.shoes_socks",
        "clothing",
        Some("clothing.shoes_socks"),
        1.0,
        &[
            "靴", "くつ", "shoes", "ブーツ", "boots", "サンダル", "sandal", "ヒール",
            "heels", "パンプス", "pumps", "スニーカー", "sneaker", "靴下", "ソックス",
            "socks", "ニーソ", "ニーハイ", "ストッキング", "stockings", "タイツ",
            "tights", "ガーター", "ガーターベルト", "網タイツ",
        ],
    ),
    rule(
        "clothing.accessory",
        "clothing",
        Some("clothing.accessory"),
        1.0,
        &[
            "ベルト", "belt", "ネクタイ", "necktie", "tie", "サスペンダー", "suspenders",
            "スカーフ", "scarf", "マフラー", "muffler", "ストール", "stole", "腕章", "服饰配件",
        ],
    ),
    // ---------- 2 妆容 ----------
    rule(
        "makeup.primary",
        "makeup",
        None,
        1.0,
        &["メイク", "makeup", "メイクアップ", "化粧", "コスメ", "cosmetics", "メイク道具"],
    ),
    rule(
        "makeup.eyeshadow",
        "makeup",
        Some("makeup.eyeshadow"),
        1.1,
        &[
            "アイシャドウ", "アイシャドー", "eyeshadow", "eye shadow",
            "アイメイク", "目元メイク", "アイカラー", "eye color", "眼影",
        ],
    ),
    rule(
        "makeup.eyeliner",
        "makeup",
        Some("makeup.eyeliner"),
        1.1,
        &["アイライン", "アイライナー", "eyeliner", "eye liner", "ライン入りアイ", "眼线"],
    ),
    rule(
        "makeup.lashes",
        "makeup",
        Some("makeup.lashes"),
        1.1,
        &["まつげ", "まつ毛", "睫毛", "eyelash", "eyelashes", "アイラッシュ", "つけまつげ", "付け睫毛"],
    ),
    rule(
        "makeup.brows",
        "makeup",
        Some("makeup.brows"),
        1.1,
        &["眉毛", "まゆげ", "マユゲ", "アイブロウ", "eyebrow", "eyebrows", "眉"],
    ),
    rule(
        "makeup.blush",
        "makeup",
        Some("makeup.blush"),
        1.1,
        &["チーク", "cheek", "blush", "頬紅", "ほっぺ"],
    ),
    rule(
        "makeup.lips",
        "makeup",
        Some("makeup.lips"),
        1.1,
        &[
            "リップ", "lip", "口紅", "ルージュ", "rouge", "グロス",
            "lipgloss", "リップスティック", "リップメイク", "唇",
        ],
    ),
    rule_ext(
        "makeup.fullface",
        "makeup",
        Some("makeup.fullface"),
        1.1,
        &[
            "顔テクスチャ", "フェイステクスチャ", "face texture", "顔のテクスチャ",
            "顔面テクスチャ", "シェーディングテクスチャ", "肌テクスチャ", "スキンテクスチャ",
            "skin texture", "肌のテクスチャ", "ボディテクスチャ余白", "全脸妆",
        ],
        ALL_FIELDS,
        &["肌着"],
        false,
    ),
    rule(
        "makeup.set",
        "makeup",
        Some("makeup.set"),
        1.0,
        &["メイクセット", "makeup set", "コスメセット", "メイク一式", "化粧セット", "コスメキット"],
    ),
    // ---------- 3 头发 ----------
    rule_ext(
        "hair.primary",
        "hair",
        None,
        1.0,
        &[
            "髪", "ヘア", "hair", "ウィッグ", "wig", "前髪", "bangs",
            "ロングヘア", "ショートヘア", "ツインテール", "ポニーテール",
        ],
        ALL_FIELDS,
        &["ヘアピン", "ヘアゴム", "ヘアクリップ", "ヘアアクセ", "ヘアバンド", "ヘアカラー剤"],
        false,
    ),
    rule(
        "hair.short",
        "hair",
        Some("hair.short"),
        1.1,
        &[
            "ショートヘア", "ショートヘアー", "ショートカット", "ショートボブ",
            "ベリーショート", "ショート", "short hair", "ボブ", "bob", "短发",
        ],
    ),
    rule(
        "hair.long",
        "hair",
        Some("hair.long"),
        1.1,
        &[
            "ロングヘア", "ロングヘアー", "ロングストレート", "セミロング",
            "超ロング", "ロング", "long hair", "腰まで", "长发",
        ],
    ),
    rule(
        "hair.twintails",
        "hair",
        Some("hair.twintails"),
        1.1,
        &["ツインテール", "ツインテールズ", "ツインテ", "twintail", "twintails", "双马尾", "雙馬尾", "二つ結び"],
    ),
    rule(
        "hair.ponytail",
        "hair",
        Some("hair.ponytail"),
        1.1,
        &["ポニーテール", "ポニテ", "サイドテール", "ponytail", "ハーフアップ", "単马尾", "单马尾", "一つ結び"],
    ),
    rule(
        "hair.braid",
        "hair",
        Some("hair.braid"),
        1.1,
        &["三つ編み", "編み込み", "編み下ろし", "おさげ", "braid", "braids", "辫子", "辮子"],
    ),
    rule(
        "hair.bangs",
        "hair",
        Some("hair.bangs"),
        1.1,
        &["前髪", "ぱっつん", "bangs", "刘海", "劉海"],
    ),
    rule(
        "hair.set",
        "hair",
        Some("hair.set"),
        1.1,
        &[
            "ヘアモデル", "ヘアセット", "ヘアアセット", "ヘアスタイル", "髪型",
            "hairstyle", "hair style", "ウィッグ", "wig", "髪モデル", "ウィッグモデル",
            "发型", "髮型",
        ],
    ),
    // ---------- 4 模型 ----------
    rule(
        "models.primary",
        "models",
        None,
        0.9,
        &[
            "素体", "ベースモデル", "アバターモデル", "モデルデータ", "3dモデル本体",
            "パーツ", "parts", "部品", "メッシュ", "mesh", "差分パーツ", "追加パーツ",
        ],
    ),
    rule(
        "models.avatar",
        "models",
        Some("models.avatar"),
        1.2,
        &[
            "アバター本体", "アバターセット", "フルセット", "full set",
            "完成品アバター", "vrm", "アバター一式", "アバターデータ",
        ],
    ),
    rule_ext(
        "models.body",
        "models",
        Some("models.body"),
        1.0,
        &["素体", "base body", "ボディ", "body", "身体", "体モデル", "ヌードモデル", "ボディモデル"],
        ALL_FIELDS,
        &["ボディスーツ", "ボディアクセ", "ボディペイント"],
        false,
    ),
    rule(
        "models.head",
        "models",
        Some("models.head"),
        1.0,
        &["頭部", "head model", "頭モデル", "顔モデル", "顔面モデル", "ヘッドモデル"],
    ),
    rule_ext(
        "models.animal",
        "models",
        Some("models.animal"),
        1.1,
        &[
            "動物モデル", "アニマル", "animal", "animal model", "犬モデル", "猫モデル",
            "狼", "ドラゴン", "モンスター", "生物モデル", "动物",
        ],
        ALL_FIELDS,
        &["animal ears"],
        false,
    ),
    rule(
        "models.pet",
        "models",
        Some("models.pet"),
        1.1,
        &["ペット", "pet", "ペットモデル", "コンパニオン", "ペット用", "相棒モデル", "宠物"],
    ),
    rule(
        "models.prop",
        "models",
        Some("models.prop"),
        1.0,
        &[
            "プロップ", "prop", "小道具", "道具モデル", "武器", "weapon",
            "剣", "sword", "盾", "家具", "furniture", "椅子", "机", "道具模型",
        ],
    ),
    // ---------- 5 材质与纹理 ----------
    rule_ext(
        "textures.primary",
        "textures",
        None,
        0.9,
        &[
            "テクスチャ", "texture", "テクスチャー", "マテリアル", "material",
            "マテリアルセット", ".mat", "matファイル", "マテリアルファイル", "材質",
            "テクスチャセット", "高解像度テクスチャ", "マテリアルプリセット",
            "material preset", "プリセット", "preset", "設定ファイル付き", "マテリアル設定",
        ],
        ALL_FIELDS,
        &["テクスチャなし"],
        false,
    ),
    rule_ext(
        "textures.skin",
        "textures",
        Some("textures.skin"),
        1.0,
        &["肌テクスチャ", "スキンテクスチャ", "skin texture", "肌", "スキン", "body texture"],
        ALL_FIELDS,
        &["肌着", "スキンケア"],
        false,
    ),
    rule_ext(
        "textures.eye",
        "textures",
        Some("textures.eye"),
        1.1,
        &[
            "瞳テクスチャ", "eye texture", "アイテクスチャ", "瞳",
            "iris", "目玉", "瞳のテクスチャ", "eyes texture",
        ],
        ALL_FIELDS,
        &["瞳の色変更のみ", "目的", "項目", "注目", "目次"],
        false,
    ),
    rule(
        "textures.hair",
        "textures",
        Some("textures.hair"),
        1.0,
        &["ヘアテクスチャ", "hair texture", "髪テクスチャ", "ヘアカラーテクスチャ", "ヘアマテリアル"],
    ),
    rule(
        "textures.clothing",
        "textures",
        Some("textures.clothing"),
        1.0,
        &["服テクスチャ", "clothing texture", "衣装テクスチャ", "服のテクスチャ", "コスチュームテクスチャ", "服地"],
    ),
    rule(
        "textures.normal",
        "textures",
        Some("textures.normal"),
        1.1,
        &["ノーマルマップ", "normalmap", "normal map", "法線マップ", "法線テクスチャ", "normal texture", "法线贴图"],
    ),
    rule(
        "textures.pbr",
        "textures",
        Some("textures.pbr"),
        1.1,
        &[
            "pbr", "pbrテクスチャ", "pbr texture", "メタリック", "metallic",
            "ラフネス", "roughness", "オクルージョンマップ", "ormマップ", "物理ベース", "pbr贴图",
        ],
    ),
    // ---------- 6 Shader ----------
    rule_ext(
        "shaders.primary",
        "shaders",
        None,
        1.0,
        &[
            "シェーダー", "shader", "シェーダ", "hlsl", "cginc",
            "liltoon", "poiyomi", "unitychan toon", "シェーディング",
        ],
        ALL_FIELDS,
        &["シェーダーなし"],
        false,
    ),
    rule_ext(
        "shaders.general",
        "shaders",
        Some("shaders.general"),
        1.2,
        &[
            "シェーダー", "shader", ".shader", "hlsl", "cginc", "liltoon", "poiyomi",
            "toon shader", "シェーダーファイル", "シェーダー設定", "shader preset",
            "プリセット", "preset", "matcap", "ポストプロセス", "post process",
            "postprocess", "post processing", "ブルーム", "bloom", "被写界深度",
            "dof", "色収差", "カラーグレーディング", "トーンマップ", "tonemap",
        ],
        ALL_FIELDS,
        &[
            "シェーダーなし", "スキンシェーダー", "肌シェーダー", "ヘアシェーダー",
            "髪シェーダー", "布シェーダー", "服シェーダー", "クロスシェーダー",
            "skin shader", "hair shader", "cloth shader", "fabric shader",
        ],
        false,
    ),
    rule(
        "shaders.skin",
        "shaders",
        Some("shaders.skin"),
        1.0,
        &["スキンシェーダー", "skin shader", "肌シェーダー", "肌shader", "肌用シェーダー"],
    ),
    rule(
        "shaders.hair",
        "shaders",
        Some("shaders.hair"),
        1.0,
        &["ヘアシェーダー", "hair shader", "髪シェーダー", "髪shader", "髪用シェーダー"],
    ),
    rule(
        "shaders.cloth",
        "shaders",
        Some("shaders.cloth"),
        1.0,
        &[
            "布シェーダー", "cloth shader", "服シェーダー", "服shader",
            "布地シェーダー", "fabric shader", "クロスシェーダー",
        ],
    ),
    rule_ext(
        "shaders.effect",
        "shaders",
        Some("shaders.effect"),
        1.0,
        &[
            "影", "shadow", "アウトライン", "outline", "リムライト", "rim light",
            "発光", "emission", "グロウ", "glow", "ハイライト", "反射",
            "reflection", "スペキュラ", "specular",
        ],
        ALL_FIELDS,
        &["影なし", "シャドウなし", "no shadow", "影を落とさない", "影が出ない", "アウトラインなし"],
        false,
    ),
    // ---------- 7 动画与动作 ----------
    rule(
        "animation.primary",
        "animation",
        None,
        0.9,
        &[
            "アニメーション", "animation", "アニメ", "モーション", "motion",
            "キーフレーム", ".anim", "animファイル", "アニメカーブ", "アニメーションデータ",
            "アニメーター", "animator", "コントローラー", "controller", "ステートマシン",
            "statemachine", "アニメーションパラメータ", "exmenu", "expression menu",
        ],
    ),
    rule(
        "animation.idle",
        "animation",
        Some("animation.idle"),
        1.1,
        &["待機", "idle", "待機モーション", "立ちモーション", "呼吸モーション", "待機アニメ", "待机"],
    ),
    rule(
        "animation.walk",
        "animation",
        Some("animation.walk"),
        1.1,
        &[
            "歩き", "歩行", "歩行モーション", "walk", "walking",
            "走る", "走行", "run", "ランニング", "walkアニメ", "行走",
        ],
    ),
    rule(
        "animation.dance",
        "animation",
        Some("animation.dance"),
        1.2,
        &["ダンス", "dance", "踊り", "踊ってみた", "振り付け", "ダンスモーション", "ダンスアニメ"],
    ),
    rule(
        "animation.expression",
        "animation",
        Some("animation.expression"),
        1.0,
        &[
            "表情", "expression", "シェイプキー", "blendshape", "まばたき", "瞬き",
            "口パク", "リップシンク", "アイトラッキング", "表情セット",
            "facial tracking", "facialtracking", "フェイストラッキング", "顔トラッキング",
        ],
    ),
    rule(
        "animation.gesture",
        "animation",
        Some("animation.gesture"),
        1.1,
        &["ジェスチャー", "gesture", "ハンドサイン", "hand sign", "フィンガー", "finger", "指アニメ"],
    ),
    rule(
        "animation.pose",
        "animation",
        Some("animation.pose"),
        1.1,
        &["ポーズ", "pose", "立ちポーズ", "座りポーズ", "静止ポーズ", "ポーズ集"],
    ),
    rule(
        "animation.set",
        "animation",
        Some("animation.set"),
        1.0,
        &["アニメーションセット", "モーションセット", "モーション集", "動作セット", "アニメセット", "animation set"],
    ),
    // ---------- 8 特效 ----------
    rule(
        "effects.primary",
        "effects",
        None,
        1.0,
        &[
            "エフェクト", "effect", "vfx", "パーティクル", "particle", "ギミック効果",
            "エフェクトプリセット", "effect preset", "エフェクト集", "パーティクルプリセット",
        ],
    ),
    rule(
        "effects.particle",
        "effects",
        Some("effects.particle"),
        1.1,
        &[
            "パーティクル", "particle", "エミッター", "emitter", "煙", "smoke",
            "炎", "火炎", "花びら", "petal", "雪", "snow", "星屑", "キラキラ", "きらきら", "kirakira",
        ],
    ),
    rule(
        "effects.light",
        "effects",
        Some("effects.light"),
        1.0,
        &["ライト", "light", "発光", "glow", "ネオン", "neon", "レーザー", "laser", "オーラ", "aura", "光の輪"],
    ),
    rule(
        "effects.magic",
        "effects",
        Some("effects.magic"),
        1.1,
        &[
            "魔法", "マジック", "magic", "魔法陣", "魔方陣", "呪文", "スペル",
            "spell", "魔法エフェクト", "マジックエフェクト", "魔法特效",
        ],
    ),
    rule_ext(
        "effects.outline",
        "effects",
        Some("effects.outline"),
        1.1,
        &["アウトライン", "outline", "描边", "描邊", "輪郭線", "縁取り", "アウトライン化"],
        ALL_FIELDS,
        &["アウトラインなし", "outlineなし", "no outline"],
        false,
    ),
    rule(
        "effects.screen",
        "effects",
        Some("effects.screen"),
        1.1,
        &[
            "画面エフェクト", "screen effect", "スクリーンエフェクト", "スクリーン効果",
            "画面効果", "ポストエフェクト", "フルスクリーンエフェクト", "屏幕特效",
        ],
    ),
    // ---------- 9 工具 ----------
    rule_ext(
        "tools.primary",
        "tools",
        None,
        0.9,
        &[
            "ツール", "tool", "エディタ拡張", "editor extension",
            "プラグイン", "plugin", "スクリプト", "script", "ユーティリティ", "utility",
        ],
        ALL_FIELDS,
        &["アセットストア"],
        false,
    ),
    rule(
        "tools.unity",
        "tools",
        Some("tools.unity"),
        1.0,
        &[
            "unity", "upm", "vpm", "editorwindow", "editorextension",
            "unity editor", "エディター拡張", "メニューに追加",
        ],
    ),
    rule(
        "tools.avatar",
        "tools",
        Some("tools.avatar"),
        1.0,
        &[
            "アバター編集", "blendshape", "シェイプキー", "shape key", "ボーン", "bone",
            "rig", "リギング", "ウェイトペイント", "weightpaint", "メッシュ編集", "mesh edit",
            "改変", "お着替え", "着せ替えツール", "modular avatar", "modularavatar",
            "modular-avatar", "ndmf", "vrcfury", "vrchat fury", "モジュラーアバター", "ma component",
        ],
    ),
    rule(
        "tools.installer",
        "tools",
        Some("tools.installer"),
        1.0,
        &[
            "アップロード", "upload", "vrcsdk", "vrchat sdk", "blueprint id",
            "ブループリント", "管理ツール", "アカウント管理", "インストーラー", "installer", "セットアップツール",
        ],
    ),
    rule(
        "tools.optimize",
        "tools",
        Some("tools.optimize"),
        1.1,
        &[
            "最適化", "最適化ツール", "optimize", "optimizer", "軽量化",
            "ポリゴン削減", "デシメート", "decimate", "メッシュ圧縮", "負荷軽減",
        ],
    ),
    rule(
        "tools.script",
        "tools",
        Some("tools.script"),
        1.0,
        &[
            "自動化", "automation", "automate", "ビルドスクリプト", "batch",
            "バッチ", "自動生成", "ジェネレータ", "generator", "スクリプト生成",
        ],
    ),
    // ---------- 10 饰品 ----------
    rule(
        "accessories.primary",
        "accessories",
        None,
        1.0,
        &[
            "アクセサリー", "accessory", "accessories", "アクセ", "装飾品", "小物",
            "ornament", "ジュエリー", "jewelry", "獣耳", "けもみみ", "ケモミミ",
            "猫耳", "ねこみみ", "犬耳", "うさみみ", "兎耳", "狐耳", "きつねみみ",
            "animal ears", "ホーン", "つの", "角",
        ],
    ),
    rule_ext(
        "accessories.hat",
        "accessories",
        Some("accessories.hat"),
        1.0,
        &[
            "ヘッドドレス", "headwear", "帽子", "hat", "キャップ", "cap", "ベレー",
            "beret", "ティアラ", "tiara", "クラウン", "crown", "花冠", "ミニハット", "ナース帽",
        ],
        ALL_FIELDS,
        &["キャップレス", "ハットトリック"],
        false,
    ),
    rule(
        "accessories.hair_ornament",
        "accessories",
        Some("accessories.hair_ornament"),
        1.1,
        &[
            "ヘアピン", "hairpin", "ヘアゴム", "シュシュ", "リボン", "ribbon",
            "カチューシャ", "headband", "ヘアクリップ", "髪飾り", "かんざし", "簪", "ヘアアクセ",
        ],
    ),
    rule(
        "accessories.earring",
        "accessories",
        Some("accessories.earring"),
        1.0,
        &["イヤリング", "earring", "ピアス", "pierce", "耳飾り", "イヤーカフ"],
    ),
    rule(
        "accessories.necklace",
        "accessories",
        Some("accessories.necklace"),
        1.0,
        &[
            "ネックレス", "necklace", "チョーカー", "choker", "ペンダント",
            "pendant", "首輪", "鈴付き首輪", "ネックカバー",
        ],
    ),
    rule_ext(
        "accessories.ring",
        "accessories",
        Some("accessories.ring"),
        1.0,
        &[
            "指輪", "リング", "指環", "戒指", "ブレスレット", "bracelet",
            "リストバンド", "wristband", "グローブ", "glove", "手袋", "ネイル", "nail", "爪", "マニキュア",
        ],
        ALL_FIELDS,
        &["指輪っか"],
        false,
    ),
    rule(
        "accessories.glasses",
        "accessories",
        Some("accessories.glasses"),
        1.1,
        &["メガネ", "めがね", "眼鏡", "glasses", "サングラス", "sunglasses", "ゴーグル", "goggles", "アイウェア", "eyewear"],
    ),
    rule_ext(
        "accessories.tail",
        "accessories",
        Some("accessories.tail"),
        1.1,
        &["しっぽ", "尻尾", "テイル", "tail", "尾っぽ"],
        ALL_FIELDS,
        &["テイルズ", "ディテール"],
        false,
    ),
    rule(
        "accessories.wings",
        "accessories",
        Some("accessories.wings"),
        1.1,
        &["翼", "つばさ", "ウイング", "wing", "羽根", "フェザーウィング"],
    ),
    // ---------- 11 音频 ----------
    rule_ext(
        "audio.primary",
        "audio",
        None,
        1.0,
        &["音声", "ボイス", "voice", "サウンド", "sound", "音楽", "music", "効果音", "オーディオ", "audio"],
        ALL_FIELDS,
        &["サウンドトラックのみ"],
        false,
    ),
    rule(
        "audio.bgm",
        "audio",
        Some("audio.bgm"),
        1.2,
        &["音楽", "music", "bgm", "楽曲", "ソング", "song", "インスト曲", "背景音楽", "作業用bgm"],
    ),
    rule(
        "audio.ambient",
        "audio",
        Some("audio.ambient"),
        1.2,
        &["環境音", "ambient", "ambience", "アンビエント", "環境音楽", "自然音", "波の音", "雨音", "鳥の声", "焚き火"],
    ),
    rule(
        "audio.sfx",
        "audio",
        Some("audio.sfx"),
        1.2,
        &[
            "効果音", "se素材", "sfx", "effect sound", "サウンドエフェクト",
            "システム音", "撫で音素材", "なで音素材", "抚摸音效素材", "摸头音频素材", "headpat sfx",
        ],
    ),
    rule(
        "audio.voice",
        "audio",
        Some("audio.voice"),
        1.2,
        &["ボイス", "voice", "音声素材", "セリフ", "台詞", "ボイス素材", "しゃべり", "喋り"],
    ),
    // ---------- 12 场景 ----------
    rule_ext(
        "worlds.primary",
        "worlds",
        None,
        0.9,
        &[
            "ワールド", "world", "シーン", "scene", "環境", "environment",
            "背景", "地形", "terrain", "植栽", "建物", "building", "街並み", "背景セット",
        ],
        &[EvidenceField::Title, EvidenceField::Tag, EvidenceField::Filename],
        &[],
        false,
    ),
    rule(
        "worlds.indoor",
        "worlds",
        Some("worlds.indoor"),
        1.1,
        &["室内", "indoor", "部屋", "room", "部屋セット", "インテリア", "室内用", "家の中", "室内モデル"],
    ),
    rule(
        "worlds.outdoor",
        "worlds",
        Some("worlds.outdoor"),
        1.1,
        &[
            "室外", "outdoor", "屋外", "屋外セット", "公園", "自然環境",
            "ビーチ", "砂浜", "森林", "山岳", "街並み", "屋外モデル",
        ],
    ),
    rule(
        "worlds.skybox",
        "worlds",
        Some("worlds.skybox"),
        1.2,
        &["スカイボックス", "skybox", "空のテクスチャ", "スカイ", "夕焼け", "星空", "hdri", "パノラマ", "空mod"],
    ),
    rule(
        "worlds.world",
        "worlds",
        Some("worlds.world"),
        1.2,
        &[
            "vrchat world", "vrchatワールド", "ワールドデータ", "アップロード用ワールド",
            "worldsファイル", "unity scene", ".unity", "シーンファイル", "ステージ",
            "stage", "ステージセット", "世界场景", "世界場景",
        ],
    ),
    rule(
        "worlds.prop",
        "worlds",
        Some("worlds.prop"),
        1.0,
        &["场景道具", "場景道具", "ステージ小物", "セット小物", "背景小物", "シーン小物", "部屋の小物"],
    ),
    // ---------- 13 UI ----------
    rule(
        "ui.primary",
        "ui",
        None,
        0.8,
        &["ui", "ユーザーインターフェース", "インターフェース", "ui素材", "uiセット"],
    ),
    rule(
        "ui.interactive",
        "ui",
        Some("ui.interactive"),
        1.1,
        &[
            "uiコンポーネント", "ui component", "ウィジェット", "widget", "ボタン素材",
            "パネル素材", "スライダー", "交互界面", "インタラクティブui", "操作パネル",
        ],
    ),
    rule(
        "ui.icon",
        "ui",
        Some("ui.icon"),
        1.0,
        &["アイコン", "icon", "サムネイル素材", "プレビュー画像", "ロゴ", "logo", "アイコンセット"],
    ),
    rule(
        "ui.hud",
        "ui",
        Some("ui.hud"),
        1.2,
        &["hud", "オーバーレイ", "常時表示ui", "ヘッドマウント表示"],
    ),
    rule(
        "ui.menu",
        "ui",
        Some("ui.menu"),
        1.0,
        &["メニュー", "menu", "エクスプレッションメニュー", "expression menu", "選択メニュー"],
    ),
    // ---------- 14 其他 ----------
    rule_ext(
        "other.primary",
        "other",
        None,
        0.7,
        &["その他", "other素材", "misc", "雑多", "詰め合わせ"],
        &[EvidenceField::Title, EvidenceField::Tag, EvidenceField::Filename, EvidenceField::Description],
        &[],
        false,
    ),
    rule(
        "other.unclassed",
        "other",
        Some("other.unclassed"),
        1.0,
        &["暂未归类", "暫未歸類", "未分类", "未分類", "分類なし", "分类待定", "分類未定"],
    ),
    rule(
        "other.pending",
        "other",
        Some("other.pending"),
        1.0,
        &["待整理", "未整理", "要整理", "分類待ち", "保留中", "あとで整理", "分类待办"],
    ),
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryApplyOutcome {
    pub item_id: i64,
    pub category_id: Option<String>,
    pub sub_category_id: Option<String>,
    pub confidence: f64,
    pub level: String, // "auto" | "suggest" | "none"
    pub applied: bool,
    pub suggested: bool,
    pub cleared: bool,
    pub protected: bool,
    pub reason: String,
}

#[derive(Debug, Default)]
struct CategoryEvidenceInput {
    title: Option<String>,
    title_ja: Option<String>,
    description: Option<String>,
    notes: Option<String>,
    tags: Vec<String>,
    shop_name: Option<String>,
    booth_category_parent: Option<String>,
    booth_category_name: Option<String>,
    file_names: Vec<String>,
    archive_paths: Vec<String>,
    unitypackage_paths: Vec<String>,
}

#[derive(Debug, Clone)]
struct CategoryEvidenceHit {
    field: EvidenceField,
    rule_id: &'static str,
    matched: String,
    keyword: &'static str,
    gain: f64,
    category_id: &'static str,
    sub_category_id: Option<&'static str>,
}

#[derive(Debug, Clone)]
struct CategoryRecommendation {
    category_id: Option<String>,
    sub_category_id: Option<String>,
    confidence: f64,
    level: &'static str,
    evidence: Vec<CategoryEvidenceHit>,
    reason: String,
}

struct Doc {
    field: EvidenceField,
    text: String,
}

/// NFKC-like fullwidth ASCII/space folding + lowercase (matches `classify.ts::fold` for ASCII/CJK).
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let c = match ch {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32((ch as u32) - 0xFEE0).unwrap_or(ch),
            '\u{3000}' => ' ',
            other => other,
        };
        for lc in c.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn is_ascii_kw(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_' | b' '))
}

fn is_ascii_alnum_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// Returns `(byte_start, byte_len)` of a match in `text`.
/// ASCII keywords require `a-z0-9` word boundaries; CJK keywords use substring match.
fn contains_keyword(text: &str, kw: &str) -> Option<(usize, usize)> {
    if kw.is_empty() {
        return None;
    }
    if is_ascii_kw(kw) {
        let needle = kw.trim();
        if needle.is_empty() {
            return None;
        }
        let mut from = 0usize;
        while from <= text.len() {
            let rel = text[from..].find(needle)?;
            let idx = from + rel;
            let end = idx + needle.len();
            let before = text[..idx].chars().next_back();
            let after = text[end..].chars().next();
            let boundary_before = before.map_or(true, |c| !is_ascii_alnum_char(c));
            let boundary_after = after.map_or(true, |c| !is_ascii_alnum_char(c));
            if boundary_before && boundary_after {
                return Some((idx, needle.len()));
            }
            // Advance by one UTF-8 character.
            let step = text[idx..].chars().next().map_or(1, |c| c.len_utf8());
            from = idx + step;
        }
        None
    } else {
        text.find(kw).map(|idx| (idx, kw.len()))
    }
}

/// UTF-8 safe ±6 char negation window check.
fn is_negated(text: &str, byte_start: usize, byte_len: usize, negations: &[&str]) -> bool {
    if negations.is_empty() {
        return false;
    }
    let byte_end = byte_start + byte_len;
    let char_start = text[..byte_start].chars().count();
    let hit_chars = text[byte_start..byte_end].chars().count();
    let total_chars = char_start + hit_chars + text[byte_end..].chars().count();
    let win_from = char_start.saturating_sub(6);
    let win_to = (char_start + hit_chars + 6).min(total_chars);
    let window: String = text
        .chars()
        .skip(win_from)
        .take(win_to - win_from)
        .collect();
    negations.iter().any(|n| window.contains(&fold(n)))
}

fn specificity(folded_kw: &str) -> f64 {
    if is_ascii_kw(folded_kw) {
        1.0
    } else if folded_kw.chars().count() >= 3 {
        1.15
    } else {
        0.85
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn evidence_documents(input: &CategoryEvidenceInput) -> Vec<Doc> {
    let mut docs = Vec::new();
    let mut push = |field: EvidenceField, raw: &str| {
        let t = fold(raw).trim().to_string();
        if !t.is_empty() {
            docs.push(Doc { field, text: t });
        }
    };
    let title_joined = [input.title.as_deref(), input.title_ja.as_deref()]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    push(EvidenceField::Title, &title_joined);
    if let Some(ref d) = input.description {
        push(EvidenceField::Description, d);
    }
    if let Some(ref n) = input.notes {
        push(EvidenceField::Notes, n);
    }
    if let Some(ref s) = input.shop_name {
        push(EvidenceField::Shop, s);
    }
    let bc_joined = [
        input.booth_category_parent.as_deref(),
        input.booth_category_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    push(EvidenceField::BoothCategory, &bc_joined);
    for t in &input.tags {
        push(EvidenceField::Tag, t);
    }
    for f in &input.file_names {
        push(EvidenceField::Filename, f);
    }
    for p in &input.archive_paths {
        push(EvidenceField::ArchivePath, p);
    }
    for p in &input.unitypackage_paths {
        push(EvidenceField::UnitypackagePath, p);
    }
    docs
}

fn original_avatar_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:\bvrm\b|アバター|\bavatar\b)").unwrap())
}

fn recommend_category(
    input: &CategoryEvidenceInput,
    auto_threshold: f64,
    suggest_threshold: f64,
    defs: &[CatDef],
) -> CategoryRecommendation {
    let enabled_ids: HashSet<&str> = defs
        .iter()
        .filter(|d| d.enabled)
        .map(|d| d.id.as_str())
        .collect();
    let def_name = |id: &str| -> String {
        defs.iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| id.to_string())
    };

    let docs = evidence_documents(input);
    let mut hits: Vec<CategoryEvidenceHit> = Vec::new();
    let mut purposes: HashMap<&'static str, f64> = HashMap::new();

    for rule in CATEGORY_RULES {
        if !enabled_ids.contains(rule.category_id) {
            continue;
        }
        if let Some(sub_id) = rule.sub_category_id {
            if !enabled_ids.contains(sub_id) {
                continue;
            }
        }
        for doc in &docs {
            if !rule.fields.contains(&doc.field) {
                continue;
            }
            let mut matched: Vec<(&'static str, String, f64)> = Vec::new();
            for &kw in rule.keywords {
                let folded = fold(kw);
                let Some((idx, len)) = contains_keyword(&doc.text, &folded) else {
                    continue;
                };
                if rule.id == "models.avatar.original"
                    && folded == "オリジナル3dモデル"
                    && !docs.iter().any(|entry| {
                        matches!(
                            entry.field,
                            EvidenceField::Title
                                | EvidenceField::Tag
                                | EvidenceField::BoothCategory
                        ) && original_avatar_re().is_match(&entry.text)
                    })
                {
                    continue;
                }
                if is_negated(&doc.text, idx, len, rule.negations) {
                    continue;
                }
                let gain = rule.weight * doc.field.weight() * specificity(&folded);
                matched.push((kw, folded, gain));
            }
            // Longest keyword first so substrings covered by a longer match are dropped.
            matched.sort_by(|a, b| b.1.chars().count().cmp(&a.1.chars().count()));
            let mut kept: Vec<(&'static str, String, f64)> = Vec::new();
            for m in matched {
                if kept.iter().any(|k| k.1.contains(&m.1)) {
                    continue;
                }
                kept.push(m);
            }
            for (kw, folded, gain) in kept {
                if rule.purpose
                    && (doc.field == EvidenceField::Title
                        || (rule.id == "clothing.suit.complete_outfit"
                            && doc.field == EvidenceField::Tag))
                {
                    let key = rule.sub_category_id.unwrap_or(rule.category_id);
                    let pgain = gain * if doc.field == EvidenceField::Title { 1.0 } else { 0.65 };
                    let entry = purposes.entry(key).or_insert(0.0);
                    if pgain > *entry {
                        *entry = pgain;
                    }
                }
                hits.push(CategoryEvidenceHit {
                    field: doc.field,
                    rule_id: rule.id,
                    matched: folded,
                    keyword: kw,
                    gain: round3(gain),
                    category_id: rule.category_id,
                    sub_category_id: rule.sub_category_id,
                });
            }
        }
    }

    hits.sort_by(|a, b| b.gain.partial_cmp(&a.gain).unwrap_or(std::cmp::Ordering::Equal));
    let mut seen: HashSet<String> = HashSet::new();
    let mut strong_buckets: HashMap<&'static str, f64> = HashMap::new();
    let mut path_buckets: HashMap<&'static str, f64> = HashMap::new();
    let mut deduped: Vec<CategoryEvidenceHit> = Vec::new();

    for h in hits {
        let key = format!("{}|{}|{}", h.category_id, h.field.as_str(), h.matched);
        if !seen.insert(key) {
            continue;
        }
        let bucket_key = h.sub_category_id.unwrap_or(h.category_id);
        let target = if h.field.is_path() {
            &mut path_buckets
        } else {
            &mut strong_buckets
        };
        *target.entry(bucket_key).or_insert(0.0) += h.gain;
        deduped.push(h);
    }

    let strong_of = |key: &str| strong_buckets.get(key).copied().unwrap_or(0.0);
    let path_of = |key: &str| path_buckets.get(key).copied().unwrap_or(0.0);
    let bucket_score = |key: &str| strong_of(key) + path_of(key).min(PATH_GAIN_CAP);

    struct Ranked {
        category_id: String,
        sub_category_id: Option<String>,
        score: f64,
        strong_score: f64,
        purpose: f64,
    }

    let mut ranked: Vec<Ranked> = Vec::new();
    for top in defs.iter().filter(|d| d.enabled && d.parent_id.is_none()) {
        let top_purpose = purposes.get(top.id.as_str()).copied().unwrap_or(0.0);
        let min_sub_score = if purposes.contains_key(top.id.as_str()) {
            0.8
        } else {
            f64::MIN_POSITIVE
        };
        let mut sub_scores: Vec<(&str, f64, f64)> = defs
            .iter()
            .filter(|d| d.enabled && d.parent_id.as_deref() == Some(top.id.as_str()))
            .map(|sub| {
                (
                    sub.id.as_str(),
                    bucket_score(&sub.id),
                    purposes.get(sub.id.as_str()).copied().unwrap_or(0.0),
                )
            })
            .filter(|(_, score, _)| *score >= min_sub_score)
            .collect();
        sub_scores.sort_by(|a, b| {
            b.2.partial_cmp(&a.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
        });
        let best_sub = sub_scores.first().copied();
        let strong_total = strong_of(&top.id) + best_sub.map_or(0.0, |(id, _, _)| strong_of(id));
        let path_total = path_of(&top.id) + best_sub.map_or(0.0, |(id, _, _)| path_of(id));
        let score = strong_total + path_total.min(PATH_GAIN_CAP);
        if score > 0.0 {
            ranked.push(Ranked {
                category_id: top.id.clone(),
                sub_category_id: best_sub.map(|(id, _, _)| id.to_string()),
                score: round3(score),
                strong_score: round3(strong_total),
                purpose: top_purpose.max(best_sub.map_or(0.0, |(_, _, p)| p)),
            });
        }
    }
    ranked.sort_by(|a, b| {
        b.purpose
            .partial_cmp(&a.purpose)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
    });

    if ranked.is_empty() {
        return CategoryRecommendation {
            category_id: None,
            sub_category_id: None,
            confidence: 0.0,
            level: "none",
            evidence: Vec::new(),
            reason: "没有任何分类证据，保持未分类".to_string(),
        };
    }

    let best = &ranked[0];
    let runner_up_score = ranked.get(1).map_or(0.0, |r| r.score);
    let runner_up_strong = ranked.get(1).map_or(0.0, |r| r.strong_score);
    let use_strong = best.strong_score > 0.0 || runner_up_strong > 0.0;
    let cmp_top = if best.purpose > 0.0 {
        best.purpose
    } else if use_strong {
        best.strong_score
    } else {
        best.score
    };
    let cmp_second = if best.purpose > 0.0 {
        ranked.get(1).map_or(0.0, |r| r.purpose)
    } else if use_strong {
        runner_up_strong
    } else {
        runner_up_score
    };
    let ambiguous = cmp_second > 0.0 && (cmp_top - cmp_second) < AMBIGUITY_MARGIN * cmp_top;
    let mut confidence = (best.score / CONFIDENCE_SATURATION).min(1.0);
    if ambiguous {
        confidence *= AMBIGUITY_PENALTY;
    }
    confidence = round3(confidence);

    let level = if confidence >= auto_threshold {
        "auto"
    } else if confidence >= suggest_threshold {
        "suggest"
    } else {
        "none"
    };

    let shown: Vec<CategoryEvidenceHit> = deduped
        .into_iter()
        .filter(|h| {
            h.category_id == best.category_id
                && match h.sub_category_id {
                    None => true,
                    Some(sid) => best.sub_category_id.as_deref() == Some(sid),
                }
        })
        .take(MAX_EVIDENCE)
        .collect();
    let parts: Vec<String> = shown
        .iter()
        .take(4)
        .map(|h| format!("{}含「{}」+{:.2}", h.field.label(), h.keyword, h.gain))
        .collect();
    let best_path = match best.sub_category_id.as_deref() {
        Some(sid) => format!("{} › {}", def_name(&best.category_id), def_name(sid)),
        None => def_name(&best.category_id),
    };
    let amb_note = if ambiguous {
        "，与第二分类接近已降权"
    } else {
        ""
    };
    let reason = format!(
        "{} → {}（得分 {:.2}，置信度 {:.2}{}）",
        parts.join("；"),
        best_path,
        best.score,
        confidence,
        amb_note
    );

    CategoryRecommendation {
        category_id: Some(best.category_id.clone()),
        sub_category_id: best.sub_category_id.clone(),
        confidence,
        level,
        evidence: shown,
        reason,
    }
}

fn evidence_to_json(evidence: &[CategoryEvidenceHit]) -> String {
    let arr: Vec<Value> = evidence
        .iter()
        .map(|e| {
            json!({
                "field": e.field.as_str(),
                "rule": e.rule_id,
                "matched": e.matched,
                "gain": e.gain,
                "cat": e.category_id,
                "sub": e.sub_category_id,
            })
        })
        .collect();
    serde_json::to_string(&arr).unwrap_or_else(|_| "[]".to_string())
}

fn read_thresholds(conn: &Connection) -> (f64, f64) {
    let auto = get_setting(conn, "category_auto_threshold")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
        .unwrap_or(0.6);
    let suggest = get_setting(conn, "category_suggest_threshold")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
        .unwrap_or(0.35);
    (auto, suggest)
}

fn load_item_tags(conn: &Connection, item_id: i64) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT t.name FROM tags t JOIN item_tags it ON it.tag_id = t.id WHERE it.item_id = ?1 ORDER BY t.id",
    ) else {
        return Vec::new();
    };
    stmt.query_map([item_id], |r| r.get::<_, String>(0))
        .ok()
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

fn load_item_assets_and_paths(
    conn: &Connection,
    item_id: i64,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut asset_ids: Vec<i64> = Vec::new();
    let mut file_names: Vec<String> = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT id, path FROM assets WHERE item_id = ?1 ORDER BY id")
    {
        if let Ok(rows) = stmt.query_map([item_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            for (aid, path) in rows.flatten() {
                asset_ids.push(aid);
                let base = path
                    .replace('\\', "/")
                    .rsplit('/')
                    .next()
                    .unwrap_or(&path)
                    .to_string();
                if !base.is_empty() {
                    file_names.push(base);
                }
            }
        }
    }
    if asset_ids.is_empty() {
        return (file_names, Vec::new(), Vec::new());
    }
    let placeholders = (0..asset_ids.len())
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");

    let archive_sql = format!(
        "SELECT entry_path FROM archive_entries WHERE asset_id IN ({placeholders}) ORDER BY id LIMIT 400"
    );
    let archive_paths: Vec<String> = conn
        .prepare(&archive_sql)
        .ok()
        .and_then(|mut s| {
            s.query_map(rusqlite::params_from_iter(asset_ids.iter()), |r| {
                r.get::<_, String>(0)
            })
            .ok()
            .map(|it| it.filter_map(|r| r.ok()).collect())
        })
        .unwrap_or_default();

    let upkg_sql = format!(
        "SELECT asset_path FROM unitypackage_assets WHERE asset_id IN ({placeholders}) ORDER BY id LIMIT 400"
    );
    let upkg_paths: Vec<String> = conn
        .prepare(&upkg_sql)
        .ok()
        .and_then(|mut s| {
            s.query_map(rusqlite::params_from_iter(asset_ids.iter()), |r| {
                r.get::<_, String>(0)
            })
            .ok()
            .map(|it| it.filter_map(|r| r.ok()).collect())
        })
        .unwrap_or_default();

    (file_names, archive_paths, upkg_paths)
}

/// Collect evidence from DB (`items`, `item_tags`/`tags`, `assets`, `archive_entries`,
/// `unitypackage_assets`), score against enabled categories in DB, and apply/suggest
/// while strictly protecting `cat_source IN ('manual', 'confirmed')`.
pub fn apply_category_evidence(
    conn: &Connection,
    item_id: i64,
    allow_auto_apply: bool,
) -> Result<CategoryApplyOutcome, AppError> {
    #[allow(clippy::type_complexity)]
    let row: Option<(
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = conn
        .query_row(
            "SELECT title, title_ja, description, notes, shop_name, category_parent, category_name, \
             cat_id, cat_sub_id, cat_source, cat_suggest_id \
             FROM items WHERE id = ?1",
            [item_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ))
            },
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let Some((
        title,
        title_ja,
        description,
        notes,
        shop_name,
        category_parent,
        category_name,
        cur_cat_id,
        cur_cat_sub_id,
        cur_cat_source,
        cur_suggest_id,
    )) = row
    else {
        return Err(AppError::not_found(format!("条目不存在: {item_id}")));
    };

    let tags = load_item_tags(conn, item_id);
    let (file_names, archive_paths, unitypackage_paths) = load_item_assets_and_paths(conn, item_id);
    let input = CategoryEvidenceInput {
        title: Some(title),
        title_ja,
        description,
        notes,
        tags,
        shop_name,
        booth_category_parent: category_parent,
        booth_category_name: category_name,
        file_names,
        archive_paths,
        unitypackage_paths,
    };

    let (auto_threshold, suggest_threshold) = read_thresholds(conn);
    let defs = category_defs(conn);
    let rec = recommend_category(&input, auto_threshold, suggest_threshold, &defs);

    let user_decided = matches!(cur_cat_source.as_deref(), Some("manual") | Some("confirmed"));
    let same_as_current =
        cur_cat_id == rec.category_id && cur_cat_sub_id == rec.sub_category_id;
    let had_suggestion = cur_suggest_id.is_some();

    let mut applied = false;
    let mut suggested = false;
    let mut cleared = false;
    let mut protected = false;
    let evidence_json = evidence_to_json(&rec.evidence);
    let now = now_iso();

    let clear_suggest = |conn: &Connection| -> Result<(), AppError> {
        conn.execute(
            "UPDATE items SET cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, \
             cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL WHERE id=?1",
            [item_id],
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
        Ok(())
    };

    let write_suggest = |conn: &Connection| -> Result<(), AppError> {
        conn.execute(
            "UPDATE items SET cat_suggest_id=?1, cat_suggest_sub_id=?2, cat_suggest_confidence=?3, \
             cat_suggest_reason=?4, cat_suggest_evidence=?5, cat_suggest_at=?6 WHERE id=?7",
            params![
                rec.category_id,
                rec.sub_category_id,
                rec.confidence,
                rec.reason,
                evidence_json,
                now,
                item_id,
            ],
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
        Ok(())
    };

    if rec.category_id.is_none() {
        if had_suggestion {
            clear_suggest(conn)?;
            cleared = true;
        }
    } else if rec.level == "auto" && allow_auto_apply {
        if !user_decided {
            conn.execute(
                "UPDATE items SET cat_id=?1, cat_sub_id=?2, cat_source='auto', cat_confidence=?3, \
                 cat_reason=?4, cat_evidence=?5, cat_assigned_at=?6, \
                 cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, \
                 cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL \
                 WHERE id=?7",
                params![
                    rec.category_id,
                    rec.sub_category_id,
                    rec.confidence,
                    rec.reason,
                    evidence_json,
                    now,
                    item_id,
                ],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
            applied = true;
        } else {
            protected = true;
            if same_as_current {
                if had_suggestion {
                    clear_suggest(conn)?;
                    cleared = true;
                }
            } else {
                write_suggest(conn)?;
                suggested = true;
            }
        }
    } else if same_as_current {
        if user_decided {
            protected = true;
        }
        if had_suggestion {
            clear_suggest(conn)?;
            cleared = true;
        }
    } else {
        write_suggest(conn)?;
        suggested = true;
        protected = user_decided;
    }

    Ok(CategoryApplyOutcome {
        item_id,
        category_id: rec.category_id,
        sub_category_id: rec.sub_category_id,
        confidence: rec.confidence,
        level: rec.level.to_string(),
        applied,
        suggested,
        cleared,
        protected,
        reason: rec.reason,
    })
}

// ============================================================================
// 6-Source Alias-Aware Avatar Matcher
// ============================================================================

const W_UNITY_EXACT: f64 = 0.90;
const W_UNITY_CONTAINS: f64 = 0.75;
const W_BOOTH_TAG: f64 = 0.85;
const W_ARCHIVE_EXACT: f64 = 0.80;
const W_ARCHIVE_CONTAINS: f64 = 0.60;
const W_TITLE: f64 = 0.75;
const W_FILENAME_EXACT: f64 = 0.70;
const W_FILENAME_CONTAINS: f64 = 0.60;
const W_DESCRIPTION: f64 = 0.50;
const W_DESCRIPTION_SUPPORT: f64 = 0.60;
const W_DECLARED_COUNT: f64 = 0.25;

const MIN_LATIN_ALIAS: usize = 3;
const MIN_CJK_ALIAS: usize = 2;

const POST_MARKERS: &[&str] = &[
    "対応", "専用", "向け", "モデル", "ちゃん", "さん", "くん", "용", "用", "版",
];
const POST_PARTICLES: &str = "はがをにのともでへやかねよ";

struct AliasDef {
    raw: String,
    norm: String,
    search: String,
    latin: bool,
}

struct AvatarDef {
    id: i64,
    name: String,
    aliases: Vec<AliasDef>,
}

struct TextHit {
    id: i64,
    name: String,
    alias: String,
    exact: bool,
}

struct HitAcc {
    id: i64,
    name: String,
    weights: HashMap<&'static str, f64>,
    evidence: Vec<String>,
}

fn is_file_source(src: &str) -> bool {
    matches!(src, "archive_path" | "unitypackage_path" | "filename")
}

fn is_latin_only(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{30FF}' | '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}'
    )
}

fn build_avatar_defs(conn: &Connection) -> Vec<AvatarDef> {
    let mut avatars: Vec<(i64, String)> = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT id, name FROM avatars ORDER BY id") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            avatars = rows.flatten().collect();
        }
    }
    let mut alias_map: HashMap<i64, Vec<String>> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT avatar_id, alias FROM avatar_aliases ORDER BY id") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            for (aid, alias) in rows.flatten() {
                alias_map.entry(aid).or_default().push(alias);
            }
        }
    }

    let mut defs = Vec::with_capacity(avatars.len());
    for (id, name) in avatars {
        if name.trim().is_empty() {
            continue;
        }
        let mut raws = vec![name.clone()];
        if let Some(extra) = alias_map.remove(&id) {
            raws.extend(extra);
        }
        let mut aliases = Vec::new();
        let mut seen = HashSet::new();
        for raw in raws {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = norm_key(trimmed);
            if key.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let latin = is_latin_only(&key);
            let char_len = key.chars().count();
            if (latin && char_len < MIN_LATIN_ALIAS) || (!latin && char_len < MIN_CJK_ALIAS) {
                continue;
            }
            let search = fold(trimmed);
            aliases.push(AliasDef {
                raw: trimmed.to_string(),
                norm: key,
                search,
                latin,
            });
        }
        defs.push(AvatarDef { id, name, aliases });
    }
    defs
}

fn latin_boundary_ok(hay: &str, byte_start: usize, byte_len: usize) -> bool {
    let before = hay[..byte_start].chars().next_back();
    if before.map_or(false, |c| c.is_alphanumeric()) {
        return false;
    }
    let rest = &hay[byte_start + byte_len..];
    let Some(after) = rest.chars().next() else {
        return true;
    };
    if !after.is_alphanumeric() {
        return true;
    }
    if is_cjk_char(after) {
        if POST_MARKERS.iter().any(|m| rest.starts_with(m)) {
            return true;
        }
        if POST_PARTICLES.contains(after) {
            return true;
        }
    }
    false
}

fn match_avatars_in_text(text: &str, defs: &[AvatarDef]) -> Vec<TextHit> {
    if text.is_empty() {
        return Vec::new();
    }
    let hay_lower = fold(text);
    let text_norm = norm_key(text);
    let mut out = Vec::new();

    for d in defs {
        let mut hit: Option<TextHit> = None;
        for a in &d.aliases {
            if a.search.is_empty() {
                continue;
            }
            let mut found = false;
            let mut from = 0usize;
            while from <= hay_lower.len() {
                let Some(rel) = hay_lower[from..].find(&a.search) else {
                    break;
                };
                let idx = from + rel;
                if !a.latin || latin_boundary_ok(&hay_lower, idx, a.search.len()) {
                    found = true;
                    break;
                }
                let step = hay_lower[idx..].chars().next().map_or(1, |c| c.len_utf8());
                from = idx + step;
            }
            if !found && !a.latin && !a.norm.is_empty() && text_norm.contains(&a.norm) {
                found = true;
            }
            if found {
                hit = Some(TextHit {
                    id: d.id,
                    name: d.name.clone(),
                    alias: a.raw.clone(),
                    exact: a.norm == text_norm,
                });
                break;
            }
        }
        if let Some(h) = hit {
            out.push(h);
        }
    }
    out
}

fn tag_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s\u{3000}]*(?:対応|専用|用|向け|용)\s*$").unwrap())
}

fn support_words_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(対応|専用|サポート|対応済|使用でき|使え)").unwrap())
}

fn planned_marker_res() -> &'static [Regex] {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        vec![
            Regex::new(r"▼[\s]*今後[\s]*対応[\s]*予定[\s]*▼?").unwrap(),
            Regex::new(r"今後[\s]*対応[\s]*予定").unwrap(),
            Regex::new(r"対応[\s]*予定[\s]*▼").unwrap(),
            Regex::new(r"今後[\s]*追加[\s]*予定").unwrap(),
            Regex::new(r"近日[\s]*対応[\s]*予定").unwrap(),
        ]
    })
}

fn header_break_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[※▼■●◆◇#*\-=【]").unwrap())
}

fn extract_non_planned_description(description: &str) -> String {
    if description.is_empty() {
        return String::new();
    }
    let markers = planned_marker_res();
    let header_re = header_break_re();
    let mut rest: Vec<&str> = Vec::new();
    let mut in_planned = false;

    for line in description.lines() {
        let has_marker = markers.iter().any(|re| re.is_match(line));
        if has_marker {
            in_planned = true;
            continue;
        }
        let trimmed = line.trim();
        if in_planned && (trimmed.is_empty() || header_re.is_match(trimmed)) {
            in_planned = false;
        }
        if !in_planned {
            rest.push(line);
        }
    }
    rest.join("\n")
}

fn strip_ext(seg: &str) -> &str {
    if let Some((stem, ext)) = seg.rsplit_once('.') {
        if !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 8
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return stem;
        }
    }
    seg
}

fn base_stem(path: &str) -> String {
    let base = path
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .to_string();
    strip_ext(&base).to_string()
}

fn parse_declared_count(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    static PATS: OnceLock<Vec<Regex>> = OnceLock::new();
    let pats = PATS.get_or_init(|| {
        vec![
            Regex::new(r"(?i)[【\[(（]\s*(\d{1,3})\s*(?:アバター|avatars?)\s*(?:対応|用|分)?\s*[】\])）]").unwrap(),
            Regex::new(r"(\d{1,3})\s*アバター\s*(?:対応|用)").unwrap(),
            Regex::new(r"[【\[(（]\s*(\d{1,3})\s*体\s*(?:対応|セット|分)?\s*[】\])）]").unwrap(),
            Regex::new(r"(\d{1,3})\s*体\s*対応").unwrap(),
            Regex::new(r"(?i)(\d{1,3})\s*avatars?\b").unwrap(),
            Regex::new(r"(\d{1,3})\s*体\s*(?:セット|分)").unwrap(),
        ]
    });

    let mut best: Option<(i64, usize, usize)> = None;
    for (p, re) in pats.iter().enumerate() {
        let Some(m) = re.captures(text) else {
            continue;
        };
        let Some(whole) = m.get(0) else { continue };
        let Some(num_m) = m.get(1) else { continue };
        let Ok(n) = num_m.as_str().parse::<i64>() else {
            continue;
        };
        if !(1..=999).contains(&n) {
            continue;
        }
        let at = whole.start();
        let replace = match best {
            None => true,
            Some((_, best_at, best_p)) => at < best_at || (at == best_at && p < best_p),
        };
        if replace {
            best = Some((n, at, p));
        }
    }
    best.map(|(n, _, _)| n)
}

fn confidence_of(weights: impl IntoIterator<Item = f64>) -> f64 {
    let mut miss = 1.0;
    for w in weights {
        miss *= 1.0 - w;
    }
    round3((1.0 - miss).clamp(0.0, 1.0))
}

fn add_evidence(
    acc: &mut HashMap<i64, HitAcc>,
    id: i64,
    name: &str,
    source: &'static str,
    weight: f64,
    ev: String,
) {
    let entry = acc.entry(id).or_insert_with(|| HitAcc {
        id,
        name: name.to_string(),
        weights: HashMap::new(),
        evidence: Vec::new(),
    });
    let prev = entry.weights.get(source).copied().unwrap_or(0.0);
    if weight > prev {
        entry.weights.insert(source, weight);
    }
    if !entry.evidence.contains(&ev) {
        entry.evidence.push(ev);
    }
}

fn run_path_pass(
    paths: &[String],
    defs: &[AvatarDef],
    source: &'static str,
    exact_w: f64,
    contains_w: f64,
    acc: &mut HashMap<i64, HitAcc>,
) {
    for p in paths {
        if p.is_empty() {
            continue;
        }
        let norm_path = p.replace('\\', "/");
        let segs: Vec<&str> = norm_path.split('/').filter(|s| !s.is_empty()).collect();
        let mut exact: Vec<(i64, &str)> = Vec::new();
        let mut exact_seen = HashSet::new();
        for seg in &segs {
            let n = norm_key(seg);
            if n.is_empty() {
                continue;
            }
            for d in defs {
                if d.aliases.iter().any(|a| a.norm == n) && exact_seen.insert(d.id) {
                    exact.push((d.id, d.name.as_str()));
                }
            }
        }
        if !exact.is_empty() {
            for (id, name) in exact {
                add_evidence(acc, id, name, source, exact_w, format!(r#"{source}: "{p}""#));
            }
            continue;
        }
        let mut hit_seen = HashSet::new();
        for seg in &segs {
            let stem = strip_ext(seg);
            if stem.is_empty() {
                continue;
            }
            for h in match_avatars_in_text(stem, defs) {
                if hit_seen.insert(h.id) {
                    add_evidence(
                        acc,
                        h.id,
                        &h.name,
                        source,
                        contains_w,
                        format!(r#"{source}: "{p}""#),
                    );
                }
            }
        }
    }
}

/// 6-source alias-aware avatar matcher reading evidence from DB and updating `item_avatars`
/// (`source = 'auto'`). Existing non-auto (`manual`/`confirmed`) rows are strictly preserved.
pub fn match_item_avatars_db(conn: &Connection, item_id: i64) -> Result<Value, AppError> {
    let row: Option<(String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT title, title_ja, description FROM items WHERE id = ?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let Some((title, title_ja, description_opt)) = row else {
        return Err(AppError::not_found(format!("条目不存在: {item_id}")));
    };
    let description = description_opt.unwrap_or_default();
    let title_combined = match title_ja.as_deref() {
        Some(ja) if !ja.trim().is_empty() => format!("{title} {ja}"),
        _ => title.clone(),
    };

    let defs = build_avatar_defs(conn);
    let tags = load_item_tags(conn, item_id);
    let (file_names, archive_paths, upkg_paths) = load_item_assets_and_paths(conn, item_id);

    let mut acc: HashMap<i64, HitAcc> = HashMap::new();

    // 1. title
    for h in match_avatars_in_text(&title_combined, &defs) {
        add_evidence(
            &mut acc,
            h.id,
            &h.name,
            "title",
            W_TITLE,
            format!(r#"title: matched "{}""#, h.alias),
        );
    }

    // 2. booth_tag
    let suffix_re = tag_suffix_re();
    for tag in &tags {
        let fq = tag.trim();
        if fq.is_empty() {
            continue;
        }
        let mut variants = vec![fq.to_string()];
        let stripped = suffix_re.replace(fq, "").trim().to_string();
        if !stripped.is_empty() && stripped != fq {
            variants.push(stripped);
        }
        let mut seen = HashSet::new();
        for v in &variants {
            for h in match_avatars_in_text(v, &defs) {
                if seen.insert(h.id) {
                    add_evidence(
                        &mut acc,
                        h.id,
                        &h.name,
                        "booth_tag",
                        W_BOOTH_TAG,
                        format!(r#"booth_tag: "{tag}""#),
                    );
                }
            }
        }
    }

    // 3. description (skip lines after 今後対応予定 markers)
    let desc_rest = extract_non_planned_description(&description);
    let support_re = support_words_re();
    for line in desc_rest.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let w = if support_re.is_match(line) {
            W_DESCRIPTION_SUPPORT
        } else {
            W_DESCRIPTION
        };
        for h in match_avatars_in_text(line, &defs) {
            add_evidence(
                &mut acc,
                h.id,
                &h.name,
                "description",
                w,
                format!(r#"description: matched "{}""#, h.alias),
            );
        }
    }

    // 4. archive_path
    run_path_pass(
        &archive_paths,
        &defs,
        "archive_path",
        W_ARCHIVE_EXACT,
        W_ARCHIVE_CONTAINS,
        &mut acc,
    );

    // 5. unitypackage_path
    run_path_pass(
        &upkg_paths,
        &defs,
        "unitypackage_path",
        W_UNITY_EXACT,
        W_UNITY_CONTAINS,
        &mut acc,
    );

    // 6. filename
    for f in &file_names {
        let stem = base_stem(f);
        if stem.is_empty() {
            continue;
        }
        for h in match_avatars_in_text(&stem, &defs) {
            let w = if h.exact {
                W_FILENAME_EXACT
            } else {
                W_FILENAME_CONTAINS
            };
            add_evidence(&mut acc, h.id, &h.name, "filename", w, format!(r#"filename: "{f}""#));
        }
    }

    // Declared count cross-check & DB update
    let declared_count = parse_declared_count(&title_combined)
        .or_else(|| parse_declared_count(&description));
    if let Some(decl) = declared_count {
        let _ = conn.execute(
            "UPDATE items SET compat_declared_count = ?1 WHERE id = ?2",
            params![decl, item_id],
        );
        if decl as usize == acc.len() {
            let count = acc.len();
            for a in acc.values_mut() {
                a.weights.insert("declared_count", W_DECLARED_COUNT);
                a.evidence
                    .push(format!("declared_count: {decl} (hits={count})"));
            }
        }
    }

    struct FinalHit {
        id: i64,
        name: String,
        confidence: f64,
        sources: Vec<&'static str>,
        evidence: Vec<String>,
    }

    let mut all_hits: Vec<FinalHit> = acc
        .into_values()
        .map(|a| {
            let confidence = confidence_of(a.weights.values().copied());
            let mut sources: Vec<&'static str> = a.weights.keys().copied().collect();
            sources.sort_unstable();
            FinalHit {
                id: a.id,
                name: a.name,
                confidence,
                sources,
                evidence: a.evidence,
            }
        })
        .collect();
    all_hits.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });

    let strong_hits: Vec<&FinalHit> = all_hits
        .iter()
        .filter(|h| h.confidence >= 0.5 && h.sources.iter().any(|s| is_file_source(s)))
        .collect();
    let want_hits: Vec<&FinalHit> = if !strong_hits.is_empty() {
        strong_hits
    } else {
        all_hits.iter().filter(|h| h.confidence >= 0.5).collect()
    };

    // Load existing item_avatars so manual/confirmed rows are strictly protected.
    let mut existing: Vec<(i64, String)> = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT avatar_id, source FROM item_avatars WHERE item_id = ?1")
    {
        if let Ok(rows) =
            stmt.query_map([item_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        {
            existing = rows.flatten().collect();
        }
    }
    let protected_ids: HashSet<i64> = existing
        .iter()
        .filter(|(_, src)| src != "auto")
        .map(|(aid, _)| *aid)
        .collect();

    let mut added_item = 0i64;
    let mut keep_ids: HashSet<i64> = HashSet::new();
    let mut hits_json: Vec<Value> = Vec::with_capacity(want_hits.len());

    for h in &want_hits {
        keep_ids.insert(h.id);
        hits_json.push(json!({
            "id": h.id,
            "name": h.name,
            "confidence": h.confidence,
            "sources": h.sources,
        }));
        if protected_ids.contains(&h.id) {
            continue;
        }
        let ev_json = json!({
            "sources": h.sources,
            "evidence": h.evidence,
        })
        .to_string();
        conn.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, evidence, source) \
             VALUES (?1, ?2, 'any', ?3, ?4, 'auto') \
             ON CONFLICT(item_id, avatar_id) DO UPDATE SET \
             confidence = excluded.confidence, evidence = excluded.evidence \
             WHERE item_avatars.source = 'auto'",
            params![item_id, h.id, h.confidence, ev_json],
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
        added_item += 1;
    }

    let mut removed_item = 0i64;
    for (aid, src) in &existing {
        if src == "auto" && !keep_ids.contains(aid) {
            conn.execute(
                "DELETE FROM item_avatars WHERE item_id = ?1 AND avatar_id = ?2 AND source = 'auto'",
                params![item_id, aid],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
            removed_item += 1;
        }
    }

    Ok(json!({
        "itemId": item_id,
        "addedItem": added_item,
        "removedItem": removed_item,
        "hits": hits_json,
        "declared": declared_count,
    }))
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE categories (
              id TEXT PRIMARY KEY,
              name TEXT NOT NULL,
              parent_id TEXT,
              sort INTEGER NOT NULL DEFAULT 0,
              enabled INTEGER NOT NULL DEFAULT 1,
              builtin INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE items (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              title TEXT NOT NULL,
              title_ja TEXT,
              shop_name TEXT,
              category_name TEXT,
              category_parent TEXT,
              description TEXT,
              notes TEXT,
              compat_declared_count INTEGER,
              cat_id TEXT, cat_sub_id TEXT, cat_source TEXT, cat_confidence REAL,
              cat_reason TEXT, cat_evidence TEXT, cat_assigned_at TEXT,
              cat_suggest_id TEXT, cat_suggest_sub_id TEXT, cat_suggest_confidence REAL,
              cat_suggest_reason TEXT, cat_suggest_evidence TEXT, cat_suggest_at TEXT
            );
            CREATE TABLE assets (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              item_id INTEGER NOT NULL,
              path TEXT NOT NULL
            );
            CREATE TABLE archive_entries (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              asset_id INTEGER NOT NULL,
              entry_path TEXT NOT NULL
            );
            CREATE TABLE unitypackage_assets (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              asset_id INTEGER NOT NULL,
              asset_path TEXT NOT NULL
            );
            CREATE TABLE tags (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              name TEXT NOT NULL,
              namespace TEXT
            );
            CREATE TABLE item_tags (
              item_id INTEGER NOT NULL,
              tag_id INTEGER NOT NULL,
              source TEXT NOT NULL DEFAULT 'manual',
              PRIMARY KEY (item_id, tag_id)
            );
            CREATE TABLE avatars (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              name TEXT NOT NULL,
              name_norm TEXT NOT NULL UNIQUE
            );
            CREATE TABLE avatar_aliases (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              avatar_id INTEGER NOT NULL,
              alias TEXT NOT NULL,
              alias_norm TEXT NOT NULL UNIQUE
            );
            CREATE TABLE item_avatars (
              item_id INTEGER NOT NULL,
              avatar_id INTEGER NOT NULL,
              match TEXT NOT NULL DEFAULT 'any',
              confidence REAL NOT NULL DEFAULT 0,
              evidence TEXT,
              source TEXT NOT NULL DEFAULT 'auto',
              PRIMARY KEY (item_id, avatar_id)
            );

            INSERT INTO categories(id, name, parent_id, sort, enabled, builtin) VALUES
              ('models', '模型', NULL, 1, 1, 1),
              ('models.avatar_extension', '部件扩展', 'models', 2, 1, 1),
              ('animation', '动画与动作', NULL, 3, 1, 1),
              ('animation.expression', '表情', 'animation', 4, 1, 1),
              ('clothing', '服饰', NULL, 5, 1, 1),
              ('textures', '材质与纹理', NULL, 6, 1, 1);

            INSERT INTO avatars(id, name, name_norm) VALUES
              (1, 'salt', 'salt'),
              (2, 'Lime', 'lime'),
              (3, 'Chiffon', 'chiffon'),
              (4, 'Chocolat', 'chocolat'),
              (5, 'Milfy', 'milfy'),
              (6, 'Sio', 'sio');

            INSERT INTO avatar_aliases(avatar_id, alias, alias_norm) VALUES
              (1, 'ソルト', 'そると'),
              (2, 'ライム', 'らいむ'),
              (3, 'シフォン', 'しふぉん'),
              (4, 'ショコラ', 'しょこら'),
              (5, 'ミルフィ', 'みるふぃ'),
              (6, 'しお', 'しお');
            "#,
        )
        .unwrap();
        conn
    }

    fn insert_tags(conn: &Connection, item_id: i64, tags: &[&str]) {
        for t in tags {
            conn.execute("INSERT INTO tags(name) VALUES (?1)", [t])
                .unwrap();
            let tid = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO item_tags(item_id, tag_id) VALUES (?1, ?2)",
                params![item_id, tid],
            )
            .unwrap();
        }
    }

    #[test]
    fn r18part_matches_avatars_and_classifies_extension() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title) VALUES (?1)",
            ["R18Part For Plum/Chocolate/Chiffon/Lime/Salt"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();
        insert_tags(
            &conn,
            item_id,
            &["ショコラ", "ソルト対応", "Salt対応", "シフォン", "SPS"],
        );

        let av_res = match_item_avatars_db(&conn, item_id).unwrap();
        let hit_names: HashSet<&str> = av_res["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert!(hit_names.contains("salt"), "expected salt in {hit_names:?}");
        assert!(hit_names.contains("Lime"), "expected Lime in {hit_names:?}");
        assert!(
            hit_names.contains("Chiffon"),
            "expected Chiffon in {hit_names:?}"
        );
        assert!(
            hit_names.contains("Chocolat"),
            "expected Chocolat in {hit_names:?}"
        );

        let cat = apply_category_evidence(&conn, item_id, true).unwrap();
        assert_eq!(cat.category_id.as_deref(), Some("models"));
        assert_eq!(cat.sub_category_id.as_deref(), Some("models.avatar_extension"));
        assert!(cat.applied);
    }

    #[test]
    fn facial_tracking_matches_salt_and_classifies_expression() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title, category_name) VALUES (?1, ?2)",
            ["FacialTracking for Salt「ソルト」", "3Dモーション・アニメーション"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();

        let av_res = match_item_avatars_db(&conn, item_id).unwrap();
        let hit_names: HashSet<&str> = av_res["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert_eq!(hit_names.len(), 1);
        assert!(hit_names.contains("salt"));

        let cat = apply_category_evidence(&conn, item_id, true).unwrap();
        assert_eq!(cat.category_id.as_deref(), Some("animation"));
        assert_eq!(cat.sub_category_id.as_deref(), Some("animation.expression"));
        assert!(cat.applied);
    }

    #[test]
    fn latin_word_boundaries_prevent_false_matches() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title) VALUES (?1)",
            ["passion galaxy pack"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO assets(item_id, path) VALUES (?1, ?2)",
            params![item_id, "D:/Assets/Milky-Way.zip"],
        )
        .unwrap();

        let av_res = match_item_avatars_db(&conn, item_id).unwrap();
        let hits = av_res["hits"].as_array().unwrap();
        assert!(hits.is_empty(), "expected no false matches, got {hits:?}");
    }

    #[test]
    fn manual_category_is_protected() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title, cat_id, cat_source) VALUES (?1, 'clothing', 'manual')",
            ["FacialTracking for Salt"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();

        let cat = apply_category_evidence(&conn, item_id, true).unwrap();
        assert!(cat.protected);
        assert!(!cat.applied);
        assert!(cat.suggested);

        let cur_cat: String = conn
            .query_row("SELECT cat_id FROM items WHERE id=?1", [item_id], |r| r.get(0))
            .unwrap();
        assert_eq!(cur_cat, "clothing");
    }
}
