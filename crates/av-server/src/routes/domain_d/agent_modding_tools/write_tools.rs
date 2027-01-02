use super::super::common::{base64_encode, unity_project_guard, UnityMcpClient};
use super::{
    csharp_find_avatar_root_snippet, mcp_err_msg, truncate_str, write_blocked_outcome,
    ExtraToolOutcome,
};
use av_core::error::AppError;
use serde_json::{json, Value};

fn parse_undo_group_trailer(raw: &str) -> (String, Option<i64>, Option<String>) {
    const MARKER: &str = "\n__AV_UNDO_GROUP__:";
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let Some(idx) = trimmed.rfind(MARKER) else {
        return (raw.to_string(), None, None);
    };
    let detail = trimmed[..idx].to_string();
    let tail = &trimmed[idx + MARKER.len()..];
    let mut parts = tail.splitn(2, '|');
    let group = parts.next().and_then(|s| s.trim().parse::<i64>().ok());
    let name = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    (detail, group, name)
}

pub(super) async fn execute_write_tool(
    allow_unity_write: bool,
    tool_name: &str,
    args: &Value,
    ctx_project_path: Option<&str>,
    locale: &str,
    mcp_connector: impl std::future::Future<Output = Result<UnityMcpClient, AppError>>,
) -> Option<ExtraToolOutcome> {
    let mcp_err = |msg: &str| mcp_err_msg(locale, msg);
    let write_blocked = || write_blocked_outcome(locale);
    match tool_name {
        "unity_modify_blendshapes" => {
            if !allow_unity_write {
                return Some(write_blocked());
            }
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mesh_path = args.get("meshPath").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("ma_shape_changer")
                .trim();
            let holder_path = args
                .get("holderPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let changes = args
                .get("changes")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if mesh_path.is_empty() || changes.is_empty() {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "meshPath 和 changes 不能为空".to_string(),
                    result_json: json!({ "error": "meshPath and non-empty changes are required" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                });
            }
            let mut pairs = Vec::new();
            for ch in &changes {
                let n = ch.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                let w = ch
                    .get("weight")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
                    .clamp(0.0, 100.0);
                if !n.is_empty() {
                    let nb64 = base64_encode(n.as_bytes());
                    pairs.push(format!("{nb64}\t{w:.2}"));
                }
            }
            if pairs.is_empty() {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "未提供有效的 BlendShape 修改项".to_string(),
                    result_json: json!({ "error": "no valid name/weight pairs" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                });
            }

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_images: Vec::new(),
                    });
                }
            };

            let Some(bound_pp) = ctx_project_path.map(str::trim).filter(|s| !s.is_empty()) else {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：必须先绑定目标 Unity 工程路径后才能修改 BlendShape".to_string(),
                    result_json: json!({ "error": "NO_UNITY_PROJECT" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                });
            };
            let guard = unity_project_guard(bound_pp);
            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let mesh_b64 = base64_encode(mesh_path.as_bytes());
            let holder_b64 = base64_encode(holder_path.as_bytes());
            let mode_b64 = base64_encode(mode.as_bytes());
            let pairs_b64 = base64_encode(pairs.join("\n").as_bytes());

            let code = format!(
                r#"
{guard}
{find_root}
var meshNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{mesh_b64}")).Trim();
var holderNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{holder_b64}")).Trim();
var modeStr = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{mode_b64}")).Trim();
var pairsRaw = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{pairs_b64}"));

SkinnedMeshRenderer targetSmr = null;
var directTr = targetGo.transform.Find(meshNeedle);
if (directTr != null) targetSmr = directTr.GetComponent<SkinnedMeshRenderer>();
if (targetSmr == null) {{
    foreach (var smr in targetGo.GetComponentsInChildren<SkinnedMeshRenderer>(true)) {{
        if (string.Equals(smr.name, meshNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ targetSmr = smr; break; }}
    }}
}}
if (targetSmr == null || targetSmr.sharedMesh == null) return "ERR:MESH_NOT_FOUND:" + meshNeedle;

var sb = new System.Text.StringBuilder();
var validChanges = new System.Collections.Generic.List<System.Collections.Generic.KeyValuePair<string, float>>();
var missingNames = new System.Collections.Generic.List<string>();
foreach (var line in pairsRaw.Split('\n')) {{
    var parts = line.Split('\t');
    if (parts.Length < 2) continue;
    var bsName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(parts[0].Trim())).Trim();
    float wVal = 0f;
    float.TryParse(parts[1].Trim(), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out wVal);
    int idx = targetSmr.sharedMesh.GetBlendShapeIndex(bsName);
    if (idx < 0) {{
        missingNames.Add(bsName);
    }} else {{
        validChanges.Add(new System.Collections.Generic.KeyValuePair<string, float>(bsName, wVal));
    }}
}}
if (validChanges.Count == 0) return "ERR:NO_MATCHING_BLENDSHAPES:" + string.Join(", ", missingNames);

var undoGroupBefore = Undo.GetCurrentGroup();
int undoGroup = undoGroupBefore;
if (modeStr == "ma_shape_changer") {{
    System.Type scType = null;
    foreach (var asm in System.AppDomain.CurrentDomain.GetAssemblies()) {{
        scType = asm.GetType("nadena.dev.modular_avatar.core.ModularAvatarShapeChanger");
        if (scType != null) break;
    }}
    if (scType == null) {{
        return "ERR:MODULAR_AVATAR_NOT_INSTALLED (可改用 mode=direct 或先通过 VCC 安装 Modular Avatar)";
    }}
    GameObject holder = targetGo;
    if (!string.IsNullOrEmpty(holderNeedle)) {{
        var hTr = targetGo.transform.Find(holderNeedle);
        if (hTr == null) {{
            foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
                if (string.Equals(tr.name, holderNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ hTr = tr; break; }}
            }}
        }}
        if (hTr != null) holder = hTr.gameObject;
    }}
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Modify BlendShapes");
    undoGroup = Undo.GetCurrentGroup();
    var comp = holder.GetComponent(scType);
    if (comp == null) comp = Undo.AddComponent(holder, scType);
    var so = new SerializedObject(comp);
    var shapesProp = so.FindProperty("m_shapes") ?? so.FindProperty("Shapes");
    if (shapesProp == null) {{ Undo.RevertAllDownToGroup(undoGroupBefore); return "ERR:MA_SHAPES_PROP_NOT_FOUND"; }}
    var smrRelPath = AnimationUtility.CalculateTransformPath(targetSmr.transform, targetGo.transform);
    foreach (var kv in validChanges) {{
        int existingIdx = -1;
        for (int i = 0; i < shapesProp.arraySize; i++) {{
            var el = shapesProp.GetArrayElementAtIndex(i);
            var sn = el.FindPropertyRelative("ShapeName");
            var objProp = el.FindPropertyRelative("Object");
            var rp = objProp != null ? objProp.FindPropertyRelative("referencePath") : null;
            if (sn != null && sn.stringValue == kv.Key && (rp == null || rp.stringValue == smrRelPath)) {{
                existingIdx = i;
                break;
            }}
        }}
        if (existingIdx < 0) {{
            existingIdx = shapesProp.arraySize;
            shapesProp.InsertArrayElementAtIndex(existingIdx);
        }}
        var item = shapesProp.GetArrayElementAtIndex(existingIdx);
        var objP = item.FindPropertyRelative("Object");
        if (objP != null) {{
            var rp = objP.FindPropertyRelative("referencePath");
            if (rp != null) rp.stringValue = smrRelPath;
        }}
        var snP = item.FindPropertyRelative("ShapeName");
        if (snP != null) snP.stringValue = kv.Key;
        var ctP = item.FindPropertyRelative("ChangeType");
        if (ctP != null) ctP.enumValueIndex = 1; // Set
        var vP = item.FindPropertyRelative("Value");
        if (vP != null) vP.floatValue = kv.Value;
        sb.AppendLine("MA_SHAPE_CHANGER:" + holder.name + " -> " + smrRelPath + "." + kv.Key + " = " + kv.Value.ToString("0.#"));
    }}
    so.ApplyModifiedProperties();
    EditorUtility.SetDirty(comp);
}} else {{
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Modify BlendShapes");
    undoGroup = Undo.GetCurrentGroup();
    Undo.RecordObject(targetSmr, "AssetVault Modify BlendShapes");
    foreach (var kv in validChanges) {{
        int idx = targetSmr.sharedMesh.GetBlendShapeIndex(kv.Key);
        float oldW = targetSmr.GetBlendShapeWeight(idx);
        targetSmr.SetBlendShapeWeight(idx, kv.Value);
        sb.AppendLine("DIRECT:" + targetSmr.name + "." + kv.Key + " " + oldW.ToString("0.#") + " -> " + kv.Value.ToString("0.#"));
    }}
    EditorUtility.SetDirty(targetSmr);
}}
Undo.CollapseUndoOperations(undoGroup);
UnityEditor.SceneManagement.EditorSceneManager.MarkSceneDirty(UnityEngine.SceneManagement.SceneManager.GetActiveScene());
if (missingNames.Count > 0) sb.AppendLine("SKIPPED_NOT_FOUND:" + string.Join(", ", missingNames));
sb.Append("\n__AV_UNDO_GROUP__:" + undoGroupBefore + "|AssetVault: Modify BlendShapes");
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：Unity 当前打开的工程与对话绑定工程不一致".to_string(),
                    result_json: json!({ "error": "PROJECT_MISMATCH" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
                Ok(out) if out.starts_with("ERR:") => Some(ExtraToolOutcome {
                    ok: false,
                    summary: truncate_str(&out, 120),
                    result_json: json!({ "error": out }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
                Ok(out) => {
                    let (detail, undo_group, undo_group_name) = parse_undo_group_trailer(&out);
                    let mut res = json!({ "ok": true, "detail": truncate_str(&detail, 3000) });
                    if let Some(g) = undo_group {
                        res["undoGroup"] = json!(g);
                    }
                    if let Some(ref n) = undo_group_name {
                        res["undoGroupName"] = json!(n);
                    }
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: format!("已完成 BlendShape 修改（{mode}，支持 Ctrl+Z 撤销）"),
                        result_json: res,
                        screenshot_url: None,
                        vision_images: Vec::new(),
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("BlendShape 修改失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
            }
        }

        "unity_fix_materials" => {
            if !allow_unity_write {
                return Some(write_blocked());
            }
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").trim();
            let anchor_bone = args
                .get("anchorBone")
                .and_then(|v| v.as_str())
                .unwrap_or("Chest")
                .trim();
            let mat_filter = args
                .get("materialFilter")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let prop_name = args
                .get("propertyName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let float_val = args
                .get("floatValue")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_images: Vec::new(),
                    });
                }
            };

            let Some(bound_pp) = ctx_project_path.map(str::trim).filter(|s| !s.is_empty()) else {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：必须先绑定目标 Unity 工程路径后才能修改材质".to_string(),
                    result_json: json!({ "error": "NO_UNITY_PROJECT" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                });
            };
            let guard = unity_project_guard(bound_pp);
            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let action_b64 = base64_encode(action.as_bytes());
            let bone_b64 = base64_encode(anchor_bone.as_bytes());
            let filter_b64 = base64_encode(mat_filter.as_bytes());
            let prop_b64 = base64_encode(prop_name.as_bytes());

            let code = format!(
                r#"
{guard}
{find_root}
var act = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{action_b64}")).Trim();
var boneNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{bone_b64}")).Trim();
var matFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
var propName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{prop_b64}")).Trim();
float floatVal = {float_val:.4}f;

var sb = new System.Text.StringBuilder();
var dirtyMats = new System.Collections.Generic.HashSet<Material>();
var undoGroupBefore = Undo.GetCurrentGroup();
int undoGroup = undoGroupBefore;
if (act == "unify_anchor_override") {{
    Transform anchorTr = null;
    var anim = targetGo.GetComponent<Animator>();
    if (anim != null && anim.isHuman) {{
        HumanBodyBones hb = HumanBodyBones.Chest;
        if (System.Enum.TryParse<HumanBodyBones>(boneNeedle, true, out hb)) {{
            anchorTr = anim.GetBoneTransform(hb);
        }}
    }}
    if (anchorTr == null) {{
        foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
            if (string.Equals(tr.name, boneNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ anchorTr = tr; break; }}
        }}
    }}
    if (anchorTr == null) return "ERR:ANCHOR_BONE_NOT_FOUND:" + boneNeedle;
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Fix Materials");
    undoGroup = Undo.GetCurrentGroup();
    int updated = 0;
    foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
        if (rend.probeAnchor == anchorTr) continue;
        Undo.RecordObject(rend, "AssetVault Unify Anchor Override");
        rend.probeAnchor = anchorTr;
        EditorUtility.SetDirty(rend);
        updated++;
    }}
    sb.AppendLine("UNIFIED_ANCHOR_OVERRIDE: anchor=" + anchorTr.name + " | updatedRenderers=" + updated);
}} else if (act == "fix_pink_liltoon") {{
    var lil = Shader.Find("lilToon");
    if (lil == null) return "ERR:LILTOON_SHADER_NOT_FOUND (请先通过 VCC 安装 lilToon)";
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Fix Materials");
    undoGroup = Undo.GetCurrentGroup();
    int fixedCount = 0;
    var seen = new System.Collections.Generic.HashSet<int>();
    foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
        foreach (var mat in rend.sharedMaterials) {{
            if (mat == null || !seen.Add(mat.GetInstanceID())) continue;
            if (mat.shader != null && mat.shader.name != "Hidden/InternalErrorShader") continue;
            if (!string.IsNullOrEmpty(matFilter) && mat.name.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0) continue;
            Undo.RecordObject(mat, "AssetVault Fix Pink Material to lilToon");
            mat.shader = lil;
            EditorUtility.SetDirty(mat);
            dirtyMats.Add(mat);
            fixedCount++;
            sb.AppendLine("FIXED_TO_LILTOON:" + mat.name);
        }}
    }}
    sb.AppendLine("TOTAL_FIXED:" + fixedCount);
}} else if (act == "set_material_property") {{
    if (string.IsNullOrEmpty(propName)) return "ERR:PROPERTY_NAME_REQUIRED";
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Fix Materials");
    undoGroup = Undo.GetCurrentGroup();
    int updated = 0;
    var seen = new System.Collections.Generic.HashSet<int>();
    foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
        foreach (var mat in rend.sharedMaterials) {{
            if (mat == null || !seen.Add(mat.GetInstanceID())) continue;
            if (!string.IsNullOrEmpty(matFilter) && mat.name.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0) continue;
            if (propName == "_RenderQueue" || propName == "renderQueue") {{
                Undo.RecordObject(mat, "AssetVault Set RenderQueue");
                mat.renderQueue = Mathf.RoundToInt(floatVal);
                EditorUtility.SetDirty(mat);
                dirtyMats.Add(mat);
                updated++;
                sb.AppendLine("SET_QUEUE:" + mat.name + " -> " + mat.renderQueue);
            }} else if (mat.HasProperty(propName)) {{
                Undo.RecordObject(mat, "AssetVault Set Material Property");
                mat.SetFloat(propName, floatVal);
                EditorUtility.SetDirty(mat);
                dirtyMats.Add(mat);
                updated++;
                sb.AppendLine("SET_PROP:" + mat.name + "." + propName + " = " + floatVal.ToString("0.###"));
            }}
        }}
    }}
    sb.AppendLine("TOTAL_UPDATED:" + updated);
}} else {{
    return "ERR:UNKNOWN_ACTION:" + act;
}}
foreach (var m in dirtyMats) AssetDatabase.SaveAssetIfDirty(m);
Undo.CollapseUndoOperations(undoGroup);
UnityEditor.SceneManagement.EditorSceneManager.MarkSceneDirty(UnityEngine.SceneManagement.SceneManager.GetActiveScene());
sb.Append("\n__AV_UNDO_GROUP__:" + undoGroupBefore + "|AssetVault: Fix Materials");
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：Unity 当前工程与对话绑定工程不一致".to_string(),
                    result_json: json!({ "error": "PROJECT_MISMATCH" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
                Ok(out) if out.starts_with("ERR:") => Some(ExtraToolOutcome {
                    ok: false,
                    summary: truncate_str(&out, 120),
                    result_json: json!({ "error": out }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
                Ok(out) => {
                    let (detail, undo_group, undo_group_name) = parse_undo_group_trailer(&out);
                    let mut res = json!({ "ok": true, "detail": truncate_str(&detail, 3000) });
                    if let Some(g) = undo_group {
                        res["undoGroup"] = json!(g);
                    }
                    if let Some(ref n) = undo_group_name {
                        res["undoGroupName"] = json!(n);
                    }
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: format!("已完成安全材质修复（{action}，支持 Ctrl+Z 撤销）"),
                        result_json: res,
                        screenshot_url: None,
                        vision_images: Vec::new(),
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("材质修复失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
            }
        }

        "unity_setup_modular_avatar" => {
            if !allow_unity_write {
                return Some(write_blocked());
            }
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").trim();
            let target_path = args.get("targetPath").and_then(|v| v.as_str()).unwrap_or("").trim();
            let menu_name = args.get("menuName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let default_on = args.get("defaultOn").and_then(|v| v.as_bool()).unwrap_or(true);
            let default_bone = if action == "mesh_settings" { "Chest" } else { "Head" };
            let bone_name = args
                .get("boneName")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default_bone);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_images: Vec::new(),
                    });
                }
            };

            let Some(bound_pp) = ctx_project_path.map(str::trim).filter(|s| !s.is_empty()) else {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：必须先绑定目标 Unity 工程路径后才能装配 Modular Avatar".to_string(),
                    result_json: json!({ "error": "NO_UNITY_PROJECT" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                });
            };
            let guard = unity_project_guard(bound_pp);
            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let action_b64 = base64_encode(action.as_bytes());
            let target_b64 = base64_encode(target_path.as_bytes());
            let menu_b64 = base64_encode(menu_name.as_bytes());
            let bone_b64 = base64_encode(bone_name.as_bytes());

            let code = format!(
                r#"
{guard}
{find_root}
var act = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{action_b64}")).Trim();
var targetNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{target_b64}")).Trim();
var menuLabel = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{menu_b64}")).Trim();
var boneNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{bone_b64}")).Trim();
bool defaultOn = {def_on};

System.Func<string, System.Type> findType = (fullName) => {{
    foreach (var asm in System.AppDomain.CurrentDomain.GetAssemblies()) {{
        var t = asm.GetType(fullName);
        if (t != null) return t;
    }}
    return null;
}};

GameObject subject = targetGo;
if (!string.IsNullOrEmpty(targetNeedle)) {{
    var tr = targetGo.transform.Find(targetNeedle);
    if (tr == null) {{
        foreach (var child in targetGo.GetComponentsInChildren<Transform>(true)) {{
            if (string.Equals(child.name, targetNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ tr = child; break; }}
        }}
    }}
    if (tr == null) return "ERR:TARGET_NOT_FOUND:" + targetNeedle;
    subject = tr.gameObject;
}}

var undoGroupBefore = Undo.GetCurrentGroup();
int undoGroup = undoGroupBefore;
string resultMsg = null;
if (act == "merge_armature") {{
    var maType = findType("nadena.dev.modular_avatar.core.ModularAvatarMergeArmature");
    if (maType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";
    Transform avatarArmature = targetGo.transform.Find("Armature");
    if (avatarArmature == null) {{
        var anim = targetGo.GetComponent<Animator>();
        if (anim != null && anim.isHuman) {{
            var hips = anim.GetBoneTransform(HumanBodyBones.Hips);
            if (hips != null && hips.parent != null) avatarArmature = hips.parent;
        }}
    }}
    if (avatarArmature == null) return "ERR:AVATAR_ARMATURE_NOT_FOUND";
    var outfitArm = subject.transform.Find("Armature");
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Setup Modular Avatar");
    undoGroup = Undo.GetCurrentGroup();
    var attachGo = outfitArm != null ? outfitArm.gameObject : subject;
    var comp = attachGo.GetComponent(maType);
    if (comp == null) comp = Undo.AddComponent(attachGo, maType);
    var so = new SerializedObject(comp);
    var mt = so.FindProperty("mergeTarget");
    if (mt != null) {{
        var rp = mt.FindPropertyRelative("referencePath");
        if (rp != null) rp.stringValue = AnimationUtility.CalculateTransformPath(avatarArmature, targetGo.transform);
    }}
    so.ApplyModifiedProperties();
    EditorUtility.SetDirty(comp);
    resultMsg = "OK:MERGE_ARMATURE on " + attachGo.name + " -> " + avatarArmature.name;
}} else if (act == "object_toggle") {{
    var miType = findType("nadena.dev.modular_avatar.core.ModularAvatarMenuItem");
    var otType = findType("nadena.dev.modular_avatar.core.ModularAvatarObjectToggle");
    var instType = findType("nadena.dev.modular_avatar.core.ModularAvatarMenuInstaller");
    if (miType == null || otType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";

    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Setup Modular Avatar");
    undoGroup = Undo.GetCurrentGroup();
    var toggleName = string.IsNullOrEmpty(menuLabel) ? subject.name : menuLabel;
    var holderGo = new GameObject(toggleName);
    Undo.RegisterCreatedObjectUndo(holderGo, "AssetVault Create MA Object Toggle");
    holderGo.transform.SetParent(targetGo.transform, false);
    if (instType != null) Undo.AddComponent(holderGo, instType);
    var mi = Undo.AddComponent(holderGo, miType);
    var miSo = new SerializedObject(mi);
    var ctrlP = miSo.FindProperty("Control");
    if (ctrlP != null) {{
        var nameP = ctrlP.FindPropertyRelative("name");
        if (nameP != null) nameP.stringValue = toggleName;
        var typeP = ctrlP.FindPropertyRelative("type");
        if (typeP != null) typeP.intValue = 102; // VRCExpressionsMenu.Control.ControlType.Toggle
        var valP = ctrlP.FindPropertyRelative("value");
        if (valP != null) valP.floatValue = 1f;
    }}
    var isDefP = miSo.FindProperty("isDefault");
    if (isDefP != null) isDefP.boolValue = defaultOn;
    var autoParam = miSo.FindProperty("automaticValue");
    if (autoParam != null) autoParam.boolValue = true;
    miSo.ApplyModifiedProperties();
    EditorUtility.SetDirty(mi);

    var ot = Undo.AddComponent(holderGo, otType);
    var otSo = new SerializedObject(ot);
    var objs = otSo.FindProperty("m_objects") ?? otSo.FindProperty("Objects");
    if (objs == null || !objs.isArray) {{ Undo.RevertAllDownToGroup(undoGroupBefore); return "ERR:MA_OBJECT_TOGGLE_PROP_NOT_FOUND"; }}
    objs.InsertArrayElementAtIndex(0);
    var el = objs.GetArrayElementAtIndex(0);
    var objRef = el.FindPropertyRelative("Object");
    if (objRef != null) {{
        var rp = objRef.FindPropertyRelative("referencePath");
        if (rp != null) rp.stringValue = AnimationUtility.CalculateTransformPath(subject.transform, targetGo.transform);
    }}
    var activeP = el.FindPropertyRelative("Active");
    if (activeP != null) activeP.boolValue = true;
    otSo.ApplyModifiedProperties();
    EditorUtility.SetDirty(ot);
    resultMsg = "OK:OBJECT_TOGGLE created " + holderGo.name + " controlling " + subject.name + " (defaultOn=" + defaultOn + ")";
}} else if (act == "bone_proxy") {{
    var bpType = findType("nadena.dev.modular_avatar.core.ModularAvatarBoneProxy");
    if (bpType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";
    HumanBodyBones hb = HumanBodyBones.Head;
    if (!System.Enum.TryParse<HumanBodyBones>(boneNeedle, true, out hb)) {{
        return "ERR:INVALID_HUMANOID_BONE:" + boneNeedle;
    }}
    Transform boneTr = null;
    var anim = targetGo.GetComponent<Animator>();
    if (anim != null && anim.isHuman) {{
        boneTr = anim.GetBoneTransform(hb);
    }}
    if (boneTr == null) return "ERR:HUMANOID_BONE_NOT_FOUND:" + boneNeedle;
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Setup Modular Avatar");
    undoGroup = Undo.GetCurrentGroup();
    var comp = subject.GetComponent(bpType);
    if (comp == null) comp = Undo.AddComponent(subject, bpType);
    Undo.RecordObject(comp, "AssetVault Configure MA Bone Proxy");
    var targetProp = bpType.GetProperty("target");
    if (targetProp != null && targetProp.CanWrite) {{
        targetProp.SetValue(comp, boneTr, null);
    }} else {{
        var so = new SerializedObject(comp);
        var brP = so.FindProperty("boneReference");
        if (brP != null) brP.intValue = (int)hb;
        var spP = so.FindProperty("subPath");
        if (spP != null) spP.stringValue = "";
        so.ApplyModifiedProperties();
    }}
    EditorUtility.SetDirty(comp);
    resultMsg = "OK:BONE_PROXY on " + subject.name + " -> " + boneTr.name + " (" + hb + ")";
}} else if (act == "mesh_settings") {{
    var msType = findType("nadena.dev.modular_avatar.core.ModularAvatarMeshSettings");
    if (msType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";
    Transform anchorTr = null;
    var anim = targetGo.GetComponent<Animator>();
    if (anim != null && anim.isHuman) {{
        HumanBodyBones hb = HumanBodyBones.Chest;
        if (System.Enum.TryParse<HumanBodyBones>(boneNeedle, true, out hb)) {{
            anchorTr = anim.GetBoneTransform(hb);
        }}
    }}
    if (anchorTr == null) return "ERR:ANCHOR_BONE_NOT_FOUND:" + boneNeedle;
    Undo.IncrementCurrentGroup();
    Undo.SetCurrentGroupName("AssetVault: Setup Modular Avatar");
    undoGroup = Undo.GetCurrentGroup();
    var comp = subject.GetComponent(msType);
    if (comp == null) comp = Undo.AddComponent(subject, msType);
    var so = new SerializedObject(comp);
    var pa = so.FindProperty("ProbeAnchor") ?? so.FindProperty("probeAnchor");
    if (pa == null) {{ Undo.RevertAllDownToGroup(undoGroupBefore); return "ERR:MA_PROBE_ANCHOR_PROP_NOT_FOUND"; }}
    var rp = pa.FindPropertyRelative("referencePath");
    if (rp != null) rp.stringValue = AnimationUtility.CalculateTransformPath(anchorTr, targetGo.transform);
    var inheritPA = so.FindProperty("InheritProbeAnchor") ?? so.FindProperty("inheritProbeAnchor");
    if (inheritPA != null) inheritPA.enumValueIndex = 1; // Set
    so.ApplyModifiedProperties();
    EditorUtility.SetDirty(comp);
    resultMsg = "OK:MESH_SETTINGS on " + subject.name + " | ProbeAnchor=" + anchorTr.name;
}} else {{
    return "ERR:UNKNOWN_MA_ACTION:" + act;
}}
Undo.CollapseUndoOperations(undoGroup);
UnityEditor.SceneManagement.EditorSceneManager.MarkSceneDirty(UnityEngine.SceneManagement.SceneManager.GetActiveScene());
return resultMsg + "\n__AV_UNDO_GROUP__:" + undoGroupBefore + "|AssetVault: Setup Modular Avatar";
"#,
                def_on = if default_on { "true" } else { "false" }
            );

            match mcp.csharp(&code).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：Unity 当前工程与对话绑定工程不一致".to_string(),
                    result_json: json!({ "error": "PROJECT_MISMATCH" }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
                Ok(out) if out.starts_with("ERR:") => Some(ExtraToolOutcome {
                    ok: false,
                    summary: truncate_str(&out, 120),
                    result_json: json!({ "error": out }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
                Ok(out) => {
                    let (detail, undo_group, undo_group_name) = parse_undo_group_trailer(&out);
                    let mut res = json!({ "ok": true, "detail": truncate_str(&detail, 2000) });
                    if let Some(g) = undo_group {
                        res["undoGroup"] = json!(g);
                    }
                    if let Some(ref n) = undo_group_name {
                        res["undoGroupName"] = json!(n);
                    }
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: format!("已配置 Modular Avatar（{action}，支持 Ctrl+Z 撤销）"),
                        result_json: res,
                        screenshot_url: None,
                        vision_images: Vec::new(),
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("Modular Avatar 配置失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_images: Vec::new(),
                }),
            }
        }

        _ => None,
    }
}
