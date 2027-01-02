//! Multi-Signal Context-Gated Avatar Matcher (Tier 1 Structural + Tier 2 Catalog/Ambiguity + Unregistered Discovery).

use super::super::common::{auto_promote_ready_inbox_items, norm_key};
use super::engine::{fold, load_item_assets_and_paths, load_item_tags, round3};
use av_core::avatar_catalog::{
    classify_alias_ambiguity, lookup_by_booth_id, lookup_by_name_or_alias, AvatarAmbiguity,
    CanonicalAvatar, AVATAR_CATALOG,
};
use av_core::error::AppError;
use av_db::repo::now_iso;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

// ============================================================================
// Signal Weights (Tier 1 Structural + Tier 2 Text/Catalog)
// ============================================================================

const W_BOOTH_URL: f64 = 0.96;
const W_UNITY_EXACT: f64 = 0.92;
const W_UNITY_CONTAINS: f64 = 0.80;
const W_BOOTH_TAG: f64 = 0.85;
const W_DESC_COMPAT: f64 = 0.84;
const W_ARCHIVE_EXACT: f64 = 0.84;
const W_ARCHIVE_CONTAINS: f64 = 0.68;
const W_TITLE: f64 = 0.78;
const W_FILENAME_EXACT: f64 = 0.74;
const W_FILENAME_CONTAINS: f64 = 0.62;
const W_DESCRIPTION: f64 = 0.50;
const W_DESCRIPTION_SUPPORT: f64 = 0.62;
const W_DECLARED_COUNT: f64 = 0.25;

const POST_MARKERS: &[&str] = &[
    "対応", "専用", "向け", "モデル", "ちゃん", "さん", "くん", "용", "用", "版",
];
const POST_PARTICLES: &str = "はがをにのともでへやかねよ";

const COLOR_FABRIC_STOPWORDS: &[&str] = &[
    "green", "blue", "red", "pink", "black", "white", "yellow", "purple", "brown", "gray",
    "grey", "pastel", "dark", "light", "lace", "ribbon", "skirt", "color", "colour", "diffuse",
    "albedo", "normal", "mask", "emission", "matcap", "shader", "texture", "tex", "mat",
];

const GENERIC_SIBLING_STEMS: &[&str] = &[
    "material", "materials", "mat", "mats", "common", "shared", "base", "core", "texture",
    "textures", "tex", "shader", "shaders", "prefab", "prefabs", "full", "all", "set", "pack",
    "demo", "sample", "scene", "scenes", "readme", "license", "doc", "docs", "mesh", "fbx",
    "anim", "animation", "animations", "fx", "vfx", "ma", "modularavatar", "liltoon", "poiyomi",
    "quest", "pc", "fallback", "extra", "extras", "bonus", "option", "options", "color", "colors",
    "psd", "clip", "png", "unitypackage", "main", "default", "standard", "lite", "light",
    "00", "01", "02", "03", "04", "05", "v1", "v2", "v3",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextContext {
    /// Explicit compatibility list (`【対応アバター】`, BOOTH tags, `.prefab`/`.unitypackage` stems).
    StructuralOrCompat,
    /// Item title (allows `CommonWord` with support marker or multi-avatar list coherence).
    Title,
    /// Neutral description prose (strict against `CommonWord` and `Short`).
    NeutralProse,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathTier {
    Structural,        // .unitypackage, .prefab, .fbx, .blend, .vrm, or directory
    Medium,            // .anim, .controller, .asset, .psd, .clip, misc
    TextureOrMaterial, // .png, .tga, .jpg, .webp, .mat, .shader, .cs, .meta
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DescZone {
    Compat,
    Planned,
    Negative,
    Prose,
}

struct AliasDef {
    raw: String,
    norm: String,
    search: String,
    latin: bool,
    ambiguity: AvatarAmbiguity,
}

struct AvatarDef {
    id: i64,
    name: String,
    booth_ids: Vec<String>,
    canonical_key: Option<&'static str>,
    aliases: Vec<AliasDef>,
}

struct CatalogUnregisteredDef {
    catalog: &'static CanonicalAvatar,
    aliases: Vec<AliasDef>,
}

struct TextHit {
    id: i64,
    name: String,
    alias: String,
    exact: bool,
    ambiguity: AvatarAmbiguity,
    has_adjacent_support: bool,
}

struct HitAcc {
    id: i64,
    name: String,
    weights: HashMap<&'static str, f64>,
    evidence: Vec<String>,
}

struct CandidateAcc {
    canonical_key: Option<String>,
    display_name: String,
    booth_item_id: Option<String>,
    source: &'static str,
    confidence: f64,
    evidence: Vec<String>,
}

fn is_strong_source(src: &str) -> bool {
    matches!(
        src,
        "booth_url"
            | "booth_tag"
            | "desc_compat"
            | "archive_path"
            | "unitypackage_path"
            | "filename"
            | "title"
    )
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

fn build_alias_defs(
    raw_terms: impl IntoIterator<Item = String>,
    catalog_hint: Option<AvatarAmbiguity>,
) -> Vec<AliasDef> {
    let mut aliases = Vec::new();
    let mut seen = HashSet::new();
    for raw in raw_terms {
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
        // Skip 1-char Latin (`a`, `s`) which are never standalone avatar names.
        if latin && char_len < 2 {
            continue;
        }
        let ambiguity = classify_alias_ambiguity(&key, latin, catalog_hint);
        let search = fold(trimmed);
        aliases.push(AliasDef {
            raw: trimmed.to_string(),
            norm: key,
            search,
            latin,
            ambiguity,
        });
    }
    aliases
}

fn build_avatar_defs(conn: &Connection) -> (Vec<AvatarDef>, Vec<CatalogUnregisteredDef>) {
    let mut avatars: Vec<(i64, String, Option<String>)> = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT id, name, booth_item_id FROM avatars ORDER BY id") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        }) {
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

    let mut registered_catalog_keys: HashSet<&'static str> = HashSet::new();
    let mut registered_norms: HashSet<String> = HashSet::new();
    let mut defs = Vec::with_capacity(avatars.len());

    for (id, name, booth_id_opt) in avatars {
        if name.trim().is_empty() {
            continue;
        }
        let mut raws = vec![name.clone()];
        if let Some(extra) = alias_map.remove(&id) {
            raws.extend(extra);
        }
        let clean_booth = booth_id_opt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        // Enrich registered avatar in-memory from the built-in catalog so existing avatars
        // immediately benefit from multilingual aliases & BOOTH IDs without re-registration.
        let catalog_match = clean_booth
            .as_deref()
            .and_then(lookup_by_booth_id)
            .or_else(|| lookup_by_name_or_alias(&name))
            .or_else(|| raws.iter().find_map(|r| lookup_by_name_or_alias(r)));

        let mut booth_ids = Vec::new();
        if let Some(bid) = clean_booth {
            booth_ids.push(bid);
        }
        let mut canonical_key = None;
        let mut catalog_hint = None;
        if let Some(cat) = catalog_match {
            registered_catalog_keys.insert(cat.key);
            canonical_key = Some(cat.key);
            catalog_hint = Some(cat.ambiguity);
            for &bid in cat.booth_item_ids {
                if !bid.is_empty() && !booth_ids.iter().any(|b| b == bid) {
                    booth_ids.push(bid.to_string());
                }
            }
            for (al, _) in cat.aliases {
                raws.push((*al).to_string());
            }
            if !cat.canonical_name.is_empty() {
                raws.push(cat.canonical_name.to_string());
            }
            if !cat.jp_name.is_empty() {
                raws.push(cat.jp_name.to_string());
            }
        }

        let aliases = build_alias_defs(raws, catalog_hint);
        for a in &aliases {
            registered_norms.insert(a.norm.clone());
        }
        defs.push(AvatarDef {
            id,
            name,
            booth_ids,
            canonical_key,
            aliases,
        });
    }

    let mut unregistered = Vec::new();
    for cat in AVATAR_CATALOG {
        if registered_catalog_keys.contains(cat.key) {
            continue;
        }
        let key_norm = norm_key(cat.canonical_name);
        if registered_norms.contains(&key_norm) {
            continue;
        }
        let mut terms: Vec<String> = Vec::with_capacity(cat.aliases.len() + 2);
        terms.push(cat.canonical_name.to_string());
        if !cat.jp_name.is_empty() {
            terms.push(cat.jp_name.to_string());
        }
        for (al, _) in cat.aliases {
            terms.push((*al).to_string());
        }
        let aliases = build_alias_defs(terms, Some(cat.ambiguity));
        if !aliases.is_empty() {
            unregistered.push(CatalogUnregisteredDef {
                catalog: cat,
                aliases,
            });
        }
    }

    (defs, unregistered)
}

fn has_preceding_for_marker(hay: &str, byte_start: usize) -> bool {
    let prefix = hay[..byte_start].trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '_' | '-' | ':' | '「' | '[' | '(' | '【'));
    if let Some(before_for) = prefix.strip_suffix("for") {
        return before_for
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
    }
    false
}

fn latin_boundary_ok(hay: &str, byte_start: usize, byte_len: usize) -> (bool, bool) {
    let before = hay[..byte_start].chars().next_back();
    if before.is_some_and(|c| c.is_alphanumeric()) {
        return (false, false);
    }
    let pre_sup = has_preceding_for_marker(hay, byte_start);
    let rest = &hay[byte_start + byte_len..];
    let Some(after) = rest.chars().next() else {
        return (true, pre_sup);
    };
    if !after.is_alphanumeric() {
        let rest_trim = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '　');
        let adj_sup = pre_sup || POST_MARKERS.iter().any(|m| rest_trim.starts_with(m));
        return (true, adj_sup);
    }
    if is_cjk_char(after) {
        if POST_MARKERS.iter().any(|m| rest.starts_with(m)) {
            return (true, true);
        }
        if POST_PARTICLES.contains(after) {
            return (true, pre_sup);
        }
    }
    // Allow version/body suffix like `ChiffonV2` or `Airi_v2` (digit after `v`)
    if after == 'v' {
        let after_v = rest[1..].chars().next();
        if after_v.is_some_and(|c| c.is_ascii_digit()) {
            return (true, pre_sup);
        }
    }
    (false, false)
}

fn cjk_adjacent_support(hay: &str, byte_end: usize) -> bool {
    let rest = hay[byte_end..].trim_start_matches(|c: char| c.is_whitespace() || c == '　');
    POST_MARKERS.iter().any(|m| rest.starts_with(m))
}

fn compat_negation_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(非対応|未対応|対応しておりません|対応していません|対応外|対応不可|予定なし|not\s+supported|unsupported|not\s+compatible|does\s+not\s+fit)",
        )
        .unwrap()
    })
}

fn inclusion_disclaimer_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(本体は含まれません|本体は付属しません|アバターは含まれません|avatar\s+not\s+included|not\s+included)")
            .unwrap()
    })
}

fn is_line_compat_negated(line: &str) -> bool {
    if !compat_negation_re().is_match(line) {
        return false;
    }
    // If line is purely an inclusion disclaimer without compat negation, `compat_negation_re` already returned false.
    // Even if both appear on one line (rare), compat negation takes precedence unless only inclusion disclaimer exists.
    let _ = inclusion_disclaimer_re();
    true
}

fn alias_hit_rank(exact: bool, amb: AvatarAmbiguity, adj_sup: bool) -> u8 {
    let amb_score = match amb {
        AvatarAmbiguity::Unique => 6,
        AvatarAmbiguity::CommonWord => 3,
        AvatarAmbiguity::Short => 0,
    };
    amb_score + if exact { 2 } else { 0 } + if adj_sup { 1 } else { 0 }
}

fn match_aliases_in_text(
    text: &str,
    aliases: &[AliasDef],
) -> Option<(String, bool, AvatarAmbiguity, bool)> {
    if text.is_empty() {
        return None;
    }
    let hay_lower = fold(text);
    let text_norm = norm_key(text);
    let mut best: Option<(u8, String, bool, AvatarAmbiguity, bool)> = None;

    for a in aliases {
        if a.search.is_empty() {
            continue;
        }
        let mut found = false;
        let mut adj_sup = false;
        let mut from = 0usize;
        while from <= hay_lower.len() {
            let Some(rel) = hay_lower[from..].find(&a.search) else {
                break;
            };
            let idx = from + rel;
            if a.latin {
                let (ok, sup) = latin_boundary_ok(&hay_lower, idx, a.search.len());
                if ok {
                    found = true;
                    adj_sup = sup;
                    break;
                }
            } else {
                // For 1-char CJK (`Short`, e.g. `萌`), require boundary (not inside `萌え袖`/`可愛萌`).
                if a.ambiguity == AvatarAmbiguity::Short {
                    let before = hay_lower[..idx].chars().next_back();
                    let after_slice = &hay_lower[idx + a.search.len()..];
                    let after = after_slice.chars().next();
                    let left_ok = before.is_none_or(|c| !c.is_alphanumeric());
                    let sup = cjk_adjacent_support(&hay_lower, idx + a.search.len());
                    let right_ok = after.is_none_or(|c| !c.is_alphanumeric()) || sup;
                    if left_ok && right_ok {
                        found = true;
                        adj_sup = sup;
                        break;
                    }
                } else {
                    found = true;
                    adj_sup = cjk_adjacent_support(&hay_lower, idx + a.search.len());
                    break;
                }
            }
            let step = hay_lower[idx..].chars().next().map_or(1, |c| c.len_utf8());
            from = idx + step;
        }
        if !found
            && !a.latin
            && a.ambiguity != AvatarAmbiguity::Short
            && !a.norm.is_empty()
            && text_norm.contains(&a.norm)
        {
            found = true;
        }
        if found {
            let exact = a.norm == text_norm;
            let rank = alias_hit_rank(exact, a.ambiguity, adj_sup);
            if best.as_ref().is_none_or(|b| rank > b.0) {
                best = Some((rank, a.raw.clone(), exact, a.ambiguity, adj_sup));
                if rank >= 9 {
                    break;
                }
            }
        }
    }
    best.map(|(_, raw, exact, amb, adj_sup)| (raw, exact, amb, adj_sup))
}

fn match_avatars_in_text(text: &str, defs: &[AvatarDef], ctx: TextContext) -> Vec<TextHit> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut raw_hits = Vec::new();
    for d in defs {
        if let Some((alias, exact, ambiguity, has_adjacent_support)) =
            match_aliases_in_text(text, &d.aliases)
        {
            raw_hits.push(TextHit {
                id: d.id,
                name: d.name.clone(),
                alias,
                exact,
                ambiguity,
                has_adjacent_support,
            });
        }
    }
    // List coherence: when >=2 distinct avatars appear in the same segment/title
    // (e.g. "Plum/Chocolat/Chiffon/Lime/Salt"), unlock CommonWord siblings in that list.
    let list_coherent = raw_hits.len() >= 2;
    raw_hits
        .into_iter()
        .filter(|h| match (ctx, h.ambiguity) {
            (_, AvatarAmbiguity::Unique) => true,
            (TextContext::StructuralOrCompat, AvatarAmbiguity::CommonWord) => true,
            (TextContext::StructuralOrCompat, AvatarAmbiguity::Short) => {
                h.exact || h.has_adjacent_support
            }
            (TextContext::Title, AvatarAmbiguity::CommonWord) => {
                h.exact || h.has_adjacent_support || list_coherent
            }
            (TextContext::Title, AvatarAmbiguity::Short) => h.exact || h.has_adjacent_support,
            (TextContext::NeutralProse, AvatarAmbiguity::CommonWord) => {
                h.has_adjacent_support || (list_coherent && text.contains('/'))
            }
            (TextContext::NeutralProse, AvatarAmbiguity::Short) => h.has_adjacent_support,
        })
        .collect()
}

fn tag_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s\u{3000}]*(?:対応|専用|用|向け|용)\s*$").unwrap())
}

fn support_words_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(対応|専用|サポート|対応済|使用でき|使え)").unwrap())
}

fn booth_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)https?://(?:[a-z0-9-]+\.)?booth\.pm/(?:[a-z]{2}(?:-[a-z]{2})?/)?items/([1-9]\d{4,11})\b")
            .unwrap()
    })
}

fn header_break_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[※▼■●◆◇#*\-=【＜<]").unwrap())
}

fn classify_zone_header(line: &str) -> Option<DescZone> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    // Planned / future support
    if trimmed.contains("今後対応予定")
        || trimmed.contains("今後追加予定")
        || trimmed.contains("近日対応予定")
        || trimmed.contains("対応予定")
        || lower.contains("planned avatar")
    {
        return Some(DescZone::Planned);
    }
    // Negative / non-compatibility / showcase / promo / credits
    if trimmed.contains("着用モデル")
        || trimmed.contains("サンプルモデル")
        || trimmed.contains("使用アバター")
        || trimmed.contains("モデル使用")
        || trimmed.contains("撮影使用")
        || trimmed.contains("モデル協力")
        || trimmed.contains("改変例")
        || trimmed.contains("おすすめ商品")
        || trimmed.contains("関連商品")
        || trimmed.contains("その他作品")
        || trimmed.contains("利用規約")
        || trimmed.contains("クレジット")
        || lower.contains("model used")
        || lower.contains("preview avatar")
        || lower.contains("shown on")
        || lower.contains("credits")
        || lower.contains("terms of")
    {
        return Some(DescZone::Negative);
    }
    // Explicit positive compatibility section header
    if trimmed.contains("対応アバター")
        || trimmed.contains("対応モデル")
        || trimmed.contains("対応素体")
        || trimmed.contains("想定アバター")
        || trimmed.contains("対応一覧")
        || lower.contains("supported avatar")
        || lower.contains("compatible avatar")
    {
        return Some(DescZone::Compat);
    }
    None
}

fn segment_description(description: &str) -> Vec<(DescZone, &str)> {
    let mut out = Vec::new();
    if description.is_empty() {
        return out;
    }
    let header_re = header_break_re();
    let mut zone = DescZone::Prose;
    for line in description.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if zone == DescZone::Planned || zone == DescZone::Negative {
                zone = DescZone::Prose;
            }
            continue;
        }
        if let Some(new_zone) = classify_zone_header(trimmed) {
            zone = new_zone;
            // A header line itself can also contain inline names like "対応アバター：マヌカ / しなの"
            if new_zone == DescZone::Compat {
                out.push((DescZone::Compat, line));
            }
            continue;
        }
        if header_re.is_match(trimmed) && zone != DescZone::Prose {
            zone = DescZone::Prose;
        }
        if zone != DescZone::Planned && zone != DescZone::Negative {
            out.push((zone, line));
        }
    }
    out
}

fn strip_ext(seg: &str) -> &str {
    if let Some((stem, ext)) = seg.rsplit_once('.') {
        if !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 14
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return stem;
        }
    }
    seg
}

fn path_ext_lower(path: &str) -> &str {
    path.rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| !e.contains('/') && !e.contains('\\') && e.len() <= 14)
        .unwrap_or("")
}

fn classify_path_tier(path: &str) -> PathTier {
    if path.ends_with('/') || path.ends_with('\\') {
        return PathTier::Structural;
    }
    match path_ext_lower(path).to_ascii_lowercase().as_str() {
        "unitypackage" | "prefab" | "fbx" | "blend" | "vrm" => PathTier::Structural,
        "png" | "tga" | "jpg" | "jpeg" | "webp" | "psd" | "bmp" | "mat" | "shader" | "hlsl"
        | "cginc" | "cs" | "meta" | "json" | "txt" | "md" => PathTier::TextureOrMaterial,
        _ => PathTier::Medium,
    }
}

fn has_color_fabric_stopword(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| !tok.is_empty() && COLOR_FABRIC_STOPWORDS.contains(&tok))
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

fn add_candidate(
    cands: &mut HashMap<String, CandidateAcc>,
    canonical_key: Option<String>,
    display_name: String,
    booth_item_id: Option<String>,
    source: &'static str,
    confidence: f64,
    ev: String,
) {
    let dedup_key = canonical_key
        .clone()
        .unwrap_or_else(|| norm_key(&display_name));
    if dedup_key.is_empty() {
        return;
    }
    let entry = cands.entry(dedup_key).or_insert_with(|| CandidateAcc {
        canonical_key,
        display_name,
        booth_item_id: booth_item_id.clone(),
        source,
        confidence,
        evidence: Vec::new(),
    });
    if confidence > entry.confidence {
        entry.confidence = confidence;
        entry.source = source;
    }
    if entry.booth_item_id.is_none() && booth_item_id.is_some() {
        entry.booth_item_id = booth_item_id;
    }
    if !entry.evidence.contains(&ev) && entry.evidence.len() < 8 {
        entry.evidence.push(ev);
    }
}

fn run_path_pass(
    paths: &[String],
    defs: &[AvatarDef],
    unregistered: &[CatalogUnregisteredDef],
    source: &'static str,
    exact_w: f64,
    contains_w: f64,
    acc: &mut HashMap<i64, HitAcc>,
    cands: &mut HashMap<String, CandidateAcc>,
) {
    for p in paths {
        if p.is_empty() {
            continue;
        }
        let tier = classify_path_tier(p);
        let norm_path = p.replace('\\', "/");
        let segs: Vec<&str> = norm_path.split('/').filter(|s| !s.is_empty()).collect();
        let last_idx = segs.len().saturating_sub(1);

        // 1) Exact segment match (directory or stripped filename stem matches an alias exactly)
        let mut exact_seen = HashSet::new();
        for (si, seg) in segs.iter().enumerate() {
            let is_leaf_file = si == last_idx && !norm_path.ends_with('/');
            if is_leaf_file && tier == PathTier::TextureOrMaterial {
                continue;
            }
            let n = norm_key(strip_ext(seg));
            if n.is_empty() {
                continue;
            }
            for d in defs {
                if d.aliases.iter().any(|a| a.norm == n) && exact_seen.insert(d.id) {
                    add_evidence(acc, d.id, &d.name, source, exact_w, format!(r#"{source}: "{p}""#));
                }
            }
            if tier == PathTier::Structural || !is_leaf_file {
                for u in unregistered {
                    if u.aliases.iter().any(|a| a.norm == n) {
                        add_candidate(
                            cands,
                            Some(u.catalog.key.to_string()),
                            u.catalog.canonical_name.to_string(),
                            u.catalog.booth_item_ids.first().map(|s| (*s).to_string()),
                            source,
                            exact_w,
                            format!(r#"{source}: "{p}""#),
                        );
                    }
                }
            }
        }
        if !exact_seen.is_empty() {
            continue;
        }

        // 2) Tokenized stem match (e.g. `Cherry Rush - Chocolat.prefab`, `CherryRush_Salt.unitypackage`)
        let mut hit_seen = HashSet::new();
        for (si, seg) in segs.iter().enumerate() {
            let is_leaf_file = si == last_idx && !norm_path.ends_with('/');
            let stem = strip_ext(seg);
            if stem.is_empty() {
                continue;
            }
            let ctx = if is_leaf_file && tier == PathTier::TextureOrMaterial {
                // Prevent `mint_green.png` / `chiffon_lace.mat` from matching CommonWord/Short avatars.
                TextContext::NeutralProse
            } else if is_leaf_file && tier == PathTier::Medium && has_color_fabric_stopword(stem) {
                TextContext::NeutralProse
            } else {
                TextContext::StructuralOrCompat
            };

            for h in match_avatars_in_text(stem, defs, ctx) {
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

            if tier == PathTier::Structural {
                for u in unregistered {
                    if let Some((_, exact, amb, adj_sup)) = match_aliases_in_text(stem, &u.aliases) {
                        if amb != AvatarAmbiguity::Short || exact || adj_sup {
                            add_candidate(
                                cands,
                                Some(u.catalog.key.to_string()),
                                u.catalog.canonical_name.to_string(),
                                u.catalog.booth_item_ids.first().map(|s| (*s).to_string()),
                                source,
                                contains_w,
                                format!(r#"{source}: "{p}""#),
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Extract clean unregistered avatar names from sibling `.prefab` or `.unitypackage` naming
/// patterns like `Cherry Rush - Kumaly.prefab` or `CherryRush_Ichigo.unitypackage` when >=2
/// siblings share the same prefix and at least one sibling already matched a known avatar.
fn discover_sibling_prefab_candidates(
    paths: &[String],
    defs: &[AvatarDef],
    unregistered: &[CatalogUnregisteredDef],
    source: &'static str,
    cands: &mut HashMap<String, CandidateAcc>,
) {
    let mut groups: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for p in paths {
        let lower = p.to_ascii_lowercase();
        if !lower.ends_with(".prefab") && !lower.ends_with(".unitypackage") {
            continue;
        }
        let stem = base_stem(p);
        let split_res = stem
            .rsplit_once(" - ")
            .or_else(|| stem.rsplit_once("_for_"))
            .or_else(|| stem.rsplit_once(" for "))
            .or_else(|| stem.rsplit_once('_'));
        let Some((prefix_raw, suffix_raw)) = split_res else {
            continue;
        };
        let prefix = prefix_raw.trim();
        let suffix = suffix_raw
            .trim()
            .trim_end_matches([')', ']', '】', '）'])
            .trim_start_matches(['(', '[', '【', '（'])
            .trim();
        if prefix.len() < 3 || suffix.is_empty() {
            continue;
        }
        groups
            .entry(prefix.to_ascii_lowercase())
            .or_default()
            .push((suffix.to_string(), p.clone()));
    }

    for (_prefix, members) in groups {
        if members.len() < 2 {
            continue;
        }
        // Require at least 1 sibling in this prefix group to be a known/catalog avatar
        // so unrelated multi-part prefabs (`Chair_Leg.prefab`, `Chair_Seat.prefab`) are ignored.
        let has_known_anchor = members.iter().any(|(suf, _)| {
            let n = norm_key(suf);
            defs.iter().any(|d| d.aliases.iter().any(|a| a.norm == n))
                || unregistered.iter().any(|u| u.aliases.iter().any(|a| a.norm == n))
        });
        if !has_known_anchor {
            continue;
        }

        for (suf, full_path) in members {
            let n = norm_key(&suf);
            if n.is_empty() || n.chars().count() < 2 || n.chars().count() > 24 {
                continue;
            }
            if n.bytes().all(|b| b.is_ascii_digit())
                || GENERIC_SIBLING_STEMS.contains(&n.as_str())
                || has_color_fabric_stopword(&suf)
            {
                continue;
            }
            // Skip if already a registered avatar
            if defs.iter().any(|d| d.aliases.iter().any(|a| a.norm == n)) {
                continue;
            }
            if let Some(cat) = lookup_by_name_or_alias(&suf) {
                add_candidate(
                    cands,
                    Some(cat.key.to_string()),
                    cat.canonical_name.to_string(),
                    cat.booth_item_ids.first().map(|s| (*s).to_string()),
                    source,
                    0.82,
                    format!(r#"{source}: "{full_path}""#),
                );
            } else {
                add_candidate(
                    cands,
                    None,
                    suf,
                    None,
                    source,
                    0.76,
                    format!(r#"{source}: "{full_path}""#),
                );
            }
        }
    }
}

fn sync_item_avatar_candidates(
    conn: &Connection,
    item_id: i64,
    matched_registered_keys: &HashSet<String>,
    cands: HashMap<String, CandidateAcc>,
) -> usize {
    let ts = now_iso();
    let mut keep_keys: HashSet<String> = HashSet::new();
    let mut pending_count = 0usize;

    for (key, c) in cands {
        if matched_registered_keys.contains(&key) {
            continue;
        }
        let db_key = c
            .canonical_key
            .clone()
            .unwrap_or_else(|| c.display_name.to_ascii_lowercase());
        keep_keys.insert(db_key.clone());

        let existing_state: Option<String> = conn
            .query_row(
                "SELECT state FROM item_avatar_candidates WHERE item_id = ?1 AND IFNULL(canonical_key, LOWER(display_name)) = ?2",
                params![item_id, db_key],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None);
        if matches!(existing_state.as_deref(), Some("dismissed") | Some("accepted")) {
            continue;
        }
        let ev_json = serde_json::to_string(&c.evidence).unwrap_or_else(|_| "[]".to_string());
        let _ = conn.execute(
            "INSERT INTO item_avatar_candidates(item_id, avatar_id, canonical_key, display_name, booth_item_id, confidence, source, evidence_json, state, created_at, updated_at) \
             VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?8) \
             ON CONFLICT(item_id, IFNULL(canonical_key, LOWER(display_name))) DO UPDATE SET \
             display_name = excluded.display_name, \
             booth_item_id = COALESCE(excluded.booth_item_id, item_avatar_candidates.booth_item_id), \
             confidence = excluded.confidence, \
             source = excluded.source, \
             evidence_json = excluded.evidence_json, \
             updated_at = excluded.updated_at \
             WHERE item_avatar_candidates.state = 'pending'",
            params![
                item_id,
                c.canonical_key,
                c.display_name,
                c.booth_item_id,
                round3(c.confidence),
                c.source,
                ev_json,
                ts,
            ],
        );
        pending_count += 1;
    }

    // Remove stale pending candidates that are no longer detected (never touch accepted/dismissed).
    let existing_pending: Vec<(i64, String)> = conn
        .prepare(
            "SELECT id, IFNULL(canonical_key, LOWER(display_name)) FROM item_avatar_candidates WHERE item_id = ?1 AND state = 'pending'",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([item_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .ok()
                .map(|it| it.flatten().collect())
        })
        .unwrap_or_default();
    for (cid, db_key) in existing_pending {
        if !keep_keys.contains(&db_key) {
            let _ = conn.execute(
                "DELETE FROM item_avatar_candidates WHERE id = ?1 AND state = 'pending'",
                [cid],
            );
        }
    }
    pending_count
}

/// Multi-signal alias-aware avatar matcher reading evidence from DB and updating `item_avatars`
/// (`source = 'auto'`) plus `item_avatar_candidates` (`state = 'pending'`).
/// Existing non-auto (`manual`/`confirmed`) rows and `accepted`/`dismissed` candidates are strictly preserved.
pub fn match_item_avatars_db(conn: &Connection, item_id: i64) -> Result<Value, AppError> {
    let row: Option<(String, Option<String>, Option<String>, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT title, title_ja, description, notes, source_item_id FROM items WHERE id = ?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let Some((title, title_ja, description_opt, notes_opt, self_booth_id_opt)) = row else {
        return Err(AppError::not_found(format!("条目不存在: {item_id}")));
    };

    // On-demand backfill: if an archive asset lists nested `.unitypackage` entries that have
    // never been indexed into `unitypackage_assets`, stream & persist them before matching.
    let _ = crate::worker::handlers::import::ensure_nested_unitypackages_indexed_for_item(conn, item_id);

    let description = description_opt.unwrap_or_default();
    let notes = notes_opt.unwrap_or_default();
    let self_booth_id = self_booth_id_opt
        .as_deref()
        .map(str::trim)
        .unwrap_or("");
    let title_combined = match title_ja.as_deref() {
        Some(ja) if !ja.trim().is_empty() => format!("{title} {ja}"),
        _ => title.clone(),
    };

    let (defs, unregistered) = build_avatar_defs(conn);
    let tags = load_item_tags(conn, item_id);
    let (file_names, archive_paths, upkg_paths) = load_item_assets_and_paths(conn, item_id);

    let mut acc: HashMap<i64, HitAcc> = HashMap::new();
    let mut cands: HashMap<String, CandidateAcc> = HashMap::new();

    // Build fast lookup from BOOTH item ID -> registered avatar(s)
    let mut booth_id_to_avatars: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    for d in &defs {
        for bid in &d.booth_ids {
            booth_id_to_avatars
                .entry(bid.as_str())
                .or_default()
                .push((d.id, d.name.as_str()));
        }
    }

    // 0. Tier 1: BOOTH URL cross-referencing (in non-negative/non-planned description & notes)
    let desc_segments = segment_description(&description);
    let url_re = booth_url_re();
    let mut scan_booth_urls = |line: &str| {
        if is_line_compat_negated(line) {
            return;
        }
        for cap in url_re.captures_iter(line) {
            let Some(bid) = cap.get(1).map(|m| m.as_str()) else {
                continue;
            };
            if bid == self_booth_id {
                continue;
            }
            if let Some(av_list) = booth_id_to_avatars.get(bid) {
                for &(aid, aname) in av_list {
                    add_evidence(
                        &mut acc,
                        aid,
                        aname,
                        "booth_url",
                        W_BOOTH_URL,
                        format!("booth_url: booth.pm/items/{bid}"),
                    );
                }
            } else if let Some(cat) = lookup_by_booth_id(bid) {
                add_candidate(
                    &mut cands,
                    Some(cat.key.to_string()),
                    cat.canonical_name.to_string(),
                    Some(bid.to_string()),
                    "booth_url",
                    0.95,
                    format!("booth_url: booth.pm/items/{bid}"),
                );
            }
        }
    };
    for (_, line) in &desc_segments {
        scan_booth_urls(line);
    }
    for line in notes.lines() {
        scan_booth_urls(line);
    }

    // 1. title
    if !is_line_compat_negated(&title_combined) {
        for h in match_avatars_in_text(&title_combined, &defs, TextContext::Title) {
            add_evidence(
                &mut acc,
                h.id,
                &h.name,
                "title",
                W_TITLE,
                format!(r#"title: matched "{}""#, h.alias),
            );
        }
        for u in &unregistered {
            if let Some((al, exact, amb, adj_sup)) =
                match_aliases_in_text(&title_combined, &u.aliases)
            {
                let allow = match amb {
                    AvatarAmbiguity::Unique => true,
                    AvatarAmbiguity::CommonWord => exact || adj_sup || title_combined.contains('/'),
                    AvatarAmbiguity::Short => exact || adj_sup,
                };
                if allow {
                    add_candidate(
                        &mut cands,
                        Some(u.catalog.key.to_string()),
                        u.catalog.canonical_name.to_string(),
                        u.catalog.booth_item_ids.first().map(|s| (*s).to_string()),
                        "title",
                        W_TITLE,
                        format!(r#"title: matched "{al}""#),
                    );
                }
            }
        }
    }

    // 2. booth_tag
    let suffix_re = tag_suffix_re();
    for tag in &tags {
        let fq = tag.trim();
        if fq.is_empty() || is_line_compat_negated(fq) {
            continue;
        }
        let mut variants = vec![fq.to_string()];
        let stripped = suffix_re.replace(fq, "").trim().to_string();
        if !stripped.is_empty() && stripped != fq {
            variants.push(stripped);
        }
        let mut seen = HashSet::new();
        for v in &variants {
            for h in match_avatars_in_text(v, &defs, TextContext::StructuralOrCompat) {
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
            for u in &unregistered {
                if let Some((_, exact, amb, adj_sup)) = match_aliases_in_text(v, &u.aliases) {
                    if amb != AvatarAmbiguity::Short || exact || adj_sup {
                        add_candidate(
                            &mut cands,
                            Some(u.catalog.key.to_string()),
                            u.catalog.canonical_name.to_string(),
                            u.catalog.booth_item_ids.first().map(|s| (*s).to_string()),
                            "booth_tag",
                            W_BOOTH_TAG,
                            format!(r#"booth_tag: "{tag}""#),
                        );
                    }
                }
            }
        }
    }

    // 3. description (structured Compat section vs NeutralProse, skipping Planned & Negative)
    let support_re = support_words_re();
    for (zone, line) in &desc_segments {
        if is_line_compat_negated(line) {
            continue;
        }
        let (ctx, src, w) = match zone {
            DescZone::Compat => (TextContext::StructuralOrCompat, "desc_compat", W_DESC_COMPAT),
            DescZone::Prose => {
                let w = if support_re.is_match(line) {
                    W_DESCRIPTION_SUPPORT
                } else {
                    W_DESCRIPTION
                };
                (TextContext::NeutralProse, "description", w)
            }
            DescZone::Planned | DescZone::Negative => continue,
        };
        for h in match_avatars_in_text(line, &defs, ctx) {
            add_evidence(
                &mut acc,
                h.id,
                &h.name,
                src,
                w,
                format!(r#"{src}: matched "{}""#, h.alias),
            );
        }
        if *zone == DescZone::Compat {
            for u in &unregistered {
                if let Some((al, exact, amb, adj_sup)) = match_aliases_in_text(line, &u.aliases) {
                    if amb != AvatarAmbiguity::Short || exact || adj_sup {
                        add_candidate(
                            &mut cands,
                            Some(u.catalog.key.to_string()),
                            u.catalog.canonical_name.to_string(),
                            u.catalog.booth_item_ids.first().map(|s| (*s).to_string()),
                            "desc_compat",
                            W_DESC_COMPAT,
                            format!(r#"desc_compat: matched "{al}""#),
                        );
                    }
                }
            }
        }
    }

    // 4. archive_path
    run_path_pass(
        &archive_paths,
        &defs,
        &unregistered,
        "archive_path",
        W_ARCHIVE_EXACT,
        W_ARCHIVE_CONTAINS,
        &mut acc,
        &mut cands,
    );

    // 5. unitypackage_path (now includes nested `.unitypackage` prefabs!)
    run_path_pass(
        &upkg_paths,
        &defs,
        &unregistered,
        "unitypackage_path",
        W_UNITY_EXACT,
        W_UNITY_CONTAINS,
        &mut acc,
        &mut cands,
    );

    // 5b. Sibling prefab / nested package discovery for brand-new avatars not yet in catalog
    discover_sibling_prefab_candidates(
        &upkg_paths,
        &defs,
        &unregistered,
        "prefab_sibling",
        &mut cands,
    );
    discover_sibling_prefab_candidates(
        &archive_paths,
        &defs,
        &unregistered,
        "package_sibling",
        &mut cands,
    );

    // 6. filename (and BOOTH snapshot variation/file names)
    for f in &file_names {
        let stem = base_stem(f);
        if stem.is_empty() {
            continue;
        }
        let ctx = if classify_path_tier(f) == PathTier::TextureOrMaterial {
            TextContext::NeutralProse
        } else {
            TextContext::StructuralOrCompat
        };
        for h in match_avatars_in_text(&stem, &defs, ctx) {
            let w = if h.exact {
                W_FILENAME_EXACT
            } else {
                W_FILENAME_CONTAINS
            };
            add_evidence(&mut acc, h.id, &h.name, "filename", w, format!(r#"filename: "{f}""#));
        }
    }

    // Declared count cross-check & DB update
    let declared_count =
        parse_declared_count(&title_combined).or_else(|| parse_declared_count(&description));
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

    // Only drop weak neutral-prose-only hits when strong structural/compat/tag/URL hits exist.
    let strong_hits: Vec<&FinalHit> = all_hits
        .iter()
        .filter(|h| h.confidence >= 0.5 && h.sources.iter().any(|s| is_strong_source(s)))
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

    // Track keys of all registered avatars already matched/protected so they aren't duplicated as unregistered candidates.
    let mut matched_keys: HashSet<String> = HashSet::new();
    for d in &defs {
        if keep_ids.contains(&d.id) || protected_ids.contains(&d.id) {
            if let Some(ck) = d.canonical_key {
                matched_keys.insert(ck.to_string());
            }
            matched_keys.insert(norm_key(&d.name));
        }
    }
    let pending_candidates = sync_item_avatar_candidates(conn, item_id, &matched_keys, cands);

    auto_promote_ready_inbox_items(conn, Some(item_id));

    Ok(json!({
        "itemId": item_id,
        "addedItem": added_item,
        "removedItem": removed_item,
        "hits": hits_json,
        "declared": declared_count,
        "pendingCandidates": pending_candidates,
    }))
}
