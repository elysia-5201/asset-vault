//! Built-in canonical VRChat / BOOTH avatar catalog.
//!
//! Serves as the single source of truth for:
//! - Multilingual alias auto-seeding when registering an avatar (`JP / EN / ZH / Romaji`)
//! - BOOTH item-ID -> avatar cross-referencing
//! - Ambiguity classification (`Unique`, `CommonWord`, `Short`) to prevent false positives
//!   on color/food/fabric/tool words (`Salt`, `Plum`, `Mint`, `Lime`, `Chocolat`, `Chiffon`, `Maya`, `萌`)
//! - Unregistered avatar discovery from `.prefab` / `.unitypackage` / BOOTH compatibility lists
//! - Cross-language search synonym expansion (`crate::synonyms`).

use crate::search_query::normalize_search;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AvatarAmbiguity {
    /// Distinct proper noun with low collision risk (e.g. `Manuka`, `マヌカ`, `Milltina`, `Selestia`).
    Unique,
    /// Collides with common English/JP words, colors, foods, fabrics, or tools
    /// (e.g. `Salt`, `Plum`, `Mint`, `Lime`, `Chocolat`, `Chiffon`, `Milk`, `Maya`, `Sakura`, `Coco`).
    CommonWord,
    /// 1-char CJK or 2-char Latin alias (e.g. `萌`, `凛`, `葵`, `桜`, `塩`).
    /// Safe only in structural slots (`.prefab`/`.unitypackage`/tag with `対応`/BOOTH compat list).
    Short,
}

#[derive(Debug, Clone, Copy)]
pub struct CanonicalAvatar {
    pub key: &'static str,
    pub canonical_name: &'static str,
    pub jp_name: &'static str,
    pub booth_item_ids: &'static [&'static str],
    pub aliases: &'static [(&'static str, &'static str)],
    pub ambiguity: AvatarAmbiguity,
}

/// Curated built-in catalog of popular VRChat / BOOTH avatars (JP / EN / ZH / Romaji).
pub const AVATAR_CATALOG: &[CanonicalAvatar] = &[
    // Komado / 人気定番
    CanonicalAvatar {
        key: "manuka",
        canonical_name: "Manuka",
        jp_name: "マヌカ",
        booth_item_ids: &["5058077"],
        aliases: &[("Manuka", "en"), ("マヌカ", "ja"), ("まぬか", "ja"), ("玛奴卡", "zh"), ("马努卡", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "shinano",
        canonical_name: "Shinano",
        jp_name: "しなの",
        booth_item_ids: &["6106863"],
        aliases: &[("Shinano", "en"), ("しなの", "ja"), ("シナノ", "ja"), ("信浓", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "salt",
        canonical_name: "Salt",
        jp_name: "ソルト",
        booth_item_ids: &["8962830"],
        aliases: &[("Salt", "en"), ("ソルト", "ja"), ("そると", "ja"), ("索尔特", "zh"), ("小盐", "zh"), ("盐", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "milfy",
        canonical_name: "Milfy",
        jp_name: "ミルフィ",
        booth_item_ids: &[],
        aliases: &[("Milfy", "en"), ("ミルフィ", "ja"), ("みるふぃ", "ja"), ("米尔菲", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "milltina",
        canonical_name: "Milltina",
        jp_name: "ミルティナ",
        booth_item_ids: &["6538026"],
        aliases: &[("Milltina", "en"), ("Miltina", "en"), ("Myltina", "en"), ("ミルティナ", "ja"), ("みるてぃな", "ja"), ("密尔提娜", "zh"), ("米尔蒂娜", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "chiffon",
        canonical_name: "Chiffon",
        jp_name: "シフォン",
        booth_item_ids: &["5354471"],
        aliases: &[("Chiffon", "en"), ("シフォン", "ja"), ("しふぉん", "ja"), ("希弗", "zh"), ("希芙", "zh"), ("雪纺", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "chocolat",
        canonical_name: "Chocolat",
        jp_name: "ショコラ",
        booth_item_ids: &["6405390"],
        aliases: &[("Chocolat", "en"), ("Chocolate", "en"), ("ショコラ", "ja"), ("しょこら", "ja"), ("巧克力", "zh"), ("巧可拉", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "plum",
        canonical_name: "Plum",
        jp_name: "プラム",
        booth_item_ids: &["5670600"],
        aliases: &[("Plum", "en"), ("プラム", "ja"), ("ぷらむ", "ja"), ("普拉姆", "zh"), ("李子", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "lime",
        canonical_name: "Lime",
        jp_name: "ライム",
        booth_item_ids: &["4876459"],
        aliases: &[("Lime", "en"), ("ライム", "ja"), ("らいむ", "ja"), ("莱姆", "zh"), ("青柠", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "mint",
        canonical_name: "Mint",
        jp_name: "ミント",
        booth_item_ids: &["2258111"],
        aliases: &[("Mint", "en"), ("ミント", "ja"), ("みんと", "ja"), ("薄荷", "zh"), ("明特", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "milk",
        canonical_name: "Milk",
        jp_name: "ミルク",
        booth_item_ids: &["4788522"],
        aliases: &[("Milk", "en"), ("ミルク", "ja"), ("みるく", "ja"), ("牛奶", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "rusk",
        canonical_name: "Rusk",
        jp_name: "ラスク",
        booth_item_ids: &["2559783"],
        aliases: &[("Rusk", "en"), ("ラスク", "ja"), ("ルスカ", "ja"), ("らすく", "ja"), ("鲁斯卡", "zh"), ("拉斯克", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "karin",
        canonical_name: "Karin",
        jp_name: "カリン",
        booth_item_ids: &["3470989"],
        aliases: &[("Karin", "en"), ("カリン", "ja"), ("かりん", "ja"), ("嘉琳", "zh"), ("卡琳", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "kipfel",
        canonical_name: "Kipfel",
        jp_name: "キプフェル",
        booth_item_ids: &["5813187"],
        aliases: &[("Kipfel", "en"), ("キプフェル", "ja"), ("きぷふぇる", "ja"), ("奇普菲尔", "zh"), ("奇可", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "airi",
        canonical_name: "Airi",
        jp_name: "アイリ",
        booth_item_ids: &["6288950"],
        aliases: &[("Airi", "en"), ("アイリ", "ja"), ("あいり", "ja"), ("爱理", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "selestia",
        canonical_name: "Selestia",
        jp_name: "セレスティア",
        booth_item_ids: &["4035411"],
        aliases: &[("Selestia", "en"), ("Celestia", "en"), ("セレスティア", "ja"), ("せれすてぃあ", "ja"), ("塞莱斯蒂娅", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "kikyo",
        canonical_name: "Kikyo",
        jp_name: "桔梗",
        booth_item_ids: &["3681787"],
        aliases: &[("Kikyo", "en"), ("Kikyou", "en"), ("桔梗", "ja"), ("ききょう", "ja"), ("キキョウ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "shinra",
        canonical_name: "Shinra",
        jp_name: "森羅",
        booth_item_ids: &["4707634"],
        aliases: &[("Shinra", "en"), ("森羅", "ja"), ("森罗", "zh"), ("しんら", "ja"), ("シンラ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "moe",
        canonical_name: "Moe",
        jp_name: "萌",
        booth_item_ids: &["4667400"],
        aliases: &[("Moe", "en"), ("萌", "ja"), ("もえ", "ja"), ("モエ", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "maya",
        canonical_name: "Maya",
        jp_name: "舞夜",
        booth_item_ids: &["3390957"],
        aliases: &[("Maya", "en"), ("舞夜", "ja"), ("まや", "ja"), ("マヤ", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "mafuyu",
        canonical_name: "Mafuyu",
        jp_name: "真冬",
        booth_item_ids: &["4855490"],
        aliases: &[("Mafuyu", "en"), ("真冬", "ja"), ("まふゆ", "ja"), ("マフユ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "rurune",
        canonical_name: "Rurune",
        jp_name: "ルルネ",
        booth_item_ids: &["5957830"],
        aliases: &[("Rurune", "en"), ("ルルネ", "ja"), ("るるね", "ja"), ("露露涅", "zh"), ("琉琉音", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "kaguya",
        canonical_name: "Kaguya",
        jp_name: "かぐや",
        booth_item_ids: &[],
        aliases: &[("Kaguya", "en"), ("かぐや", "ja"), ("カグヤ", "ja"), ("辉夜", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "kumaly",
        canonical_name: "Kumaly",
        jp_name: "クマリー",
        booth_item_ids: &[],
        aliases: &[("Kumaly", "en"), ("クマリー", "ja"), ("くまりー", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "ichigo",
        canonical_name: "Ichigo",
        jp_name: "いちご",
        booth_item_ids: &[],
        aliases: &[("Ichigo", "en"), ("いちご", "ja"), ("イチゴ", "ja"), ("苺", "ja"), ("草莓", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "mayo",
        canonical_name: "Mayo",
        jp_name: "まよ",
        booth_item_ids: &[],
        aliases: &[("Mayo", "en"), ("まよ", "ja"), ("マヨ", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "mamehinata",
        canonical_name: "Mamehinata",
        jp_name: "まめひなた",
        booth_item_ids: &["4340548"],
        aliases: &[("Mamehinata", "en"), ("まめひなた", "ja"), ("マメヒナタ", "ja"), ("豆日向", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "lasyusha",
        canonical_name: "Lasyusha",
        jp_name: "ラシューシャ",
        booth_item_ids: &["5596117"],
        aliases: &[("Lasyusha", "en"), ("ラシューシャ", "ja"), ("らしゅーしゃ", "ja"), ("拉修莎", "zh"), ("拉普", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "sio",
        canonical_name: "Sio",
        jp_name: "しお",
        booth_item_ids: &["4952194"],
        aliases: &[("Sio", "en"), ("しお", "ja"), ("シオ", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "grus",
        canonical_name: "Grus",
        jp_name: "グルス",
        booth_item_ids: &["3951543"],
        aliases: &[("Grus", "en"), ("グルス", "ja"), ("ぐるす", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "rindo",
        canonical_name: "Rindo",
        jp_name: "竜胆",
        booth_item_ids: &["3443188"],
        aliases: &[("Rindo", "en"), ("Rindou", "en"), ("竜胆", "ja"), ("りんどう", "ja"), ("リンドウ", "ja"), ("龙胆", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "rin",
        canonical_name: "Rin",
        jp_name: "凛",
        booth_item_ids: &[],
        aliases: &[("Rin", "en"), ("Ringo", "en"), ("凛", "ja"), ("りん", "ja"), ("リン", "ja"), ("林檎", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "hina",
        canonical_name: "Hina",
        jp_name: "ひな",
        booth_item_ids: &[],
        aliases: &[("Hina", "en"), ("ひな", "ja"), ("ヒナ", "ja"), ("希娜", "zh"), ("雏", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "sylvie",
        canonical_name: "Sylvie",
        jp_name: "シルフィー",
        booth_item_ids: &[],
        aliases: &[("Sylvie", "en"), ("Sylphy", "en"), ("シルフィー", "ja"), ("希露菲", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "rimu",
        canonical_name: "Rimu",
        jp_name: "リム",
        booth_item_ids: &[],
        aliases: &[("Rimu", "en"), ("リム", "ja"), ("りむ", "ja"), ("莉姆", "zh"), ("丽姆", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "alice",
        canonical_name: "Alice",
        jp_name: "アリス",
        booth_item_ids: &[],
        aliases: &[("Alice", "en"), ("アリス", "ja"), ("ありす", "ja"), ("爱丽丝", "zh"), ("爱莉丝", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "lilith",
        canonical_name: "Lilith",
        jp_name: "リリス",
        booth_item_ids: &[],
        aliases: &[("Lilith", "en"), ("リリス", "ja"), ("りりす", "ja"), ("莉莉丝", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "luna",
        canonical_name: "Luna",
        jp_name: "ルナ",
        booth_item_ids: &[],
        aliases: &[("Luna", "en"), ("ルナ", "ja"), ("るな", "ja"), ("露娜", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "yuri",
        canonical_name: "Yuri",
        jp_name: "ユーリ",
        booth_item_ids: &[],
        aliases: &[("Yuri", "en"), ("ユーリ", "ja"), ("尤丽", "zh"), ("尤莉", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "riko",
        canonical_name: "Riko",
        jp_name: "リコ",
        booth_item_ids: &[],
        aliases: &[("Riko", "en"), ("リコ", "ja"), ("りこ", "ja"), ("莉可", "zh"), ("里科", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "kohaku",
        canonical_name: "Kohaku",
        jp_name: "琥珀",
        booth_item_ids: &[],
        aliases: &[("Kohaku", "en"), ("琥珀", "ja"), ("こはく", "ja"), ("コハク", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "sakura",
        canonical_name: "Sakura",
        jp_name: "さくら",
        booth_item_ids: &[],
        aliases: &[("Sakura", "en"), ("さくら", "ja"), ("サクラ", "ja"), ("桜", "ja"), ("樱", "zh"), ("小樱", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "yuzu",
        canonical_name: "Yuzu",
        jp_name: "ゆず",
        booth_item_ids: &[],
        aliases: &[("Yuzu", "en"), ("ゆず", "ja"), ("ユズ", "ja"), ("柚子", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "aoi",
        canonical_name: "Aoi",
        jp_name: "あおい",
        booth_item_ids: &[],
        aliases: &[("Aoi", "en"), ("あおい", "ja"), ("アオイ", "ja"), ("葵", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "noah",
        canonical_name: "Noah",
        jp_name: "ノア",
        booth_item_ids: &[],
        aliases: &[("Noah", "en"), ("ノア", "ja"), ("のあ", "ja"), ("诺亚", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "meru",
        canonical_name: "Meru",
        jp_name: "メル",
        booth_item_ids: &[],
        aliases: &[("Meru", "en"), ("メル", "ja"), ("める", "ja"), ("梅尔", "zh"), ("美露", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "miruka",
        canonical_name: "Miruka",
        jp_name: "ミルカ",
        booth_item_ids: &[],
        aliases: &[("Miruka", "en"), ("ミルカ", "ja"), ("みるか", "ja"), ("米露卡", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "nico",
        canonical_name: "Nico",
        jp_name: "ニコ",
        booth_item_ids: &[],
        aliases: &[("Nico", "en"), ("ニコ", "ja"), ("にこ", "ja"), ("尼可", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "nana",
        canonical_name: "Nana",
        jp_name: "ナナ",
        booth_item_ids: &[],
        aliases: &[("Nana", "en"), ("ナナ", "ja"), ("なな", "ja"), ("娜娜", "zh"), ("奈奈", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "freya",
        canonical_name: "Freya",
        jp_name: "フレイヤ",
        booth_item_ids: &[],
        aliases: &[("Freya", "en"), ("フレイヤ", "ja"), ("芙蕾雅", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "ciel",
        canonical_name: "Ciel",
        jp_name: "シエル",
        booth_item_ids: &[],
        aliases: &[("Ciel", "en"), ("シエル", "ja"), ("しえる", "ja"), ("希尔", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "lisa",
        canonical_name: "Lisa",
        jp_name: "リサ",
        booth_item_ids: &[],
        aliases: &[("Lisa", "en"), ("リサ", "ja"), ("りさ", "ja"), ("丽莎", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "coco",
        canonical_name: "Coco",
        jp_name: "ココ",
        booth_item_ids: &[],
        aliases: &[("Coco", "en"), ("Koko", "en"), ("ココ", "ja"), ("ここ", "ja"), ("可可", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "chitose",
        canonical_name: "Chitose",
        jp_name: "ちとせ",
        booth_item_ids: &[],
        aliases: &[("Chitose", "en"), ("ちとせ", "ja"), ("チトセ", "ja"), ("千岁", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "koharu",
        canonical_name: "Koharu",
        jp_name: "こはる",
        booth_item_ids: &[],
        aliases: &[("Koharu", "en"), ("こはる", "ja"), ("コハル", "ja"), ("小春", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "lapwing",
        canonical_name: "Lapwing",
        jp_name: "ラップウィング",
        booth_item_ids: &[],
        aliases: &[("Lapwing", "en"), ("ラップウィング", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "uzuki",
        canonical_name: "Uzuki",
        jp_name: "うづき",
        booth_item_ids: &[],
        aliases: &[("Uzuki", "en"), ("うづき", "ja"), ("ウヅキ", "ja"), ("卯月", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "merino",
        canonical_name: "Merino",
        jp_name: "メリノ",
        booth_item_ids: &[],
        aliases: &[("Merino", "en"), ("メリノ", "ja"), ("めりの", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "koyuki",
        canonical_name: "Koyuki",
        jp_name: "こゆき",
        booth_item_ids: &[],
        aliases: &[("Koyuki", "en"), ("こゆき", "ja"), ("コユキ", "ja"), ("小雪", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "rime",
        canonical_name: "Rime",
        jp_name: "リメ",
        booth_item_ids: &[],
        aliases: &[("Rime", "en"), ("リメ", "ja"), ("りめ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "komano",
        canonical_name: "Komano",
        jp_name: "こまの",
        booth_item_ids: &[],
        aliases: &[("Komano", "en"), ("こまの", "ja"), ("コマノ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "kuroha",
        canonical_name: "Kuroha",
        jp_name: "クロハ",
        booth_item_ids: &[],
        aliases: &[("Kuroha", "en"), ("クロハ", "ja"), ("くろは", "ja"), ("黑羽", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "shiena",
        canonical_name: "Shiena",
        jp_name: "シエナ",
        booth_item_ids: &[],
        aliases: &[("Shiena", "en"), ("シエナ", "ja"), ("しえな", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "mizuki",
        canonical_name: "Mizuki",
        jp_name: "ミズキ",
        booth_item_ids: &[],
        aliases: &[("Mizuki", "en"), ("ミズキ", "ja"), ("みずき", "ja"), ("瑞希", "zh")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "runa",
        canonical_name: "Runa",
        jp_name: "ルナ",
        booth_item_ids: &[],
        aliases: &[("Runa", "en"), ("るな", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "maron",
        canonical_name: "Maron",
        jp_name: "マロン",
        booth_item_ids: &[],
        aliases: &[("Maron", "en"), ("マロン", "ja"), ("まろん", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "shiratsume",
        canonical_name: "Shiratsume",
        jp_name: "しらつめ",
        booth_item_ids: &[],
        aliases: &[("Shiratsume", "en"), ("しらつめ", "ja"), ("シラツメ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "chise",
        canonical_name: "Chise",
        jp_name: "チセ",
        booth_item_ids: &[],
        aliases: &[("Chise", "en"), ("チセ", "ja"), ("ちせ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "wolferia",
        canonical_name: "Wolferia",
        jp_name: "ウルフェリア",
        booth_item_ids: &[],
        aliases: &[("Wolferia", "en"), ("ウルフェリア", "ja"), ("うるふぇりあ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "minase",
        canonical_name: "Minase",
        jp_name: "水瀬",
        booth_item_ids: &[],
        aliases: &[("Minase", "en"), ("水瀬", "ja"), ("みなせ", "ja"), ("ミナセ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "minahoshi",
        canonical_name: "Minahoshi",
        jp_name: "みなほし",
        booth_item_ids: &[],
        aliases: &[("Minahoshi", "en"), ("みなほし", "ja"), ("ミナホシ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "aria",
        canonical_name: "Aria",
        jp_name: "アリア",
        booth_item_ids: &[],
        aliases: &[("Aria", "en"), ("アリア", "ja"), ("ありあ", "ja"), ("阿丽亚", "zh")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "yugi_miyo",
        canonical_name: "Yugi Miyo",
        jp_name: "ユギミヨ",
        booth_item_ids: &[],
        aliases: &[("YugiMiyo", "en"), ("Yugi Miyo", "en"), ("ユギミヨ", "ja"), ("ゆぎみよ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "elma",
        canonical_name: "Elma",
        jp_name: "エルマ",
        booth_item_ids: &[],
        aliases: &[("Elma", "en"), ("エルマ", "ja"), ("えるま", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "cornet",
        canonical_name: "Cornet",
        jp_name: "コルネット",
        booth_item_ids: &[],
        aliases: &[("Cornet", "en"), ("コルネット", "ja"), ("こるねっと", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "kuronatsu",
        canonical_name: "Kuronatsu",
        jp_name: "クロナツ",
        booth_item_ids: &[],
        aliases: &[("Kuronatsu", "en"), ("クロナツ", "ja"), ("くろなつ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "leefa",
        canonical_name: "Leefa",
        jp_name: "リーファ",
        booth_item_ids: &[],
        aliases: &[("Leefa", "en"), ("リーファ", "ja"), ("りーふぁ", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "mophira",
        canonical_name: "Mophira",
        jp_name: "モフィラ",
        booth_item_ids: &[],
        aliases: &[("Mophira", "en"), ("モフィラ", "ja"), ("もふぃら", "ja")],
        ambiguity: AvatarAmbiguity::Unique,
    },
    CanonicalAvatar {
        key: "tina",
        canonical_name: "Tina",
        jp_name: "ティナ",
        booth_item_ids: &[],
        aliases: &[("Tina", "en"), ("ティナ", "ja"), ("てぃな", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
    CanonicalAvatar {
        key: "shira",
        canonical_name: "Shira",
        jp_name: "シラ",
        booth_item_ids: &[],
        aliases: &[("Shira", "en"), ("シラ", "ja"), ("しら", "ja")],
        ambiguity: AvatarAmbiguity::CommonWord,
    },
];

fn alias_index() -> &'static HashMap<String, usize> {
    static INDEX: OnceLock<HashMap<String, usize>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = HashMap::new();
        for (i, av) in AVATAR_CATALOG.iter().enumerate() {
            for term in std::iter::once(av.key)
                .chain(std::iter::once(av.canonical_name))
                .chain(std::iter::once(av.jp_name))
                .chain(av.aliases.iter().map(|(a, _)| *a))
            {
                let norm = normalize_search(term);
                if !norm.is_empty() {
                    map.entry(norm).or_insert(i);
                }
            }
        }
        map
    })
}

fn booth_id_index() -> &'static HashMap<&'static str, usize> {
    static INDEX: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = HashMap::new();
        for (i, av) in AVATAR_CATALOG.iter().enumerate() {
            for &bid in av.booth_item_ids {
                if !bid.is_empty() {
                    map.entry(bid).or_insert(i);
                }
            }
        }
        map
    })
}

/// Look up a canonical avatar by its key, canonical name, Japanese name, or any known alias.
pub fn lookup_by_name_or_alias(raw: &str) -> Option<&'static CanonicalAvatar> {
    let norm = normalize_search(raw);
    if norm.is_empty() {
        return None;
    }
    alias_index().get(&norm).map(|&idx| &AVATAR_CATALOG[idx])
}

/// Look up a canonical avatar by its BOOTH item ID (e.g. `"8962830"` -> `Salt`).
pub fn lookup_by_booth_id(booth_item_id: &str) -> Option<&'static CanonicalAvatar> {
    let trimmed = booth_item_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    booth_id_index().get(trimmed).map(|&idx| &AVATAR_CATALOG[idx])
}

/// Classify an arbitrary alias string into an ambiguity class, honoring catalog overrides
/// and length heuristics (`1-char CJK` or `<=2-char Latin` -> `Short`).
pub fn classify_alias_ambiguity(
    alias_norm: &str,
    latin: bool,
    catalog_hint: Option<AvatarAmbiguity>,
) -> AvatarAmbiguity {
    let char_len = alias_norm.chars().count();
    if (latin && char_len <= 2) || (!latin && char_len <= 1) {
        return AvatarAmbiguity::Short;
    }
    if let Some(hint) = catalog_hint {
        // Specific Japanese katakana/kanji aliases of English common-word avatars (e.g. `ソルト`, `プラム`, `ショコラ`, `シフォン`)
        // are much less ambiguous than their English words (`salt`, `plum`, `chocolat`, `chiffon`),
        // except very short 2-char kana like `しお`/`まよ`/`ゆず`/`ひな`/`もえ` which remain CommonWord.
        if !latin && hint == AvatarAmbiguity::CommonWord && char_len >= 3 {
            return AvatarAmbiguity::Unique;
        }
        return hint;
    }
    if let Some(av) = lookup_by_name_or_alias(alias_norm) {
        if !latin && av.ambiguity == AvatarAmbiguity::CommonWord && char_len >= 3 {
            return AvatarAmbiguity::Unique;
        }
        return av.ambiguity;
    }
    AvatarAmbiguity::Unique
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_lookup_resolves_multilingual_names_and_booth_ids() {
        let salt = lookup_by_name_or_alias("ソルト").expect("salt by jp");
        assert_eq!(salt.key, "salt");
        assert_eq!(lookup_by_booth_id("8962830").map(|a| a.key), Some("salt"));
        assert_eq!(lookup_by_name_or_alias("小盐").map(|a| a.key), Some("salt"));

        assert_eq!(lookup_by_name_or_alias("ショコラ").map(|a| a.key), Some("chocolat"));
        assert_eq!(lookup_by_name_or_alias("プラム").map(|a| a.key), Some("plum"));
        assert_eq!(lookup_by_name_or_alias("信浓").map(|a| a.key), Some("shinano"));
        assert_eq!(lookup_by_name_or_alias("マヌカ").map(|a| a.key), Some("manuka"));
        assert_eq!(lookup_by_name_or_alias("ルルネ").map(|a| a.key), Some("rurune"));
    }

    #[test]
    fn ambiguity_classification_gates_common_words_and_short_cjk() {
        assert_eq!(
            classify_alias_ambiguity("salt", true, Some(AvatarAmbiguity::CommonWord)),
            AvatarAmbiguity::CommonWord
        );
        // 3-char katakana ソルト is distinct enough to treat as Unique
        assert_eq!(
            classify_alias_ambiguity("ソルト", false, Some(AvatarAmbiguity::CommonWord)),
            AvatarAmbiguity::Unique
        );
        assert_eq!(
            classify_alias_ambiguity("萌", false, Some(AvatarAmbiguity::CommonWord)),
            AvatarAmbiguity::Short
        );
        assert_eq!(
            classify_alias_ambiguity("manuka", true, Some(AvatarAmbiguity::Unique)),
            AvatarAmbiguity::Unique
        );
    }
}
