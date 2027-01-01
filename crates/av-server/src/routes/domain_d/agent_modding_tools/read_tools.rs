use super::super::common::{base64_encode, UnityMcpClient};
use super::{csharp_find_avatar_root_snippet, mcp_err_msg, truncate_str, ExtraToolOutcome};
use crate::state::AppState;
use av_core::archive;
use av_core::error::AppError;
use serde_json::{json, Value};
use std::path::Path as StdPath;
use uuid::Uuid;

pub(super) fn score_readme_candidate(entry_path: &str) -> i32 {
    let low = entry_path.to_ascii_lowercase();
    let is_text = low.ends_with(".txt") || low.ends_with(".md") || low.ends_with(".markdown");
    if !is_text {
        return -1;
    }
    if low.contains("__macosx") || low.contains("license") || low.contains("copying") {
        return 1;
    }
    let mut score = 10;
    if low.contains("readme")
        || low.contains("read_me")
        || low.contains("説明書")
        || low.contains("説明")
        || low.contains("導入")
        || low.contains("使い方")
        || low.contains("使用说明")
        || low.contains("安装")
        || low.contains("manual")
        || low.contains("howto")
    {
        score += 50;
    }
    if low.contains("zh") || low.contains("cn") || low.contains("中文") {
        score += 20;
    } else if low.contains("jp") || low.contains("ja") || low.contains("日") {
        score += 12;
    } else if low.contains("en") {
        score += 8;
    }
    let depth = entry_path.matches('/').count() + entry_path.matches('\\').count();
    score - (depth as i32).min(6)
}

fn decode_text_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.trim_start_matches('\u{feff}').to_string();
    }
    // Check UTF-16 LE BOM
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    String::from_utf8_lossy(bytes).into_owned()
}


pub(super) async fn execute_read_tool(
    state: &AppState,
    tool_name: &str,
    args: &Value,
    _ctx_project_path: Option<&str>,
    locale: &str,
    mcp_connector: impl std::future::Future<Output = Result<UnityMcpClient, AppError>>,
) -> Option<ExtraToolOutcome> {
    let mcp_err = |msg: &str| mcp_err_msg(locale, msg);
    match tool_name {
        "read_item_readme" => {
            let item_id = args.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            let req_entry = args
                .get("entryPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if item_id <= 0 {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "itemId 无效".to_string(),
                    result_json: json!({ "error": "itemId must be positive" }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            }
            let db_res = state.db.conn().and_then(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT a.id, a.path, e.entry_path FROM assets a \
                         JOIN archive_entries e ON e.asset_id = a.id \
                         WHERE a.item_id = ?1 AND a.status <> 'trashed' AND e.is_dir = 0 \
                         ORDER BY a.id, e.id",
                    )
                    .map_err(|e| AppError::internal(e.to_string()))?;
                let rows: Vec<(i64, String, String)> = stmt
                    .query_map([item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(|e| AppError::internal(e.to_string()))?
                    .filter_map(|r| r.ok())
                    .collect();
                Ok(rows)
            });

            let rows = match db_res {
                Ok(r) => r,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: format!("读取压缩包索引失败：{}", e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let mut candidates: Vec<(i32, String, String)> = Vec::new();
            for (_aid, archive_path, entry_path) in &rows {
                if !req_entry.is_empty() {
                    let norm_entry = entry_path.replace('\\', "/").to_ascii_lowercase();
                    let norm_req = req_entry.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
                    let boundary_match = norm_entry == norm_req
                        || norm_entry.ends_with(&format!("/{norm_req}"));
                    if boundary_match {
                        candidates.push((1000, archive_path.clone(), entry_path.clone()));
                    }
                } else {
                    let s = score_readme_candidate(entry_path);
                    if s > 0 {
                        candidates.push((s, archive_path.clone(), entry_path.clone()));
                    }
                }
            }
            candidates.sort_by_key(|a| std::cmp::Reverse(a.0));

            let Some((_, archive_path, entry_path)) = candidates.first().cloned() else {
                let msg = match locale {
                    "en-US" => format!("No Readme/text file found in item #{item_id} archives"),
                    "ja-JP" => format!("アイテム #{item_id} のアーカイブ内に Readme が見つかりません"),
                    _ => format!("素材 #{item_id} 的压缩包中未找到 Readme / 文本说明文件"),
                };
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: msg,
                    result_json: json!({ "found": false, "checkedEntries": rows.len() }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            };

            let other_readmes: Vec<String> = candidates
                .iter()
                .skip(1)
                .take(6)
                .map(|(_, _, p)| p.clone())
                .collect();

            let tmp_dir = std::env::temp_dir().join(format!("av-readme-{}", Uuid::new_v4()));
            let out_file = tmp_dir.join("readme.txt");
            let extract_res = tokio::task::spawn_blocking({
                let ap = archive_path.clone();
                let ep = entry_path.clone();
                let of = out_file.clone();
                let td = tmp_dir.clone();
                move || {
                    let _ = std::fs::create_dir_all(&td);
                    let res = archive::extract_archive_entry_to_file(
                        StdPath::new(&ap),
                        &ep,
                        &of,
                        2 * 1024 * 1024,
                    )
                    .and_then(|_| std::fs::read(&of).map_err(AppError::from));
                    let _ = std::fs::remove_dir_all(&td);
                    res
                }
            })
            .await;

            match extract_res {
                Ok(Ok(bytes)) => {
                    let text = decode_text_bytes(&bytes);
                    let summary = match locale {
                        "en-US" => format!("Read \"{}\" from item #{item_id}", truncate_str(&entry_path, 36)),
                        "ja-JP" => format!("アイテム #{item_id} から「{}」を読み込み", truncate_str(&entry_path, 36)),
                        _ => format!("已读取素材 #{item_id} 包内说明「{}」", truncate_str(&entry_path, 36)),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary,
                        result_json: json!({
                            "itemId": item_id,
                            "entryPath": entry_path,
                            "otherTextFiles": other_readmes,
                            "content": truncate_str(&text, 4800),
                        }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Ok(Err(e)) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("提取包内 Readme 失败：{}", e.message),
                    result_json: json!({ "error": e.message, "entryPath": entry_path }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("读取任务异常：{e}"),
                    result_json: json!({ "error": e.to_string() }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_blendshapes" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mesh_name = args.get("meshName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("").trim();
            let only_non_zero = args.get("onlyNonZero").and_then(|v| v.as_bool()).unwrap_or(false);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let mesh_b64 = base64_encode(mesh_name.as_bytes());
            let filter_b64 = base64_encode(filter.as_bytes());
            let code = format!(
                r#"
{find_root}
var meshFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{mesh_b64}")).Trim();
var shapeFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
bool onlyNZ = {only_nz};

var sb = new System.Text.StringBuilder();
sb.AppendLine("AVATAR:" + targetGo.name);
int matchedMeshes = 0;
int totalShown = 0;
foreach (var smr in targetGo.GetComponentsInChildren<SkinnedMeshRenderer>(true)) {{
    if (smr.sharedMesh == null || smr.sharedMesh.blendShapeCount == 0) continue;
    var relPath = AnimationUtility.CalculateTransformPath(smr.transform, targetGo.transform);
    if (!string.IsNullOrEmpty(meshFilter)
        && smr.name.IndexOf(meshFilter, System.StringComparison.OrdinalIgnoreCase) < 0
        && relPath.IndexOf(meshFilter, System.StringComparison.OrdinalIgnoreCase) < 0) {{
        continue;
    }}
    matchedMeshes++;
    var mesh = smr.sharedMesh;
    int bsCount = mesh.blendShapeCount;
    var hits = new System.Collections.Generic.List<string>();
    int nonZeroCount = 0;
    for (int i = 0; i < bsCount; i++) {{
        var bsName = mesh.GetBlendShapeName(i);
        var w = smr.GetBlendShapeWeight(i);
        if (w > 0.01f) nonZeroCount++;
        if (onlyNZ && w <= 0.01f) continue;
        if (!string.IsNullOrEmpty(shapeFilter)
            && bsName.IndexOf(shapeFilter, System.StringComparison.OrdinalIgnoreCase) < 0) {{
            continue;
        }}
        if (hits.Count < 80) {{
            hits.Add(bsName + "=" + w.ToString("0.#"));
        }}
    }}
    sb.AppendLine("SMR:" + relPath + " (active=" + smr.gameObject.activeInHierarchy + ", totalBS=" + bsCount + ", nonZero=" + nonZeroCount + ", matched=" + hits.Count + ")");
    if (hits.Count > 0) {{
        sb.AppendLine("  " + string.Join(", ", hits));
        totalShown += hits.Count;
    }}
    if (totalShown >= 220) {{
        sb.AppendLine("... (truncated; pass meshName or filter to narrow down)");
        break;
    }}
}}
if (matchedMeshes == 0) sb.AppendLine("NO_MATCHING_BLENDSHAPE_MESH");
return sb.ToString();
"#,
                only_nz = if only_non_zero { "true" } else { "false" }
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Read Avatar BlendShape list & weights".to_string(),
                        "ja-JP" => "Avatar の BlendShape リストとウェイトを取得".to_string(),
                        _ => "已读取 Avatar BlendShape 列表与当前权重".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5600) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("BlendShape 读取失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_materials" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let filter_b64 = base64_encode(filter.as_bytes());
            let code = format!(
                r#"
{find_root}
var matFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
var sb = new System.Text.StringBuilder();
sb.AppendLine("AVATAR:" + targetGo.name);

var anchors = new System.Collections.Generic.HashSet<string>();
var srgbWarnings = new System.Collections.Generic.List<string>();
int pinkCount = 0;
int shownMats = 0;
var seenMats = new System.Collections.Generic.HashSet<int>();

foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
    var relPath = AnimationUtility.CalculateTransformPath(rend.transform, targetGo.transform);
    var anchorName = rend.probeAnchor != null ? rend.probeAnchor.name : "<NONE>";
    anchors.Add(anchorName);
    foreach (var mat in rend.sharedMaterials) {{
        if (mat == null) {{
            pinkCount++;
            sb.AppendLine("  NULL_MAT on " + relPath + " (anchor=" + anchorName + ")");
            continue;
        }}
        if (!string.IsNullOrEmpty(matFilter)
            && mat.name.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0
            && relPath.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0) {{
            continue;
        }}
        var shaderName = mat.shader != null ? mat.shader.name : "NULL_SHADER";
        bool isPink = (mat.shader == null || shaderName == "Hidden/InternalErrorShader");
        if (isPink) pinkCount++;

        int id = mat.GetInstanceID();
        if (seenMats.Add(id) && shownMats < 45) {{
            shownMats++;
            var props = new System.Collections.Generic.List<string>();
            props.Add("q=" + mat.renderQueue);
            if (mat.HasProperty("_Cull")) props.Add("cull=" + mat.GetFloat("_Cull").ToString("0"));
            if (mat.HasProperty("_ZWrite")) props.Add("zwrite=" + mat.GetFloat("_ZWrite").ToString("0"));
            if (mat.HasProperty("_LightMinLimit")) props.Add("minL=" + mat.GetFloat("_LightMinLimit").ToString("0.##"));
            if (mat.HasProperty("_OutlineWidth")) props.Add("outline=" + mat.GetFloat("_OutlineWidth").ToString("0.##"));
            if (mat.HasProperty("_MainTex") && mat.GetTexture("_MainTex") == null) props.Add("NO_MAINTEX");

            // Check sRGB on mask / normal maps
            string[] dataTexProps = new string[] {{ "_BumpMap", "_ShadowBorderMask", "_OutlineWidthMask", "_MetallicGlossMap", "_MatCapMask" }};
            foreach (var tp in dataTexProps) {{
                if (!mat.HasProperty(tp)) continue;
                var tex = mat.GetTexture(tp);
                if (tex == null) continue;
                var ap = AssetDatabase.GetAssetPath(tex);
                if (string.IsNullOrEmpty(ap)) continue;
                var imp = AssetImporter.GetAtPath(ap) as TextureImporter;
                if (imp != null && tp != "_BumpMap" && imp.sRGBTexture && srgbWarnings.Count < 15) {{
                    srgbWarnings.Add(mat.name + "." + tp + " (" + tex.name + ") has sRGB=true");
                }}
                if (imp != null && tp == "_BumpMap" && imp.textureType != TextureImporterType.NormalMap && srgbWarnings.Count < 15) {{
                    srgbWarnings.Add(mat.name + "._BumpMap (" + tex.name + ") textureType!=" + "NormalMap");
                }}
            }}
            var matPath = AssetDatabase.GetAssetPath(mat);
            sb.AppendLine("MAT:" + mat.name + " | shader=" + shaderName + " | " + string.Join(",", props) + " | anchor=" + anchorName + " | on=" + relPath + (string.IsNullOrEmpty(matPath) ? "" : " | asset=" + matPath));
        }}
    }}
}}
sb.AppendLine("ANCHOR_OVERRIDES(" + anchors.Count + "): " + string.Join(", ", anchors));
sb.AppendLine("PINK_OR_NULL_MATS:" + pinkCount);
if (srgbWarnings.Count > 0) {{
    sb.AppendLine("TEXTURE_IMPORTER_WARNINGS:" + string.Join(" ; ", srgbWarnings));
}}
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Material & shader audit complete".to_string(),
                        "ja-JP" => "マテリアル・シェーダー診断完了".to_string(),
                        _ => "已完成材质、Shader 与 Anchor Override 检查".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5800) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("材质检查失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "audit_avatar_setup" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let code = format!(
                r#"
{find_root}
var sb = new System.Text.StringBuilder();
sb.AppendLine("AUDIT_TARGET:" + targetGo.name);

// 1. VRCAvatarDescriptor: Playable Layers, Expression Parameters (256-bit), Menu
Component desc = null;
foreach (var c in targetGo.GetComponents<Component>()) {{
    if (c != null && c.GetType().Name.Contains("VRCAvatarDescriptor")) {{ desc = c; break; }}
}}
if (desc == null) {{
    sb.AppendLine("VRC_DESCRIPTOR:MISSING");
}} else {{
    sb.AppendLine("VRC_DESCRIPTOR:FOUND");
    var so = new SerializedObject(desc);

    // Expression Parameters 256-bit check
    var expParamsProp = so.FindProperty("expressionParameters");
    if (expParamsProp != null && expParamsProp.objectReferenceValue != null) {{
        var pSo = new SerializedObject(expParamsProp.objectReferenceValue);
        var arr = pSo.FindProperty("parameters");
        int syncedBits = 0;
        int totalParams = 0;
        int syncedCount = 0;
        if (arr != null && arr.isArray) {{
            totalParams = arr.arraySize;
            for (int i = 0; i < arr.arraySize; i++) {{
                var el = arr.GetArrayElementAtIndex(i);
                var netSync = el.FindPropertyRelative("networkSynced");
                var valType = el.FindPropertyRelative("valueType");
                bool isSynced = netSync == null || netSync.boolValue;
                if (isSynced) {{
                    syncedCount++;
                    int vt = valType != null ? valType.enumValueIndex : 0;
                    // 0=Int(8), 1=Float(8), 2=Bool(1)
                    syncedBits += (vt == 2 ? 1 : 8);
                }}
            }}
        }}
        sb.AppendLine("EXPRESSION_PARAMS:" + expParamsProp.objectReferenceValue.name + " | total=" + totalParams + " | synced=" + syncedCount + " | syncedBits=" + syncedBits + "/256" + (syncedBits > 256 ? " [OVER_LIMIT!]" : ""));
    }} else {{
        sb.AppendLine("EXPRESSION_PARAMS:NONE");
    }}

    // Expression Menu check
    var expMenuProp = so.FindProperty("expressionsMenu");
    if (expMenuProp != null && expMenuProp.objectReferenceValue != null) {{
        var mSo = new SerializedObject(expMenuProp.objectReferenceValue);
        var controls = mSo.FindProperty("controls");
        int cCount = (controls != null && controls.isArray) ? controls.arraySize : 0;
        sb.AppendLine("EXPRESSION_MENU:" + expMenuProp.objectReferenceValue.name + " | topControls=" + cCount + "/8");
    }} else {{
        sb.AppendLine("EXPRESSION_MENU:NONE");
    }}

    // Playable Layers: FX / Gesture WD audit + broken animation binding paths
    var baseLayers = so.FindProperty("baseAnimationLayers");
    if (baseLayers != null && baseLayers.isArray) {{
        int brokenPathCount = 0;
        var brokenSamples = new System.Collections.Generic.List<string>();
        for (int i = 0; i < baseLayers.arraySize; i++) {{
            var layer = baseLayers.GetArrayElementAtIndex(i);
            var lType = layer.FindPropertyRelative("type");
            var isDef = layer.FindPropertyRelative("isDefault");
            var ctrlProp = layer.FindPropertyRelative("animatorController");
            string lName = lType != null ? lType.enumDisplayNames[lType.enumValueIndex] : ("Layer" + i);
            if (isDef != null && isDef.boolValue) continue;
            var ac = ctrlProp != null ? ctrlProp.objectReferenceValue as UnityEditor.Animations.AnimatorController : null;
            if (ac == null) continue;

            int wdOn = 0;
            int wdOff = 0;
            var mixedLayers = new System.Collections.Generic.List<string>();
            var checkedClips = new System.Collections.Generic.HashSet<int>();
            foreach (var al in ac.layers) {{
                int lOn = 0;
                int lOff = 0;
                var sm = al.stateMachine;
                if (sm == null) continue;
                foreach (var cs in sm.states) {{
                    if (cs.state.writeDefaultValues) {{ wdOn++; lOn++; }} else {{ wdOff++; lOff++; }}
                    var clip = cs.state.motion as AnimationClip;
                    if (clip != null && checkedClips.Add(clip.GetInstanceID())) {{
                        foreach (var b in AnimationUtility.GetCurveBindings(clip)) {{
                            if (string.IsNullOrEmpty(b.path)) continue;
                            if (targetGo.transform.Find(b.path) == null) {{
                                brokenPathCount++;
                                if (brokenSamples.Count < 15) {{
                                    brokenSamples.Add(clip.name + " -> " + b.path);
                                }}
                            }}
                        }}
                    }}
                }}
                if (lOn > 0 && lOff > 0 && mixedLayers.Count < 8) {{
                    mixedLayers.Add(al.name + "(ON:" + lOn + "/OFF:" + lOff + ")");
                }}
            }}
            string wdStatus = (wdOn > 0 && wdOff > 0) ? "MIXED_WD_WARNING!" : (wdOn > 0 ? "ALL_WD_ON" : "ALL_WD_OFF");
            sb.AppendLine("PLAYABLE_LAYER:" + lName + " (" + ac.name + ") | layers=" + ac.layers.Length + " | WD_ON=" + wdOn + " | WD_OFF=" + wdOff + " | " + wdStatus + (mixedLayers.Count > 0 ? " mixed=" + string.Join(",", mixedLayers) : ""));
        }}
        sb.AppendLine("BROKEN_ANIM_PATHS:" + brokenPathCount + (brokenSamples.Count > 0 ? " [" + string.Join(" ; ", brokenSamples) + "]" : ""));
    }}
}}

// 2. Anchor Override consistency across active SMRs
var anchorMap = new System.Collections.Generic.Dictionary<string, int>();
foreach (var smr in targetGo.GetComponentsInChildren<SkinnedMeshRenderer>(true)) {{
    if (!smr.gameObject.activeInHierarchy) continue;
    var aName = smr.probeAnchor != null ? smr.probeAnchor.name : "<NONE>";
    if (!anchorMap.ContainsKey(aName)) anchorMap[aName] = 0;
    anchorMap[aName]++;
}}
var anchorSummary = new System.Collections.Generic.List<string>();
foreach (var kv in anchorMap) anchorSummary.Add(kv.Key + ":" + kv.Value);
sb.AppendLine("ACTIVE_SMR_ANCHORS:" + string.Join(", ", anchorSummary) + (anchorMap.Count > 1 ? " [INCONSISTENT_LIGHTING_RISK]" : ""));

// 3. Modular Avatar / VRCFury / AAO inventory & common misconfigurations
var maIssues = new System.Collections.Generic.List<string>();
var toolComps = new System.Collections.Generic.List<string>();
foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
    var rel = AnimationUtility.CalculateTransformPath(tr, targetGo.transform);
    foreach (var c in tr.GetComponents<Component>()) {{
        if (c == null) continue;
        var tn = c.GetType().Name;
        if (tn.StartsWith("ModularAvatar") || tn.StartsWith("VRCFury") || tn.StartsWith("TraceAndOptimize") || tn.StartsWith("MergeSkinnedMesh")) {{
            if (toolComps.Count < 40) toolComps.Add(tn + "@" + (string.IsNullOrEmpty(rel) ? "<ROOT>" : rel));
            if (tn == "ModularAvatarMergeArmature") {{
                var cSo = new SerializedObject(c);
                var mt = cSo.FindProperty("mergeTarget");
                var targetObj = mt != null ? mt.FindPropertyRelative("referencePath") : null;
                if (targetObj != null && string.IsNullOrEmpty(targetObj.stringValue)) {{
                    maIssues.Add("Empty mergeTarget on ModularAvatarMergeArmature@" + rel);
                }}
            }}
            if (tn == "ModularAvatarMergeAnimator") {{
                var cSo = new SerializedObject(c);
                var matchWd = cSo.FindProperty("matchAvatarWriteDefaults");
                if (matchWd != null && !matchWd.boolValue) {{
                    maIssues.Add("matchAvatarWriteDefaults=false on ModularAvatarMergeAnimator@" + rel);
                }}
            }}
        }}
    }}
}}
sb.AppendLine("NDMF_COMPONENTS(" + toolComps.Count + "): " + string.Join(", ", toolComps));
if (maIssues.Count > 0) {{
    sb.AppendLine("MA_CONFIG_WARNINGS: " + string.Join(" ; ", maIssues));
}}
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Deep VRChat Avatar static audit complete".to_string(),
                        "ja-JP" => "VRChat アバター詳細静的監査が完了".to_string(),
                        _ => "已完成 VRChat Avatar 深度静态审计（FX/WD/参数/断链/MA）".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5800) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("Avatar 深度审计失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_hierarchy" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let max_depth = args
                .get("maxDepth")
                .and_then(|v| v.as_i64())
                .unwrap_or(4)
                .clamp(1, 8);
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("").trim();

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let filter_b64 = base64_encode(filter.as_bytes());
            let code = format!(
                r#"
{find_root}
var nodeFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
int maxDepth = {max_depth};
var sb = new System.Text.StringBuilder();
sb.AppendLine("HIERARCHY_ROOT:" + targetGo.name + " scale=" + targetGo.transform.localScale.ToString("F2"));
int shown = 0;
int maxNodes = 180;

var stack = new System.Collections.Generic.Stack<System.Collections.Generic.KeyValuePair<Transform, int>>();
for (int i = targetGo.transform.childCount - 1; i >= 0; i--) {{
    stack.Push(new System.Collections.Generic.KeyValuePair<Transform, int>(targetGo.transform.GetChild(i), 1));
}}

while (stack.Count > 0 && shown < maxNodes) {{
    var pair = stack.Pop();
    var tr = pair.Key;
    int depth = pair.Value;
    var rel = AnimationUtility.CalculateTransformPath(tr, targetGo.transform);

    bool matches = string.IsNullOrEmpty(nodeFilter)
        || tr.name.IndexOf(nodeFilter, System.StringComparison.OrdinalIgnoreCase) >= 0
        || rel.IndexOf(nodeFilter, System.StringComparison.OrdinalIgnoreCase) >= 0;

    if (matches) {{
        var tags = new System.Collections.Generic.List<string>();
        if (!tr.gameObject.activeSelf) tags.Add("inactive");
        var sc = tr.localScale;
        if (Mathf.Abs(sc.x - 1f) > 0.01f || Mathf.Abs(sc.y - 1f) > 0.01f || Mathf.Abs(sc.z - 1f) > 0.01f) {{
            tags.Add("scale=" + sc.ToString("F2"));
        }}
        foreach (var c in tr.GetComponents<Component>()) {{
            if (c == null) {{ tags.Add("MISSING_SCRIPT"); continue; }}
            var tn = c.GetType().Name;
            if (tn == "SkinnedMeshRenderer") tags.Add("SMR");
            else if (tn == "MeshRenderer") tags.Add("MR");
            else if (tn.Contains("VRCPhysBone") && !tn.Contains("Collider")) tags.Add("PB");
            else if (tn.StartsWith("ModularAvatar")) tags.Add("MA:" + tn.Substring(13));
            else if (tn.StartsWith("VRCFury")) tags.Add("VRCFury");
            else if (tn.Contains("TraceAndOptimize") || tn.Contains("MergeSkinnedMesh")) tags.Add("AAO");
            else if (tn == "Animator") tags.Add("Animator");
        }}
        var indent = new string(' ', (depth - 1) * 2);
        sb.AppendLine(indent + "- " + tr.name + (tags.Count > 0 ? " [" + string.Join(", ", tags) + "]" : "") + "  (" + rel + ")");
        shown++;
    }}

    if (depth < maxDepth || !string.IsNullOrEmpty(nodeFilter)) {{
        for (int i = tr.childCount - 1; i >= 0; i--) {{
            stack.Push(new System.Collections.Generic.KeyValuePair<Transform, int>(tr.GetChild(i), depth + 1));
        }}
    }}
}}
if (shown >= maxNodes) sb.AppendLine("... (truncated at " + maxNodes + " nodes; pass filter or lower maxDepth)");
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Read Avatar hierarchy tree".to_string(),
                        "ja-JP" => "Avatar の階層ツリーを取得".to_string(),
                        _ => "已读取 Avatar 层级树与组件分布".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5600) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("层级树读取失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_physbones" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let only_active = args.get("onlyActive").and_then(|v| v.as_bool()).unwrap_or(false);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let code = format!(
                r#"
{find_root}
bool onlyActive = {only_act};
var sb = new System.Text.StringBuilder();
sb.AppendLine("PHYSBONE_AUDIT:" + targetGo.name);

var pbRows = new System.Collections.Generic.List<System.Collections.Generic.KeyValuePair<int, string>>();
int totalPb = 0;
int activePb = 0;
int totalAffected = 0;
int totalColliders = 0;
int activeColliders = 0;
var colliderOwners = new System.Collections.Generic.List<string>();

foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
    bool isAct = tr.gameObject.activeInHierarchy;
    if (onlyActive && !isAct) continue;
    var rel = AnimationUtility.CalculateTransformPath(tr, targetGo.transform);
    foreach (var c in tr.GetComponents<Component>()) {{
        if (c == null) continue;
        var tn = c.GetType().Name;
        if (tn == "VRCPhysBoneCollider") {{
            totalColliders++;
            if (isAct) activeColliders++;
            if (colliderOwners.Count < 25) colliderOwners.Add(rel + (isAct ? "" : " [inactive]"));
            continue;
        }}
        if (tn == "VRCPhysBone") {{
            totalPb++;
            if (isAct) activePb++;
            var so = new SerializedObject(c);
            var rootTrProp = so.FindProperty("rootTransform");
            var rootTr = (rootTrProp != null && rootTrProp.objectReferenceValue != null)
                ? (rootTrProp.objectReferenceValue as Transform)
                : tr;
            int affected = rootTr != null ? rootTr.GetComponentsInChildren<Transform>(true).Length : 1;
            var ignoresProp = so.FindProperty("ignoreTransforms");
            int ignored = (ignoresProp != null && ignoresProp.isArray) ? ignoresProp.arraySize : 0;
            int eff = Mathf.Max(1, affected - ignored);
            totalAffected += eff;
            var colsProp = so.FindProperty("colliders");
            int colRefCnt = (colsProp != null && colsProp.isArray) ? colsProp.arraySize : 0;
            var mcProp = so.FindProperty("multiChildType");
            string mcName = (mcProp != null && mcProp.enumDisplayNames != null && mcProp.enumValueIndex >= 0 && mcProp.enumValueIndex < mcProp.enumDisplayNames.Length)
                ? mcProp.enumDisplayNames[mcProp.enumValueIndex]
                : "?";
            var rootLabel = rootTr != null ? rootTr.name : tr.name;
            pbRows.Add(new System.Collections.Generic.KeyValuePair<int, string>(
                eff,
                "  PB@" + (string.IsNullOrEmpty(rel) ? "<ROOT>" : rel)
                + " | root=" + rootLabel
                + " | affectedTransforms~=" + eff
                + " | collidersRef=" + colRefCnt
                + " | multiChild=" + mcName
                + (isAct ? "" : " [inactive]")
            ));
        }}
    }}
}}

pbRows.Sort((a, b) => b.Key.CompareTo(a.Key));
sb.AppendLine("SUMMARY: totalPB=" + totalPb + " (active=" + activePb + ") | estAffectedTransforms=" + totalAffected + " | colliders=" + totalColliders + " (active=" + activeColliders + ")");
if (totalPb > 64) sb.AppendLine("RISK: HIGH_RISK (>64 PhysBones)");
else if (totalPb > 32) sb.AppendLine("RISK: VERY_POOR (>32 PhysBones)");
if (totalAffected > 256) sb.AppendLine("RISK: VERY_POOR (>256 Affected Transforms)");
if (totalColliders > 32) sb.AppendLine("RISK: VERY_POOR (>32 PhysBone Colliders)");

int limit = Mathf.Min(pbRows.Count, 45);
for (int i = 0; i < limit; i++) sb.AppendLine(pbRows[i].Value);
if (pbRows.Count > limit) sb.AppendLine("  ... +" + (pbRows.Count - limit) + " more PhysBones");
if (colliderOwners.Count > 0) sb.AppendLine("COLLIDERS_SAMPLE: " + string.Join(", ", colliderOwners));
return sb.ToString();
"#,
                only_act = if only_active { "true" } else { "false" }
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "PhysBone & Collider audit complete".to_string(),
                        "ja-JP" => "PhysBone・Collider 負荷監査が完了".to_string(),
                        _ => "已完成 PhysBone 动骨与碰撞体占用统计".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5600) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("PhysBone 审计失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "capture_unity_viewport" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let angle = args
                .get("angle")
                .and_then(|v| v.as_str())
                .unwrap_or("front")
                .trim()
                .to_ascii_lowercase();
            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let angle_b64 = base64_encode(angle.as_bytes());
            let code = format!(
                r#"
{find_root}
var angle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{angle_b64}")).Trim().ToLowerInvariant();
int width = 768;
int height = 768;

var rends = targetGo.GetComponentsInChildren<Renderer>(false);
Bounds bounds = new Bounds(targetGo.transform.position + Vector3.up * 0.85f, new Vector3(0.8f, 1.6f, 0.6f));
bool hasBounds = false;
foreach (var r in rends) {{
    if (!r.enabled || !r.gameObject.activeInHierarchy) continue;
    if (!hasBounds) {{ bounds = r.bounds; hasBounds = true; }}
    else bounds.Encapsulate(r.bounds);
}}

var rt = new RenderTexture(width, height, 24, RenderTextureFormat.ARGB32);
var tex = new Texture2D(width, height, TextureFormat.RGB24, false);
GameObject camGo = null;
Camera cam = null;
RenderTexture prevTarget = null;
bool swappedTarget = false;
var prevActive = RenderTexture.active;
try {{
    if (angle == "scene" && SceneView.lastActiveSceneView != null && SceneView.lastActiveSceneView.camera != null) {{
        cam = SceneView.lastActiveSceneView.camera;
    }} else {{
        camGo = new GameObject("__AssetVaultPreviewCam__");
        camGo.hideFlags = HideFlags.HideAndDontSave;
        cam = camGo.AddComponent<Camera>();
        cam.clearFlags = CameraClearFlags.SolidColor;
        cam.backgroundColor = new Color(0.14f, 0.16f, 0.22f, 1f);
        cam.fieldOfView = 30f;
        cam.nearClipPlane = 0.02f;
        cam.farClipPlane = 50f;

        Vector3 focus = bounds.center;
        float span = Mathf.Max(bounds.size.y, Mathf.Max(bounds.size.x, bounds.size.z));
        if (span < 0.2f) span = 1.4f;
        float dist = (span * 0.58f) / Mathf.Tan(cam.fieldOfView * 0.5f * Mathf.Deg2Rad);

        Vector3 fwd = targetGo.transform.forward;
        Vector3 right = targetGo.transform.right;
        if (angle == "back") {{
            cam.transform.position = focus - fwd * dist;
        }} else if (angle == "left") {{
            cam.transform.position = focus - right * dist;
        }} else if (angle == "right") {{
            cam.transform.position = focus + right * dist;
        }} else if (angle == "face") {{
            Vector3 headPos = bounds.center + Vector3.up * (bounds.extents.y * 0.72f);
            var anim = targetGo.GetComponent<Animator>();
            if (anim != null && anim.isHuman) {{
                var h = anim.GetBoneTransform(HumanBodyBones.Head);
                if (h != null) headPos = h.position + Vector3.up * 0.06f;
            }}
            focus = headPos;
            cam.transform.position = focus + fwd * Mathf.Clamp(span * 0.42f, 0.45f, 1.1f);
        }} else {{
            cam.transform.position = focus + fwd * dist;
        }}
        cam.transform.LookAt(focus);
    }}
    prevTarget = cam.targetTexture;
    cam.targetTexture = rt;
    swappedTarget = true;
    cam.Render();
    RenderTexture.active = rt;
    tex.ReadPixels(new Rect(0, 0, width, height), 0, 0);
    tex.Apply();
    var pngBytes = tex.EncodeToPNG();
    return "PNG_B64:" + System.Convert.ToBase64String(pngBytes);
}} finally {{
    if (swappedTarget && cam != null) cam.targetTexture = prevTarget;
    RenderTexture.active = prevActive;
    if (camGo != null) UnityEngine.Object.DestroyImmediate(camGo);
    rt.Release();
    UnityEngine.Object.DestroyImmediate(rt);
    UnityEngine.Object.DestroyImmediate(tex);
}}
"#
            );

            match mcp.csharp(&code).await {
                Ok(out) => {
                    if let Some(b64) = out.trim().strip_prefix("PNG_B64:") {
                        const MAX_VIEWPORT_B64_BYTES: usize = 12 * 1024 * 1024;
                        let b64_trimmed = b64.trim();
                        if b64_trimmed.len() > MAX_VIEWPORT_B64_BYTES {
                            return Some(ExtraToolOutcome {
                                ok: false,
                                summary: "视口截图超过大小上限（12 MiB）".to_string(),
                                result_json: json!({ "error": "VIEWPORT_IMAGE_TOO_LARGE" }),
                                screenshot_url: None,
                                vision_data_url: None,
                            });
                        }
                        let data_url = format!("data:image/png;base64,{b64_trimmed}");
                        let att_dir = state.data_dir.join("agent-attachments");
                        let filename = format!("viewport-{}-{}.png", angle, Uuid::new_v4());
                        let mut saved_url = None;
                        if let Some(bytes) = decode_base64_simple(b64_trimmed) {
                            let target_path = att_dir.join(&filename);
                            let wrote = tokio::task::spawn_blocking(move || {
                                std::fs::create_dir_all(&att_dir)?;
                                std::fs::write(&target_path, &bytes)
                            })
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                            .is_some();
                            if wrote {
                                saved_url = Some(format!("/api/agent/attachments/{filename}"));
                            }
                        }
                        let msg = match locale {
                            "en-US" => format!("Captured Unity Avatar viewport ({angle})"),
                            "ja-JP" => format!("Unity Avatar ビューポートを撮影しました（{angle}）"),
                            _ => format!("已拍摄 Unity Avatar 视口图（{angle} 视角）"),
                        };
                        Some(ExtraToolOutcome {
                            ok: true,
                            summary: msg,
                            result_json: json!({
                                "ok": true,
                                "angle": angle,
                                "screenshotUrl": saved_url,
                                "note": "截图已保存并在支持视觉的模型下自动附带给下一轮推理用于检查穿模/粉红材质/明暗色差。"
                            }),
                            screenshot_url: saved_url,
                            vision_data_url: Some(data_url),
                        })
                    } else {
                        Some(ExtraToolOutcome {
                            ok: false,
                            summary: format!("视口截图未返回图像：{}", truncate_str(&out, 120)),
                            result_json: json!({ "error": truncate_str(&out, 400) }),
                            screenshot_url: None,
                            vision_data_url: None,
                        })
                    }
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("Unity 视口截图失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        _ => None,
    }
}

fn decode_base64_simple(input: &str) -> Option<Vec<u8>> {
    let mut buf: Vec<u8> = Vec::with_capacity(input.len() * 3 / 4);
    let mut vals = [0u8; 4];
    let mut count = 0usize;
    let mut pad = 0usize;
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                0
            }
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        vals[count] = v;
        count += 1;
        if count == 4 {
            buf.push((vals[0] << 2) | (vals[1] >> 4));
            if pad < 2 {
                buf.push((vals[1] << 4) | (vals[2] >> 2));
            }
            if pad == 0 {
                buf.push((vals[2] << 6) | vals[3]);
            }
            count = 0;
            pad = 0;
        }
    }
    Some(buf)
}

