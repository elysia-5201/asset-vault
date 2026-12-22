use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::search_query::normalize_search;

const MAX_EXPANDED_TERMS: usize = 16;

/// Built-in VRChat / BOOTH cross-language synonym groups (CN <-> JP <-> EN).
const BUILTIN_SYNONYM_GROUPS: &[&[&str]] = &[
    // Hairstyles & hair textures
    &["双马尾", "ツインテール", "twintail", "twin tail", "pigtail"],
    &["马尾", "高马尾", "ポニーテール", "ponytail"],
    &["短发", "ショートヘア", "ショート", "short hair", "ボブ", "bob"],
    &["长发", "ロングヘア", "ロング", "long hair"],
    &["中长发", "ミディアム", "セミロング", "medium hair"],
    &["刘海", "前髪", "bangs"],
    &["卷发", "波浪", "ウェーブ", "カール", "wavy", "curly"],
    &["编发", "麻花辫", "三つ編み", "編み込み", "braid"],
    &["丸子头", "お団子", "bun"],
    &["公主切", "姬发式", "姫カット", "hime cut"],
    &["狼尾", "ウルフ", "wolf cut"],
    &["呆毛", "アホ毛", "ahoge"],
    &["发型", "头发", "髪", "ヘア", "hair"],
    &["渐变", "グラデーション", "gradation", "ombre"],
    &["挑染", "メッシュ", "インナーカラー", "highlight", "inner color"],
    // Clothing & styles
    &["衣服", "服装", "穿搭", "服", "衣装", "コーデ", "outfit", "costume", "clothes"],
    &["连衣裙", "裙子", "ワンピース", "ドレス", "スカート", "dress", "skirt", "onepiece"],
    &["百褶裙", "プリーツスカート", "pleated skirt"],
    &["女仆", "女仆装", "メイド", "maid"],
    &["制服", "水手服", "校服", "セーラー", "uniform", "sailor", "school"],
    &["泳装", "泳衣", "比基尼", "水着", "ビキニ", "swimsuit", "bikini"],
    &["睡衣", "家居服", "パジャマ", "ルームウェア", "ネグリジェ", "pajama", "loungewear"],
    &["内衣", "蕾丝", "下着", "ランジェリー", "lingerie", "underwear"],
    &["外套", "夹克", "大衣", "ジャケット", "コート", "カーディガン", "アウター", "jacket", "coat", "cardigan"],
    &["卫衣", "帽衫", "パーカー", "フーディー", "スウェット", "hoodie", "sweatshirt"],
    &["毛衣", "针织", "ニット", "セーター", "sweater", "knit"],
    &["衬衫", "衬衣", "シャツ", "ブラウス", "shirt", "blouse"],
    &["T恤", "短袖", "tシャツ", "t-shirt", "tee"],
    &["裤子", "短裤", "牛仔裤", "パンツ", "ズボン", "ショートパンツ", "デニム", "ジーンズ", "pants", "shorts", "jeans", "denim"],
    &["和服", "浴衣", "巫女", "和风", "着物", "和装", "kimono", "yukata", "miko"],
    &["旗袍", "中华风", "チャイナ", "中華", "qipao", "china"],
    &["哥特", "萝莉塔", "ゴスロリ", "ゴシック", "ロリータ", "gothic", "lolita"],
    &["赛博", "机能", "サイバー", "テックウェア", "cyber", "techwear"],
    &["运动服", "体操服", "ジャージ", "スポーツ", "ブルマ", "jersey", "sport"],
    &["婚纱", "礼服", "ウェディング", "ブライダル", "wedding", "bridal"],
    &["兔女郎", "バニー", "bunny"],
    &["护士", "ナース", "nurse"],
    &["修女", "シスター", "nun"],
    &["圣诞", "クリスマス", "サンタ", "christmas", "santa"],
    &["万圣节", "ハロウィン", "halloween"],
    &["地雷系", "量产型", "地雷", "量産型", "サブカル", "jirai"],
    &["休闲", "街头", "カジュアル", "ストリート", "casual", "street"],
    &["学院风", "学园", "学園", "academy"],
    &["魔法", "魔法师", "魔导士", "witch", "magic"],
    &["恶魔", "小恶魔", "悪魔", "デビル", "devil", "demon"],
    &["天使", "エンジェル", "angel"],
    // Socks & shoes
    &["丝袜", "裤袜", "连裤袜", "タイツ", "ストッキング", "tights", "stockings", "pantyhose"],
    &["黑丝", "黒タイツ", "黒ストッキング", "black tights", "black stockings"],
    &["白丝", "白タイツ", "白ストッキング", "white tights", "white stockings"],
    &["袜子", "过膝袜", "长筒袜", "短袜", "靴下", "ソックス", "ニーハイ", "サイハイ", "socks", "kneehigh", "thighhigh"],
    &["渔网袜", "網タイツ", "fishnet"],
    &["袜套", "腿环", "レッグウォーマー", "ガーター", "leg warmer", "garter"],
    &["鞋子", "靴子", "高跟鞋", "运动鞋", "凉鞋", "皮鞋", "靴", "シューズ", "ブーツ", "スニーカー", "ヒール", "パンプス", "ローファー", "サンダル", "shoes", "boots", "sneakers", "heels", "sandals", "loafer"],
    // Accessories & kemono
    &["眼镜", "墨镜", "眼鏡", "メガネ", "サングラス", "glasses", "sunglasses"],
    &["猫耳", "ケモミミ", "cat ear", "nekomimi"],
    &["狐耳", "狐", "きつね", "fox ear"],
    &["兔耳", "うさ耳", "bunny ear", "rabbit ear"],
    &["兽耳", "耳朵", "獣耳", "ケモミミ", "耳", "ears", "kemonomimi"],
    &["尾巴", "尻尾", "しっぽ", "テイル", "tail"],
    &["翅膀", "羽翼", "翼", "羽", "ウイング", "wing", "wings"],
    &["角", "恶魔角", "ツノ", "ホーン", "horn", "horns"],
    &["光环", "ヘイロー", "光輪", "halo"],
    &["项圈", "颈环", "项链", "チョーカー", "首輪", "ネックレス", "choker", "collar", "necklace"],
    &["耳环", "耳钉", "ピアス", "イヤリング", "earring", "piercing"],
    &["戒指", "リング", "指輪", "ring"],
    &["手套", "袖套", "グローブ", "手袋", "アームカバー", "gloves", "sleeves"],
    &["帽子", "贝雷帽", "鸭舌帽", "ハット", "ベレー帽", "キャップ", "hat", "cap", "beret"],
    &["蝴蝶结", "发卡", "发箍", "头饰", "リボン", "ヘアピン", "カチューシャ", "ribbon", "hairpin", "headband"],
    &["包", "背包", "挎包", "バッグ", "リュック", "ポーチ", "bag", "backpack", "pouch"],
    &["武器", "剑", "刀", "枪", "剣", "銃", "weapon", "sword", "katana", "gun"],
    &["雨伞", "阳伞", "伞", "傘", "umbrella", "parasol"],
    &["耳机", "ヘッドホン", "イヤホン", "headphone", "earphone"],
    &["创可贴", "绷带", "絆創膏", "包帯", "bandage"],
    &["纹身", "タトゥー", "tattoo"],
    &["口罩", "面具", "マスク", "mask"],
    &["围巾", "マフラー", "scarf"],
    // Makeup, textures, shaders
    &["贴图", "纹理", "改色", "テクスチャ", "改変テクスチャ", "texture"],
    &["皮肤", "肤色", "肌", "スキン", "skin"],
    &["眼睛", "瞳孔", "美瞳", "目", "瞳", "アイ", "アイテクスチャ", "eye", "eyes"],
    &["妆容", "化妆", "眼影", "腮红", "口红", "メイク", "化粧", "アイシャドウ", "チーク", "リップ", "makeup", "eyeshadow", "blush", "lip"],
    &["睫毛", "眉毛", "まつげ", "eyelash", "eyebrow"],
    &["舌头", "舌", "tongue"],
    &["美甲", "指甲", "ネイル", "爪", "nail", "nails"],
    &["材质", "着色器", "マテリアル", "シェーダー", "material", "shader", "matcap", "liltoon"],
    &["发光", "自发光", "発光", "エミッション", "emission", "glow"],
    &["透明", "半透", "透過", "transparent", "alpha"],
    &["脸红", "害羞", "赤面", "照れ", "blush"],
    // Animation, audio, tools, meta
    &["表情", "颜艺", "顔芸", "expression", "facial"],
    &["动作", "姿势", "坐姿", "站姿", "アニメーション", "ポーズ", "モーション", "座り", "立ち", "animation", "pose", "motion", "locomotion", "afk"],
    &["舞蹈", "跳舞", "ダンス", "dance"],
    &["手势", "ジェスチャー", "ハンドサイン", "gesture"],
    &["亲亲", "吻", "キス", "kiss"],
    &["摸头", "なでなで", "pat"],
    &["互动", "机关", "道具", "ギミック", "gimmick", "interactive"],
    &["特效", "粒子", "パーティクル", "エフェクト", "particle", "effect", "vfx"],
    &["音频", "音效", "音乐", "背景音乐", "音声", "効果音", "サウンド", "音楽", "audio", "sound", "sfx", "bgm", "music"],
    &["穿衣", "换装", "自动穿衣", "着せ替え", "キセテネ", "modular avatar", "ma対応", "mochifitter"],
    &["工具", "插件", "脚本", "ツール", "tool", "utility"],
    &["动骨", "物理", "摇晃", "揺れ", "physbone"],
    &["体型", "胸", "微调", "シェイプキー", "blendshape", "shapekey"],
    &["免费", "無料", "free"],
    &["通用", "汎用", "共通", "generic", "universal"],
    &["素体", "模型", "原模", "アバター", "オリジナル3dモデル", "avatar"],
    // Popular VRChat avatars (CN <-> JP <-> EN)
    &["索尔特", "盐", "ソルト", "salt"],
    &["米尔菲", "ミルフィ", "milfy"],
    &["玛奴卡", "马努卡", "マヌカ", "manuka"],
    &["真冬", "まふゆ", "マフユ", "mafuyu"],
    &["桔梗", "ききょう", "キキョウ", "kikyo"],
    &["森罗", "しんら", "シンラ", "shinra"],
    &["萌", "もえ", "モエ", "moe"],
    &["舞夜", "まや", "マヤ", "maya"],
    &["凛", "林檎", "りん", "リン", "rin", "ringo"],
    &["希娜", "雏", "ひな", "ヒナ", "hina"],
    &["塞莱斯蒂娅", "セレスティア", "selestia"],
    &["希露菲", "シルフィー", "sylvie"],
    &["莉姆", "丽姆", "リム", "rimu"],
    &["爱丽丝", "爱莉丝", "アリス", "alice"],
    &["莉莉丝", "リリス", "lilith"],
    &["露娜", "ルナ", "luna"],
    &["尤丽", "尤莉", "ユーリ", "yuri"],
    &["希弗", "希芙", "シフォン", "chiffon"],
    &["拉修莎", "拉普", "ラシューシャ", "lasyusha"],
    &["莉可", "里科", "リコ", "riko"],
    &["琥珀", "こはく", "コハク", "kohaku"],
    &["樱", "小樱", "さくら", "サクラ", "sakura"],
    &["柚子", "ゆず", "ユズ", "yuzu"],
    &["葵", "あおい", "アオイ", "aoi"],
    &["诺亚", "ノア", "noah"],
    &["莱姆", "ライム", "lime"],
    &["嘉琳", "卡琳", "カリン", "karin"],
    &["鲁斯卡", "ルスカ", "rusk"],
    &["梅尔", "美露", "メル", "meru"],
    &["米露卡", "ミルカ", "miruka"],
    &["奇普菲尔", "奇可", "キプフェル", "kipfel"],
    &["尼可", "ニコ", "nico"],
    &["娜娜", "奈奈", "ナナ", "nana"],
    &["芙蕾雅", "フレイヤ", "freya"],
    &["希尔", "シエル", "ciel"],
    &["丽莎", "リサ", "lisa"],
    &["可可", "ココ", "koko", "coco"],
    &["爱理", "アイリ", "airi"],
    &["千岁", "ちとせ", "チトセ", "chitose"],
    &["小春", "こはる", "コハル", "koharu"],
];

fn builtin_index() -> &'static HashMap<String, Vec<usize>> {
    static INDEX: OnceLock<HashMap<String, Vec<usize>>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, group) in BUILTIN_SYNONYM_GROUPS.iter().enumerate() {
            for &word in *group {
                let norm = normalize_search(word);
                if norm.is_empty() {
                    continue;
                }
                let entry = map.entry(norm).or_default();
                if !entry.contains(&idx) {
                    entry.push(idx);
                }
            }
        }
        map
    })
}

/// Returns the number of built-in VRChat / BOOTH synonym groups.
pub fn builtin_group_count() -> usize {
    BUILTIN_SYNONYM_GROUPS.len()
}

/// Parse user-defined synonym lines into deduplicated groups with at least 2 terms.
///
/// Blank lines and lines starting with `#` or `//` (after trimming) are ignored.
/// Terms are split on `,`, `，`, `、`, `/`, `|`, `;`, `；`, `=`, `↔` so multi-word
/// English phrases (such as `twin tail` or `short hair`) remain intact.
pub fn parse_custom_synonyms(raw: &str) -> Vec<Vec<String>> {
    let mut groups = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        let mut seen = HashSet::new();
        let mut group = Vec::new();
        for part in trimmed.split([',', '，', '、', '/', '|', ';', '；', '=', '↔']) {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            let norm = normalize_search(token);
            if norm.is_empty() || !seen.insert(norm) {
                continue;
            }
            group.push(token.to_string());
        }
        if group.len() >= 2 {
            groups.push(group);
        }
    }
    groups
}

/// Expand a search query term using built-in and custom synonym groups.
///
/// The trimmed original term is always returned at index 0. Results are deduplicated
/// by `normalize_search`, preserve insertion order, and are capped at 16 entries.
pub fn expand_query_term(term: &str, custom_groups: &[Vec<String>]) -> Vec<String> {
    let trimmed = term.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let norm_query = normalize_search(trimmed);
    let mut out = Vec::with_capacity(MAX_EXPANDED_TERMS);
    let mut seen = HashSet::new();

    seen.insert(norm_query.clone());
    out.push(trimmed.to_string());

    if let Some(group_indices) = builtin_index().get(&norm_query) {
        'builtin: for &idx in group_indices {
            for &word in BUILTIN_SYNONYM_GROUPS[idx] {
                if out.len() >= MAX_EXPANDED_TERMS {
                    break 'builtin;
                }
                let norm = normalize_search(word);
                if norm.is_empty() || !seen.insert(norm) {
                    continue;
                }
                out.push(word.to_string());
            }
        }
    }

    if out.len() < MAX_EXPANDED_TERMS {
        'custom: for group in custom_groups {
            if !group.iter().any(|w| normalize_search(w) == norm_query) {
                continue;
            }
            for word in group {
                if out.len() >= MAX_EXPANDED_TERMS {
                    break 'custom;
                }
                let candidate = word.trim();
                if candidate.is_empty() {
                    continue;
                }
                let norm = normalize_search(candidate);
                if norm.is_empty() || !seen.insert(norm) {
                    continue;
                }
                out.push(candidate.to_string());
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_count_is_populated() {
        assert!(builtin_group_count() >= 100);
    }

    #[test]
    fn parses_custom_synonym_lines() {
        let raw = r#"
            # comment line
            // another comment

            twin tail, 双马尾 / ツインテール
            short hair，短发；ショートヘア=ショート|ボブ、bob↔ショート
            single_only
            dup, DUP, dup
            alpha = beta
        "#;
        let groups = parse_custom_synonyms(raw);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0], vec!["twin tail", "双马尾", "ツインテール"]);
        assert_eq!(
            groups[1],
            vec!["short hair", "短发", "ショートヘア", "ショート", "ボブ", "bob"]
        );
        assert_eq!(groups[2], vec!["alpha", "beta"]);
    }

    #[test]
    fn expands_cn_to_jp_and_en() {
        let expanded = expand_query_term("双马尾", &[]);
        assert_eq!(expanded.first().map(String::as_str), Some("双马尾"));
        assert!(expanded.contains(&"ツインテール".to_string()));
        assert!(expanded.contains(&"twintail".to_string()));
        assert!(expanded.contains(&"twin tail".to_string()));
    }

    #[test]
    fn normalizes_katakana_and_hiragana() {
        let from_kata = expand_query_term("マフユ", &[]);
        assert_eq!(from_kata.first().map(String::as_str), Some("マフユ"));
        assert!(from_kata.contains(&"真冬".to_string()));
        assert!(from_kata.contains(&"mafuyu".to_string()));
        // まふゆ and マフユ normalize to the same key so only the original should appear.
        let normalized_matches = from_kata
            .iter()
            .filter(|t| normalize_search(t) == normalize_search("マフユ"))
            .count();
        assert_eq!(normalized_matches, 1);
    }

    #[test]
    fn expands_with_custom_groups_and_dedups() {
        let custom = parse_custom_synonyms("双马尾, custom_twin, twintail\nmyitem = 我的道具");
        let expanded = expand_query_term("双马尾", &custom);
        assert_eq!(expanded[0], "双马尾");
        assert!(expanded.contains(&"custom_twin".to_string()));
        let twintail_count = expanded
            .iter()
            .filter(|t| normalize_search(t) == "twintail")
            .count();
        assert_eq!(twintail_count, 1);

        let custom_only = expand_query_term("myitem", &custom);
        assert_eq!(custom_only, vec!["myitem", "我的道具"]);
    }

    #[test]
    fn caps_expansion_at_sixteen_and_handles_blank() {
        assert!(expand_query_term("   ", &[]).is_empty());

        let mut line = String::from("anchor");
        for i in 0..30 {
            line.push_str(&format!(", syn{i}"));
        }
        let custom = parse_custom_synonyms(&line);
        let expanded = expand_query_term("anchor", &custom);
        assert_eq!(expanded.len(), MAX_EXPANDED_TERMS);
        assert_eq!(expanded[0], "anchor");
    }
}
