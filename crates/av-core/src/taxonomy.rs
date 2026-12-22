use serde::{Deserialize, Serialize};

pub const UNCATEGORIZED_ID: &str = "uncategorized";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryDef {
    pub id: &'static str,
    pub name: &'static str,
    pub parent_id: Option<&'static str>,
    pub sort: i32,
}

/// Keep in sync with `packages/core/src/categories/taxonomy.ts` (v4).
pub const TAXONOMY_VERSION: &str = "4";

const fn cat_m(id: &'static str, name: &'static str, sort: i32) -> CategoryDef {
    CategoryDef { id, name, parent_id: None, sort }
}

const fn cat_c(id: &'static str, name: &'static str, parent_id: &'static str, sort: i32) -> CategoryDef {
    CategoryDef { id, name, parent_id: Some(parent_id), sort }
}

/// Complete built-in v4 taxonomy (16 top categories + 91 subcategories = 107 nodes).
pub const DEFAULT_TAXONOMY: &[CategoryDef] = &[
    // 1 服饰
    cat_m("clothing", "服饰", 100),
    cat_c("clothing.tops", "上衣", "clothing", 10),
    cat_c("clothing.bottoms", "下装", "clothing", 20),
    cat_c("clothing.dress", "连衣裙", "clothing", 30),
    cat_c("clothing.coat", "外套", "clothing", 40),
    cat_c("clothing.shoes_socks", "鞋袜", "clothing", 50),
    cat_c("clothing.underwear", "内衣", "clothing", 60),
    cat_c("clothing.suit", "套装", "clothing", 70),
    cat_c("clothing.accessory", "服饰配件", "clothing", 80),
    // 2 妆容
    cat_m("makeup", "妆容", 200),
    cat_c("makeup.eyeshadow", "眼影", "makeup", 10),
    cat_c("makeup.eyeliner", "眼线", "makeup", 20),
    cat_c("makeup.lashes", "睫毛", "makeup", 30),
    cat_c("makeup.brows", "眉毛", "makeup", 40),
    cat_c("makeup.blush", "腮红", "makeup", 50),
    cat_c("makeup.lips", "唇妆", "makeup", 60),
    cat_c("makeup.fullface", "全脸妆", "makeup", 70),
    cat_c("makeup.set", "妆容套装", "makeup", 80),
    // 3 头发
    cat_m("hair", "头发", 300),
    cat_c("hair.short", "短发", "hair", 10),
    cat_c("hair.long", "长发", "hair", 20),
    cat_c("hair.twintails", "双马尾", "hair", 30),
    cat_c("hair.ponytail", "单马尾", "hair", 40),
    cat_c("hair.braid", "辫子", "hair", 50),
    cat_c("hair.bangs", "刘海", "hair", 60),
    cat_c("hair.set", "发型套装", "hair", 70),
    // 4 模型
    cat_m("models", "模型", 400),
    cat_c("models.avatar", "Avatar", "models", 10),
    cat_c("models.body", "身体", "models", 20),
    cat_c("models.head", "头部", "models", 30),
    cat_c("models.animal", "动物", "models", 40),
    cat_c("models.pet", "宠物", "models", 50),
    cat_c("models.prop", "道具模型", "models", 60),
    cat_c("models.avatar_extension", "Avatar 部件扩展", "models", 70),
    // 5 材质与纹理
    cat_m("textures", "材质与纹理", 500),
    cat_c("textures.skin", "皮肤", "textures", 10),
    cat_c("textures.eye", "眼睛", "textures", 20),
    cat_c("textures.hair", "头发", "textures", 30),
    cat_c("textures.clothing", "服饰", "textures", 40),
    cat_c("textures.normal", "法线贴图", "textures", 50),
    cat_c("textures.pbr", "PBR 贴图", "textures", 60),
    cat_c("textures.multi_part", "多部位贴图套装", "textures", 70),
    cat_c("textures.decals", "纹身与贴花", "textures", 80),
    // 6 Shader
    cat_m("shaders", "Shader", 600),
    cat_c("shaders.skin", "皮肤 Shader", "shaders", 10),
    cat_c("shaders.hair", "头发 Shader", "shaders", 20),
    cat_c("shaders.cloth", "布料 Shader", "shaders", 30),
    cat_c("shaders.effect", "特效 Shader", "shaders", 40),
    cat_c("shaders.general", "通用 Shader", "shaders", 50),
    cat_c("shaders.lighting", "光照与阴影", "shaders", 60),
    // 7 动画与动作
    cat_m("animation", "动画与动作", 700),
    cat_c("animation.idle", "待机", "animation", 10),
    cat_c("animation.walk", "行走", "animation", 20),
    cat_c("animation.dance", "舞蹈", "animation", 30),
    cat_c("animation.expression", "表情", "animation", 40),
    cat_c("animation.gesture", "手势", "animation", 50),
    cat_c("animation.pose", "姿势", "animation", 60),
    cat_c("animation.set", "动作套装", "animation", 70),
    // 7.5 Avatar 交互与功能
    cat_m("avatar_features", "Avatar 交互与功能", 750),
    cat_c("avatar_features.touch_audio", "触碰音效", "avatar_features", 10),
    cat_c("avatar_features.touch_feedback", "触碰反馈", "avatar_features", 20),
    cat_c("avatar_features.visibility", "换装与显隐", "avatar_features", 30),
    cat_c("avatar_features.menu", "菜单控制", "avatar_features", 40),
    cat_c("avatar_features.integration", "外部联动", "avatar_features", 50),
    // 8 特效
    cat_m("effects", "特效", 800),
    cat_c("effects.particle", "粒子", "effects", 10),
    cat_c("effects.light", "光效", "effects", 20),
    cat_c("effects.magic", "魔法特效", "effects", 30),
    cat_c("effects.outline", "描边", "effects", 40),
    cat_c("effects.screen", "屏幕特效", "effects", 50),
    // 9 工具
    cat_m("tools", "工具", 900),
    cat_c("tools.unity", "Unity 编辑器工具", "tools", 10),
    cat_c("tools.avatar", "Avatar 工具", "tools", 20),
    cat_c("tools.installer", "安装工具", "tools", 30),
    cat_c("tools.optimize", "优化工具", "tools", 40),
    cat_c("tools.script", "辅助脚本", "tools", 50),
    cat_c("tools.shape_keys", "形态键编辑", "tools", 60),
    cat_c("tools.package_management", "包管理与解包", "tools", 70),
    // 10 饰品
    cat_m("accessories", "饰品", 1000),
    cat_c("accessories.earring", "耳饰", "accessories", 10),
    cat_c("accessories.necklace", "项链", "accessories", 20),
    cat_c("accessories.ring", "戒指", "accessories", 30),
    cat_c("accessories.glasses", "眼镜", "accessories", 40),
    cat_c("accessories.hat", "帽子", "accessories", 50),
    cat_c("accessories.hair_ornament", "发饰", "accessories", 60),
    cat_c("accessories.wings", "翅膀", "accessories", 70),
    cat_c("accessories.tail", "尾巴", "accessories", 80),
    // 11 音频
    cat_m("audio", "音频", 1100),
    cat_c("audio.bgm", "BGM", "audio", 10),
    cat_c("audio.ambient", "环境音", "audio", 20),
    cat_c("audio.sfx", "音效", "audio", 30),
    cat_c("audio.voice", "语音", "audio", 40),
    // 12 场景
    cat_m("worlds", "场景", 1200),
    cat_c("worlds.indoor", "室内", "worlds", 10),
    cat_c("worlds.outdoor", "室外", "worlds", 20),
    cat_c("worlds.skybox", "天空盒", "worlds", 30),
    cat_c("worlds.world", "世界场景", "worlds", 40),
    cat_c("worlds.prop", "场景道具", "worlds", 50),
    // 13 UI
    cat_m("ui", "UI", 1300),
    cat_c("ui.menu", "菜单", "ui", 10),
    cat_c("ui.icon", "图标", "ui", 20),
    cat_c("ui.hud", "HUD", "ui", 30),
    cat_c("ui.interactive", "交互界面", "ui", 40),
    // 14 其他
    cat_m("other", "其他", 1400),
    cat_c("other.unclassed", "暂未归类", "other", 10),
    cat_c("other.pending", "待整理", "other", 20),
    // 15 未分类
    cat_m(UNCATEGORIZED_ID, "未分类", 1500),
];

pub fn default_tags() -> &'static [&'static str] {
    &[
        "可爱", "日常", "休闲", "制服", "赛博", "和风", "哥特", "女仆", "泳装", "睡衣",
        "鞋袜", "配饰", "免费", "工具", "材质", "动作", "表情", "音频", "待整理",
    ]
}
