import { setTimeout as delay } from "node:timers/promises";
import type { AvatarLocalBuild } from "../../../../packages/core/src/avatar-health";
import type { AvatarProbe } from "./avatar-health";
import { redactUrlCredentials, unityProjectGuard, type UnityMcp } from "./unity";

const sessionKey = "AssetVault.AvatarBuild.EditorSession";
const buildKey = "AssetVault.AvatarBuild.Current";

function buildGuard(probe: AvatarProbe, id: string): string {
  return [
    ...unityProjectGuard(probe.projectPath),
    `if (UnityEditor.SessionState.GetString("${sessionKey}", "") != "${probe.buildTarget!.session}") return "EDITOR_CHANGED";`,
    `const string key = "${buildKey}";`,
    `const string prefix = "${id}|";`,
    'var current = UnityEditor.SessionState.GetString(key, "");',
  ].join("\n");
}

function startCode(probe: AvatarProbe, id: string): string {
  return buildGuard(probe, id) + "\n" + String.raw`
if (current.StartsWith(prefix, System.StringComparison.Ordinal)) return current.Substring(prefix.Length);
if (current.EndsWith("|RUNNING", System.StringComparison.Ordinal)) return "BUSY";
System.Func<bool> ready = () => !UnityEditor.EditorApplication.isCompiling &&
    !UnityEditor.EditorApplication.isUpdating && !UnityEditor.EditorApplication.isPlayingOrWillChangePlaymode &&
    !UnityEditor.BuildPipeline.isBuildingPlayer;
System.Func<bool> platformMatches = () => {
    var target = UnityEditor.EditorUserBuildSettings.activeBuildTarget;
    return ${probe.report.platform === "mobile" ? "target == UnityEditor.BuildTarget.Android" :
      "target == UnityEditor.BuildTarget.StandaloneWindows64 || target == UnityEditor.BuildTarget.StandaloneWindows"};
};
var avatar = UnityEditor.EditorUtility.InstanceIDToObject(${probe.rootId}) as UnityEngine.GameObject;
System.Func<bool> sameAvatar = () => avatar != null && avatar.scene.IsValid() && avatar.scene.isLoaded &&
    avatar.GetComponent<VRC.SDK3.Avatars.Components.VRCAvatarDescriptor>() != null &&
    UnityEditor.GlobalObjectId.GetGlobalObjectIdSlow(avatar).ToString() == "${probe.buildTarget!.identity}";
if (!ready()) return "BUSY";
if (!platformMatches()) return "PLATFORM_CHANGED";
if (!sameAvatar()) return "AVATAR_CHANGED";
System.Action<string> write = state => {
    if (UnityEditor.SessionState.GetString(key, "").StartsWith(prefix, System.StringComparison.Ordinal))
        UnityEditor.SessionState.SetString(key, prefix + state);
};
UnityEditor.SessionState.SetString(key, prefix + "RUNNING");
UnityEditor.AssemblyReloadEvents.AssemblyReloadCallback reloading = () => write("EDITOR_CHANGED");
UnityEditor.AssemblyReloadEvents.beforeAssemblyReload += reloading;
System.Func<System.Threading.Tasks.Task> buildLocally = async () => {
    try {
        if (!UnityEditor.EditorWindow.HasOpenInstances<VRCSdkControlPanel>())
            UnityEditor.EditorWindow.GetWindow<VRCSdkControlPanel>(false, "VRChat SDK");
        VRC.SDK3A.Editor.IVRCSdkAvatarBuilderApi builder;
        if (!VRCSdkControlPanel.TryGetBuilder<VRC.SDK3A.Editor.IVRCSdkAvatarBuilderApi>(out builder)) {
            write("SDK_UNAVAILABLE"); return;
        }
        if (!ready() || builder.BuildState == VRC.SDKBase.Editor.SdkBuildState.Building ||
            builder.UploadState == VRC.SDKBase.Editor.SdkUploadState.Uploading) { write("BUSY"); return; }
        if (!platformMatches()) { write("PLATFORM_CHANGED"); return; }
        if (!sameAvatar()) { write("AVATAR_CHANGED"); return; }
        var project = System.IO.Directory.GetParent(UnityEngine.Application.dataPath).FullName;
        var report = System.IO.Path.Combine(project, "Library", "LastBuild.buildreport");
        var previousReport = System.IO.File.GetLastWriteTimeUtc(report);
        var bundle = await builder.Build(avatar);
        if (string.IsNullOrEmpty(bundle) || !System.IO.File.Exists(bundle)) { write("NO_BUNDLE"); return; }
        var downloadBytes = new System.IO.FileInfo(bundle).Length;
        var currentReport = System.IO.File.GetLastWriteTimeUtc(report);
        var sdkReportAsset = System.IO.Path.Combine(UnityEngine.Application.dataPath, "Build AssetBundles.buildreport");
        int uncompressedBytes = 0;
        // The SDK reads the last BuildReport through this temporary Assets path.
        // Require a new report and avoid invoking the helper over a pre-existing asset.
        if (System.IO.File.Exists(report) && currentReport != previousReport &&
            !System.IO.File.Exists(sdkReportAsset) && !System.IO.Directory.Exists(sdkReportAsset) &&
            !System.IO.File.Exists(sdkReportAsset + ".meta")) {
            try {
                VRC.SDKBase.Editor.Validation.ValidationEditorHelpers.CheckIfUncompressedAssetBundleFileTooLarge(
                    VRC.ContentType.Avatar, out uncompressedBytes, ${probe.report.platform === "mobile" ? "true" : "false"});
            } catch (System.Exception) { uncompressedBytes = 0; }
        }
        write("DONE|" + downloadBytes + "|" + System.Math.Max(0, uncompressedBytes));
    } catch (System.Exception error) {
        var message = error.GetBaseException().Message ?? "";
        if (message.Length > 1200) message = message.Substring(0, 1200);
        write("ERROR|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(message)));
    } finally { UnityEditor.AssemblyReloadEvents.beforeAssemblyReload -= reloading; }
};
var buildTask = buildLocally();
UnityEditor.EditorApplication.QueuePlayerLoopUpdate();
return "RUNNING";`;
}

function parseState(raw: string): AvatarLocalBuild | undefined {
  const [state, download, uncompressed, extra] = raw.trim().split("|");
  switch (state) {
    case "RUNNING": return { status: "running" };
    case "DONE": {
      const downloadBytes = Number(download);
      const uncompressedBytes = Number(uncompressed);
      if (extra !== undefined || !download || !uncompressed || !Number.isSafeInteger(downloadBytes) || downloadBytes <= 0 ||
          !Number.isSafeInteger(uncompressedBytes) || uncompressedBytes < 0) break;
      return { status: "succeeded", downloadBytes, builtAt: new Date().toISOString(),
        ...(uncompressedBytes > 0 ? { uncompressedBytes } : {}) };
    }
    case "ERROR": {
      const message = redactUrlCredentials(Buffer.from((download ?? "").slice(0, 6500), "base64").toString("utf8")).trim();
      return { status: "failed", message: message ? "SDK 构建失败：" + message : "SDK 构建失败，请查看 Unity 的 Validations 和 Console。" };
    }
    case "PROJECT_MISMATCH":
    case "EDITOR_CHANGED": return { status: "failed", message: "Unity 工程已切换或编辑器重新加载，请重新检查 Avatar。" };
    case "AVATAR_CHANGED": return { status: "failed", message: "场景中的 Avatar 已变更，请重新检查后再构建。" };
    case "PLATFORM_CHANGED": return { status: "failed", message: "Unity 构建目标已切换，请切回所选平台后重新检查。" };
    case "SDK_UNAVAILABLE": return { status: "failed", message: "无法连接 VRChat SDK Builder，请在 Unity 打开 VRChat SDK → Show Control Panel。" };
    case "BUSY": return { status: "failed", message: "Unity 或 SDK 正忙，请等当前操作结束后重试。" };
    case "NO_BUNDLE": return { status: "failed", message: "SDK 未生成 Avatar 包，请查看 Unity Console。" };
  }
}

export async function measureAvatarBuild(unity: Pick<UnityMcp, "csharp">, probe: AvatarProbe, id: string, signal: AbortSignal): Promise<AvatarLocalBuild> {
  const launched = await unity.csharp(startCode(probe, id)).then(parseState, () => undefined);
  if (launched && launched.status !== "running") return launched;
  const ask = buildGuard(probe, id) + '\nreturn current.StartsWith(prefix, System.StringComparison.Ordinal) ? current.Substring(prefix.Length) : "MISSING";';
  const started = Date.now();
  // A busy editor may time out while Unity finishes a synchronous build step.
  while (!signal.aborted && Date.now() - started < 15 * 60_000) {
    await delay(1500, undefined, { ref: false, signal });
    const raw = await unity.csharp(ask).catch(() => "");
    if (raw.trim() === "MISSING" && Date.now() - started > 15_000) {
      return { status: "failed", message: "Unity 未能启动 SDK 本地构建，请确认编辑器连接，并检查 Unity Console。" };
    }
    const state = parseState(raw);
    if (state && state.status !== "running") return state;
  }
  return { status: "failed", message: "等待 SDK 构建结果超时，请在 Unity 确认当前构建是否仍在运行。" };
}
