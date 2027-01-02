/**
 * Web 侧 API 形状 —— 严格按 docs/api.md (FROZEN v1) + packages/core/src/contracts.ts
 * 契约类型从 @core/contracts 只读复用，不重新定义字段名。
 */
import type { LoadoutPackagePin } from "@core/loadout-outfit";
import type {
  ArchiveEntry, AssetAvatarRow, AssetRow, AvatarAliasRow, AvatarKind, AvatarMatch,
  BoothItemMeta, CategoryLevel, CategoryNode, ContainerKind, ImageRow, ItemCard, ItemRow, ItemStatus, JobEventRow,
  JobRow, LibraryRootRow, ScanJobProgress, SourceSite, TagRow, UnityPackageAsset, UpdateKind,
} from "@core/contracts";
// 仅类型引用（编译期擦除，无运行时循环）：Unity 安装探测的 editor 形状由 api.ts 的既有导出定义，
// 这里不复制 9 个字段、也不搬动既有公共类型。
import type { UnityEditorInfoWeb } from "./api";

export type {
  ArchiveEntry, AssetAvatarRow, AssetRow, AvatarAliasRow, AvatarKind, AvatarMatch,
  BoothItemMeta, ContainerKind, ImageRow, ItemRow, ItemStatus, JobEventRow, JobRow,
  LibraryRootRow, SourceSite, TagRow, UnityPackageAsset, UpdateKind,
};

// ---------- 物品分类（docs/categories.md §4；类型真源在 @core/contracts，这里只再导出） ----------
export type {
  CategoryAssignment, CategoryDef, CategoryEvidenceHit, CategoryLevel, CategoryNode,
  CategoryRefSource, CategorySuggestion,
} from "@core/contracts";

/** ItemCard.avatars 的契约元素是 {id,name,match}；证据字段是附加可选项，缺失时 UI 显式标注。 */
export interface CompatAvatar {
  id: number;
  name: string;
  match: AvatarMatch;
  confidence?: number | null;
  evidence?: string | null;
  source?: string | null;
}

export interface ItemCardWeb extends Omit<ItemCard, "avatars"> {
  avatars: CompatAvatar[];
  titleZh?: string | null;
  isUniversal?: boolean;
  universalSource?: string | null;
}

/** /items/:id —— ItemDetail（item/images/assets/avatars/tags/updates），images 额外带可用的媒体 URL。 */
export interface ImageRowWeb extends ImageRow {
  url?: string | null;
  thumbUrl?: string | null;
}

export interface UpdateRow {
  id: number;
  item_id: number;
  kind: UpdateKind;
  detail: string | null;
  seen: number;
  created_at: string;
}

export interface AvatarCandidateRow {
  id: number;
  itemId: number;
  avatarId: number | null;
  canonicalKey: string | null;
  displayName: string;
  boothItemId: string | null;
  confidence: number;
  source: string;
  evidence: string[];
  state: "pending" | "accepted" | "dismissed";
}

export interface ItemDetailWeb extends ItemCardWeb { collections?: { id: number; name: string }[];
  item: ItemRow & { title_zh?: string | null; description_zh?: string | null; is_universal?: number; universal_source?: string | null };
  titleZh?: string | null;
  descriptionZh?: string | null;
  images: ImageRowWeb[];
  assets: AssetRow[];
  notes: string | null;
  description: string | null;
  updates?: UpdateRow[];
  avatarCandidates?: AvatarCandidateRow[];
}

/** GET /avatars —— AvatarCard 含 itemCount / owned / aliases（api.md）。 */
export interface AvatarCard {
  id: number;
  name: string;
  kind: AvatarKind;
  owned: number;
  coverPath: string | null;
  itemCount: number;
  aliases: string[];
  boothItemId: string | null;
}

export interface HealthResponse {
  ok: boolean;
  version: string;
  dbPath: string;
  roots: LibraryRootRow[];
  counts: Record<string, number>;
  build?: DesktopBuildInfo | null;
}

export interface DesktopBuildInfo {
  version: string;
  commit?: string;
  dirty?: boolean | null;
  builtAt?: string;
  serverSha256?: string;
  platform?: string;
  arch?: string;
  update?: string;
}

export interface SearchExpandedTerm {
  term: string;
  synonyms: string[];
}

export interface ItemsResponse {
  total: number;
  items: ItemCardWeb[];
  search?: {
    filters: import("@core/search-query").SearchFilter[];
    intents: { text: string; label: string; start: number; end: number; field: string }[];
    expanded?: SearchExpandedTerm[];
  };
}
export interface AvatarsResponse {
  avatars: AvatarCard[];
}
export interface JobsResponse {
  jobs: JobRow[];
}
export interface RootsResponse {
  roots: LibraryRootRow[];
}
/** 收件箱监听的一条（GET/POST/DELETE /api/watch）。 */
export interface WatchEntry { path: string; enabled: boolean }
export interface AiProviderSavedProfile {
  apiBase: string;
  model: string;
  apiKeySet: boolean;
}
/** GET/PUT /api/settings（token 只回「有没有配」，不回值）。 */
export interface SettingsResponse {
  downloadRoot: string;
  dataDir: string;
  dbPath: string;
  watchPaths: WatchEntry[];
  unityMcpUrl: string;
  /** 是否显式允许非回环 Unity MCP 端点（默认 false：本工具只驱动本机 Unity） */
  unityMcpAllowRemote: boolean;
  /** 连接失败时是否自动拉起本机 Unity MCP HTTP 服务（默认 true） */
  unityMcpAutoLaunch?: boolean;
  unityMcpCandidates: string[];
  updateRepo: string;
  updateTokenSet: boolean;
  closeAction?: "tray" | "quit";
  startMinimized?: boolean;
  proxyMode?: "system" | "manual" | "direct";
  proxyUrl?: string;
  effectiveProxy?: string | null;
  liteUi?: boolean;
  autoCheckUpdate?: boolean;
  backupKeepCount?: number;
  autoBackupIntervalDays?: number;
  dbHealth?: { ok: boolean; result: string; checkedAt: string } | null;
  secretsEncrypted?: boolean;
  themeMode?: "dark" | "light" | "system";
  uiLocale?: "system" | "zh-CN" | "en-US" | "ja-JP";
  serverUrl?: string;
  serverPort?: number;
  logsDir?: string;
  backupsDir?: string;
  searchSynonymsCustom?: string;
  searchSynonymsBuiltinCount?: number;
  translateEnabled?: boolean;
  translateProvider?: "google" | "openai";
  translateTargetLang?: "auto" | "zh-CN" | "zh-TW" | "en" | "ja" | "ko";
  translateApiBase?: string;
  translateApiKeySet?: boolean;
  translateModel?: string;
  translateStats?: { total: number; translatedTitles: number; untranslatedTitles: number };
  agentProvider?: string;
  aiProviders?: Record<string, AiProviderSavedProfile>;
  agentApiBase?: string;
  agentApiKeySet?: boolean;
  agentModel?: string;
  agentAllowUnityWrite?: boolean;
  agentUnityWritePolicy?: UnityWritePolicy;
  agentAutoSnapshot?: boolean;
  aiAutoClassifyOnImport?: boolean;
  aiAutoFindBoothOnImport?: boolean;
  agentCustomInstructions?: string;
  mcpEndpointUrl?: string;
}
export interface TagsResponse {
  tags: TagRow[];
}
export interface StatsResponse {
  items: number;
  assets: number;
  bytes: number;
  avatars: number;
  byCategory: { name: string; count: number }[];
  byAvatar: { id: number; name: string; count: number }[];
}
export interface AssetDetailResponse extends AssetRow {
  avatars: AssetAvatarRow[];
}
/** 目录枚举摘要（服务端 assets.archive_listing）：目录完整 ≠ 每个文件都能解压。 */
export interface ArchiveListingSummary {
  mode: "strict" | "metadata" | string;
  complete: boolean;
  stoppedReason: { code: string; message: string } | null;
  flags: { code: string; message: string }[];
  listedEntries?: number;
  declaredBytesListed?: number;
  contentReadLimited?: boolean;
  metadataBytes?: number | null;
}
export interface AssetTreeResponse {
  container: ContainerKind;
  entries: ArchiveEntry[];
  truncated?: boolean | null;
  passwordProtected?: boolean;
  note?: string;
  /** 目录枚举摘要；null/缺失 = 旧条目无记录（完整性未知，需显式重解析） */
  listing?: ArchiveListingSummary | null;
  /** complete | truncated | unknown | not-applicable */
  completeness?: string;
  stoppedReason?: { code: string; message: string } | null;
  flags?: { code: string; message: string }[];
  contentReadLimited?: boolean;
  mode?: string | null;
  /** ?nested=<包内路径> 时返回的是内层压缩包的目录 */
  path?: string;
  /** 目录缓存是否就绪（false 时 entries 为空，不得当作合法空目录） */
  ready?: boolean;
  /** Bounded metadata listing returned without persisting the archive index. */
  quick?: boolean;
  /** CACHE_MISSING | NESTED_NOT_CACHED | NOT_APPLICABLE */
  reason?: string;
  /** 面向用户的未就绪说明 */
  message?: string;
}
/** 压缩包里解析出来的那个 .unitypackage（一个压缩包里可能有好几个）。 */
export interface UnityPackageInside {
  label: string;
  source: string;
  size: number;
  assets: number;
  note?: string;
}
export interface UnityPackageResponse {
  assets: UnityPackageAsset[];
  truncated?: boolean;
  /** 服务端已算好的总数/类型统计（实测返回 {assets,total,byType}），缺失时前端自行统计 */
  total?: number;
  byType?: Record<string, number>;
  /** 这个资产里包含的 .unitypackage（容器是压缩包时非空） */
  packages?: UnityPackageInside[];
  container?: string;
}

/** api.md 之外的扩展：POST /scan {dryRun:true} 只读预览（lead 已确认服务端支持） */
export interface ScanPlanItem {
  title: string;
  sourceSite: SourceSite;
  sourceItemId: string | null;
  confidence: number | null;
  assets: number;
}
export interface ScanDryRunResponse {
  items: ScanPlanItem[];
}
export interface AliasResponse {
  alias?: AvatarAliasRow;
  pendingConfirm?: boolean;
  conflictWith?: { avatarId: number; name: string } | null;
}
export interface JobActionResponse {
  job: JobRow;
}
export interface JobIdResponse {
  jobId: number;
  itemId?: number;
}

// ---------------- 索引流水线（v0.6.0 §13） ----------------
/**
 * 阶段顺序即流水线真实顺序（hash → archive → unitypackage → thumbs → meta → categorize → fts）。
 * 服务端给的是字符串，这里保留字面量便于穷举渲染，遇到未知值按原样显示（不吞）。
 */
export type PipelineStage = "hash" | "archive" | "unitypackage" | "thumbs" | "meta" | "categorize" | "fts";
export type PipelineTaskState = "queued" | "running" | "waiting_retry" | "failed" | "done" | "cancelled" | "skipped";

export interface PipelineStageStat {
  stage: PipelineStage;
  queued: number;
  running: number;
  waitingRetry: number;
  failed: number;
  done: number;
  skipped: number;
  avgMs: number | null;
}
export interface PipelineCache {
  entries: number;
  bytes: number;
  hits: number;
  /** 服务端可能给 0..1 也可能给 0..100，渲染层统一归一化 */
  hitRate: number;
  maxBytes: number;
}
export interface PipelineMemory {
  rss: number;
  heapUsed: number;
  heapTotal: number;
  external: number;
}
export interface PipelineLastError {
  at: string;
  stage: string;
  assetId: number;
  message: string;
}
/** GET /api/pipeline */
export interface PipelineOverview {
  started: boolean;
  paused: boolean;
  startedAt: string;
  running: number;
  queued: number;
  waitingRetry: number;
  failed: number;
  done: number;
  cancelled: number;
  skipped: number;
  stages: PipelineStageStat[];
  cache: PipelineCache;
  memory: PipelineMemory;
  processed: number;
  failures: number;
  lastError: PipelineLastError | null;
  limits: Record<string, unknown>;
  nonDefaultLimits: Record<string, unknown>;
}
/** GET /api/pipeline/tasks —— path/size 是服务端 join 出来的可选便利字段 */
export interface PipelineTask {
  id: number;
  asset_id: number;
  item_id: number | null;
  stage: PipelineStage | string;
  state: PipelineTaskState | string;
  priority: number;
  attempts: number;
  max_attempts: number;
  bytes_done: number;
  bytes_total: number | null;
  items_done: number;
  items_total: number | null;
  error_code: string | null;
  error: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  next_retry_at: string | null;
  path?: string | null;
  size?: number | null;
}
/** GET /api/pipeline/events —— task/asset/item 三个 id 都可能为 null（GC、守卫类事件） */
export interface PipelineEvent {
  id: number;
  at: string;
  task_id: number | null;
  asset_id: number | null;
  item_id: number | null;
  stage: string | null;
  event: string;
  detail: string | null;
}

/** api.md: GET /booth/peek → 只读预览（不落库）：BoothItemMeta 摘要 */
export interface BoothPeekResponse extends BoothItemMeta {
  inLibrary?: { itemId: number; title: string } | null;
}

export type AvatarMatchMode = AvatarMatch;
export type ViewMode = "live" | "mock";

export interface ItemQuery {
  q?: string;
  avatar?: number[];
  avatarMatch?: AvatarMatch;
  /** Include items with no avatar association in avatar-scoped material picking. */
  includeUniversal?: boolean;
  universalOnly?: boolean;
  ownedOnly?: boolean;
  site?: SourceSite | "";
  status?: ItemStatus | "";
  tag?: string;
  container?: ContainerKind | "";
  /** 是否已导入 Unity 工程（服务端按 project_imports 过滤） */
  imported?: 1 | 0;
  /** 物品分类多选（URL 键是 catIds；命中任一/全部由 categoryMatch 决定） */
  categoryIds?: string[];
  categoryMatch?: "any" | "all";
  /** 只看未分类（cat_id IS NULL，v3 起等价于分类树里的系统分类「未分类」） */
  uncategorized?: boolean;
  /** 只看有待确认的自动分类建议 */
  pendingCategory?: boolean;
  /** 标签多选（URL 键是 tags=a,b；与旧的单值 tag 并存，两者都会被服务端 OR 到同一条件上） */
  tags?: string[];
  composition?: string;
  component?: string;
  /** 多标签语义：any=命中任一（默认）；all=必须同时具有全部 */
  tagsMatch?: "any" | "all";
  /** 只看收藏（URL 键 favoriteOnly=1） */
  favoriteOnly?: boolean;
  sort?: "relevance" | "updated" | "title" | "size";
  limit?: number;
  offset?: number;
}

// ---------------- 物品分类（GET /api/categories 等，docs/categories.md §4） ----------------
/** 分类自动/建议阈值（settings：category_auto_threshold / category_suggest_threshold）。 */
export interface CategoryConfig {
  autoThreshold: number;
  suggestThreshold: number;
}
/** 单个分类的统计（与 repo.categoryStats().counts 同形）。 */
export interface CategoryStatCount {
  id: string;
  name: string;
  parentId: string | null;
  count: number;
  topCount: number;
  owned: number;
  favorite: number;
}
export interface CategoryStats {
  counts: CategoryStatCount[];
  uncategorized: number;
  pending: number;
  total: number;
  missingFiles: number;
}
/**
 * GET /api/categories/counts?<与 /api/items 相同的筛选参数> → { all, uncategorized, tops, subs }
 * 口径：**当前筛选下**的计数（分类筛选本身不参与，否则只会剩被选中的那个分类）。
 * 分类管理页用 GET /api/categories 的全局 stats，两者别混。
 */
export interface CategoryCounts {
  all: number;
  uncategorized: number;
  /** 一级分类 id → 条目数（含其下子分类的归属） */
  tops: Record<string, number>;
  /** 子分类 id → 条目数 */
  subs: Record<string, number>;
}
/** GET /api/categories/:id/impact —— 删除/合并前的影响面。 */
export interface CategoryImpact {
  /** 该分类（一级含其子分类）下的条目数 */
  items: number;
  /** 只算直接挂在该节点上的条目数（服务端给，mock 也给） */
  direct?: number;
  /** 子分类数 */
  subs: number;
  /** 引用了该分类（或该分类建议）的条目数 */
  suggestions: number;
  /** 子分类清单（服务端给） */
  children?: { id: string; name: string }[];
}
/** 扫描变更中心（M1）：一轮扫描的逐条变化类型。 */
export type PreviewChange = "new" | "unchanged" | "changed" | "missing" | "duplicate_suspected" | "unreadable" | "error";
export interface ScanPreviewCounts { total: number; new: number; unchanged: number; changed: number; missing: number; duplicate_suspected: number; unreadable: number; error: number }
export interface ScanPreviewItem {
  id: number; preview_id: number; item_key: string; path: string; path_norm: string; change: PreviewChange;
  size: number | null; mtime: string | null; prev_size: number | null; prev_mtime: string | null;
  asset_id: number | null; item_id: number | null; container: string | null; kind: string | null;
  decision: "pending" | "accept" | "skip"; applied: number; error: string | null; detail_json: string | null;
}
export interface ScanPreview {
  id: number; uid: string; root_id: number | null; path: string; path_norm: string; deep: number;
  state: string; plan_hash: string | null; truncated: number; complete: number;
  files: number; dirs: number; bytes: number; error_count: number;
  counts: ScanPreviewCounts | null; scan: { readability?: unknown; missingProposed?: boolean; reasons?: string[];
    strategy?: "quick" | "full"; fallback?: boolean; fallbackReason?: string; superseded?: number; maxDepth?: number;
    partition?: { sessionId: number; sourcePreviewId: number; index: number; total: number; maxDepth: number; rootFilesOnly: boolean };
    partitionSession?: { id: number; state: string; segmentCount: number } } | null;
  progress?: ScanJobProgress;
  error: string | null; apply_job_id: number | null;
  created_at: string; finished_at: string | null; expires_at: string | null;
  itemCounts: { total: number; accepted: number; applied: number; pending: number; failed?: number; byChange?: Record<string, number>; selectionToken?: string; ownershipReview?: number; ownershipTotal?: number };
}

/** GET /api/tags 的一条：TagRow + 被多少条目使用（契约 §4 补 itemCount）。 */
export type TagListRow = TagRow & { itemCount?: number };

/** GET /api/categories */
export interface CategoriesResponse {
  categories: CategoryNode[];
  stats: CategoryStats;
  config: CategoryConfig;
}
/** POST /api/items/category/batch */
export interface BatchCategoryResponse {
  updated: number;
  failed: { itemId: number; reason: string }[];
  requested: number;
  undoId?: number | null;
}
/** POST /api/categories/reclassify 的一条结果 */
export interface ReclassifyRow {
  itemId: number;
  categoryId: string | null;
  subCategoryId: string | null;
  confidence: number;
  level: CategoryLevel;
  applied: boolean;
  protected: boolean;
  reason: string;
}
export interface ReclassifyResponse {
  scanned: number;
  applied: number;
  suggested: number;
  cleared: number;
  skipped: number;
  protected: number;
  results: ReclassifyRow[];
  undoId?: number | null;
}
export interface LibraryMaintenanceResult {
  scope: "all" | "uncategorized"; scanned: number; matched: number; avatarLinksAdded: number;
  categoryApplied: number; categorySuggested: number; protected: number; skipped: number;
  errors: { itemId: number; message: string }[]; totalInScope: number; nextOffset: number | null;
}

// ---------------- 疑似重复（/api/duplicates*，后端契约已冻结） ----------------
/** exact=完全相同 / same-content=内容一致 / near=高度相似 */
export type DuplicateLevel = "exact" | "same-content" | "near";

/** 文件级差异里的一条（路径 + 字节数）。 */
export interface DuplicateFileDiff {
  path: string;
  size: number;
}
export interface DuplicateDiff {
  added: DuplicateFileDiff[];
  removed: DuplicateFileDiff[];
  changed: DuplicateFileDiff[];
}

/** GET /items/:id/duplicates 的一条匹配。 */
export interface DuplicateMatch {
  otherAssetId: number;
  otherItemId: number;
  otherTitle: string;
  otherPath: string;
  otherVersionKey: string | null;
  /** 0..1，四位小数 */
  similarity: number;
  level: DuplicateLevel;
  /** 中文一句话，已含"新增 2 / 删除 0 / 修改 1" */
  reason: string;
  diff: DuplicateDiff;
}
export interface ItemDuplicatesResponse {
  itemId: number;
  min: number;
  matches: DuplicateMatch[];
}

/** GET /duplicates 的库级重复组。 */
export interface DuplicateGroupItem {
  itemId: number;
  title: string;
  assetId: number;
  path: string;
  size: number;
  versionKey: string | null;
}
export interface DuplicateGroup {
  key: string;
  similarity: number;
  kind?: "exact-file" | "similar-content" | "similar-image" | "booth-version";
  items: DuplicateGroupItem[];
}
export interface DuplicateGroupsResponse {
  min: number;
  groups: DuplicateGroup[];
}

/** POST /duplicates/recompute */
export interface RecomputeResponse {
  scanned: number;
  updated: number;
}

// ---------------- 检查更新（GET /api/update-check?force=1） ----------------
/**
 * 应用自身版本的更新检查结果。契约：**永远 200**，失败也是 `ok:false`（绝不 500）。
 * ok=false 时只有 error/current/checkedAt 有意义。
 */
export interface UpdateCheckResponse {
  ok: boolean;
  /** 当前运行版本（服务端 deps.version，正常就是 package.json version） */
  current: string;
  /** 服务端完成本次检查/读缓存的时间（ISO） */
  checkedAt: string;
  /** ok=true：Release tag 去掉 v 前缀后的版本 */
  latest?: string;
  hasUpdate?: boolean;
  /** ISO 或 null */
  publishedAt?: string | null;
  /** Release 页面链接 */
  url?: string;
  /** 便携包直链（GitHub Release asset browser_download_url） */
  downloadUrl?: string | null;
  /** 便携包 SHA-256 校验文件直链（同 Release 下的 .sha256 资产） */
  sha256Url?: string | null;
  /** Release body 前 2000 字 */
  notes?: string;
  /** 便携包文件名（挑不到就是 null） */
  assetName?: string | null;
  /** 便携包字节数（挑不到就是 null） */
  assetSize?: number | null;
  /** 本次是否来自 6h 缓存 */
  fromCache?: boolean;
  /** ok=false 时的中文一行错误 */
  error?: string;
}

export interface ItemDependencyReport {
  itemId: number;
  evidenceCoverage: {
    projectRefs: "positive-only; completeness unknown";
    projectImports: "recorded-only";
    loadouts: "database-records";
  };
  avatarAssociations: Array<{ avatarId: number; avatarName: string; evidence: "catalog-association" }>;
  projectRefs: Array<{
    projectId: number;
    projectName: string;
    projectPath: string;
    filePath: string;
    guid: string;
    scannedAt: string;
    evidence: "verified-guid-match";
  }>;
  projectImports: Array<{
    projectId: number;
    projectName: string;
    projectPath: string;
    assetId: number | null;
    importedAt: string;
    evidence: "recorded-import";
  }>;
  loadouts: Array<{
    avatarId: number;
    avatarName: string;
    loadoutId: number;
    loadoutName: string;
    state: "planned" | "imported" | "verified";
    evidence: "saved-loadout";
  }>;
  safeCleanup: { conclusion: "unknown"; reason: string };
}

// ---------------- 疑似同商品（/api/items/:id/related） ----------------
/** same-product = 认成同一商品（产品名片段完全一致）；likely = 疑似（片段高度重合）。 */
export type RelatedLevel = "same-product" | "likely";

/** GET /items/:id/related 的一条匹配。 */
export interface RelatedMatch {
  itemId: number;
  title: string;
  /** 0..1，四位小数（1.0 same-product / 0.75 likely） */
  score: number;
  level: RelatedLevel;
  /** 命中的共有产品名片段（去重、按长度降序，最多 5 个） */
  shared: string[];
  /** 中文一句话，如「标题/包内文件共有「真実の穴」」 */
  reason: string;
  assetCount: number;
  imageCount: number;
}
export interface ItemRelatedResponse {
  itemId: number;
  min: number;
  matches: RelatedMatch[];
}


// ---------------- 工程"实际引用"（/api/items/:id/usage、/api/projects/:id/*usage） ----------------
/**
 * 某个工程里**真的在用**这个条目的哪些文件。
 * 与 project_imports（"登记导入"）不是一回事：这里由 project_refs 的 GUID 求交得到，
 * 没有扫描数据时 projects 为空数组（不是错误）。
 */
export interface ProjectRefUsage {
  projectId: number;
  name: string;
  path: string;
  /** 命中的文件数 */
  files: number;
  /** 命中的路径（最多 20 条，按 path 排序） */
  paths: string[];
}
export interface ItemUsageResponse {
  itemId: number;
  projects: ProjectRefUsage[];
}
/** GET /projects/:id/usage 里的一条：这个工程真的用到了哪个条目。 */
export interface ProjectUsageItem {
  itemId: number;
  title: string;
  files: number;
  paths: string[];
}
export interface ProjectUsageResponse {
  projectId: number;
  name: string;
  items: ProjectUsageItem[];
}
/** POST /projects/:id/scan-usage 的结果（扫描可能跑几十秒，remaining=true 表示预算用尽还有资产没查）。 */
export interface ScanUsageResponse {
  projectId: number;
  scannedFiles: number;
  guidCount: number;
  matchedGuids: number;
  matchedItems: number;
  matchedAssets: number;
  truncated: boolean;
  remaining: boolean;
  ms: number;
}

// ---------------- Avatar 素材工作台（task-39） ----------------
/**
 * 证据级别（后端 asset_units.avatar_json[].level，前端只做展示映射，未知值原样显示不吞）：
 *   confirmed 人工确认 > probable 结构/路径推断 > unknown 未定
 *   （旧后端可能给 strong / weak / none，同样按原样兼容显示）
 */
export type WorkbenchLevel = "confirmed" | "probable" | "unknown" | "strong" | "weak" | "none" | string;
/**
 * 打包策略（后端 asset_units.policy）：
 *   single_unitypackage 独立包 / mixed_unitypackage 混合整包（导入必带其它资源）/
 *   unknown_structure 结构未知（不可导入）/（旧值 standalone / multi_package / unknown 兼容）
 */
export type WorkbenchPolicy =
  | "single_unitypackage" | "mixed_unitypackage" | "unknown_structure"
  | "standalone" | "multi_package" | "mixed" | "unknown" | string;

export interface WorkbenchAvatarCounts {
  total: number;
  /** 已确认 */
  confirmed: number;
  /** 结构/路径推断（后端 counts.probable） */
  probable: number;
  /** 未定 */
  unknown: number;
  /** 混合整包单元数 */
  mixed: number;
  /** 兼容旧后端的 suggested 计数 */
  suggested?: number;
  /** 其它后端计数（如 byPolicy）；展示时按 key 兜底 */
  [k: string]: number | undefined;
}
export interface WorkbenchAvatar {
  id: number;
  name: string;
  kind: string | null;
  owned: number;
  coverPath: string | null;
  counts: WorkbenchAvatarCounts;
}

export interface WorkbenchEvidence {
  level: WorkbenchLevel;
  /** 一句话摘要（后端给的原文，前端不重新拼） */
  summary: string;
  /** 证据来源（title / archive_path / unitypackage_path / ...） */
  sources: string[];
}

/**
 * 工作台里的一条「素材单元」= 一个可导入的包/文件（挂在某个 item 下）。
 * unitId 缺失时由前端用 assetId/itemId/relPath 兜底生成，保证列表 key 与勾选稳定。
 */
export interface WorkbenchItem {
  unitId: string;
  itemId: number;
  assetId: number | null;
  title: string;
  sourceSite: string | null;
  sourceItemId: string | null;
  shopName: string | null;
  coverImageId: number | null;
  /** 包名（zip / .unitypackage 文件名） */
  packageName: string | null;
  /** 包内相对路径 */
  relPath: string | null;
  /** 容器路径（同一个压缩包里的多个单元共享它）——导入清单按它做互斥 */
  containerPath: string | null;
  avatarId: number | null;
  avatarName: string | null;
  avatarMatches?: { id: number; name: string; level: string }[];
  variantIds?: string[];
  assetStatus?: string | null;
  kind: string | null;
  level: WorkbenchLevel;
  evidence: WorkbenchEvidence | null;
  policy: WorkbenchPolicy;
  /** 整包风险：true = 导入这个单元会把整包里其它 Avatar 的资源也带进来 */
  mixed: boolean;
  /** 后端 importable：只有 single_unitypackage / mixed_unitypackage 为 true */
  importable: boolean;
  /** 单元解析状态：ok / partial / failed（非 ok 时 policy 会落 unknown_structure） */
  parseState: string | null;
  suggested: boolean;
  confirmed: boolean;
  error: { code: string; message: string } | null;
}

/** GET /api/workbench/units 的查询参数。 */
export interface WorkbenchItemQuery {
  itemId?: number;
  avatarId?: number;
  q?: string;
  category?: string;
  level?: string;
  policy?: string;
  itemStatus?: string;
  confirmedOnly?: boolean;
  limit?: number;
  offset?: number;
}
export interface WorkbenchItemsResponse {
  items: WorkbenchItem[];
  total: number;
}

/** 计划单元：来自 WorkbenchItem，但只保留计划需要的字段。 */
export interface ImportPlanUnit {
  unitId: string;
  itemId: number;
  assetId: number | null;
  title: string;
  packagePath: string | null;
  relPath?: string | null;
  policy: WorkbenchPolicy;
  mixed: boolean;
  suggested: boolean;
  /** 后端计划项状态：suggested（建议，需用户勾选）/ pending（待执行）/ … 原样透传 */
  state: string;
  error: { code: string; message: string } | null;
}
export interface ImportPrecheck {
  ok: boolean;
  status: string;
  warnings: string[];
  errors: { code: string; message: string }[];
}
/** 风险扫描状态（导入可靠性）：clear 干净 / warning 需确认 / blocked 禁止执行 / unknown 无从判定 */
export type RiskState = "clear" | "warning" | "blocked" | "unknown" | string;
/** 命中的文件（最多展示 20 条）：路径 / 类型 / 原因 */
export interface RiskHit { path: string; type: string; reason: string }
/** 风险扫描的范围与是否截断 */
export interface RiskScanScope {
  /** 扫描范围描述（如 "工程 Assets" / "包内条目"） */
  scope: string | null;
  truncated: boolean;
  files: number | null;
  dirs: number | null;
}
export interface PlanRisk {
  state: RiskState;
  hits: RiskHit[];
  scan: RiskScanScope;
}
/**
 * 校验覆盖度：full = 全量校验（所有期望 GUID 都查了），sampled = 抽样（只查了前 N 个）。
 * checked/expected/found/missing 是计数口径，展示时不要自己再推算。
 */
export type VerificationScope = "full" | "sampled" | "all" | string;
/**
 * 计数口径：null = 后端没给（**未知**，展示成「未提供」，绝不写成 0）；
 * 0 = 后端明确给了 0。checked/expected 是 GUID 数，不是单元数。
 */
export type VerificationCount = number | null;
export interface VerificationStats {
  scope: VerificationScope;
  checked: VerificationCount;
  expected: VerificationCount;
  found: VerificationCount;
  missing: VerificationCount;
}

/** 一次 run 的单元计数（后端 summary_json / PlanView.latestRun.summary 的扁平形状）。 */
export interface RunCounts {
  total: number | null;
  verified: number | null;
  partialSuccess: number | null;
  failed: number | null;
  unknown: number | null;
  cancelled: number | null;
}

/**
 * 计划卡上展示的「最近一次执行」：只来自同一 plan 的 latestRun，且必须与该 plan 的 run_id 一致。
 * 没有执行记录 / 绑定不一致 → null（保守未知），不拿别的 plan 或过期 run 充数。
 */
export interface PlanLatestRun {
  id: number;
  status: string;
  startedAt: string | null;
  finishedAt: string | null;
  verification: VerificationStats | null;
  /** 控制台 error 消息；null = 没读到（未知），[] = 明确 0 条 */
  consoleErrors: string[] | null;
  counts: RunCounts;
}

export interface ImportPlan {
  id: number;
  rootFolderName?: string;
  folderRenamePreview?: { status: "ready" | "skipped"; message: string; from?: string; to?: string };
  projectDiffs?: (
    | { unitId: string; state: "checked"; added: number; existing: number; conflicts: number;
        examples: { kind: "new" | "existing" | "moved" | "occupied" | "parent_file"; path: string; currentPath?: string }[] }
    | { unitId: string; state: "unavailable"; reason: string }
  )[];
  /** 计划所属条目（后端 import_plans.item_id）；跨条目建计划时后端按 item 拆成多个 PlanView。 */
  itemId: number | null;
  itemTitle?: string | null;
  state: string;
  avatarId: number | null;
  avatarName: string | null;
  projectPath: string | null;
  projectName: string | null;
  precheck: ImportPrecheck;
  units: ImportPlanUnit[];
  /** 后端若给整包风险文案就用它；没给时前端用 MIXED_WARNING 常量 */
  mixedWarning: string | null;
  runId: number | null;
  /** 提交执行后后端返回的顶层作业 id（task-42：execute 变成 Job 化，202 {jobId, planId}） */
  jobId: number | null;
  createdAt: string | null;
  error: { code: string; message: string } | null;
  /** 风险扫描（后端未提供时 state 为空串 / hits 空，UI 显示"未提供风险扫描"） */
  risk: PlanRisk;
  /** 校验覆盖度（全量/抽样 + 计数）；未执行或后端未给为 null */
  verification: VerificationStats | null;
  /** 同一 plan 的最近一次执行（与 runId 绑定）；无执行记录为 null */
  latestRun: PlanLatestRun | null;
}

/**
 * POST /api/import-plans/:id/confirm —— 202 { jobId, planId }（task-42 Job 化）。
 * **不要假设同步返回 run**：runId 可能为 null，稍后由 GET /api/import-plans/:id 给出 run_id。
 */
export interface ImportExecuteAck {
  jobId: number | null;
  planId: number;
  runId: number | null;
}

/**
 * 执行单元状态（后端契约，原样展示，**前端不新增状态、不推断转移**）：
 * planned → importing → import_command_completed → verifying → verified
 * 失败分支：partial_success / failed；无法判定：unknown
 */
export type ImportUnitState =
  | "planned" | "importing" | "import_command_completed" | "verifying"
  | "verified" | "partial_success" | "failed" | "unknown" | string;

export interface ImportRunUnit {
  unitId: string;
  itemId: number;
  title: string;
  state: ImportUnitState;
  error: { code: string; message: string } | null;
  startedAt: string | null;
  finishedAt: string | null;
  /** 该单元的校验覆盖度与计数（有就展示，没有不猜） */
  verification: VerificationStats | null;
  /** 该单元导入后读到的控制台 error 消息；null = 未提供，[] = 明确 0 条 */
  consoleErrors: string[] | null;
  locations?: { guid: string; path: string }[];
  folderRename?: { status: "renamed" | "skipped" | "unknown"; message: string; from?: string; to?: string };
}
export interface ImportRun {
  id: number;
  planId: number;
  retryFolderName?: string;
  state: string;
  units: ImportRunUnit[];
  error: { code: string; message: string } | null;
  startedAt: string | null;
  finishedAt: string | null;
  verification: VerificationStats | null;
  /** 单元计数（summary_json 扁平形状）；缺失字段为 null */
  counts: RunCounts;
  /** 控制台 error 消息；null = 未提供，[] = 明确 0 条 */
  consoleErrors: string[] | null;
}

/** GET /api/import-runs 分页响应（只读列表；total 缺失保持 null，不猜总数）。 */
export interface ImportRunPage {
  runs: ImportRun[];
  total: number | null;
  limit: number;
  offset: number;
}

// ---------------- staging（unity-staging 缓存） ----------------
export interface StagingUsage {
  bytes: number;
  files: number;
  dirs: number | null;
}
export interface StagingCleanupResult {
  dryRun: boolean;
  olderThanDays: number;
  /** 将被/已被清理的文件数与字节数 */
  files: number;
  bytes: number;
  /** 清理失败（如文件被占用）的条目数 */
  failed: number;
}


export interface MediaCacheCandidate { path: string; size: number; mtimeMs: number }
export interface MediaCacheUsage { mediaRoot: string; totalFiles: number; totalBytes: number; candidates: MediaCacheCandidate[]; protected: { referenced: number; recent: number; unknown: number; symlink: number }; scannedAt: number; blockedReason?: string }
export interface MediaCachePreview extends MediaCacheUsage { token: string; expiresAt: number }
export interface MediaCacheCleanupResult { deleted: number; failed: number; skipped: number; bytesFreed: number }

// ---------------- feature123：导入预检 / 版本关系 / 搭配清单 / 清理待办 ----------------
// 字段名与可空性来自三份已批准 spec（import-precheck §6.1/§6.2、avatar-loadouts §5/§6、cleanup-todos §6）；
// 服务端行类型由各 db/*.ts 自己定义（*Row 后缀），这里只定义 web 消费的响应形状。

/** POST /api/import/precheck 响应（只读预检；spec §6.1）。 */
export interface PrecheckResponse {
  checkedAt: string;
  budget: { maxBytes: number; maxMs: number; usedBytes: number; usedMs: number; truncated: boolean };
  results: PrecheckResult[];
}

/** 单文件预检结果；match 六字段互相独立，可同时非空。 */
export interface PrecheckResult {
  path: string;
  pathNorm: string;
  group: { rootPath: string; rootId: number | null };
  size: number;
  mtime: string;
  hash: { state: "ok" | "unknown"; sha256?: string; reason?: string };
  match: {
    exact: { itemId: number; itemTitle?: string; assetId: number; path: string; size: number; hashFresh: boolean; rehashVerified: boolean } | null;
    sameProduct: { itemId: number; sourceItemId: string; title: string; status: ItemStatus } | null;
    version: {
      relation: "newer" | "older" | "same" | "unknown";
      incomingKey: string;
      existingKey: string;
      basis: "filename" | "title";
      proven: boolean;
      existingAssetId: number;
    } | null;
    companion: { markers: string[] } | null;
    weak: {
      reason: "existing_hash_stale" | "existing_hash_unverified" | "existing_hash_mismatch" | "name_size_hint";
      assetId?: number | null;
      itemId?: number;
      itemTitle?: string;
      path?: string;
      contentMatched?: boolean;
    } | null;
    pathCollision: { itemId: number; itemTitle?: string; assetId: number; path: string; pathNorm: string; sameItem: boolean } | null;
    sameName?: { itemId: number; itemTitle: string; assetId: number; path: string; size: number | null } | null;
  };
  summary: "exact" | "version-candidate" | "companion-candidate" | "same-product" | "pathCollision" | "weak" | "unknown" | "none";
  warnings: string[];
}

/** GET /api/items/:id/version-links 的 links 元素（spec §6.2）。 */
export interface VersionLink {
  id: number;
  assetAId: number;
  assetBId: number;
  relation: "a_newer" | "b_newer" | "same" | "companion";
  basis: "filename" | "title" | "manual";
  state: "candidate" | "confirmed" | "revoked";
  evidence: unknown;
  version: number;
  createdAt: string;
  updatedAt: string;
  decidedAt: string | null;
  assets: {
    a: { id: number; path: string; size: number; mtime: string };
    b: { id: number; path: string; size: number; mtime: string };
  };
}

/** 清单项状态（手动声明，无状态机；spec §5.2）。 */
export type LoadoutState = "planned" | "imported" | "verified";

/** 搭配清单（列表项形状 + 单行响应可带的 version/createdAt；spec §6.1）。 */
export interface Loadout {
  id: number;
  avatarId: number;
  name: string;
  note: string | null;
  sort: number;
  itemCount: number;
  stateCounts: { planned: number; imported: number; verified: number };
  trashedCount: number;
  updatedAt: string;
  coverImageId?: number | null;
  coverPreviewImageId?: number | null;
  avatarVersion?: string | null;
  version?: number;
  createdAt?: string;
}

/** 清单条目（loadout_items 行 + 只读证据 + 卡片；spec §6.3）。 */
export interface LoadoutItem {
  itemId: number;
  state: LoadoutState;
  note: string | null;
  position: number;
  version: number;
  createdAt: string;
  updatedAt: string;
  evidence: {
    registered: boolean;
    referenced: boolean;
    verified: boolean;
    registeredAt: string | null;
    referencedAt: string | null;
    verifiedAt: string | null;
  };
  item: ItemCardWeb;
  packagePin?: LoadoutPackagePin | null;
  assetMetadata?: { total: number; truncated: boolean; assets: { assetId: number; path: string; size: number; kind: string; container: string; status: string; sha256: string | null; versionKey: string | null }[] };
}

/** GET /api/loadouts/:id 响应（spec §6.1）。 */
export interface LoadoutDetail {
  loadout: Loadout;
  total: number;
  stateCounts: { planned: number; imported: number; verified: number };
  visibleStateCounts: { planned: number; imported: number; verified: number };
  trashedCount: number;
  items: LoadoutItem[];
}

/** 清理待办规则（spec §3）。 */
export type CleanupRule = "missing_cover" | "missing_source" | "unlinked_model" | "missing_file";

/** local 来源策略（必填、无服务端默认；spec §3.2.1）。 */
export type LocalSourcePolicy = "exclude_local" | "include_local";

/**
 * 待办行（spec §6.1）；evidence 随 rule 变化，按服务端实际 DTO 声明（Ruling26）。
 * 旧声明对所有规则都写 imageCount 属于过宣：只有 missing_cover 有该字段。
 */
export type CleanupTodoRow =
  | { item: ItemCardWeb; rule: "missing_cover"; ignored: boolean; resolved: boolean | null; evidence: { imageCount: number } }
  | { item: ItemCardWeb; rule: "missing_source"; ignored: boolean; resolved: boolean | null; evidence: { sourceSite: string; sourceGone: number } }
  | { item: ItemCardWeb; rule: "unlinked_model"; ignored: boolean; resolved: boolean | null; evidence: { itemAvatarCount: number; assetAvatarCount: number } }
  | { item: ItemCardWeb; rule: "missing_file"; ignored: boolean; resolved: boolean | null; evidence: { missingAssetCount: number } };

/** GET /api/cleanup/todos 响应（spec §6.1）。 */
export interface CleanupTodosResponse {
  total: number;
  counts: {
    missing_cover: { total: number; ignored: number };
    missing_source: { total: number; ignored: number; localExcluded: number };
    unlinked_model: { total: number; ignored: number };
    missing_file: { total: number; ignored: number };
  };
  items: CleanupTodoRow[];
}

/** 忽略行（spec §6.2）。 */
export interface CleanupIgnore {
  itemId: number;
  rule: CleanupRule;
  note: string | null;
  ignoredAt: string;
  resolved: boolean;
  item: { id: number; title: string; status: ItemStatus };
}

/** GET /api/cleanup/ignores 响应（spec §6.2）。 */
export interface CleanupIgnoresResponse {
  total: number;
  ignores: CleanupIgnore[];
}

/** 保存筛选的结构（严格校验，未知键拒绝；spec §6.3）。 */
export interface CleanupFilter {
  rule?: CleanupRule;
  q?: string;
  avatarIds?: number[];
  categoryIds?: string[];
  ignored?: "hide" | "show" | "only";
  localSourcePolicy: LocalSourcePolicy;
  sort?: "updated" | "title";
  limit?: number;
}

/** 保存筛选行（spec §6.3）。 */
export interface CleanupFilterRow {
  id: number;
  name: string;
  filter: CleanupFilter;
  version: number;
  createdAt: string;
  updatedAt: string;
}

// ---------- Unity 一键安装（spec 2026-11-05-unity-mcp-install-design §7-§10） ----------

/** 目标依赖相对当前 manifest 的变化（spec §7）。 */
export type UnityInstallChange = "add" | "replace" | "none" | "conflict";

/** 前置条件（缺失给可操作提示；不自动安装 Python/uv）。 */
export interface UnityInstallPrerequisite {
  id: "unity_version" | "uv" | "git" | "writable" | "editor";
  status: "ok" | "missing" | "unknown" | "mismatch";
  detail: string;
}

/** POST /api/unity/install/preview 响应（只读预览，不写工程）。 */
export interface UnityInstallPreview {
  previewId: string;
  expiresAt: string;
  project: {
    path: string;
    pathNorm: string;
    name: string;
    unityVersion: string;
    manifestPath: string;
    manifestHash: string;
    projectVersionPath: string;
  };
  package: {
    id: string;
    targetVersion: string;
    targetUrl: string;
    current: null | { value: string; version: string | null; source: "git" | "local" | "registry" | "unknown" };
    change: UnityInstallChange;
  };
  diff: string;
  backup: { dir: string; files: Array<{ path: string; sha256: string; bytes: number }> };
  prerequisites: UnityInstallPrerequisite[];
  dependencyHints?: { packageId: string; spec: string; source: "registry" | "git" | "local" | "unknown"; status: "resolved" | "pending" | "missing" | "outside_project" | "invalid"; detail: string }[];
  warnings: string[];
  previewHash: string;
}

/** POST /api/unity/install/apply 响应；config_applied ≠ UPM/编译/桥接就绪。 */
export interface UnityInstallApplyResult {
  operationId: string | null;
  status: "already_installed" | "config_applied";
  manifestHash: string;
  backupDir: string | null;
  warnings: string[];
}

/** 安装操作记录（GET /api/unity/install/operations/:id）。 */
export interface UnityInstallOperation {
  operationId: string;
  projectPath: string;
  projectPathNorm: string;
  packageId: string;
  targetVersion: string;
  targetUrl: string;
  status: "previewed" | "applying" | "rolling_back" | "config_applied" | "failed" | "conflict" | "rolled_back" | "interrupted" | "cancelled";
  createdAt: string;
  updatedAt: string;
  beforeHash: string;
  afterHash: string | null;
  plannedAfterHash: string | null;
  backupDir: string;
  steps: { config: string; upm: string; compile: string; bridge: string; tool: string; server: string };
  error?: string;
}

/** GET /api/unity/install/latest：查询官方 CoplayDev/unity-mcp 最新版本。 */
export interface UnityMcpLatestRelease {
  repo: string;
  bundledVersion: string;
  latestVersion: string | null;
  tagName: string | null;
  publishedAt: string | null;
  releaseUrl: string | null;
  notes: string | null;
  checkedAt: string;
  source: "release" | "tag" | "fallback";
  error?: string;
}

/** GET /api/unity/install/status：只读磁盘与上次探测结果。 */
export interface UnityInstallStatus {
  projectPath: string;
  projectName: string;
  unityVersion: string;
  packageId: string;
  targetVersion: string;
  currentVersion?: string | null;
  currentSource?: "git" | "local" | "registry" | "unknown" | null;
  currentUrl?: string | null;
  config: "applied" | "not_applied" | "conflict";
  upm: "resolved" | "pending" | "unknown";
  compile: "ok" | "errors" | "unknown";
  bridge: "connected" | "editor_not_open" | "project_mismatch" | "unknown";
  tool: "compatible" | "incompatible" | "unknown";
  server: "connected" | "unreachable" | "unknown";
  warnings: string[];
}

/** POST /api/unity/install/probe：显式探测（工程来自已校验的 preview/op）。 */
export interface UnityInstallProbe {
  projectPath: string;
  editor: UnityEditorInfoWeb | null;
  projectMatch: boolean;
  compile: "ok" | "errors" | "unknown";
  bridge: "connected" | "editor_not_open" | "project_mismatch" | "unknown";
  tool: "compatible" | "incompatible" | "unknown";
  server: "connected" | "unreachable" | "unknown";
  warnings: string[];
}

// ---------------- 改模 AI Agent 会话 ----------------
export type UnityWritePolicy = "readonly" | "approve" | "auto";

export interface AgentApprovalRequest {
  interactionId: string;
  toolName: string;
  label: string;
  targetProject: string;
  reason?: string;
  codePreview?: string;
  argsSummary?: string;
  autoSnapshotEnabled?: boolean;
}

export interface AgentAskUserOption {
  id: string;
  label: string;
  description?: string;
}

export interface AgentAskUserRequest {
  interactionId: string;
  question: string;
  options: AgentAskUserOption[];
  allowCustom?: boolean;
  multiSelect?: boolean;
}

export interface AgentSkill {
  id: string;
  name: string;
  category: string;
  summary: string;
  triggers: string[];
  builtin: boolean;
  content: string;
}
export interface AgentAttachmentItem {
  kind: "item";
  itemId: number;
  title: string;
  titleZh?: string | null;
  coverUrl?: string | null;
}
export interface AgentAttachmentImage {
  kind: "image";
  name: string;
  mime: string;
  url?: string;
  filename?: string;
  dataUrl?: string;
}
export type AgentAttachment = AgentAttachmentItem | AgentAttachmentImage;
export interface AgentContextBreakdown {
  systemAndSkills: number;
  goal: number;
  attachmentsAndReadme: number;
  toolOutputs: number;
  history: number;
  prunedSaved: number;
  totalEstimated: number;
}
export interface AgentTokenUsage {
  promptTokens: number;
  completionTokens: number;
  reasoningTokens: number;
  reasoningExact?: boolean;
  cachedTokens?: number;
  totalTokens?: number;
  breakdown?: AgentContextBreakdown;
}
export interface AgentToolCallRecord {
  name: string;
  label?: string;
  args?: unknown;
  ok: boolean;
  status?: "running" | "done" | "error";
  summary: string;
  durationMs?: number;
  preview?: string;
  screenshotUrl?: string;
}
export type AgentGoalPhase = "active" | "paused" | "blocked" | "complete";
export type AgentGoalStepStatus = "pending" | "in_progress" | "done" | "skipped" | "blocked";
export interface AgentGoalStep {
  id: string;
  title: string;
  status: AgentGoalStepStatus;
  note?: string;
}
export interface AgentGoal {
  objective: string;
  phase: AgentGoalPhase;
  steps: AgentGoalStep[];
  maxGoalRounds: number;
  updatedAt: string;
}
export interface AgentQueuedItem {
  id: string;
  message: string;
  createdAt: string;
}
export interface AgentRunStatus {
  active: boolean;
  runId?: string;
  lastSeq: number;
  finished: boolean;
  pendingInteraction?:
    | { kind: "approval"; payload: AgentApprovalRequest }
    | { kind: "ask_user"; payload: AgentAskUserRequest }
    | null;
  queuedFollowups: AgentQueuedItem[];
  pendingSteers: AgentQueuedItem[];
}
export interface AgentThread {
  id: number;
  projectKey: string;
  projectName: string;
  title: string;
  titleLocked?: boolean;
  contextSummary?: string | null;
  compactedBeforeId?: number;
  lastPromptTokens?: number;
  totalPromptTokens?: number;
  totalCompletionTokens?: number;
  totalReasoningTokens?: number;
  messageCount?: number;
  goal?: AgentGoal | null;
  goalRevision?: number;
  contextBreakdown?: AgentContextBreakdown | null;
  createdAt: string;
  updatedAt: string;
}
export interface AgentMessage {
  id: number;
  threadId: number;
  role: "user" | "assistant" | "tool";
  content: string;
  thinking?: string | null;
  toolCalls?: AgentToolCallRecord[];
  attachments?: AgentAttachment[];
  promptTokens?: number;
  completionTokens?: number;
  reasoningTokens?: number;
  createdAt: string;
}
export interface AgentUsageTotals {
  promptTokens: number;
  completionTokens: number;
  reasoningTokens: number;
  cachedTokens: number;
  requests: number;
}
export interface AgentBalanceInfo {
  supported: boolean;
  available?: boolean;
  currency?: string;
  totalBalance?: string;
  grantedBalance?: string;
  toppedUpBalance?: string;
  note?: string;
  error?: string;
  checkedAt?: string;
}
export interface AgentQuotaResponse {
  provider: string;
  model: string;
  balance: AgentBalanceInfo;
  today: AgentUsageTotals;
  allTime: AgentUsageTotals;
  thread?: {
    id: number;
    lastPromptTokens: number;
    totalPromptTokens: number;
    totalCompletionTokens: number;
    totalReasoningTokens: number;
    compactedBeforeId: number;
    hasSummary: boolean;
    contextSummary?: string | null;
  } | null;
}

