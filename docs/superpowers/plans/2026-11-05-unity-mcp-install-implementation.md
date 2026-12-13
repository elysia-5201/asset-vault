# Unity MCP 一键安装实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (- [ ]) syntax for tracking.

**Goal:** 在用户选定的 Unity 工程中，通过预览、显式确认、备份、只改 Packages/manifest.json 目标依赖、分步检测和回滚，完成官方 Unity 侧 MCP 桥接的一键安装。

**Architecture:** 拆成三个服务文件：unity-install-core.ts 只做纯 path/manifest/prereq；unity-install.ts 只做 preview/operation/journal/backup/apply/rollback/recovery；unity-install-probe.ts 只做只读 MCP probe/status。HTTP 路由模块只做参数解析与错误映射；Web 侧新增 typed client、纯 handler/view helper 和 SettingsPanel 接线。持久化都在 dataDir/unity-install/ 下，不新增 SQLite schema 或依赖。

**Tech Stack:** TypeScript, Fastify, React, node:test, tsx, better-sqlite3, Vite, Chrome DevTools MCP（仅 T5 验收）。

**Spec:** docs/superpowers/specs/2026-11-05-unity-mcp-install-design.md
- 批准来源：m04094，2026-11-05。
- 批准时 SHA-256：944a17ee2526e09f3e5b67710eec249f18f73ad20a39c68e1691c06c02323959。
- 仅 metadata 更新后 SHA-256：1f154abbf66ffbdca2581b601a184cc58e1f79e8c48ec5969f34d8509e63a51c。
- 正文技术不变；本计划引用 metadata 更新后的 spec。

**Plan status:** DRAFT pending user review. 本计划不构成产品实现、安装、真实 Unity 工程读写或 Git 授权。

## Global Constraints

- Unity >= 2021.3；固定包 com.coplaydev.unity-mcp / 10.0.0 / https://github.com/CoplayDev/unity-mcp.git?path=/MCPForUnity#v10.0.0；不声明版本排名，兼容 UNKNOWN 放验收门。
- 仅回环；不改现有 Unity MCP endpoint；不新增服务端；不自动安装 Python/uv；AssetVault 不下载 zip/不管理缓存，UPM 可能联网。
- 只改 Packages/manifest.json 目标依赖；其它键/文件/包保持；packages-lock.json 只备份，不编辑/不恢复。
- 工程校验覆盖 symlink/ancestor/case/project；拒绝 manifest 在工程外；拒绝符号链接 manifest/Packages/ProjectSettings；不默认工程/不自动选 Editor/不强杀 Unity。
- 同版本幂等；不同版本显式 confirmReplace；本地路径/其它 key 冲突不静默覆盖。
- 预览 TTL 10 分钟；绑定 previewId/projectPathNorm/packageId/manifestHash(beforeHash)/previewHash/expiresAt；apply body 不接客户端 projectPath/package。
- 本进程 per-project 锁只保证本进程串行；hash 检查与 rename 非原子 CAS；存在 TOCTOU；提示用户保存并暂时关闭工程。
- 操作 ID + 真实字节备份 + journal；写前 journal 失败在改 manifest 前中止；写后 journal 失败保留 backup/报告 interrupted/按实际 hash 判定。
- 所有恢复统一 current hash == afterHash 门；backup 自身 hash 必须校验；不盲恢复 lock，不删除外部内容。
- 取消/崩溃/重启恢复要有具体状态与接口；用最小 POST /api/unity/install/previews/:previewId/cancel 失效预览，不新增框架。
- status GET 只读磁盘/上次探测；POST probe 先只读取 Editor 路径再匹配；compile 只有实际状态才 ok/errors，否则 unknown；execute_code 只允许显式 probe；绝不 ImportPackage。
- 不新增 AppErrorCode 外层 enum；复用 INVALID_INPUT/NOT_FOUND/CONFLICT/UPSTREAM_ERROR；具体错误放 details.code = UNITY_INSTALL_*；422 固定用 INVALID_INPUT。
- 本计划阶段不运行 tests/build/服务/Git 写；未来 src 修改前完整备份；最终 input manifest = git tracked ∪ 合法 untracked（排除私有诊断/DB/log/cache/dist/凭据），前后 SHA 稳定。
- 最终冻结只跑一次 npx tsc --noEmit、node scripts/test.mjs、npm run build:web；记录 exit code；跳过逐条不算 pass；>60s 后台 log/jobid，同 child turn <=60000ms 收齐；所有 bash workdir=/root/Code/asset-vault。
- Handoff 用 diff -U10 生成完整 diff.patch；U10.json 只是索引，不能替代 diff/newfile；最终冻结 manifest 必须在全部写完后重算，不能拿旧 hash 证明新版本。
- T5 真实 Chrome 主流程只连 TMP fixture（显式 dataDir/logsDir、127.0.0.1、非 7317）；不碰真实 Unity/上游 UPM/生产 data/logs；真实 Unity/UPM/compile/bridge/tool 仍 UNKNOWN。

## Review Focus

1. 写前/写后 journal 失败：T2 journal.test.ts 用独立合成项目/全新 preview；写前失败 manifest 原字节；写后故障用真实 fs 注入 rename 成功 flag，下一 journal 写才抛；断言 flag/callcount>0、manifest=本次预计 afterDigest、backup 原字节+hash、error 有 op/backup/afterHash；recovery 三分支。
2. 外部改写/预览过期/锁/取消/坏 backup：T2 apply.test.ts 覆盖 stale、TTL、第二 apply 409、cancel 后 apply 失败、坏 backup 禁止恢复、外改禁止回滚、lock 缺失仍可备份（记录不存在，不伪文件）。
3. Windows 空格 + 大小写别名 + symlink ancestor + ProjectVersion：T1 project.test.ts 用真实自有 TMP 工程，正例/非法版本对照。
4. 已装不同包源/同版本/替换：T1 manifest.test.ts + T2 apply.test.ts 覆盖同版本零写、replace 未确认 409、确认后只改目标键、local path/其它 key conflict。
5. bridge 连错工程/compile unknown：T3 probe.test.ts 覆盖 status GET spy 0 Unity/C# 调用、probe 错工程 0 后续 compile 调用、compile 只有实际状态才 ok/errors。

## Handoff Protocol (no Git)

每个任务开始前：
- 建 planning/unity-install/tasks/T<N>/before/ 和 after/。
- 把本任务 write scope 内每个现有文件复制到 before/，保持相对路径；新文件在 before/ 写同名 .absent 标记。
- 对 before/ 内文件跑 sha256sum，写 before/sha256-before.txt；记录 git rev-parse HEAD 和 git status --porcelain 到 before/。
- 记录本任务依赖的 producer 接口 SHA。

每个任务 GREEN 后：
- 把 write scope 内文件复制到 after/；跑 sha256sum 写 after/sha256-after.txt。
- 跑 diff -U10 生成 after/diff.patch；写 after/newfile.txt。
- 写 after/U10.json（索引，不替代 diff/newfile）：
    {
      "task": "T1",
      "writeScope": ["..."],
      "before": {"manifest": "before/sha256-before.txt", "sha256": "..."},
      "after": {"manifest": "after/sha256-after.txt", "sha256": "..."},
      "newFiles": ["..."],
      "red": {"command": "...", "exit": 1, "expected": "..."},
      "green": {"command": "...", "exit": 0, "tests": "..."},
      "diff": "after/diff.patch",
      "report": "report.md"
    }
- 写 report.md（<=80 行）：精确命令、exit code、测试数、changedPaths、未解决项、UNKNOWN 门。
- 不 commit/push；不建 worktree/branch/stash；U10.json 替代模板早 commit。

最终冻结（T5）：
- 全部写完后重算 input manifest（tracked ∪ 合法 untracked）和 source manifest；记录 before/after 同一快照。
- 重算 plan/report/hash/after 副本/manifest；旧 hash 只作历史证据，不声称证明新版本。
- 唯一 validator 跑一轮 tsc/fulltest/build；fresh 整版 review 只读并行，不重复大测。

## Dependency / Parallel Table

| Task | Depends | Exclusive write scope | Start | Contract review |
|---|---|---|---|---|
| T1 | none | unity-install-core.ts + 3 tests | now | T1 frozen 后 T2/T4 可读 |
| T2 | T1 frozen | unity-install.ts + server.ts + 4 tests | after T1 | T2 frozen 后 T3 可读 |
| T4 | T1 frozen + pinned HTTP contract | web types/api/view/SettingsPanel + 2 tests | after T1，与 T2 并行 | fresh contract review 等 T3 frozen |
| T3 | T2 frozen | unity-install-probe.ts + routes/unity-install.ts + routes.ts + unity.ts + 2 tests | after T2 | T3 frozen 后 T4 review |
| T5 | all frozen | docs/api.md + freeze test + e2e fixture launcher/test + acceptance | after all | unique validator + fresh read-only review |

- 真实并行窗口：T2 与 T4 在 T1 冻结后同时写，写域不重叠；T3 在 T2 后写；T4 的 fresh 契约 review 等 T3 frozen。
- 写期不做 global tsc/full suite/build；每任务只跑自己的 targeted tests。

## Spec Coverage Map

| Spec 节 | 任务 |
|---|---|
| §1-§4 范围/不变量/事实/流程 | T1/T2/T3/T4 |
| §5-§6 工程校验/包常量 | T1 |
| §7-§8.1 预览/应用/日志备份 | T2 |
| §9 状态检测与 probe | T3 |
| §10-§11 回滚/并发 | T2 |
| §12 API 与错误 | T3 |
| §13 Web UI | T4 |
| §14 安全 | T1/T2/T3/T4 |
| §15-§17 验证/门/自查 | T5 |

## File Map

- T1 Create: apps/server/src/services/unity-install-core.ts; test/unity-install/{project,manifest,prereq}.test.ts
- T2 Create: apps/server/src/services/unity-install.ts; Modify: apps/server/src/server.ts; test/unity-install/{preview,apply,journal,faults}.test.ts
- T3 Create: apps/server/src/services/unity-install-probe.ts; apps/server/src/http/routes/unity-install.ts; Modify: apps/server/src/http/routes.ts; apps/server/src/services/unity.ts; test/unity-install/probe.test.ts; test/http/unity-install-routes.test.ts
- T4 Modify: apps/web/src/types.ts; apps/web/src/api.ts; apps/web/src/components/SettingsPanel.tsx; Create: apps/web/src/unity-install-view.ts; test/web/{unity-install-view,unity-install-settings}.test.ts
- T5 Modify: docs/api.md; Create: test/unity-install/freeze.test.ts; test/e2e/unity-install-fixture-server.ts; test/e2e/unity-install-fixture-server.test.ts; External: planning/unity-install/acceptance/report.md
- External: planning/unity-install/**

## Task 1: 纯核心（path/manifest/prereq）

**Files:**
- Create: apps/server/src/services/unity-install-core.ts
- Test: test/unity-install/project.test.ts
- Test: test/unity-install/manifest.test.ts
- Test: test/unity-install/prereq.test.ts

**Interfaces:**
    export type UnityInstallChange = "add" | "replace" | "none" | "conflict";
    export type UnityInstallPrereqId = "unity_version" | "uv" | "git" | "writable" | "editor";
    export type UnityInstallPrereqStatus = "ok" | "missing" | "unknown" | "mismatch";
    export interface UnityInstallPrerequisite { id: UnityInstallPrereqId; status: UnityInstallPrereqStatus; detail: string; }
    export interface CanonicalProject { path: string; pathNorm: string; name: string; unityVersion: string; manifestPath: string; projectVersionPath: string; }
    export interface ManifestSnapshot { bytes: Buffer; text: string; json: Record<string, unknown>; hash: string; }
    export interface PackageState { current: null | { value: string; version: string | null; source: "git" | "local" | "registry" | "unknown" }; change: UnityInstallChange; }
    export function samePath(a: string, b: string, platform?: NodeJS.Platform): boolean;
    export function canonicalProjectPath(raw: string): CanonicalProject;
    export function readManifest(manifestPath: string): ManifestSnapshot;
    export function parseUnityVersion(projectVersionText: string): string;
    export function isSupportedUnityVersion(version: string): boolean;
    export function detectPackage(manifest: Record<string, unknown>): PackageState;
    export function buildManifestText(original: string, packageId: string, targetUrl: string): string;
    export function diffManifest(before: string, after: string): string;
    export async function checkPrerequisites(input: { projectPath: string; unityVersion: string; editorProjectPath?: string | null; execFile?: (file: string, args: string[]) => Promise<{ stdout: string }>; access?: (p: string) => Promise<void>; }): Promise<UnityInstallPrerequisite[]>;
    export const UNITY_MCP_PACKAGE_ID: string;
    export const UNITY_MCP_PACKAGE_VERSION: string;
    export const UNITY_MCP_PACKAGE_URL: string;
    export const UNITY_INSTALL_TTL_MS: number;

- [ ] **Step 1: 写失败测试**

test/unity-install/project.test.ts（真实自有 TMP）:
    const root = mkdtempSync(join(tmpdir(), "av-unity-core-"));
    const project = join(root, "My Project");
    mkdirSync(join(project, "Packages"), { recursive: true });
    mkdirSync(join(project, "ProjectSettings"), { recursive: true });
    writeFileSync(join(project, "Packages", "manifest.json"), '{\n  "dependencies": {}\n}\n');
    writeFileSync(join(project, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 2021.3.22f1\n");
    const ok = canonicalProjectPath(project);
    assert.equal(ok.name, "My Project");
    assert.equal(ok.unityVersion, "2021.3.22f1");
    assert.equal(ok.pathNorm, normalizePath(ok.path));
    assert.equal(samePath("C:\\Work\\My Project", "c:\\work\\my project", "win32"), true);
    assert.equal(samePath("/Work/My Project", "/work/my project", "linux"), false);
    const link = join(root, "link-project");
    symlinkSync(project, link, "dir");
    assert.equal(canonicalProjectPath(link).path, ok.path);
    const bad = join(root, "bad-project");
    mkdirSync(join(bad, "Packages"), { recursive: true });
    mkdirSync(join(bad, "ProjectSettings"), { recursive: true });
    writeFileSync(join(bad, "Packages", "manifest.json"), "{}");
    writeFileSync(join(bad, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 2020.3.48f1\n");
    assert.equal(isSupportedUnityVersion(parseUnityVersion(readFileSync(join(bad, "ProjectSettings", "ProjectVersion.txt"), "utf8"))), false);

test/unity-install/manifest.test.ts:
    assert.equal(detectPackage({}).change, "add");
    assert.equal(detectPackage({ dependencies: { "com.coplaydev.unity-mcp": "https://github.com/CoplayDev/unity-mcp.git?path=/MCPForUnity#v10.0.0" } }).change, "none");
    assert.equal(detectPackage({ dependencies: { "com.coplaydev.unity-mcp": "file:../local" } }).change, "conflict");
    assert.equal(detectPackage({ dependencies: [] }).change, "conflict");
    const out = buildManifestText('{\n  "dependencies": {\n    "x": "1"\n  }\n}\n', "com.coplaydev.unity-mcp", "https://github.com/CoplayDev/unity-mcp.git?path=/MCPForUnity#v10.0.0");
    assert.match(out, /"x": "1"/);
    assert.match(out, /"com.coplaydev.unity-mcp": "https:\/\/github.com\/CoplayDev\/unity-mcp.git\?path=\/MCPForUnity#v10.0.0"/);
    assert.equal(out.endsWith("\n"), true);
    const d = diffManifest('{\n  "dependencies": {\n    "com.coplaydev.unity-mcp": "old"\n  }\n}\n', out);
    assert.match(d, /-    "com.coplaydev.unity-mcp": "old"/);
    assert.match(d, /\+    "com.coplaydev.unity-mcp": "https:/);

test/unity-install/prereq.test.ts:
    const noEditor = await checkPrerequisites({ projectPath: project, unityVersion: "2021.3.22f1", execFile: async () => ({ stdout: "ok" }), access: async () => {} });
    assert.deepEqual(noEditor.map((x) => x.id), ["unity_version", "uv", "git", "writable", "editor"]);
    assert.deepEqual(noEditor.map((x) => x.status), ["ok", "ok", "ok", "ok", "unknown"]);
    const matched = await checkPrerequisites({ projectPath: project, unityVersion: "2021.3.22f1", editorProjectPath: project, execFile: async () => ({ stdout: "ok" }), access: async () => {} });
    assert.equal(matched.find((x) => x.id === "editor")?.status, "ok");
    const missing = await checkPrerequisites({ projectPath: project, unityVersion: "2021.3.22f1", execFile: async (f) => { if (f === "uv") throw new Error("missing"); return { stdout: "ok" }; }, access: async () => {} });
    assert.equal(missing.find((x) => x.id === "uv")?.status, "missing");
    const mismatch = await checkPrerequisites({ projectPath: project, unityVersion: "2021.3.22f1", editorProjectPath: "/other", execFile: async () => ({ stdout: "ok" }), access: async () => {} });
    assert.equal(mismatch.find((x) => x.id === "editor")?.status, "mismatch");

- [ ] **Step 2: 跑 RED**

Run: node --import tsx --test test/unity-install/project.test.ts test/unity-install/manifest.test.ts test/unity-install/prereq.test.ts
Expected: FAIL，ERR_MODULE_NOT_FOUND 或 Cannot find module .../unity-install-core。

- [ ] **Step 3: 实现最小签名**

选择：
- canonicalProjectPath 用 realpathSync + lstatSync + normalizePath；manifest 必须是普通文件；manifestReal 必须在 projectReal 内；Packages/ProjectSettings 不得是 symlink。
- samePath 在 win32 用 normalizePath 后比较；其它平台保留大小写。
- buildManifestText 保留原缩进（2/4/tab）和 BOM；只改 dependencies[packageId]；其它键原样。
- diffManifest 只输出目标依赖行的 -/+，不引入 diff 依赖。
- checkPrerequisites 用注入的 execFile/access；返回顺序固定 unity_version, uv, git, writable, editor；无 editorProjectPath -> editor=unknown；匹配 -> ok；错 -> mismatch；不主动调用 Unity，不把 unknown 伪造成成功；不自动安装任何工具。

- [ ] **Step 4: 跑 GREEN + 窄回归**

Run: node --import tsx --test test/unity-install/project.test.ts test/unity-install/manifest.test.ts test/unity-install/prereq.test.ts
Expected: PASS，0 fail。

Run: node --import tsx --test test/unity-install/project.test.ts test/unity-install/manifest.test.ts test/unity-install/prereq.test.ts
Expected: PASS；记录测试数。

- [ ] **Step 5: Handoff**

按 Handoff Protocol 写 T1。U10.json 的 green 记录命令/exit/测试数；newFiles 列出 core 和三个 test；diff -U10 完整保存。

## Task 2: 预览、应用、备份、回滚、恢复

**Files:**
- Create: apps/server/src/services/unity-install.ts
- Modify: apps/server/src/server.ts
- Test: test/unity-install/preview.test.ts
- Test: test/unity-install/apply.test.ts
- Test: test/unity-install/journal.test.ts
- Test: test/unity-install/faults.test.ts

**Interfaces:**
    export interface UnityInstallDeps { dataDir: string; repo: Pick<Repo, "getSetting">; log?: (m: string) => void; now?: () => Date; fs?: Partial<typeof import("node:fs")>; execFile?: (file: string, args: string[]) => Promise<{ stdout: string }>; unityClient?: () => UnityMcp; }
    export interface RecoveryDeps { dataDir: string; log?: (m: string) => void; fs?: Partial<typeof import("node:fs")>; now?: () => Date; }
    export interface UnityInstallPreview { previewId: string; expiresAt: string; project: CanonicalProject & { manifestHash: string }; package: { id: string; targetVersion: string; targetUrl: string; current: PackageState["current"]; change: UnityInstallChange }; diff: string; backup: { dir: string; files: Array<{ path: string; sha256: string; bytes: number }> }; prerequisites: UnityInstallPrerequisite[]; warnings: string[]; previewHash: string; }
    export interface UnityInstallApplyResult { operationId: string | null; status: "already_installed" | "config_applied"; manifestHash: string; backupDir: string | null; warnings: string[]; }
    export interface UnityInstallOperation { operationId: string; projectPath: string; projectPathNorm: string; packageId: string; targetVersion: string; targetUrl: string; status: "previewed" | "applying" | "rolling_back" | "config_applied" | "failed" | "conflict" | "rolled_back" | "interrupted" | "cancelled"; createdAt: string; updatedAt: string; beforeHash: string; afterHash: string | null; plannedAfterHash: string | null; backupDir: string; steps: { config: string; upm: string; compile: string; bridge: string; tool: string; server: string }; error?: string; }
    export async function createPreview(deps: UnityInstallDeps, projectPath: string): Promise<UnityInstallPreview>;
    export async function applyPreview(deps: UnityInstallDeps, input: { previewId: string; confirm: true; confirmReplace?: boolean }): Promise<UnityInstallApplyResult>;
    export function getOperation(deps: UnityInstallDeps, operationId: string): UnityInstallOperation;
    export function rollbackOperation(deps: UnityInstallDeps, operationId: string): UnityInstallOperation;
    export function cancelPreview(deps: UnityInstallDeps, previewId: string): { cancelled: true };
    export async function recoverInterruptedOperations(deps: RecoveryDeps): Promise<{ recovered: number; conflicts: number }>;

- [ ] **Step 1: 写失败测试**

test/unity-install/preview.test.ts（deps.now 固定 2026-11-05T12:00:00.000Z；TTL 600000）:
    const preview = await createPreview(deps, project);
    assert.equal(preview.expiresAt, "2026-11-05T12:10:00.000Z");
    assert.match(preview.previewHash, /^[0-9a-f]{64}$/);
    assert.equal(preview.package.change, "add");
    assert.equal(existsSync(join(dataDir, "unity-install", "previews", preview.previewId + ".json")), true);
    assert.equal(readFileSync(manifestPath).equals(before), true);

每个 case 自己独立 fresh fixture/before；before 是本 case 快照；不同 case 不复用 project/before/result。

test/unity-install/apply.test.ts:
    const same = await createPreview(deps, projectWithSamePackage);
    const sameResult = await applyPreview(deps, { previewId: same.previewId, confirm: true });
    assert.equal(sameResult.status, "already_installed");
    assert.equal(readFileSync(manifestPath).equals(before), true);
    const replace = await createPreview(deps, projectWithOtherVersion);
    await assert.rejects(() => applyPreview(deps, { previewId: replace.previewId, confirm: true }), (e: any) => e.code === "CONFLICT" && e.details?.code === "UNITY_INSTALL_REPLACE_NOT_CONFIRMED");
    const replaced = await applyPreview(deps, { previewId: replace.previewId, confirm: true, confirmReplace: true });
    assert.equal(replaced.status, "config_applied");
    assert.equal(readFileSync(manifestPath).equals(before), false);
    assert.equal(readFileSync(join(replaced.backupDir!, "manifest.json")).equals(before), true);
    assert.equal(readFileSync(join(project, "Packages", "packages-lock.json")).equals(lockBefore), true);
    await assert.rejects(() => applyPreview(deps, { previewId: replace.previewId, confirm: true, confirmReplace: true }), (e: any) => e.code === "CONFLICT" && e.details?.code === "UNITY_INSTALL_PREVIEW_STALE");

test/unity-install/journal.test.ts（独立合成项目/全新 preview；先写前失败，再写后失败）:
    await assert.rejects(() => applyPreview({ ...deps, fs: failBeforeJournal }, { previewId: pre1.previewId, confirm: true }), (e: any) => e.details?.code === "UNITY_INSTALL_JOURNAL_FAILED");
    assert.equal(readFileSync(manifestPath).equals(originalBytes), true);
    // 写后：真实 fs 注入 rename 到 manifest 成功并置 flag，下一次 journal 写才抛
    assert.equal(flag.renamed, true);
    assert.ok(flag.journalCalls > 0);
    assert.equal(sha256(readFileSync(manifestPath)), expectedAfterDigest);
    assert.equal(readFileSync(join(backupDir, "manifest.json")).equals(originalBytes), true);
    assert.equal(error.details.operationId, opId);
    assert.equal(error.details.backupDir, backupDir);
    assert.equal(error.details.afterHash, expectedAfterDigest);
    // recovery 三分支：原 manifest -> interrupted；外改 -> conflict；本次 after -> config_applied

test/unity-install/faults.test.ts:
    await assert.rejects(() => applyPreview(deps, { previewId, confirm: true }), (e: any) => e.code === "CONFLICT" && e.details?.code === "UNITY_INSTALL_PREVIEW_STALE");
    assert.equal(readFileSync(manifestPath).equals(before), true);
    assert.throws(() => rollbackOperation(deps, opId), (e: any) => e.details?.code === "UNITY_INSTALL_ROLLBACK_CONFLICT");
    // 坏 backup：篡改 backup manifest hash -> rollback 拒绝，不写
    // lock 缺失：backup 记录不存在，不伪文件；apply 仍可备份

- [ ] **Step 2: 跑 RED**

Run: node --import tsx --test test/unity-install/preview.test.ts test/unity-install/apply.test.ts test/unity-install/journal.test.ts test/unity-install/faults.test.ts
Expected: FAIL，createPreview/applyPreview 未导出或行为缺失。

- [ ] **Step 3: 实现最小持久化与状态机**

选择：
- 目录：dataDir/unity-install/{previews,operations,backups,probes}。
- preview JSON 保存完整 preview + expiresAt；apply 只读服务端 preview，不读客户端 path/package。
- 写 manifest 前把 plannedAfterHash 写入 operation/meta；备份 manifest/packages-lock/ProjectVersion 原始字节；meta.json 记录 operationId/projectPath/beforeHash/plannedAfterHash/afterHash/status。
- 写 manifest 用同目录临时文件 + rename；写后重读、计算 afterHash、除目标键外深比较。
- 写前 journal 失败：在改 manifest 前中止；写后 journal 失败：保留 backup，写 interrupted 标记（若 journal 仍不可写，错误 details 带 operationId/backupDir/afterHash）。
- recoverInterruptedOperations 只依赖 RecoveryDeps（dataDir/log/fs/now），不要求 repo；扫描 operations 和 backups/meta.json；按实际 hash 标记 interrupted/config_applied/conflict；绝不自动回滚。
- server.ts 在 mkdirSync(dataDir) 后、openDatabase 前调用 recoverInterruptedOperations({ dataDir, log })。
- UnityInstallDeps.unityClient 只给 T3 probe 消费；T2 不调用。

- [ ] **Step 4: 跑 GREEN + 窄回归**

Run: node --import tsx --test test/unity-install/preview.test.ts test/unity-install/apply.test.ts test/unity-install/journal.test.ts test/unity-install/faults.test.ts
Expected: PASS，0 fail。

Run: node --import tsx --test test/unity-install/project.test.ts test/unity-install/manifest.test.ts test/unity-install/prereq.test.ts test/unity-install/preview.test.ts test/unity-install/apply.test.ts test/unity-install/journal.test.ts test/unity-install/faults.test.ts
Expected: PASS；记录测试数。

- [ ] **Step 5: Handoff**

按 Handoff Protocol 写 T2。U10.json 记录 T1 producer SHA、server.ts recovery 调用、写前/写后 journal 失败证据、recovery 三分支、lock 缺失记录。

## Task 3: 只读 probe、HTTP 路由与 root 注册

**Files:**
- Create: apps/server/src/services/unity-install-probe.ts
- Create: apps/server/src/http/routes/unity-install.ts
- Modify: apps/server/src/http/routes.ts
- Modify: apps/server/src/services/unity.ts
- Test: test/unity-install/probe.test.ts
- Test: test/http/unity-install-routes.test.ts

**Interfaces:**
    async listTools(): Promise<Array<{ name: string; inputSchema?: unknown }>>;
    export interface UnityInstallProbe { projectPath: string; editor: UnityEditorInfo | null; projectMatch: boolean; compile: "ok" | "errors" | "unknown"; bridge: "connected" | "editor_not_open" | "project_mismatch" | "unknown"; tool: "compatible" | "incompatible" | "unknown"; server: "connected" | "unreachable" | "unknown"; warnings: string[]; }
    export interface UnityInstallStatus { projectPath: string; projectName: string; unityVersion: string; packageId: string; targetVersion: string; config: "applied" | "not_applied" | "conflict"; upm: "resolved" | "pending" | "unknown"; compile: "ok" | "errors" | "unknown"; bridge: "connected" | "editor_not_open" | "project_mismatch" | "unknown"; tool: "compatible" | "incompatible" | "unknown"; server: "connected" | "unreachable" | "unknown"; warnings: string[]; }
    export async function probeInstall(deps: UnityInstallDeps, input: { previewId?: string; operationId?: string }): Promise<UnityInstallProbe>;
    export function statusInstall(deps: UnityInstallDeps, projectPath: string): UnityInstallStatus;
    export interface UnityInstallRouteDeps { repo: Repo; dataDir: string; log: (m: string) => void; unityClient?: () => UnityMcp; }
    export function registerUnityInstallRoutes(app: FastifyInstance, deps: UnityInstallRouteDeps): void;

- [ ] **Step 1: 写失败测试**

test/unity-install/probe.test.ts:
    const tools = await mcp.listTools();
    assert.deepEqual(tools.map((t) => t.name), ["execute_code"]);
    assert.equal((tools[0].inputSchema as any).properties.action.type, "string");
    const spy = { calls: 0 };
    const status = statusInstall({ ...deps, unityClient: () => { spy.calls++; throw new Error("must not call"); } }, project);
    assert.equal(spy.calls, 0);
    assert.equal(status.config, "applied");
    assert.equal(status.compile, "unknown");
    const probe = await probeInstall({ ...deps, unityClient: () => fakeMcp }, { previewId });
    assert.equal(probe.projectMatch, false);
    assert.equal(probe.bridge, "project_mismatch");
    assert.equal(probe.compile, "unknown");
    assert.equal(fakeMcp.compileCalls, 0);

每个 case 自己独立 fresh fixture/before；before 是本 case 快照；apply 后 zero-write 断言用本 case 的 before，不复用已成功 apply 的 before。

test/http/unity-install-routes.test.ts:
    const pre = await app.inject({ method: "POST", url: "/api/unity/install/preview", payload: { projectPath } });
    assert.equal(pre.statusCode, 200);
    assert.equal(json(pre).package.change, "add");
    const apply = await app.inject({ method: "POST", url: "/api/unity/install/apply", payload: { previewId: json(pre).previewId, confirm: true } });
    assert.equal(apply.statusCode, 200);
    assert.equal(json(apply).status, "config_applied");
    const forbidden = await app.inject({ method: "POST", url: "/api/unity/install/apply", payload: { previewId: json(pre).previewId, confirm: true, projectPath: "/evil", package: "evil" } });
    assert.equal(forbidden.statusCode, 400);
    assert.equal(json(forbidden).error.code, "INVALID_INPUT");
    assert.equal(json(forbidden).error.details.code, "UNITY_INSTALL_CLIENT_PATH_FORBIDDEN");
    const traversal = await app.inject({ method: "GET", url: "/api/unity/install/operations/not-a-uuid" });
    assert.equal(traversal.statusCode, 400);
    assert.equal(json(traversal).error.details.code, "UNITY_INSTALL_INVALID_ID");
    const traversalBody = await app.inject({ method: "POST", url: "/api/unity/install/apply", payload: { previewId: "../x", confirm: true } });
    assert.equal(traversalBody.statusCode, 400);
    assert.equal(json(traversalBody).error.details.code, "UNITY_INSTALL_INVALID_ID");
    const remote = await app.inject({ method: "POST", url: "/api/unity/install/preview", payload: { projectPath }, remoteAddress: "203.0.113.1", headers: { host: "127.0.0.1" } });
    assert.equal(remote.statusCode, 400);
    assert.equal(json(remote).error.details.code, "UNITY_INSTALL_LOOPBACK_ONLY");
    assert.equal(readFileSync(manifestPath).equals(before), true);
    const badHost = await app.inject({ method: "POST", url: "/api/unity/install/preview", payload: { projectPath }, remoteAddress: "127.0.0.1", headers: { host: "10.0.0.5" } });
    assert.equal(badHost.statusCode, 400);
    assert.equal(json(badHost).error.details.code, "UNITY_INSTALL_LOOPBACK_ONLY");

- [ ] **Step 2: 跑 RED**

Run: node --import tsx --test test/unity-install/probe.test.ts test/http/unity-install-routes.test.ts
Expected: FAIL，listTools/registerUnityInstallRoutes 未导出或路由 404。

- [ ] **Step 3: 实现最小 probe 与路由**

选择：
- UnityMcp.listTools 用 tools/list；session 失效重连一次；返回 name/inputSchema。
- probeInstall 只接受 previewId/operationId；从服务端 preview/op 取 projectPath；先 unityEditorInfo 取 Editor 路径，再 samePath 匹配；不匹配 project_mismatch；compile 只有实际状态才 ok/errors，否则 unknown；错工程不调用 compile。
- statusInstall 只读 manifest/packages-lock/上次 probe JSON；不调用 Unity；测试用 spy 证明 0 调用。
- 路由：POST preview/apply/probe、GET operations/:id、POST operations/:id/rollback、POST previews/:previewId/cancel、GET status。
- apply body 出现 projectPath/package -> 400 INVALID_INPUT + details.code=UNITY_INSTALL_CLIENT_PATH_FORBIDDEN；不忽略。
- op/previewId 只接受 UUID/安全 id；含 ../ 或非安全字符 -> 400 UNITY_INSTALL_INVALID_ID；不拼任意路径。
- 实际 socket peer remoteAddress 非 loopback 或 Host 非法 -> 400 UNITY_INSTALL_LOOPBACK_ONLY；不盲信 request.ip/forwarded；零写。
- 错误映射：400 INVALID_INPUT、404 NOT_FOUND、409 CONFLICT、422 INVALID_INPUT、500 现有路径；details.code 用 UNITY_INSTALL_*。
- routes.ts 底部注册 registerUnityInstallRoutes(app, { repo, dataDir: deps.dataDir, log: deps.log })。

- [ ] **Step 4: 跑 GREEN + 窄回归**

Run: node --import tsx --test test/unity-install/probe.test.ts test/http/unity-install-routes.test.ts
Expected: PASS，0 fail。

Run: node --import tsx --test test/unity-install/probe.test.ts test/http/unity-install-routes.test.ts test/http/feature123-wiring.test.ts
Expected: PASS；记录测试数。

- [ ] **Step 5: Handoff**

按 Handoff Protocol 写 T3。U10.json 记录 listTools loopback fixture、status spy 0 调用、probe 错工程 0 compile、apply 客户端 path/package 400、traversal 400、remote 400。

## Task 4: Web typed client、handler/view helper 与 SettingsPanel

**Files:**
- Modify: apps/web/src/types.ts
- Modify: apps/web/src/api.ts
- Modify: apps/web/src/components/SettingsPanel.tsx
- Create: apps/web/src/unity-install-view.ts
- Test: test/web/unity-install-view.test.ts
- Test: test/web/unity-install-settings.test.ts

**Interfaces:**
    export type UnityInstallChange = "add" | "replace" | "none" | "conflict";
    export interface UnityInstallPrerequisite { id: "unity_version" | "uv" | "git" | "writable" | "editor"; status: "ok" | "missing" | "unknown" | "mismatch"; detail: string; }
    export interface UnityInstallPreview { previewId: string; expiresAt: string; project: { path: string; pathNorm: string; name: string; unityVersion: string; manifestPath: string; manifestHash: string; projectVersionPath: string; }; package: { id: string; targetVersion: string; targetUrl: string; current: null | { value: string; version: string | null; source: "git" | "local" | "registry" | "unknown" }; change: UnityInstallChange; }; diff: string; backup: { dir: string; files: Array<{ path: string; sha256: string; bytes: number }>; }; prerequisites: UnityInstallPrerequisite[]; warnings: string[]; previewHash: string; }
    export interface UnityInstallApplyResult { operationId: string | null; status: "already_installed" | "config_applied"; manifestHash: string; backupDir: string | null; warnings: string[]; }
    export interface UnityInstallOperation { operationId: string; projectPath: string; projectPathNorm: string; packageId: string; targetVersion: string; targetUrl: string; status: "previewed" | "applying" | "rolling_back" | "config_applied" | "failed" | "conflict" | "rolled_back" | "interrupted" | "cancelled"; createdAt: string; updatedAt: string; beforeHash: string; afterHash: string | null; plannedAfterHash: string | null; backupDir: string; steps: { config: string; upm: string; compile: string; bridge: string; tool: string; server: string }; error?: string; }
    export interface UnityInstallStatus { projectPath: string; projectName: string; unityVersion: string; packageId: string; targetVersion: string; config: "applied" | "not_applied" | "conflict"; upm: "resolved" | "pending" | "unknown"; compile: "ok" | "errors" | "unknown"; bridge: "connected" | "editor_not_open" | "project_mismatch" | "unknown"; tool: "compatible" | "incompatible" | "unknown"; server: "connected" | "unreachable" | "unknown"; warnings: string[]; }
    export interface UnityInstallProbe { projectPath: string; editor: UnityEditorInfoWeb | null; projectMatch: boolean; compile: "ok" | "errors" | "unknown"; bridge: "connected" | "editor_not_open" | "project_mismatch" | "unknown"; tool: "compatible" | "incompatible" | "unknown"; server: "connected" | "unreachable" | "unknown"; warnings: string[]; }
    export function unityInstallPreview(projectPath: string): Promise<UnityInstallPreview>;
    export function unityInstallApply(previewId: string, confirmReplace?: boolean): Promise<UnityInstallApplyResult>;
    export function unityInstallOperation(operationId: string): Promise<UnityInstallOperation>;
    export function unityInstallRollback(operationId: string): Promise<UnityInstallOperation>;
    export function unityInstallCancelPreview(previewId: string): Promise<{ cancelled: boolean }>;
    export function unityInstallStatus(projectPath: string): Promise<UnityInstallStatus>;
    export function unityInstallProbe(input: { previewId?: string; operationId?: string }): Promise<UnityInstallProbe>;
    export function installChangeLabel(change: UnityInstallChange): string;
    export function installStepLabel(step: string): string;
    export function installCanApply(preview: UnityInstallPreview | null, replaceConfirmed: boolean): boolean;
    export function installApplyBody(previewId: string, confirmReplace: boolean): { previewId: string; confirm: true; confirmReplace: boolean };
    export function installPreviewRequest(projectPath: string): { projectPath: string };
    export function installProbeRequest(input: { previewId?: string; operationId?: string }): { previewId?: string; operationId?: string };
    export function installStatusRequest(projectPath: string): { projectPath: string };
    export function installRollbackRequest(operationId: string): { operationId: string };
    export function installCancelRequest(previewId: string): { previewId: string };

- [ ] **Step 1: 写失败测试**

test/web/unity-install-view.test.ts:
    assert.equal(installChangeLabel("add"), "新增");
    assert.equal(installChangeLabel("replace"), "替换");
    assert.equal(installChangeLabel("none"), "已安装");
    assert.equal(installChangeLabel("conflict"), "冲突");
    assert.equal(installCanApply(null, false), false);
    assert.equal(installCanApply(preview({ package: { change: "replace" } }), false), false);
    assert.equal(installCanApply(preview({ package: { change: "replace" } }), true), true);
    assert.equal(installCanApply(preview({ package: { change: "conflict" } }), true), false);
    assert.deepEqual(installApplyBody("p1", false), { previewId: "p1", confirm: true, confirmReplace: false });
    assert.deepEqual(installPreviewRequest("E:\\My Project"), { projectPath: "E:\\My Project" });

test/web/unity-install-settings.test.ts:
    const { calls, restore } = stubFetch(() => json({ previewId: "p1" }));
    await unityInstallPreview("E:\\My Project");
    assert.deepEqual(calls[0], { url: "/api/unity/install/preview", method: "POST", body: { projectPath: "E:\\My Project" } });
    const src = readFileSync("apps/web/src/components/SettingsPanel.tsx", "utf8");
    for (const name of ["unityInstallPreview", "unityInstallApply", "unityInstallStatus", "unityInstallProbe", "unityInstallRollback", "unityInstallCancelPreview", "installCanApply", "installApplyBody"]) assert.match(src, new RegExp(name));
    for (const id of ["unity-install-section", "unity-install-project", "unity-install-preview", "unity-install-apply", "unity-install-status", "unity-install-probe", "unity-install-rollback", "unity-install-cancel"]) assert.match(src, new RegExp(id));

- [ ] **Step 2: 跑 RED**

Run: node --import tsx --test test/web/unity-install-view.test.ts test/web/unity-install-settings.test.ts
Expected: FAIL，installChangeLabel/unityInstallPreview 未导出。

- [ ] **Step 3: 实现最小 client/handler/UI**

选择：
- types.ts 只加上述类型；不改旧 SettingsResponse。
- api.ts 用现有 request；preview/apply/probe timeout 30000，status 10000。
- unity-install-view.ts 导出纯 handler/view helper；SettingsPanel 只调用 helper + API，不把逻辑塞 JSX。
- SettingsPanel 在「下载与集成」后新增「Unity 一键安装」section，带上述 data-testid；工程路径输入不自动填充；预览不写；取消只取消 preview；replace 未勾不可 apply；确认 body 只含 previewId/confirm/confirmReplace；失败不假成功；probe/rollback 各自请求。
- 所有 handler 走 run()/onToast；错误用 describeError；不新增页面/路由/desktop IPC。

- [ ] **Step 4: 跑 GREEN + 窄回归**

Run: node --import tsx --test test/web/unity-install-view.test.ts test/web/unity-install-settings.test.ts
Expected: PASS，0 fail。

Run: node --import tsx --test test/web/unity-install-view.test.ts test/web/unity-install-settings.test.ts test/web/loadout-view.test.ts test/web/cleanup-view.test.ts
Expected: PASS；记录测试数。

- [ ] **Step 5: Handoff**

按 Handoff Protocol 写 T4。U10.json 记录 fetch stub method/URL/body、handler helper 执行、SettingsPanel testid 接线、旧 ApiError2 窄回归未改 assert。

## Task 5: 文档、TMP fixture、真实 Chrome 验收与冻结

**Files:**
- Modify: docs/api.md
- Create: test/unity-install/freeze.test.ts
- Create: test/e2e/unity-install-fixture-server.ts
- Create: test/e2e/unity-install-fixture-server.test.ts
- External: planning/unity-install/acceptance/report.md

**Interfaces:**
    export interface UnityInstallFixtureOptions { dataDir: string; logsDir: string; host?: string; port?: number; }
    export async function startUnityInstallFixture(opts: UnityInstallFixtureOptions): Promise<{ handle: AssetVaultHandle; url: string; close: () => Promise<void>; }>;
    // 拒绝：dataDir/logsDir 不在 os.tmpdir() 下；host !== "127.0.0.1"；port === 7317；不读生产 data/logs。

- [ ] **Step 1: 写失败测试**

test/unity-install/freeze.test.ts:
    const api = readFileSync("docs/api.md", "utf8");
    for (const p of ["/unity/install/preview", "/unity/install/apply", "/unity/install/status", "/unity/install/probe", "/unity/install/operations/:id/rollback", "/unity/install/previews/:previewId/cancel"]) assert.match(api, new RegExp(p.replace(/[/:]/g, "\\$&")));
    const routes = readFileSync("apps/server/src/http/routes.ts", "utf8");
    assert.match(routes, /registerUnityInstallRoutes/);
    const server = readFileSync("apps/server/src/server.ts", "utf8");
    assert.match(server, /recoverInterruptedOperations/);

test/e2e/unity-install-fixture-server.test.ts:
    await assert.rejects(() => startUnityInstallFixture({ dataDir: "/root/Code/asset-vault/data", logsDir: "/tmp/x" }), /TMP/);
    await assert.rejects(() => startUnityInstallFixture({ dataDir: tmp, logsDir: tmp, host: "0.0.0.0" }), /127.0.0.1/);
    await assert.rejects(() => startUnityInstallFixture({ dataDir: tmp, logsDir: tmp, port: 7317 }), /7317/);
    const f = await startUnityInstallFixture({ dataDir: tmp, logsDir: tmp, host: "127.0.0.1", port: 0 });
    assert.match(f.url, /^http:\/\/127\.0\.0\.1:\d+$/);
    assert.equal((await fetch(f.url + "/api/health")).status, 200);
    await f.close();

- [ ] **Step 2: 跑 RED**

Run: node --import tsx --test test/unity-install/freeze.test.ts test/e2e/unity-install-fixture-server.test.ts
Expected: FAIL，docs 缺端点或 fixture 未导出。

- [ ] **Step 3: 补 docs/api.md**

在 docs/api.md 的 Unity 编辑器小节末尾（第 159 行后、工程实际引用前）追加：
- POST /unity/install/preview {projectPath} → preview
- POST /unity/install/apply {previewId, confirm:true, confirmReplace?} → apply result
- GET /unity/install/status?projectPath= → status
- POST /unity/install/probe {previewId?|operationId?} → probe
- GET /unity/install/operations/:id → operation
- POST /unity/install/operations/:id/rollback {confirm:true} → operation
- POST /unity/install/previews/:previewId/cancel → {cancelled:true}
- 错误：外层 INVALID_INPUT/NOT_FOUND/CONFLICT/UPSTREAM_ERROR；422 固定 INVALID_INPUT；details.code=UNITY_INSTALL_*；不新增外层 enum。

- [ ] **Step 4: 跑 GREEN + 最终冻结验证**

Run: node --import tsx --test test/unity-install/freeze.test.ts test/e2e/unity-install-fixture-server.test.ts
Expected: PASS，0 fail。

Run: npx tsc --noEmit
Expected: exit 0，无输出。

Run: node scripts/test.mjs
Expected: exit 0；记录 pass/fail/skip；skip 必须逐条解释，不能算 pass。

Run: npm run build:web
Expected: exit 0；记录产物路径。

Run: git rev-parse HEAD; git status --porcelain=v1
Expected: HEAD 44588fa503ae692d914a8762d00bbb4cf0452b18；status 只含预期改动；无 Git 写。

- [ ] **Step 5: 真实 Chrome 主流程 + 独立验收**

- 用 TMP fixture 启动：显式 dataDir/logsDir、127.0.0.1、port 0；不直启 main.ts，不复用生产 data/logs/7317。
- Chrome MCP 打开 fixture URL，走 Settings → Unity 一键安装：
  1) 输入 TMP 合成 Unity 工程路径；预览；断言 manifest 未写、preview 显示 add/replace。
  2) 确认安装；断言 manifest 只改目标依赖、backup manifest 原字节+hash、packages-lock 未改。
  3) 检测连接；断言 status 分步显示，compile 未知不显示 ok。
  4) 取消 preview 后 apply 失败；rollback 后 manifest 恢复原字节。
  5) 反例：replace 未勾不可 apply；坏 backup 禁止 rollback；外改后 rollback 冲突。
- 真实 Unity/上游 UPM 不碰；UPM/compile/bridge/tool 仍 UNKNOWN。
- 所有 producer 冻结后唯一 validator 跑一轮 tsc/fulltest/build；fresh 整版 review 只读并行，不重复大测。
- 写 planning/unity-install/acceptance/report.md（<=100 行）：最终 input/source manifest SHA；source 前后一致；input 只多 spec metadata/plan/docs/new source/test；tsc/test/build exit code 与测试数；Chrome 正反结果；changedPaths；UNKNOWN 与风险。

## Self-Review

1. Spec coverage：§1-§17 均有任务映射；§9 probe 在 T3；§13 UI 在 T4；§15/§16 在 T5。
2. Step scan：每步一个动作；测试有断言；实现有签名和选择；无未决占位。
3. Type consistency：Preview/Operation/Status/Probe 在 T2/T3/T4 字段一致；ApplyResult 只用 manifestHash；Operation 含 rolling_back/plannedAfterHash；T4 preview fixture 用 package.change。
4. Review Focus：5 项均有 owner 新 test 和可控 fixture/故障触发；无 sleep/重试。
5. Proportion：计划约 580 行，spec 218 行；以签名/断言为主，未写完整实现 body。
6. 本轮 inline 修正：拆分 core/ops/probe；补 RecoveryDeps/unityClient 消费；统一 manifestHash；补 rolling_back/plannedAfterHash；422 固定 INVALID_INPUT；补 HTTP 拒绝/零写/0 调用；补 T5 TMP fixture/Chrome 流程；Handoff 改 diff -U10 + 最终冻结 manifest。

## Status

DRAFT pending user review. 不构成产品实现、安装、真实 Unity 工程读写或 Git 授权。

WRITE_FROZEN
