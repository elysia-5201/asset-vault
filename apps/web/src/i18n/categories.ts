import type { ResolvedLocale } from "./types";

/**
 * L10n display names for all 107 built-in v4 taxonomy nodes.
 * Custom user-created categories fall back untouched to their stored DB name.
 */
const CATEGORY_L10N: Record<string, { en: string; ja: string; zh: string }> = {
  // 1 Clothing
  "clothing": { zh: "服饰", en: "Clothing", ja: "衣装" },
  "clothing.tops": { zh: "上衣", en: "Tops", ja: "トップス" },
  "clothing.bottoms": { zh: "下装", en: "Bottoms", ja: "ボトムス" },
  "clothing.dress": { zh: "连衣裙", en: "Dresses", ja: "ワンピース" },
  "clothing.coat": { zh: "外套", en: "Outerwear", ja: "アウター" },
  "clothing.shoes_socks": { zh: "鞋袜", en: "Shoes & Socks", ja: "靴・靴下" },
  "clothing.underwear": { zh: "内衣", en: "Underwear", ja: "下着・インナー" },
  "clothing.suit": { zh: "套装", en: "Outfits & Sets", ja: "衣装セット" },
  "clothing.accessory": { zh: "服饰配件", en: "Outfit Parts", ja: "衣装パーツ" },
  // 2 Makeup
  "makeup": { zh: "妆容", en: "Makeup", ja: "メイク" },
  "makeup.eyeshadow": { zh: "眼影", en: "Eyeshadow", ja: "アイシャドウ" },
  "makeup.eyeliner": { zh: "眼线", en: "Eyeliner", ja: "アイライン" },
  "makeup.lashes": { zh: "睫毛", en: "Eyelashes", ja: "まつ毛" },
  "makeup.brows": { zh: "眉毛", en: "Eyebrows", ja: "眉毛" },
  "makeup.blush": { zh: "腮红", en: "Blush", ja: "チーク" },
  "makeup.lips": { zh: "唇妆", en: "Lips", ja: "リップ" },
  "makeup.fullface": { zh: "全脸妆", en: "Full Face", ja: "フルメイク" },
  "makeup.set": { zh: "妆容套装", en: "Makeup Set", ja: "メイクセット" },
  // 3 Hair
  "hair": { zh: "头发", en: "Hair", ja: "髪型" },
  "hair.short": { zh: "短发", en: "Short Hair", ja: "ショートヘア" },
  "hair.long": { zh: "长发", en: "Long Hair", ja: "ロングヘア" },
  "hair.twintails": { zh: "双马尾", en: "Twintails", ja: "ツインテール" },
  "hair.ponytail": { zh: "单马尾", en: "Ponytail", ja: "ポニーテール" },
  "hair.braid": { zh: "辫子", en: "Braids", ja: "三つ編み・おさげ" },
  "hair.bangs": { zh: "刘海", en: "Bangs", ja: "前髪パーツ" },
  "hair.set": { zh: "发型套装", en: "Hair Set", ja: "ヘアセット" },
  // 4 Models
  "models": { zh: "模型", en: "3D Models", ja: "3Dモデル" },
  "models.avatar": { zh: "Avatar", en: "Avatars", ja: "アバター本体" },
  "models.body": { zh: "身体", en: "Body", ja: "素体・ボディ" },
  "models.head": { zh: "头部", en: "Head", ja: "頭部パーツ" },
  "models.animal": { zh: "动物", en: "Animals", ja: "動物" },
  "models.pet": { zh: "宠物", en: "Pets", ja: "ペット・追従" },
  "models.prop": { zh: "道具模型", en: "Props", ja: "小道具・プロップ" },
  "models.avatar_extension": { zh: "Avatar 部件扩展", en: "Avatar Extensions", ja: "アバター拡張パーツ" },
  // 5 Textures
  "textures": { zh: "材质与纹理", en: "Textures", ja: "テクスチャ" },
  "textures.skin": { zh: "皮肤", en: "Skin", ja: "肌テクスチャ" },
  "textures.eye": { zh: "眼睛", en: "Eyes", ja: "アイテクスチャ" },
  "textures.hair": { zh: "头发", en: "Hair", ja: "髪テクスチャ" },
  "textures.clothing": { zh: "服饰", en: "Clothing", ja: "衣装テクスチャ" },
  "textures.normal": { zh: "法线贴图", en: "Normal Maps", ja: "ノーマルマップ" },
  "textures.pbr": { zh: "PBR 贴图", en: "PBR Maps", ja: "PBR マップ" },
  "textures.multi_part": { zh: "多部位贴图套装", en: "Multi-Part Packs", ja: "複数部位テクスチャ" },
  "textures.decals": { zh: "纹身与贴花", en: "Tattoos & Decals", ja: "タトゥー・デカール" },
  // 6 Shaders
  "shaders": { zh: "Shader", en: "Shaders", ja: "シェーダー" },
  "shaders.skin": { zh: "皮肤 Shader", en: "Skin Shaders", ja: "肌シェーダー" },
  "shaders.hair": { zh: "头发 Shader", en: "Hair Shaders", ja: "髪シェーダー" },
  "shaders.cloth": { zh: "布料 Shader", en: "Cloth Shaders", ja: "布シェーダー" },
  "shaders.effect": { zh: "特效 Shader", en: "FX Shaders", ja: "エフェクトシェーダー" },
  "shaders.general": { zh: "通用 Shader", en: "General Shaders", ja: "汎用シェーダー" },
  "shaders.lighting": { zh: "光照与阴影", en: "Lighting & Shadows", ja: "ライティング・影" },
  // 7 Animation
  "animation": { zh: "动画与动作", en: "Animations", ja: "アニメーション" },
  "animation.idle": { zh: "待机", en: "Idle", ja: "待機モーション" },
  "animation.walk": { zh: "行走", en: "Locomotion", ja: "歩行・移動" },
  "animation.dance": { zh: "舞蹈", en: "Dance", ja: "ダンス" },
  "animation.expression": { zh: "表情", en: "Expressions", ja: "表情・FT" },
  "animation.gesture": { zh: "手势", en: "Gestures", ja: "ハンドサイン" },
  "animation.pose": { zh: "姿势", en: "Poses", ja: "ポーズ" },
  "animation.set": { zh: "动作套装", en: "Animation Packs", ja: "モーションセット" },
  // 7.5 Avatar Features
  "avatar_features": { zh: "Avatar 交互与功能", en: "Avatar Gimmicks", ja: "アバターギミック" },
  "avatar_features.touch_audio": { zh: "触碰音效", en: "Touch Audio", ja: "接触サウンド" },
  "avatar_features.touch_feedback": { zh: "触碰反馈", en: "Touch Feedback", ja: "接触リアクション" },
  "avatar_features.visibility": { zh: "换装与显隐", en: "Toggles & Outfits", ja: "着替え・表示切替" },
  "avatar_features.menu": { zh: "菜单控制", en: "Menu Controls", ja: "メニュー制御" },
  "avatar_features.integration": { zh: "外部联动", en: "Integrations", ja: "外部連携・OSC" },
  // 8 Effects
  "effects": { zh: "特效", en: "VFX & Particles", ja: "エフェクト" },
  "effects.particle": { zh: "粒子", en: "Particles", ja: "パーティクル" },
  "effects.light": { zh: "光效", en: "Lighting FX", ja: "ライト演出" },
  "effects.magic": { zh: "魔法特效", en: "Magic FX", ja: "魔法エフェクト" },
  "effects.outline": { zh: "描边", en: "Outlines", ja: "アウトライン" },
  "effects.screen": { zh: "屏幕特效", en: "Screen FX", ja: "画面エフェクト" },
  // 9 Tools
  "tools": { zh: "工具", en: "Tools", ja: "ツール" },
  "tools.unity": { zh: "Unity 编辑器工具", en: "Unity Editor", ja: "Unity エディタツール" },
  "tools.avatar": { zh: "Avatar 工具", en: "Avatar Tools", ja: "アバター改変ツール" },
  "tools.installer": { zh: "安装工具", en: "Installers", ja: "導入・インストーラー" },
  "tools.optimize": { zh: "优化工具", en: "Optimizers", ja: "軽量化・最適化" },
  "tools.script": { zh: "辅助脚本", en: "Scripts", ja: "補助スクリプト" },
  "tools.shape_keys": { zh: "形态键编辑", en: "BlendShape Tools", ja: "シェイプキー編集" },
  "tools.package_management": { zh: "包管理与解包", en: "Package Tools", ja: "パッケージ管理" },
  // 10 Accessories
  "accessories": { zh: "饰品", en: "Accessories", ja: "アクセサリー" },
  "accessories.earring": { zh: "耳饰", en: "Earrings", ja: "ピアス・イヤリング" },
  "accessories.necklace": { zh: "项链", en: "Necklaces", ja: "ネックレス" },
  "accessories.ring": { zh: "戒指", en: "Rings", ja: "指輪・リング" },
  "accessories.glasses": { zh: "眼镜", en: "Glasses", ja: "メガネ" },
  "accessories.hat": { zh: "帽子", en: "Hats", ja: "帽子・ヘッドドレス" },
  "accessories.hair_ornament": { zh: "发饰", en: "Hair Ornaments", ja: "髪飾り" },
  "accessories.wings": { zh: "翅膀", en: "Wings", ja: "翼・ウィング" },
  "accessories.tail": { zh: "尾巴", en: "Tails & Ears", ja: "尻尾・ケモ耳" },
  // 11 Audio
  "audio": { zh: "音频", en: "Audio", ja: "音声・SE" },
  "audio.bgm": { zh: "BGM", en: "BGM", ja: "BGM" },
  "audio.ambient": { zh: "环境音", en: "Ambient", ja: "環境音" },
  "audio.sfx": { zh: "音效", en: "SFX", ja: "効果音・SE" },
  "audio.voice": { zh: "语音", en: "Voice", ja: "ボイス" },
  // 12 Worlds
  "worlds": { zh: "场景", en: "Worlds", ja: "ワールド" },
  "worlds.indoor": { zh: "室内", en: "Indoor", ja: "屋内" },
  "worlds.outdoor": { zh: "室外", en: "Outdoor", ja: "屋外" },
  "worlds.skybox": { zh: "天空盒", en: "Skyboxes", ja: "スカイボックス" },
  "worlds.world": { zh: "世界场景", en: "Full Worlds", ja: "ワールド一式" },
  "worlds.prop": { zh: "场景道具", en: "World Props", ja: "ワールド小道具" },
  // 13 UI
  "ui": { zh: "UI", en: "UI", ja: "UI" },
  "ui.menu": { zh: "菜单", en: "Menus", ja: "メニュー" },
  "ui.icon": { zh: "图标", en: "Icons", ja: "アイコン" },
  "ui.hud": { zh: "HUD", en: "HUD", ja: "HUD" },
  "ui.interactive": { zh: "交互界面", en: "Interactive UI", ja: "インタラクティブ UI" },
  // 14 Other
  "other": { zh: "其他", en: "Other", ja: "その他" },
  "other.unclassed": { zh: "暂未归类", en: "Misc", ja: "仮分類" },
  "other.pending": { zh: "待整理", en: "To Sort", ja: "整理待ち" },
  // 15 Uncategorized
  "uncategorized": { zh: "未分类", en: "Uncategorized", ja: "未分類" },
};

export function localizeCategoryName(
  id: string | null | undefined,
  fallbackName: string,
  locale: ResolvedLocale,
): string {
  if (!id) return fallbackName;
  const entry = CATEGORY_L10N[id];
  if (!entry) return fallbackName;
  if (locale === "en-US") return entry.en;
  if (locale === "ja-JP") return entry.ja;
  return fallbackName || entry.zh;
}
