# Unity MCP 一键安装设计（已批准）

状态：APPROVED（m04094，2026-11-05）。仅设计；实施按计划另行执行。
日期：2026-11-05
任务：task-54
关联：m03920（Unity 侧桥接已批准）、m04007（一键安装概念已批准）、m04094（本规格批准）、task-45 发现、task-52 安装选项。

## 1. 范围

本设计只做一件事：在用户选定的 Unity 工程中，通过修改该工程 `Packages/manifest.json` 的一个依赖，安装官方 Unity 侧 MCP 桥接；流程包含预览、显式确认、备份、应用、分步状态检测和回滚。

不做：新增 AssetVault MCP 服务端；导入素材；BOOTH/手工包/移动归档；Unity Hub 管理；安装 Python/uv；AssetVault 侧下载 zip 或管理包缓存；强杀 Unity；调用 `AssetDatabase.ImportPackage`；编辑或恢复 `Packages/packages-lock.json`；新增 SQLite schema 或依赖；通用安装器/守护进程。

说明：AssetVault 不下载包，也不管理缓存；后续 Unity UPM 会按固定来源联网解析并拉取包。因此不能宣称整个流程离线。

## 2. 硬性不变量

- 只修改选定工程的 `Packages/manifest.json` 依赖。
- 不静默覆盖；不默认工程；不自动选中当前 Editor。
- 应用时重新校验服务端保存的预览；不信任客户端传来的工程路径。
- 配置写入成功 ≠ UPM 已解析 ≠ 已编译 ≠ bridge 已连接 ≠ 工具兼容。
- 不盲目恢复 `packages-lock.json`；不删除外部内容。
- 仅回环；日志脱敏；不把用户输入拼进 shell。

## 3. 现有事实与复用

- `apps/server/src/services/unity.ts:19` endpoints `127.0.0.1:8080/mcp`, `14523/mcp`; `UnityMcp` 220-301; `csharp` 292-299 calls `execute_code` with `{action:"execute", code, safety_checks:true}`; `unityEditorInfo` 304-317; `stageUnityPackage` 431-451; `importPackagesIntoUnity` 453-474.
- `apps/server/src/http/routes.ts:1242-1255` unity status; 1261-1276 packages; 1289-1295 deprecated import 409; 1680-1739 settings GET/PUT; 1926-1978 import plans.
- `apps/server/src/server.ts:31-70` `StartOptions`/`dataDir`/`logsDir`.
- `apps/server/src/db/repo.ts:1119-1133` projects/ensureProject/setProjectUnityVersion.
- `apps/web/src/components/SettingsPanel.tsx:243-261` Unity MCP URL/allowRemote UI.
- `apps/web/src/components/AvatarWorkbench.tsx:525/989/991` projectPath input; 583-610 probeUnity.
- `apps/web/src/api.ts:520-555` unity status/packages; 1062 updateSettings.
- `apps/desktop/main.mjs:68-90` no preload; shell.openPath only data/download dirs; no IPC.
- `apps/server/src/services/structure.ts:639-733` createImportPlan; 1148-1300 executeImportPlan; 1173-1177 project match; 1199 stageUnitPackage; 1211 importPackagesIntoUnity; 838-877 scanProjectGuids/verifyCoverage.
- `docs/api.md:143-157` Unity MCP client/import/staging.
- `docs/verification/V0.7.1-SECURITY-REVIEW.md:15,35` MCP no auth/execute_code arbitrary C#.
- `docs/verification/V0.7.0-UNITY-AUDIT.md:5` mcp-for-unity offline; `docs/avatar-workbench.md:207` real import not E2E verified.
- `packages/core/src/pathnorm.ts` `normalizePath`.

## 4. 用户流程

1. 设置 → Unity MCP → 一键安装。
2. 输入或选择目标工程路径；输入框初始为空，不从当前 Editor 自动填充。
3. 预览：服务端校验工程、读取 manifest、计算 diff、前置条件和备份计划。
4. 确认：绑定 previewId、projectPathNorm、packageId、manifestHash（beforeHash）、previewHash、TTL；替换现有版本需显式勾选。
5. 应用：服务端重新校验、加本进程工程锁、备份、只写目标依赖、复核 diff。
6. 检测：分步清单；打开 Unity 完成 UPM 解析/编译后，再做 bridge 和工具检查。
7. 回滚：仅当当前 manifest 哈希等于本次 afterHash 时恢复备份；不恢复 lock 文件。

## 5. 工程校验

- `projectPath` 必须是绝对路径；`realpathSync`；必须是目录。
- `Packages/manifest.json` 必须是普通文件，不是符号链接；`ProjectSettings/ProjectVersion.txt` 必须是普通文件。
- `manifestReal` 必须在 `projectReal` 内；拒绝 `Packages` 或 `ProjectSettings` 为符号链接。
- Windows 用 `normalizePath` 做大小写不敏感比较；POSIX 保留大小写做 realpath 校验。
- 解析 `m_EditorVersion`；要求 >=2021.3；否则 `UNITY_INSTALL_VERSION_UNSUPPORTED`。
- 若 Editor 已打开且工程不同：警告 `editor_mismatch`；允许安装；检测报 `project_mismatch`；绝不自动切换。

## 6. 包常量

- `UNITY_MCP_PACKAGE_ID = "com.coplaydev.unity-mcp"`.
- `UNITY_MCP_PACKAGE_VERSION = "10.0.0"`.
- `UNITY_MCP_PACKAGE_URL = "https://github.com/CoplayDev/unity-mcp.git?path=/MCPForUnity#v10.0.0"`.
- v10.0.0 是 README 记录的固定候选；不声明版本排名；不自动选其它 tag；升级是单独评审变更。
- `packages-lock.json` 由 Unity 管理；只备份作证据，不编辑、不恢复。
- 兼容性仍是 UNKNOWN，放到实施/验收门，不假称已验证。

## 7. 预览契约

`POST /api/unity/install/preview` body `{projectPath}`.

返回 `previewId`, `expiresAt`, `project`, `package`, `diff`, `backup`, `prerequisites`, `warnings`, `previewHash`.

`change` 为以下之一：

- `add`：无条目；应用时添加。
- `replace`：同包不同 URL/版本；应用需 `confirmReplace: true`。
- `none`：同包同 URL/版本；应用返回 `already_installed`，不写文件。
- `conflict`：同包在不同 key/本地路径，或 `dependencies` 不是对象；不应用。

`previewHash` 覆盖 project、package、diff、backup、prerequisites、warnings；TTL 10 分钟；确认绑定 `previewId`、`projectPathNorm`、`packageId`、`manifestHash`（beforeHash）、`previewHash`、`expiresAt`。

前置条件：Unity 版本、`uv --version`、`git --version`、工程可写、Editor 匹配；缺失给可操作提示，不自动安装 Python/uv。

diff 只能包含目标依赖；否则 `UNITY_INSTALL_MANIFEST_UNSAFE`。

## 8. 应用契约

`POST /api/unity/install/apply` body `{previewId, confirm:true, confirmReplace?}`.

不接收客户端 `projectPath` 或 `package`；这些来自服务端保存的预览；`confirm` 和 `confirmReplace` 仍是显式字段。

- 加载服务端预览；检查 TTL 和 `previewHash`；重读 manifest 并比较 `beforeHash`；过期/不一致 → 409。
- 获取本进程 per-project 锁；第二次应用 → 409 `UNITY_INSTALL_LOCKED`。
- 创建 operation ID；写 journal `applying`；备份 manifest/lock/ProjectVersion 原始字节和哈希；校验备份。
- 构建新 manifest：克隆，设置 `dependencies[packageId] = targetUrl`；保留其它键/值；保留缩进和 BOM；临时文件 + rename。
- 重读；计算 `afterHash`；除目标键外深度比较；不安全则按第 10 节门恢复并失败。
- journal `config_applied`；返回 operation ID、哈希、备份目录、警告。
- 写失败：不无条件恢复；仅当当前哈希等于本次 `afterHash` 时恢复；否则保留备份并报冲突；绝不覆盖外部改动。
- 不写 `packages-lock.json`；不调用 Unity；不导入素材。

## 8.1 日志与备份布局

无 SQLite schema/新依赖；文件在 `dataDir/unity-install/`。

- `operations/<operationId>.json`：状态、project path/norm、package、before/after hash、backup dir、steps、error、时间。
- `previews/<previewId>.json`：服务端预览、TTL、previewHash。
- `backups/<operationId>/manifest.json`：原始字节。
- `backups/<operationId>/packages-lock.json`：原始字节，仅证据。
- `backups/<operationId>/ProjectVersion.txt`：原始字节。
- `backups/<operationId>/meta.json`：大小、sha256、创建时间。

所有写入同目录临时文件 + rename；哈希按实际写入字节计算。

写前 journal 失败：在修改 manifest 前中止。写后 journal 失败：保留备份，报告 `interrupted`，按实际哈希判定恢复；不能假称 manifest 未改。

## 9. 状态检测与显式探测

`GET /api/unity/install/status?projectPath=...` 只读文件和上次探测结果；不隐式执行 C#。

`POST /api/unity/install/probe` body `{previewId}` 或 `{operationId}`；工程来自已校验的 preview/op，不接客户端路径。

- probe 先只读调用 `unityEditorInfo` 取得 Editor 工程路径，再与目标工程匹配；不匹配 → `project_mismatch`，不宣称编译状态。
- `config`：manifest 是否含目标依赖；`applied`/`not_applied`/`conflict`。
- `upm`：读 `Packages/packages-lock.json`；`resolved`/`pending`/`unknown`。
- `compile`：只有实际取得编译状态才给 `ok`/`errors`；否则 `unknown`；`unityEditorInfo` 成功本身不等于 compile ok。
- `bridge`：`/api/unity/status` ok 且工程匹配；`connected`/`editor_not_open`/`project_mismatch`/`unknown`。
- `tool`：`UnityMcp.listTools()` 含 `execute_code` 的 `action`/`code`/`safety_checks`；`compatible`/`incompatible`/`unknown`。
- `server`：`UnityMcp.connect()`；`connected`/`unreachable`/`unknown`。

安装流程零 `execute_code`；只有显式 probe 允许只读 `execute_code`；绝不 `ImportPackage`；失败不自动重试素材导入。

## 10. 回滚、取消、恢复

`POST /api/unity/install/operations/:id/rollback` body `{confirm:true}`.

- 仅当当前 manifest 哈希等于 `afterHash`；否则 409 `UNITY_INSTALL_ROLLBACK_CONFLICT` 并显示 diff。
- 从备份恢复 manifest 字节；校验 `beforeHash`；journal `rolled_back`。
- 不恢复 `packages-lock.json`；不删除外部内容；不强杀 Unity。
- 取消只允许在 `applying` 之前；写入后 → 409，走回滚。
- 启动恢复扫描 `applying`/`rolling_back`；比较哈希；标记 `interrupted`/`config_applied`/`conflict`；绝不自动回滚。

## 11. 并发与哈希复核

- 本进程 `Map<projectPathNorm, Promise>` 锁；`finally` 释放；只保证本进程串行，不是跨进程锁。
- 预览 `beforeHash`；应用重读复核；回滚 `afterHash`；这是哈希复核，不是原子 CAS。
- 最后一次哈希检查与 rename 之间不是原子操作；外部 Unity/编辑器仍可能写入，存在 TOCTOU；不宣称跨进程安全。
- Windows alias/case：`realpathSync` + `normalizePath`；拒绝 manifest 在工程外；拒绝符号链接 manifest/Packages/ProjectSettings。
- 安装提示用户先保存并暂时关闭目标工程，不要并发改 manifest；不强杀 Unity。
- 检测到改动就停止，要求人工恢复；未消除的竞态作为实际验收限制；不扩成锁框架。

## 12. API 与错误

不新增 `AppErrorCode` 外层 enum；复用现有 `INVALID_INPUT`/`NOT_FOUND`/`CONFLICT`/`UPSTREAM_ERROR` 等；不改旧 union/响应。

具体安装错误放 `details.code = UNITY_INSTALL_*`。

`details.code` 列表：`UNITY_INSTALL_PROJECT_INVALID`, `..._NOT_FOUND`, `..._MANIFEST_MISSING`, `..._MANIFEST_SYMLINK`, `..._VERSION_UNSUPPORTED`, `..._PREREQ_MISSING`, `..._PROJECT_NOT_WRITABLE`, `..._PREVIEW_EXPIRED`, `..._PREVIEW_STALE`, `..._REPLACE_NOT_CONFIRMED`, `..._CONFLICT`, `..._LOCKED`, `..._WRITE_FAILED`, `..._WRITE_UNSAFE`, `..._ROLLBACK_CONFLICT`, `..._BACKUP_FAILED`, `..._JOURNAL_FAILED`, `..._TOOL_INCOMPATIBLE`, `..._EDITOR_MISMATCH`.

HTTP：400 `INVALID_INPUT`；404 `NOT_FOUND`；409 `CONFLICT`；422 用现有 `INVALID_INPUT`/`CONFLICT` 之一并保留 `details.code`；500 走现有错误路径。不新增外层码，现有错误码/响应不变。

## 13. Web UI

SettingsPanel Unity MCP 区：工程路径输入（不自动填充）、预览、diff、前置条件、警告、确认安装、替换勾选、操作状态清单、检测连接、回滚。

不新增页面/路由；不做 desktop IPC；文本框 + 服务端校验是最小可靠默认；原生目录选择器留作后续。

显示当前 Editor 提示但不自动填充；错误显示 code + 可操作说明；日志不出现 manifest 内容/token。

## 14. 安全

- 仅回环；安装 API 本地；Unity MCP endpoint 不变。
- 日志脱敏：`sanitizeMcpUrl`/`redactUrlCredentials`；日志用工程名 + 哈希前缀；不记录 manifest 内容。
- 不拼 shell：用 `fs` API；`uv`/`git` 用 `execFile` 固定参数；用户输入不进命令。
- 不自动安装 Python/uv；AssetVault 不下载 zip、不管理包缓存；Unity UPM 可能按固定来源联网拉包；不宣称全流程离线。
- 不强杀 Unity；不调用 `AssetDatabase.ImportPackage`；不自动导入素材。

## 15. 验证

正例：add；同版本 none；不同版本 confirmReplace；回滚；状态清单。

反例：无效/缺失/符号链接 manifest；版本 <2021.3；缺 uv/git；预览过期；并发应用；写权限拒绝；无关 diff；回滚冲突；工具不兼容。

哈希冻结：spec/source/report 前后 SHA；真机 UPM/compile/bridge/tool 在验收前是 UNKNOWN。

验收门：单测；合成 TEMP Unity 工程；真机手动；安全评审；用户批准。

## 16. 实施与验收门

- Gate 1：单测 path/manifest/preview/apply/rollback/CAS/journal。
- Gate 2：合成 fixture 集成；不碰真实 Unity。
- Gate 3：用户选定工程真机验收；未跑前标 UNKNOWN。
- Gate 4：安全评审 loopback/redaction/no shell/no auto-install。
- Gate 5：用户批准 spec 后才进入计划/实现。

## 17. 内联自查

- 占位符：无；常量已定义。
- 矛盾：`packages-lock` 备份 vs 不恢复已解释；安装 vs 探测 `execute_code` 已分开。
- 范围：无 BOOTH/手工包/移动归档；无新服务端；无安装器守护进程；无 Unity Hub 管理。
- 歧义：选定工程 vs 当前 Editor 已明确；不自动选。
- 本轮修正：去掉版本排名声明；错误码改为 `details.code`；并发改为仅本进程 + TOCTOU；恢复统一 `afterHash` 门；apply body 明确；status GET 不隐式执行 C#，新增显式 probe；AssetVault 不下载包但 UPM 可能联网。
- 无剩余占位符/矛盾。

## 17.1 参考

- Official project: https://github.com/CoplayDev/unity-mcp
- UPM install URL: https://github.com/CoplayDev/unity-mcp.git?path=/MCPForUnity#v10.0.0
- execute_code docs: https://coplaydev.github.io/unity-mcp/reference/tools/scripting_ext/execute_code
- AssetDatabase.ImportPackage: https://docs.unity3d.com/ScriptReference/AssetDatabase.ImportPackage.html
- OpenUPM package: https://openupm.com/packages/com.coplaydev.unity-mcp/

## 18. 状态

APPROVED（m04094，2026-11-05）；仅设计；实施按计划另行执行。

WRITE_FROZEN
