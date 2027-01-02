//! Category classification scoring engine and DB evidence application.

use super::rules::{EvidenceField, CATEGORY_RULES};
use super::super::common::{category_defs, get_setting, CatDef};
use av_core::error::AppError;
use av_db::repo::now_iso;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const CONFIDENCE_SATURATION: f64 = 2.0;
const AMBIGUITY_MARGIN: f64 = 0.35;
const AMBIGUITY_PENALTY: f64 = 0.6;
const MAX_EVIDENCE: usize = 12;
const PATH_GAIN_CAP: f64 = 0.6;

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
pub(super) fn fold(s: &str) -> String {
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
            let boundary_before = before.is_none_or(|c| !is_ascii_alnum_char(c));
            let boundary_after = after.is_none_or(|c| !is_ascii_alnum_char(c));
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

pub(super) fn round3(v: f64) -> f64 {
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
            matched.sort_by_key(|m| std::cmp::Reverse(m.1.chars().count()));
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

pub(super) fn load_item_tags(conn: &Connection, item_id: i64) -> Vec<String> {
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

pub(super) fn load_item_assets_and_paths(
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
        // Still load BOOTH snapshot variation/file names when local files are absent.
        let mut snap_files = Vec::new();
        if let Ok(Some(files_json)) = conn
            .query_row(
                "SELECT files_json FROM source_snapshots WHERE item_id = ?1 AND files_json IS NOT NULL ORDER BY id DESC LIMIT 1",
                [item_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|o| o.flatten())
        {
            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&files_json) {
                for v in arr {
                    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        snap_files.push(s.to_string());
                    } else if let Some(s) = v.get("name").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                        snap_files.push(s.to_string());
                    }
                }
            }
        }
        return (snap_files, Vec::new(), Vec::new());
    }
    let placeholders = (0..asset_ids.len())
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");

    // Prioritize high-signal structural entries (.unitypackage/.prefab/.fbx/.blend/.vrm/dirs)
    // before general files so large texture packs never truncate away avatar packages/prefabs.
    let archive_sql = format!(
        "SELECT entry_path FROM archive_entries \
         WHERE asset_id IN ({placeholders}) \
         ORDER BY CASE \
           WHEN LOWER(COALESCE(ext, '')) IN ('unitypackage', 'prefab', 'fbx', 'blend', 'vrm') THEN 0 \
           WHEN is_dir = 1 THEN 1 \
           WHEN LOWER(COALESCE(ext, '')) IN ('anim', 'controller', 'asset') THEN 2 \
           ELSE 3 \
         END, id \
         LIMIT 800"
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
        "SELECT asset_path FROM unitypackage_assets \
         WHERE asset_id IN ({placeholders}) \
         ORDER BY CASE \
           WHEN LOWER(asset_path) LIKE '%.prefab' THEN 0 \
           WHEN LOWER(asset_path) LIKE '%.fbx' OR LOWER(asset_path) LIKE '%.vrm' OR LOWER(asset_path) LIKE '%.blend' THEN 1 \
           WHEN LOWER(asset_path) LIKE '%.controller' OR LOWER(asset_path) LIKE '%.anim' OR LOWER(asset_path) LIKE '%.asset' THEN 2 \
           ELSE 3 \
         END, id \
         LIMIT 800"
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

    // Also include BOOTH snapshot file/variation names if present (deduplicated).
    if let Ok(Some(files_json)) = conn
        .query_row(
            "SELECT files_json FROM source_snapshots WHERE item_id = ?1 AND files_json IS NOT NULL ORDER BY id DESC LIMIT 1",
            [item_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map(|o| o.flatten())
    {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&files_json) {
            for v in arr {
                let candidate = v
                    .as_str()
                    .or_else(|| v.get("name").and_then(|x| x.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(s) = candidate {
                    if !file_names.iter().any(|existing| existing == s) {
                        file_names.push(s.to_string());
                    }
                }
            }
        }
    }

    (file_names, archive_paths, upkg_paths)
}

/// Collect evidence from DB (`items`, `item_tags`/`tags`, `assets`, `archive_entries`,
/// `unitypackage_assets`), score against enabled categories in DB, and apply/suggest
/// while strictly protecting `cat_source IN ('manual', 'confirmed')`.
fn matches_universal_text(text: &str) -> bool {
    static UNIVERSAL_TEXT_RE: OnceLock<Regex> = OnceLock::new();
    static NEG_BEFORE_RE: OnceLock<Regex> = OnceLock::new();
    static NEG_AFTER_RE: OnceLock<Regex> = OnceLock::new();
    let re = UNIVERSAL_TEXT_RE.get_or_init(|| {
        Regex::new(
            r"(?i)(全アバター対応|アバター不問|どのアバターでも|全モデル対応|全模型通用|通用素材|all\s+avatars?|any\s+avatar|avatar[\s-]?agnostic|universal\s+(?:tool|asset|gimmick|accessory|shader|pose|prop))",
        )
        .unwrap()
    });
    let neg_before = NEG_BEFORE_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:非|不是|并非|不适用|不適用|not\s+(?:for\s+)?|non-|no\s+|list\s+of\s+)\s*$").unwrap()
    });
    let neg_after = NEG_AFTER_RE.get_or_init(|| {
        Regex::new(r"(?i)^\s*(?:では(?:あり)?ません|じゃ(?:あり)?ません|非対応|不可|なし|ではない|じゃない|:\s*\S|supported\s*:)").unwrap()
    });
    for m in re.find_iter(text) {
        let before: String = text[..m.start()]
            .chars()
            .rev()
            .take(24)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let after: String = text[m.end()..].chars().take(24).collect();
        if !neg_before.is_match(&before) && !neg_after.is_match(&after) {
            return true;
        }
    }
    false
}

/// Infer whether an item is universal across all avatars from its category, text signals, and tags.
pub fn infer_universal(
    cat_id: Option<&str>,
    title: &str,
    title_ja: Option<&str>,
    description: Option<&str>,
    tags: &[String],
    has_positive_avatars: bool,
) -> bool {
    if matches_universal_text(title)
        || title_ja.is_some_and(matches_universal_text)
        || description.is_some_and(matches_universal_text)
    {
        return true;
    }
    if tags.iter().any(|t| {
        let low = t.trim().to_lowercase();
        matches!(
            low.as_str(),
            "汎用" | "通用" | "全アバター対応" | "全模型通用" | "universal" | "all avatars" | "generic"
        )
    }) {
        return true;
    }
    match cat_id {
        Some("shaders" | "tools" | "effects" | "audio" | "ui") => true,
        Some("animation" | "avatar_features") => !has_positive_avatars,
        _ => false,
    }
}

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
        Option<String>,
    )> = conn
        .query_row(
            "SELECT title, title_ja, description, notes, shop_name, category_parent, category_name, \
             cat_id, cat_sub_id, cat_source, cat_suggest_id, universal_source \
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
                    r.get(11)?,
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
        cur_universal_source,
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

    // Sync auto-inferred universal flag while strictly protecting manual overrides.
    if cur_universal_source.as_deref() != Some("manual") {
        let effective_cat = if applied {
            rec.category_id.as_deref()
        } else {
            cur_cat_id.as_deref().or(rec.category_id.as_deref())
        };
        let has_pos_avatars: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM item_avatars WHERE item_id=?1 AND match<>'exclude')",
                [item_id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            != 0;
        let inferred = infer_universal(
            effective_cat,
            input.title.as_deref().unwrap_or(""),
            input.title_ja.as_deref(),
            input.description.as_deref(),
            &input.tags,
            has_pos_avatars,
        );
        let flag: i64 = if inferred { 1 } else { 0 };
        let src: Option<&str> = if inferred { Some("auto") } else { None };
        let _ = conn.execute(
            "UPDATE items SET is_universal=?1, universal_source=?2 WHERE id=?3",
            params![flag, src, item_id],
        );
        if inferred {
            super::super::common::auto_promote_ready_inbox_items(conn, Some(item_id));
        }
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
