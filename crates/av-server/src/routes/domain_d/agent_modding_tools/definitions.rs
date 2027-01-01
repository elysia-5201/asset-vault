use super::truncate_str;
use serde_json::{json, Value};

pub fn extra_tool_definitions(allow_unity_write: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "type": "function",
            "function": {
                "name": "read_item_readme",
                "description": "从 AssetVault 素材库中指定素材的本地压缩包（zip/rar/7z）里读取 Readme / 説明書 / 導入方法 等说明文件；优先读取文本文件（.txt/.md），若包内仅有图片版说明书（如「やさしい説明書」等 .png/.jpg/.webp）或通过 entryPath 指定了图片，则自动提取并注入视觉上下文供直接阅读。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "itemId": { "type": "integer", "description": "素材库中的 itemId" },
                        "entryPath": { "type": "string", "description": "可选：指定压缩包内要读取的文本或图片说明书路径（支持 .txt/.md/.png/.jpg/.webp）；留空则自动挑选最相关的文本或图片版 Readme / 説明書" }
                    },
                    "required": ["itemId"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_blendshapes",
                "description": "读取 Unity 当前 Avatar（或指定 Mesh）上的真实 BlendShape 名称列表与当前权重值，用于精准防穿模（Shrink/Hide）、体型同步与表情排查，严禁盲猜形态键名。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称；留空自动定位当前选中物体或首个 VRCAvatarDescriptor" },
                        "meshName": { "type": "string", "description": "可选：只查看名称包含此关键词的 SkinnedMeshRenderer（例如 Body）" },
                        "filter": { "type": "string", "description": "可选：按 BlendShape 名称关键词过滤（如 shrink、breast、chest、blink）" },
                        "onlyNonZero": { "type": "boolean", "description": "可选：仅列出当前权重 > 0 的 BlendShape（默认 false）" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_materials",
                "description": "深度检查 Unity 当前 Avatar 的所有材质与渲染设置：Shader 名称、RenderQueue、Cull、ZWrite、Anchor Override (Probe Anchor)、缺失贴图、法线/遮罩贴图 sRGB 误勾选告警以及 lilToon 关键参数。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "filter": { "type": "string", "description": "可选：按网格名或材质名关键词过滤" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "audit_avatar_setup",
                "description": "执行 VRChat Avatar 上传前深度静态审计（借鉴 AvatarTypeChecker）：检查 VRCAvatarDescriptor Playable Layers、Expression Parameters 256-bit 同步额度、FX Write Defaults (ON/OFF) 混用检测、AnimationClip 断链路径检测、Anchor Override 一致性，以及 Modular Avatar / VRCFury / AAO 组件配置完整性。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_hierarchy",
                "description": "按层级树列出 Unity 当前 Avatar 的子物体结构、相对路径、激活状态、非 1 缩放告警以及关键组件标记（SMR/PhysBone/MA/VRCFury/AAO），排查找不到物体或挂错层级时优先调用。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "maxDepth": { "type": "integer", "description": "最大展开深度（1~8，默认 4）" },
                        "filter": { "type": "string", "description": "可选：仅展示名称或路径包含该关键词的分支" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_physbones",
                "description": "按影响骨骼数降序统计当前 Avatar 的所有 VRCPhysBone 与 VRCPhysBoneCollider，精准定位 Very Poor / 超 64 链 / 哪件衣服占用最多动骨与碰撞体。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "onlyActive": { "type": "boolean", "description": "可选：仅统计当前激活的物体（默认 false，展示全部含隐藏）" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "capture_unity_viewport",
                "description": "在 Unity 中为当前 Avatar 拍摄一张视口预览图（PNG），用于在聊天中直观展示并让视觉模型亲自检查穿模、粉红材质、明暗色差或穿衣效果。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "angle": {
                            "type": "string",
                            "enum": ["front", "back", "left", "right", "face", "scene"],
                            "description": "拍摄视角：front(正面全身，默认)、back(背面)、left/right(侧面)、face(面部特写)、scene(当前 SceneView 镜头)"
                        }
                    }
                }
            }
        }),
    ];

    if allow_unity_write {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_modify_blendshapes",
                "description": "安全批量修改 Avatar 网格的 BlendShape（支持直接修改或非破坏性挂载/更新 ModularAvatarShapeChanger），自带 Undo 与名称校验，优先于手写 C#。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "meshPath": { "type": "string", "description": "目标 SkinnedMeshRenderer 的名称或相对路径（如 Body）" },
                        "mode": {
                            "type": "string",
                            "enum": ["ma_shape_changer", "direct"],
                            "description": "ma_shape_changer=非破坏性挂载/更新 ModularAvatarShapeChanger（推荐穿衣防穿模）；direct=直接修改 SkinnedMeshRenderer 权重"
                        },
                        "holderPath": { "type": "string", "description": "当 mode=ma_shape_changer 时，要挂载 ShapeChanger 的衣服物体名称或路径（留空则挂在 Avatar 根部）" },
                        "changes": {
                            "type": "array",
                            "description": "要修改的 BlendShape 列表",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "name": { "type": "string", "description": "精确 BlendShape 名称（先通过 inspect_unity_blendshapes 核实）" },
                                    "weight": { "type": "number", "description": "目标权重 0~100" }
                                },
                                "required": ["name", "weight"]
                            }
                        }
                    },
                    "required": ["meshPath", "changes"]
                }
            }
        }));

        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_fix_materials",
                "description": "一键执行常见安全材质修复（自带 Undo 与 SetDirty）：unify_anchor_override(统一头身衣服 Anchor Override 消除色差)、fix_pink_liltoon(将粉红/缺失 Shader 材质恢复为 lilToon)、set_material_property(批量调整匹配材质的浮点/队列属性)。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "action": {
                            "type": "string",
                            "enum": ["unify_anchor_override", "fix_pink_liltoon", "set_material_property"],
                            "description": "修复动作类型"
                        },
                        "anchorBone": { "type": "string", "description": "unify_anchor_override 时目标骨骼名（默认 Chest，可选 Hips / Head）" },
                        "materialFilter": { "type": "string", "description": "可选：仅处理名称包含该关键词的材质" },
                        "propertyName": { "type": "string", "description": "set_material_property 时的属性名（如 _OutlineWidth、_LightMinLimit、_Cull、_RenderQueue）" },
                        "floatValue": { "type": "number", "description": "set_material_property 时的目标数值" }
                    },
                    "required": ["action"]
                }
            }
        }));

        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_setup_modular_avatar",
                "description": "通过安全反射为目标物体配置 Modular Avatar 非破坏性组件（自带 Undo，无需手写 C#）：merge_armature(衣服骨骼合并)、object_toggle(生成换装开关菜单)、bone_proxy(单骨骼挂配饰)、mesh_settings(根部统一 Probe Anchor 与 Bounds)。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "action": {
                            "type": "string",
                            "enum": ["merge_armature", "object_toggle", "bone_proxy", "mesh_settings"],
                            "description": "要配置的 Modular Avatar 组件类型"
                        },
                        "targetPath": { "type": "string", "description": "目标衣服或配饰物体的名称/相对路径（mesh_settings 可留空作用于 Avatar 根部）" },
                        "menuName": { "type": "string", "description": "object_toggle 时的菜单显示名称（默认使用目标物体名）" },
                        "defaultOn": { "type": "boolean", "description": "object_toggle 时默认是否开启（默认 true）" },
                        "boneName": { "type": "string", "description": "bone_proxy 或 mesh_settings 时的目标人形骨骼名（如 Head、Chest、Hips、LeftHand、RightHand）" }
                    },
                    "required": ["action"]
                }
            }
        }));
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_backup_avatar_in_scene",
                "description": "在当前打开的 Unity 场景内为活跃 Avatar 创建一个隐藏的时间戳备份副本（例如 AvatarName(yyyyMMddHHmmss)，自带 Undo 并标记场景脏），用于在一批破坏性场景写入前提供快速回滚点（与文件级 Time Machine 快照互补）。若检测到多个活跃 Avatar 且未指定 targetAvatarName，将返回 MULTIPLE_ACTIVE_AVATARS 供你向用户确认。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "targetAvatarName": {
                            "type": "string",
                            "description": "可选：仅当当前场景存在多个活跃 Avatar 时需要指定，精确匹配根节点名称"
                        },
                        "reason": {
                            "type": "string",
                            "description": "可选：简述创建此次场景备份的原因"
                        }
                    }
                }
            }
        }));
    }

    tools
}

pub fn extra_tool_display_label(name: &str, args: &Value, locale: &str) -> Option<String> {
    let label = match (locale, name) {
        (loc, "read_item_readme") => {
            let id = args.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            match loc {
                "en-US" => format!("Read Readme inside item #{id} archive"),
                "ja-JP" => format!("アイテム #{id} 内の説明書 / Readme を読み込み"),
                _ => format!("读取素材 #{id} 压缩包内 Readme 说明书"),
            }
        }
        (loc, "inspect_unity_blendshapes") => {
            let filter = args
                .get("filter")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match (loc, filter.is_empty()) {
                ("en-US", true) => "Inspect Avatar BlendShapes & weights".to_string(),
                ("en-US", false) => {
                    format!("Inspect BlendShapes matching \"{}\"", truncate_str(filter, 24))
                }
                ("ja-JP", true) => "Avatar の BlendShape とウェイトを確認".to_string(),
                ("ja-JP", false) => {
                    format!("BlendShape「{}」を検索・確認", truncate_str(filter, 24))
                }
                (_, true) => "检查 Avatar BlendShape 列表与权重".to_string(),
                (_, false) => format!("检索 BlendShape「{}」与权重", truncate_str(filter, 24)),
            }
        }
        ("en-US", "inspect_unity_materials") => {
            "Inspect Avatar materials, shaders & Anchor Override".to_string()
        }
        ("ja-JP", "inspect_unity_materials") => {
            "Avatar のマテリアル・シェーダー・Anchor Override を診断".to_string()
        }
        (_, "inspect_unity_materials") => {
            "深度检查 Avatar 材质、Shader 与 Anchor Override".to_string()
        }

        ("en-US", "audit_avatar_setup") => {
            "Audit FX Write Defaults, broken animation paths & 256-bit params".to_string()
        }
        ("ja-JP", "audit_avatar_setup") => {
            "FX Write Defaults・リンク切れアニメ・256-bit パラメータを監査".to_string()
        }
        (_, "audit_avatar_setup") => {
            "深度审计 FX Write Defaults、断链动画路径与 256-bit 参数".to_string()
        }

        ("en-US", "inspect_unity_hierarchy") => {
            "Inspect Avatar hierarchy tree & transforms".to_string()
        }
        ("ja-JP", "inspect_unity_hierarchy") => {
            "Avatar の階層ツリーと Transform を確認".to_string()
        }
        (_, "inspect_unity_hierarchy") => "读取 Avatar 层级树与缩放/组件分布".to_string(),

        ("en-US", "inspect_unity_physbones") => {
            "Audit VRCPhysBone chains & colliders".to_string()
        }
        ("ja-JP", "inspect_unity_physbones") => {
            "VRCPhysBone と Collider の負荷を監査".to_string()
        }
        (_, "inspect_unity_physbones") => "统计 PhysBone 动骨链与碰撞体占用".to_string(),

        (loc, "capture_unity_viewport") => {
            let angle = args
                .get("angle")
                .and_then(|v| v.as_str())
                .unwrap_or("front");
            match loc {
                "en-US" => format!("Capture Unity Avatar viewport ({angle})"),
                "ja-JP" => format!("Unity Avatar ビューポートを撮影（{angle}）"),
                _ => format!("拍摄 Unity Avatar 视口预览图（{angle}）"),
            }
        }
        (loc, "unity_modify_blendshapes") => {
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("ma_shape_changer");
            match loc {
                "en-US" => format!("Update BlendShapes ({mode})"),
                "ja-JP" => format!("BlendShape を更新（{mode}）"),
                _ => format!("修改 BlendShape（{mode}）"),
            }
        }
        (loc, "unity_fix_materials") => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("fix");
            match loc {
                "en-US" => format!("Fix Avatar materials ({action})"),
                "ja-JP" => format!("マテリアルを修正（{action}）"),
                _ => format!("执行安全材质修复（{action}）"),
            }
        }
        (loc, "unity_setup_modular_avatar") => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("setup");
            match loc {
                "en-US" => format!("Configure Modular Avatar ({action})"),
                "ja-JP" => format!("Modular Avatar を構成（{action}）"),
                _ => format!("配置 Modular Avatar 组件（{action}）"),
            }
        }
        (loc, "unity_backup_avatar_in_scene") => {
            let target = args
                .get("targetAvatarName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match (loc, target.is_empty()) {
                ("en-US", true) => "Back up active Avatar in scene".to_string(),
                ("en-US", false) => {
                    format!("Back up Avatar \"{}\" in scene", truncate_str(target, 24))
                }
                ("ja-JP", true) => "シーン内のアクティブな Avatar をバックアップ".to_string(),
                ("ja-JP", false) => {
                    format!("シーン内の Avatar「{}」をバックアップ", truncate_str(target, 24))
                }
                (_, true) => "在当前场景创建 Avatar 隐藏备份副本".to_string(),
                (_, false) => {
                    format!("在当前场景备份 Avatar「{}」", truncate_str(target, 24))
                }
            }
        }
        _ => return None,
    };
    Some(label)
}

