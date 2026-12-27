//! Read-only Unity C# diagnostic probe (`AV_HEALTH_1`) and local VRChat SDK build
//! measurement C# templates ported from AssetVault's verified Electron implementation.

pub const BUILD_SESSION_KEY: &str = "AssetVault.AvatarBuild.EditorSession";
pub const BUILD_CURRENT_KEY: &str = "AssetVault.AvatarBuild.Current";

const HEALTH_BODY: &str = r###"if (UnityEditor.EditorApplication.isCompiling || UnityEditor.EditorApplication.isUpdating || UnityEditor.EditorApplication.isPlayingOrWillChangePlaymode)
    return "AV_HEALTH_BUSY";
var selected = UnityEditor.Selection.activeGameObject;
if (selected == null) {
    var component = UnityEditor.Selection.activeObject as UnityEngine.Component;
    if (component != null) selected = component.gameObject;
}
if (selected == null) {
    var descriptorType = (System.Type)null;
    foreach (var assembly in System.AppDomain.CurrentDomain.GetAssemblies()) {
        descriptorType = assembly.GetType("VRC.SDK3.Avatars.Components.VRCAvatarDescriptor");
        if (descriptorType != null) break;
    }
    var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
    if (descriptorType == null || !scene.IsValid() || !scene.isLoaded) return "AV_HEALTH_EMPTY";
    foreach (var gameObject in scene.GetRootGameObjects()) {
        foreach (var candidate in gameObject.GetComponentsInChildren(descriptorType, true)) {
            if (candidate == null) continue;
            if (selected != null) return "AV_HEALTH_CHOOSE";
            selected = candidate.gameObject;
        }
    }
    if (selected == null) return "AV_HEALTH_EMPTY";
}
var root = selected.transform;
var descriptor = (UnityEngine.Component)null;
for (var cursor = root; cursor != null; cursor = cursor.parent) {
    foreach (var component in cursor.GetComponents<UnityEngine.Component>()) {
        if (component != null && component.GetType().FullName == "VRC.SDK3.Avatars.Components.VRCAvatarDescriptor") {
            descriptor = component;
            root = cursor;
            break;
        }
    }
    if (descriptor != null) break;
}
var objects = root.GetComponentsInChildren<UnityEngine.Transform>(true);
if (objects.Length > 30000) return "AV_HEALTH_TOO_LARGE";
var timer = System.Diagnostics.Stopwatch.StartNew();
var limited = false;
var output = new System.Text.StringBuilder("AV_HEALTH_1\n");
System.Func<string, string> encode = text => {
    text = text ?? "";
    if (text.Length > 1024) text = text.Substring(0, 1024);
    return System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(text));
};
System.Func<UnityEngine.Transform, string> hierarchyPath = transform => {
    if (transform == null || transform == root) return root.name;
    return root.name + "/" + UnityEditor.AnimationUtility.CalculateTransformPath(transform, root);
};
System.Func<UnityEngine.Object, string> assetPath = asset => asset == null ? "" : UnityEditor.AssetDatabase.GetAssetPath(asset);
var issueCounts = new System.Collections.Generic.Dictionary<string, int>();
System.Action<string, UnityEngine.Transform, UnityEngine.Object, string> issue = (key, transform, asset, detail) => {
    int current;
    issueCounts.TryGetValue(key, out current);
    issueCounts[key] = current + 1;
    if (current >= 5) return;
    if (output.Length > 128000) { limited = true; return; }
    var id = transform != null ? transform.gameObject.GetInstanceID() : 0;
    var path = transform != null ? hierarchyPath(transform) : assetPath(asset);
    output.Append("I|").Append(key).Append("|").Append(encode(detail)).Append("|").Append(encode(path))
        .Append("|").Append(encode(assetPath(asset))).Append("|").Append(id).Append("\n");
};
System.Action<string, long> metric = (key, value) => output.Append("M|").Append(key).Append("|").Append(value).Append("\n");
System.Func<UnityEditor.SerializedProperty, UnityEngine.Object> objectRef = property =>
    property != null && property.propertyType == UnityEditor.SerializedPropertyType.ObjectReference ? property.objectReferenceValue : null;
System.Func<UnityEditor.SerializedProperty, string> stringValue = property =>
    property != null && property.propertyType == UnityEditor.SerializedPropertyType.String ? property.stringValue : "";
System.Func<UnityEditor.SerializedProperty, string> enumValue = property =>
    property != null && property.propertyType == UnityEditor.SerializedPropertyType.Enum && property.enumValueIndex >= 0
      && property.enumValueIndex < property.enumNames.Length ? property.enumNames[property.enumValueIndex] : "";
System.Func<System.Type, string, int, int> sdkLimit = (type, name, fallback) => {
    var field = type.GetField(name, System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.Static);
    return field != null && field.FieldType == typeof(int) && field.IsLiteral ? (int)field.GetRawConstantValue() : fallback;
};
System.Func<UnityEngine.Mesh, long> triangleCount = mesh => {
    long result = 0;
    for (int sub = 0; sub < mesh.subMeshCount; sub++) {
        var topology = mesh.GetTopology(sub);
        if (topology == UnityEngine.MeshTopology.Triangles) result += mesh.GetIndexCount(sub) / 3;
        else if (topology == UnityEngine.MeshTopology.Quads) result += mesh.GetIndexCount(sub) / 2;
    }
    return result;
};
var meshImportChecks = new System.Collections.Generic.Dictionary<UnityEngine.Mesh, bool>();
var reportedUploadMeshes = new System.Collections.Generic.HashSet<UnityEngine.Mesh>();
System.Action<UnityEngine.Mesh, UnityEngine.Transform, bool> checkMeshReadWrite = (mesh, transform, includeGenericWarning) => {
    if (mesh == null) return;
    bool readWriteDisabled;
    if (!meshImportChecks.TryGetValue(mesh, out readWriteDisabled)) {
        var path = assetPath(mesh);
        var importer = string.IsNullOrEmpty(path) ? null : UnityEditor.AssetImporter.GetAtPath(path) as UnityEditor.ModelImporter;
        readWriteDisabled = importer != null && !importer.isReadable;
        meshImportChecks.Add(mesh, readWriteDisabled);
    }
    if (readWriteDisabled) {
        for (var cursor = transform; cursor != null; cursor = cursor.parent) {
            if (cursor.CompareTag("EditorOnly")) return;
            if (cursor == root) break;
        }
        if (reportedUploadMeshes.Add(mesh)) issue("mesh_upload_read_write", transform, mesh, mesh.name);
    } else if (includeGenericWarning && !mesh.isReadable) issue("mesh_unreadable", transform, null, mesh.name);
};

var materials = new System.Collections.Generic.HashSet<UnityEngine.Material>();
var textures = new System.Collections.Generic.HashSet<UnityEngine.Texture>();
var bones = new System.Collections.Generic.HashSet<UnityEngine.Transform>();
var controllers = new System.Collections.Generic.HashSet<UnityEngine.RuntimeAnimatorController>();
var playableControllers = new System.Collections.Generic.HashSet<UnityEngine.RuntimeAnimatorController>();
var modular = new System.Collections.Generic.List<UnityEngine.Component>();
var modularMenus = new System.Collections.Generic.HashSet<UnityEngine.Object>();
long triangles = 0, slots = 0, skinnedMeshes = 0, basicMeshes = 0, animators = 0, particles = 0, physBones = 0, physBoneColliders = 0;
if (descriptor == null) issue("descriptor_missing", root, null, root.name);
foreach (var transform in objects) {
    var gameObject = transform.gameObject;
    int missing = UnityEditor.GameObjectUtility.GetMonoBehavioursWithMissingScriptCount(gameObject);
    if (missing > 0) issue("missing_scripts", transform, null, missing.ToString());
    foreach (var component in gameObject.GetComponents<UnityEngine.Component>()) {
        if (component == null) continue;
        var meshFilter = component as UnityEngine.MeshFilter;
        if (meshFilter != null) checkMeshReadWrite(meshFilter.sharedMesh, transform, false);
        var typeName = component.GetType().FullName ?? "";
        if (typeName == "VRC.SDK3.Dynamics.PhysBone.Components.VRCPhysBone") physBones++;
        else if (typeName == "VRC.SDK3.Dynamics.PhysBone.Components.VRCPhysBoneCollider") physBoneColliders++;
        if (typeName.StartsWith("nadena.dev.modular_avatar.core.", System.StringComparison.Ordinal)) modular.Add(component);
        var animator = component as UnityEngine.Animator;
        if (animator != null) {
            animators++;
            if (animator.runtimeAnimatorController != null) {
                controllers.Add(animator.runtimeAnimatorController);
                if (transform == root) playableControllers.Add(animator.runtimeAnimatorController);
            }
        }
        if (component is UnityEngine.ParticleSystem) particles++;
        var renderer = component as UnityEngine.Renderer;
        if (renderer == null) continue;
        var particleRenderer = renderer as UnityEngine.ParticleSystemRenderer;
        var sharedMaterials = renderer.sharedMaterials;
        if (particleRenderer != null) {
            var system = gameObject.GetComponent<UnityEngine.ParticleSystem>();
            if (particleRenderer.renderMode != UnityEngine.ParticleSystemRenderMode.None) slots++;
            if (system != null && system.trails.enabled) {
                slots++;
                if (particleRenderer.trailMaterial != null) materials.Add(particleRenderer.trailMaterial);
            }
        } else slots += sharedMaterials.Length;
        for (int i = 0; i < sharedMaterials.Length; i++) {
            var mat = sharedMaterials[i];
            if (mat != null) materials.Add(mat);
            else if (particleRenderer == null) issue("empty_material", transform, null, (i + 1).ToString());
        }
        var mesh = (UnityEngine.Mesh)null;
        var skinned = renderer as UnityEngine.SkinnedMeshRenderer;
        if (skinned != null) {
            skinnedMeshes++;
            mesh = skinned.sharedMesh;
            int missingBones = 0, outsideBones = 0;
            var rendererBones = skinned.bones;
            foreach (var bone in rendererBones) {
                if (bone == null) missingBones++;
                else {
                    bones.Add(bone);
                    if (bone != root && !bone.IsChildOf(root)) outsideBones++;
                }
            }
            if (missingBones > 0) issue("bone_empty", transform, null, missingBones.ToString());
            if (outsideBones > 0 || (skinned.rootBone != null && skinned.rootBone != root && !skinned.rootBone.IsChildOf(root)))
                issue("bone_outside", transform, null, outsideBones.ToString());
            if (mesh != null && mesh.bindposeCount > 0 && mesh.bindposeCount != rendererBones.Length)
                issue("bindpose_mismatch", transform, null, mesh.bindposeCount + " / " + rendererBones.Length);
        } else if (renderer is UnityEngine.MeshRenderer) {
            basicMeshes++;
            var filter = gameObject.GetComponent<UnityEngine.MeshFilter>();
            if (filter != null) mesh = filter.sharedMesh;
        }
        if (mesh != null) {
            checkMeshReadWrite(mesh, transform, true);
            triangles += triangleCount(mesh);
        } else if (skinned != null || renderer is UnityEngine.MeshRenderer) issue("mesh_missing", transform, null, renderer.name);
        if (particleRenderer != null && particleRenderer.meshCount > 0) {
            var particleMeshes = new UnityEngine.Mesh[particleRenderer.meshCount];
            int count = particleRenderer.GetMeshes(particleMeshes);
            for (int i = 0; i < count; i++) {
                checkMeshReadWrite(particleMeshes[i], transform, particleRenderer.renderMode == UnityEngine.ParticleSystemRenderMode.Mesh);
            }
        }
    }
}

foreach (var component in modular) {
    var type = component.GetType();
    var serialized = new UnityEditor.SerializedObject(component);
    if (type.Name == "ModularAvatarMergeAnimator") {
        var controller = objectRef(serialized.FindProperty("animator")) as UnityEngine.RuntimeAnimatorController;
        if (controller != null) controllers.Add(controller);
        else if (serialized.FindProperty("animator") != null) issue("ma_animator_missing", component.transform, null, "");
    } else if (type.Name == "ModularAvatarMergeArmature") {
        var targetProperty = type.GetProperty("mergeTargetObject");
        if (targetProperty != null) {
            try {
                var target = targetProperty.GetValue(component, null) as UnityEngine.GameObject;
                if (target == null) issue("ma_armature_missing", component.transform, null, "");
                else if (target.transform.IsChildOf(component.transform) || (target.transform != root && !target.transform.IsChildOf(root)))
                    issue("ma_armature_invalid", component.transform, null, target.name);
            } catch (System.Reflection.TargetInvocationException) { limited = true; }
        }
    } else if (type.Name == "ModularAvatarMenuInstaller") {
        var menu = objectRef(serialized.FindProperty("menuToAppend"));
        if (menu != null) modularMenus.Add(menu);
        else if (serialized.FindProperty("menuToAppend") != null &&
            component.GetComponent("ModularAvatarMenuItem") == null && component.GetComponent("ModularAvatarMenuGroup") == null) issue("ma_menu_missing", component.transform, null, "");
    }
}

var expressionTypes = new System.Collections.Generic.Dictionary<string, string>(System.StringComparer.Ordinal);
var avatarMenu = (UnityEngine.Object)null;
if (descriptor != null) {
    var serialized = new UnityEditor.SerializedObject(descriptor);
    foreach (var field in new string[] { "baseAnimationLayers", "specialAnimationLayers" }) {
        var layers = serialized.FindProperty(field);
        if (layers == null || !layers.isArray) continue;
        for (int i = 0; i < layers.arraySize; i++) {
            var layer = layers.GetArrayElementAtIndex(i);
            var isDefault = layer.FindPropertyRelative("isDefault");
            if (isDefault != null && isDefault.boolValue) continue;
            var controller = objectRef(layer.FindPropertyRelative("animatorController")) as UnityEngine.RuntimeAnimatorController;
            if (controller != null) {
                controllers.Add(controller);
                playableControllers.Add(controller);
            } else issue("playable_controller_missing", root, null, enumValue(layer.FindPropertyRelative("type")));
        }
    }
    var parameters = objectRef(serialized.FindProperty("expressionParameters"));
    avatarMenu = objectRef(serialized.FindProperty("expressionsMenu"));
    var usesCustomExpressions = serialized.FindProperty("customExpressions");
    var hasCustomExpressions = usesCustomExpressions != null && usesCustomExpressions.boolValue;
    if (hasCustomExpressions && avatarMenu == null && modularMenus.Count == 0) issue("expression_menu_missing", root, null, "");
    if (hasCustomExpressions && parameters == null && modular.Count == 0) issue("expression_parameters_missing", root, null, "");
    if (parameters != null) {
        var rows = new UnityEditor.SerializedObject(parameters).FindProperty("parameters");
        if (rows != null && rows.isArray) {
            var limit = sdkLimit(parameters.GetType(), "MAX_PARAMETER_COUNT", 8192);
            metric("expressionParameterCount", rows.arraySize);
            if (rows.arraySize > limit) issue("expression_parameter_count", null, parameters, rows.arraySize + " / " + limit);
            for (int i = 0; i < rows.arraySize; i++) {
                var row = rows.GetArrayElementAtIndex(i);
                var name = stringValue(row.FindPropertyRelative("name"));
                var kind = enumValue(row.FindPropertyRelative("valueType"));
                if (string.IsNullOrEmpty(name) || string.IsNullOrEmpty(kind)) continue;
                string previousKind;
                if (expressionTypes.TryGetValue(name, out previousKind)) issue("expression_parameter_duplicate", null, parameters, name + " (" + previousKind + " / " + kind + ")");
                else expressionTypes.Add(name, kind);
            }
        }
        try {
            var method = parameters.GetType().GetMethod("CalcTotalCost", System.Type.EmptyTypes);
            if (method != null) {
                var cost = (int)method.Invoke(parameters, null);
                var limit = sdkLimit(parameters.GetType(), "MAX_PARAMETER_COST", 256);
                metric("syncedExpressionBits", cost);
                if (cost > limit) issue("expression_budget", null, parameters, cost + " / " + limit);
            }
        } catch (System.Reflection.TargetInvocationException) { limited = true; }
    }
}

var animatorTypes = new System.Collections.Generic.Dictionary<string, string>(System.StringComparer.Ordinal);
foreach (var controller in playableControllers) {
    var asset = controller;
    for (int unwrap = 0; unwrap < 16 && asset is UnityEngine.AnimatorOverrideController; unwrap++)
        asset = ((UnityEngine.AnimatorOverrideController)asset).runtimeAnimatorController;
    var animator = asset as UnityEditor.Animations.AnimatorController;
    if (animator == null) continue;
    foreach (var parameter in animator.parameters) {
        var kind = parameter.type.ToString();
        string previousKind, expressionKind;
        if (animatorTypes.TryGetValue(parameter.name, out previousKind) && previousKind != kind)
            issue("animator_parameter_conflict", null, animator, parameter.name + " (" + previousKind + " / " + kind + ")");
        else animatorTypes[parameter.name] = kind;
        if (expressionTypes.TryGetValue(parameter.name, out expressionKind) && !string.Equals(kind, expressionKind, System.StringComparison.OrdinalIgnoreCase))
            issue("expression_type_conflict", null, animator, parameter.name + " (" + expressionKind + " / " + kind + ")");
    }
}

var seenMenus = new System.Collections.Generic.HashSet<UnityEngine.Object>();
var activeMenus = new System.Collections.Generic.HashSet<UnityEngine.Object>();
System.Action<UnityEngine.Object> visitMenu = null;
visitMenu = menu => {
    if (menu == null) return;
    if (activeMenus.Contains(menu)) { issue("menu_cycle", null, menu, menu.name); return; }
    if (seenMenus.Contains(menu)) return;
    if (seenMenus.Count >= 256 || activeMenus.Count >= 64 || timer.ElapsedMilliseconds > 6500) { limited = true; return; }
    seenMenus.Add(menu);
    activeMenus.Add(menu);
    var rows = new UnityEditor.SerializedObject(menu).FindProperty("controls");
    if (rows != null && rows.isArray) {
        int limit = sdkLimit(menu.GetType(), "MAX_CONTROLS", 8);
        if (rows.arraySize > limit) issue("menu_capacity", null, menu, rows.arraySize + " / " + limit);
        var names = new System.Collections.Generic.HashSet<string>(System.StringComparer.Ordinal);
        for (int i = 0; i < rows.arraySize; i++) {
            var row = rows.GetArrayElementAtIndex(i);
            var label = stringValue(row.FindPropertyRelative("name"));
            if (!string.IsNullOrEmpty(label) && !names.Add(label)) issue("menu_duplicate", null, menu, label);
            if (enumValue(row.FindPropertyRelative("type")) != "SubMenu") continue;
            var next = objectRef(row.FindPropertyRelative("subMenu"));
            if (next == null) issue("menu_submenu_missing", null, menu, label);
            else visitMenu(next);
        }
    }
    activeMenus.Remove(menu);
};
visitMenu(avatarMenu);
foreach (var menu in modularMenus) visitMenu(menu);

var clips = new System.Collections.Generic.HashSet<UnityEngine.AnimationClip>();
foreach (var controller in controllers)
    foreach (var clip in controller.animationClips)
        if (clip != null) clips.Add(clip);
foreach (var clip in clips) {
    if (timer.ElapsedMilliseconds > 6500) { limited = true; break; }
    foreach (var curve in UnityEditor.AnimationUtility.GetObjectReferenceCurveBindings(clip)) {
        foreach (var key in UnityEditor.AnimationUtility.GetObjectReferenceCurve(clip, curve)) {
            var material = key.value as UnityEngine.Material;
            var texture = key.value as UnityEngine.Texture;
            if (material != null) materials.Add(material);
            if (texture != null) textures.Add(texture);
        }
    }
}
var materialGroups = new System.Collections.Generic.Dictionary<string, System.Collections.Generic.List<UnityEngine.Material>>();
foreach (var material in materials) {
    var shader = material.shader;
    if (shader == null || shader.name == "Hidden/InternalErrorShader")
        issue("shader_missing", null, material, material.name);
    else {
        if (!shader.isSupported) issue("shader_unsupported", null, material, shader.name);
        foreach (var property in material.GetTexturePropertyNames()) {
            var texture = material.GetTexture(property);
            if (texture != null) textures.Add(texture);
        }
    }
    if (materials.Count > 2000 || timer.ElapsedMilliseconds > 6500) { limited = true; continue; }
    var json = UnityEditor.EditorJsonUtility.ToJson(material);
    var normalized = System.Text.RegularExpressions.Regex.Replace(json, @"""m_Name""\s*:\s*""(?:\\.|[^""\\])*""", @"""m_Name"":""""");
    var signature = (shader != null ? shader.GetInstanceID().ToString() : "") + normalized;
    System.Collections.Generic.List<UnityEngine.Material> group;
    if (!materialGroups.TryGetValue(signature, out group)) {
        group = new System.Collections.Generic.List<UnityEngine.Material>();
        materialGroups.Add(signature, group);
    }
    group.Add(material);
}
foreach (var group in materialGroups.Values) {
    if (group.Count < 2) continue;
    var names = new System.Collections.Generic.List<string>();
    for (int i = 0; i < group.Count && i < 6; i++) names.Add(group[i].name);
    issue("duplicate_material", null, group[0], group.Count + " · " + string.Join("、", names.ToArray()));
}
long textureBytes = 0;
foreach (var texture in textures) {
    long bytes = UnityEngine.Profiling.Profiler.GetRuntimeMemorySizeLong(texture);
    if (bytes > 0) textureBytes += bytes;
    if (texture.width >= 4096 || texture.height >= 4096)
        issue("texture_large", null, texture, texture.name + " (" + texture.width + " × " + texture.height + ")");
}
metric("triangles", triangles);
metric("materialSlots", slots);
metric("materials", materials.Count);
metric("textureBytes", textureBytes);
metric("textures", textures.Count);
metric("physBones", physBones);
metric("bones", bones.Count);
metric("skinnedMeshes", skinnedMeshes);
metric("basicMeshes", basicMeshes);
metric("animators", animators);
metric("particles", particles);
metric("physBoneColliders", physBoneColliders);
metric("objects", objects.Length);
foreach (var pair in issueCounts) output.Append("C|").Append(pair.Key).Append("|").Append(pair.Value).Append("\n");

var build = UnityEditor.EditorUserBuildSettings.activeBuildTarget;
var buildName = build == UnityEditor.BuildTarget.Android || build == UnityEditor.BuildTarget.iOS ? "mobile" :
    build == UnityEditor.BuildTarget.StandaloneWindows || build == UnityEditor.BuildTarget.StandaloneWindows64
      || build == UnityEditor.BuildTarget.StandaloneOSX || build == UnityEditor.BuildTarget.StandaloneLinux64 ? "pc" : "other";
var sdkRating = "";
if (descriptor != null && buildName == (requestedMobile ? "mobile" : "pc") && timer.ElapsedMilliseconds <= 6500) {
    try {
        var statsType = (System.Type)null;
        var performanceType = (System.Type)null;
        foreach (var assembly in System.AppDomain.CurrentDomain.GetAssemblies()) {
            if (statsType == null) statsType = assembly.GetType("VRC.SDKBase.Validation.Performance.Stats.AvatarPerformanceStats");
            if (performanceType == null) performanceType = assembly.GetType("VRC.SDKBase.Validation.Performance.AvatarPerformance");
        }
        if (statsType != null && performanceType != null) {
            var ctor = statsType.GetConstructor(new System.Type[] { typeof(bool) });
            var calculate = performanceType.GetMethod("CalculatePerformanceStats", new System.Type[] {
                typeof(string), typeof(UnityEngine.GameObject), statsType, typeof(bool),
            });
            var rating = statsType.GetMethod("GetPerformanceRatingForCategory");
            if (ctor != null && calculate != null && rating != null) {
                var stats = ctor.Invoke(new object[] { requestedMobile });
                calculate.Invoke(null, new object[] { root.name, root.gameObject, stats, requestedMobile });
                var overall = System.Enum.Parse(rating.GetParameters()[0].ParameterType, "Overall");
                sdkRating = rating.Invoke(stats, new object[] { overall }).ToString();
            }
        }
    } catch (System.Exception) { }
}
var project = System.IO.Path.GetDirectoryName(UnityEngine.Application.dataPath);
var sourcePath = assetPath(root.gameObject);
var location = string.IsNullOrEmpty(sourcePath) ? hierarchyPath(root) : sourcePath;
var supportedTarget = requestedMobile ? build == UnityEditor.BuildTarget.Android :
    build == UnityEditor.BuildTarget.StandaloneWindows || build == UnityEditor.BuildTarget.StandaloneWindows64;
if (descriptor != null && supportedTarget && root.gameObject.scene.IsValid() &&
    !string.IsNullOrEmpty(root.gameObject.scene.path) && UnityEditor.SceneManagement.PrefabStageUtility.GetPrefabStage(root.gameObject) == null &&
    !UnityEditor.EditorUtility.IsPersistent(root.gameObject)) {
    const string key = "AssetVault.AvatarBuild.EditorSession";
    var session = UnityEditor.SessionState.GetString(key, "");
    if (string.IsNullOrEmpty(session)) {
        session = System.Guid.NewGuid().ToString("N");
        UnityEditor.SessionState.SetString(key, session);
    }
    var objectId = UnityEditor.GlobalObjectId.GetGlobalObjectIdSlow(root.gameObject);
    var identity = objectId.ToString();
    if (objectId.targetObjectId != 0 && identity.StartsWith("GlobalObjectId_V1-2-", System.StringComparison.Ordinal))
        output.Append("B|").Append(session).Append("|").Append(identity).Append("\n");
}
output.Append("R|").Append(encode(root.name)).Append("|").Append(encode(project)).Append("|").Append(encode(location))
    .Append("|").Append(root.gameObject.GetInstanceID()).Append("|").Append(descriptor == null ? "0" : "1")
    .Append("|").Append(limited ? "1" : "0").Append("|").Append(buildName).Append("|").Append(sdkRating).Append("\n");
return output.ToString();"###;

pub fn avatar_health_csharp(platform: &str) -> String {
    let prefix = if platform == "mobile" {
        "var requestedMobile = true;\n"
    } else {
        "var requestedMobile = false;\n"
    };
    format!("{prefix}{HEALTH_BODY}")
}

pub fn build_guard_csharp(project_guard: &str, session: &str, build_id: &str) -> String {
    format!(
        "{project_guard}\n\
         if (UnityEditor.SessionState.GetString(\"{BUILD_SESSION_KEY}\", \"\") != \"{session}\") return \"EDITOR_CHANGED\";\n\
         const string key = \"{BUILD_CURRENT_KEY}\";\n\
         const string prefix = \"{build_id}|\";\n\
         var current = UnityEditor.SessionState.GetString(key, \"\");"
    )
}

pub fn build_start_csharp(
    project_guard: &str,
    session: &str,
    identity: &str,
    root_id: i64,
    platform: &str,
    build_id: &str,
) -> String {
    let guard = build_guard_csharp(project_guard, session, build_id);
    let platform_expr = if platform == "mobile" {
        "target == UnityEditor.BuildTarget.Android"
    } else {
        "target == UnityEditor.BuildTarget.StandaloneWindows64 || target == UnityEditor.BuildTarget.StandaloneWindows"
    };
    let mobile_bool = if platform == "mobile" { "true" } else { "false" };
    format!(
        r###"{guard}
if (current.StartsWith(prefix, System.StringComparison.Ordinal)) return current.Substring(prefix.Length);
if (current.EndsWith("|RUNNING", System.StringComparison.Ordinal)) return "BUSY";
System.Func<bool> ready = () => !UnityEditor.EditorApplication.isCompiling &&
    !UnityEditor.EditorApplication.isUpdating && !UnityEditor.EditorApplication.isPlayingOrWillChangePlaymode &&
    !UnityEditor.BuildPipeline.isBuildingPlayer;
System.Func<bool> platformMatches = () => {{
    var target = UnityEditor.EditorUserBuildSettings.activeBuildTarget;
    return {platform_expr};
}};
var avatar = UnityEditor.EditorUtility.InstanceIDToObject({root_id}) as UnityEngine.GameObject;
System.Func<bool> sameAvatar = () => avatar != null && avatar.scene.IsValid() && avatar.scene.isLoaded &&
    avatar.GetComponent<VRC.SDK3.Avatars.Components.VRCAvatarDescriptor>() != null &&
    UnityEditor.GlobalObjectId.GetGlobalObjectIdSlow(avatar).ToString() == "{identity}";
if (!ready()) return "BUSY";
if (!platformMatches()) return "PLATFORM_CHANGED";
if (!sameAvatar()) return "AVATAR_CHANGED";
System.Action<string> write = state => {{
    if (UnityEditor.SessionState.GetString(key, "").StartsWith(prefix, System.StringComparison.Ordinal))
        UnityEditor.SessionState.SetString(key, prefix + state);
}};
UnityEditor.SessionState.SetString(key, prefix + "RUNNING");
UnityEditor.AssemblyReloadEvents.AssemblyReloadCallback reloading = () => write("EDITOR_CHANGED");
UnityEditor.AssemblyReloadEvents.beforeAssemblyReload += reloading;
System.Func<System.Threading.Tasks.Task> buildLocally = async () => {{
    try {{
        if (!UnityEditor.EditorWindow.HasOpenInstances<VRCSdkControlPanel>())
            UnityEditor.EditorWindow.GetWindow<VRCSdkControlPanel>(false, "VRChat SDK");
        VRC.SDK3A.Editor.IVRCSdkAvatarBuilderApi builder;
        if (!VRCSdkControlPanel.TryGetBuilder<VRC.SDK3A.Editor.IVRCSdkAvatarBuilderApi>(out builder)) {{
            write("SDK_UNAVAILABLE"); return;
        }}
        if (!ready() || builder.BuildState == VRC.SDKBase.Editor.SdkBuildState.Building ||
            builder.UploadState == VRC.SDKBase.Editor.SdkUploadState.Uploading) {{ write("BUSY"); return; }}
        if (!platformMatches()) {{ write("PLATFORM_CHANGED"); return; }}
        if (!sameAvatar()) {{ write("AVATAR_CHANGED"); return; }}
        var project = System.IO.Directory.GetParent(UnityEngine.Application.dataPath).FullName;
        var report = System.IO.Path.Combine(project, "Library", "LastBuild.buildreport");
        var previousReport = System.IO.File.GetLastWriteTimeUtc(report);
        var bundle = await builder.Build(avatar);
        if (string.IsNullOrEmpty(bundle) || !System.IO.File.Exists(bundle)) {{ write("NO_BUNDLE"); return; }}
        var downloadBytes = new System.IO.FileInfo(bundle).Length;
        var currentReport = System.IO.File.GetLastWriteTimeUtc(report);
        var sdkReportAsset = System.IO.Path.Combine(UnityEngine.Application.dataPath, "Build AssetBundles.buildreport");
        int uncompressedBytes = 0;
        if (System.IO.File.Exists(report) && currentReport != previousReport &&
            !System.IO.File.Exists(sdkReportAsset) && !System.IO.Directory.Exists(sdkReportAsset) &&
            !System.IO.File.Exists(sdkReportAsset + ".meta")) {{
            try {{
                VRC.SDKBase.Editor.Validation.ValidationEditorHelpers.CheckIfUncompressedAssetBundleFileTooLarge(
                    VRC.ContentType.Avatar, out uncompressedBytes, {mobile_bool});
            }} catch (System.Exception) {{ uncompressedBytes = 0; }}
        }}
        write("DONE|" + downloadBytes + "|" + System.Math.Max(0, uncompressedBytes));
    }} catch (System.Exception error) {{
        var message = error.GetBaseException().Message ?? "";
        if (message.Length > 1200) message = message.Substring(0, 1200);
        write("ERROR|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(message)));
    }} finally {{ UnityEditor.AssemblyReloadEvents.beforeAssemblyReload -= reloading; }}
}};
var buildTask = buildLocally();
UnityEditor.EditorApplication.QueuePlayerLoopUpdate();
return "RUNNING";"###
    )
}

pub fn build_poll_csharp(project_guard: &str, session: &str, build_id: &str) -> String {
    let guard = build_guard_csharp(project_guard, session, build_id);
    format!(
        "{guard}\nreturn current.StartsWith(prefix, System.StringComparison.Ordinal) ? current.Substring(prefix.Length) : \"MISSING\";"
    )
}
