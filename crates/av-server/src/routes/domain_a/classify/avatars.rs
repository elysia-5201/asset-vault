//! 6-Source Alias-Aware Avatar Matcher.

use super::engine::{fold, load_item_assets_and_paths, load_item_tags, round3};
use super::super::common::{auto_promote_ready_inbox_items, norm_key};
use av_core::error::AppError;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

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
    if before.is_some_and(|c| c.is_alphanumeric()) {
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

    auto_promote_ready_inbox_items(conn, Some(item_id));

    Ok(json!({
        "itemId": item_id,
        "addedItem": added_item,
        "removedItem": removed_item,
        "hits": hits_json,
        "declared": declared_count,
    }))
}
