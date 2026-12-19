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

pub fn default_tags() -> &'static [&'static str] {
    &[
        "可爱", "日常", "休闲", "制服", "赛博", "和风", "哥特", "女仆", "泳装", "睡衣",
        "鞋袜", "配饰", "免费", "工具", "材质", "动作", "表情", "音频", "待整理",
    ]
}
