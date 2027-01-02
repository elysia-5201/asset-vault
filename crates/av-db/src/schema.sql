-- AssetVault schema v1 — 15 core tables + FTS5(trigram)
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS library_roots (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  path TEXT NOT NULL,
  path_norm TEXT NOT NULL UNIQUE,
  mode TEXT NOT NULL DEFAULT 'index_in_place',
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS item_images (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  origin TEXT NOT NULL,
  source_url TEXT,
  file_path TEXT,
  thumb_path TEXT,
  width INTEGER, height INTEGER, bytes INTEGER,
  sha256 TEXT,
  position INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_images_item_sha ON item_images(item_id, sha256) WHERE sha256 IS NOT NULL;
CREATE INDEX IF NOT EXISTS ix_images_item ON item_images(item_id, position);

CREATE TABLE IF NOT EXISTS items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  uid TEXT NOT NULL UNIQUE,
  source_site TEXT NOT NULL DEFAULT 'local',
  source_item_id TEXT,
  source_url TEXT,
  canonical_url TEXT,
  title TEXT NOT NULL,
  title_ja TEXT,
  title_zh TEXT,
  shop_name TEXT, shop_subdomain TEXT, author TEXT,
  price_text TEXT, price_yen INTEGER,
  purchased INTEGER NOT NULL DEFAULT 0, purchased_at TEXT,
  published_at TEXT, category_name TEXT, category_parent TEXT,
  description TEXT, description_zh TEXT, adult INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'inbox',
  rating INTEGER, favorite INTEGER NOT NULL DEFAULT 0, notes TEXT,
  cover_image_id INTEGER REFERENCES item_images(id) ON DELETE RESTRICT,
  compat_declared_count INTEGER,
  id_confidence REAL, id_match_method TEXT,
  source_gone INTEGER NOT NULL DEFAULT 0,
  last_checked_at TEXT,
  -- 物品分类（v2，用户自己的分类体系，与 BOOTH 自带 category_name/category_parent 是两个维度）
  cat_id TEXT, cat_sub_id TEXT, cat_source TEXT, cat_confidence REAL,
  cat_reason TEXT, cat_evidence TEXT, cat_assigned_at TEXT,
  cat_suggest_id TEXT, cat_suggest_sub_id TEXT, cat_suggest_confidence REAL,
  cat_suggest_reason TEXT, cat_suggest_evidence TEXT, cat_suggest_at TEXT,
  is_universal INTEGER NOT NULL DEFAULT 0, universal_source TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_items_source ON items(source_site, source_item_id) WHERE source_item_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS ix_items_status ON items(status);
CREATE INDEX IF NOT EXISTS ix_items_shop ON items(shop_name);
CREATE INDEX IF NOT EXISTS ix_items_updated ON items(updated_at DESC);
CREATE INDEX IF NOT EXISTS ix_items_cat ON items(cat_id);
CREATE INDEX IF NOT EXISTS ix_items_cat_sub ON items(cat_sub_id);
CREATE INDEX IF NOT EXISTS ix_items_cat_suggest ON items(cat_suggest_id);
CREATE INDEX IF NOT EXISTS ix_items_universal ON items(is_universal) WHERE is_universal = 1;

-- 物品分类树（两层：parent_id IS NULL = 主分类）。初始内容由 migrate 从 DEFAULT_TAXONOMY 幂等播种。
CREATE TABLE IF NOT EXISTS categories (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  parent_id TEXT REFERENCES categories(id) ON DELETE RESTRICT,
  sort INTEGER NOT NULL DEFAULT 0,
  enabled INTEGER NOT NULL DEFAULT 1,
  builtin INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_categories_parent ON categories(parent_id, sort);

CREATE TABLE IF NOT EXISTS assets (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  container TEXT NOT NULL,
  path TEXT NOT NULL,
  path_norm TEXT NOT NULL UNIQUE,
  root_id INTEGER NOT NULL REFERENCES library_roots(id) ON DELETE RESTRICT,
  size INTEGER NOT NULL DEFAULT 0,
  mtime TEXT,
  sha256 TEXT,
  sha256_state TEXT NOT NULL DEFAULT 'pending',
  status TEXT NOT NULL DEFAULT 'present',
  discovered_by TEXT NOT NULL,
  first_seen TEXT NOT NULL,
  last_verified_at TEXT,
  -- v5：深度索引状态（pending|queued|running|partial|done|failed|limited）+ 索引时的内容版本（size:mtime）
  index_state TEXT NOT NULL DEFAULT 'pending',
  index_error TEXT,
  indexed_at TEXT,
  content_version TEXT,
  -- v9 追加列：目录枚举摘要（SCHEMA_VERSION 仍为 9；JSON：mode/complete/stoppedReason/flags/listedEntries/contentReadLimited）
  -- NULL = 旧条目无记录（完整性未知，需显式重解析），不冒充完整
  archive_listing TEXT
);
CREATE INDEX IF NOT EXISTS ix_assets_item ON assets(item_id);
CREATE INDEX IF NOT EXISTS ix_assets_sha ON assets(sha256) WHERE sha256 IS NOT NULL;

CREATE TABLE IF NOT EXISTS archive_entries (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  entry_path TEXT NOT NULL,
  entry_size INTEGER NOT NULL DEFAULT 0,
  is_dir INTEGER NOT NULL DEFAULT 0,
  ext TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_entries_asset_path ON archive_entries(asset_id, entry_path);

CREATE TABLE IF NOT EXISTS unitypackage_assets (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  guid TEXT NOT NULL,
  asset_path TEXT NOT NULL,
  type TEXT,
  size INTEGER,
  has_preview INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_upkg_asset_guid ON unitypackage_assets(asset_id, guid);
CREATE INDEX IF NOT EXISTS ix_upkg_path ON unitypackage_assets(asset_path);
CREATE INDEX IF NOT EXISTS ix_upkg_guid ON unitypackage_assets(guid COLLATE NOCASE);

-- 去重签名（智能查重）：每个资产一行，结构/GUID/文件哈希三路指纹 + 版本号
CREATE TABLE IF NOT EXISTS asset_signatures (
  asset_id INTEGER PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
  file_sha TEXT,
  struct_hash TEXT,
  guid_hash TEXT,
  entry_count INTEGER NOT NULL DEFAULT 0,
  total_size INTEGER NOT NULL DEFAULT 0,
  version_key TEXT,
  computed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_sig_struct ON asset_signatures(struct_hash);
CREATE INDEX IF NOT EXISTS ix_sig_guid ON asset_signatures(guid_hash);
CREATE INDEX IF NOT EXISTS ix_sig_sha ON asset_signatures(file_sha);

CREATE TABLE IF NOT EXISTS avatars (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL,
  name_norm TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL DEFAULT 'avatar',
  booth_item_id TEXT,
  cover_path TEXT,
  owned INTEGER NOT NULL DEFAULT 0,
  sort INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS avatar_aliases (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  avatar_id INTEGER NOT NULL REFERENCES avatars(id) ON DELETE CASCADE,
  alias TEXT NOT NULL,
  alias_norm TEXT NOT NULL UNIQUE,
  lang TEXT,
  source TEXT NOT NULL DEFAULT 'user'
);
CREATE INDEX IF NOT EXISTS ix_alias_avatar ON avatar_aliases(avatar_id);

CREATE TABLE IF NOT EXISTS item_avatars (
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  avatar_id INTEGER NOT NULL REFERENCES avatars(id) ON DELETE CASCADE,
  match TEXT NOT NULL DEFAULT 'any',
  confidence REAL NOT NULL DEFAULT 0,
  evidence TEXT,
  source TEXT NOT NULL DEFAULT 'auto',
  PRIMARY KEY (item_id, avatar_id)
);
CREATE INDEX IF NOT EXISTS ix_item_avatars_avatar ON item_avatars(avatar_id);

-- v17: 未登记素体发现与低置信度候选（不污染 item_avatars 既有不变量）
CREATE TABLE IF NOT EXISTS item_avatar_candidates (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  avatar_id INTEGER REFERENCES avatars(id) ON DELETE CASCADE,
  canonical_key TEXT,
  display_name TEXT NOT NULL,
  booth_item_id TEXT,
  confidence REAL NOT NULL DEFAULT 0,
  source TEXT NOT NULL,
  evidence_json TEXT,
  state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','accepted','dismissed')),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_avatar_cand_item ON item_avatar_candidates(item_id, state);
CREATE UNIQUE INDEX IF NOT EXISTS ux_avatar_cand_item_key ON item_avatar_candidates(item_id, IFNULL(canonical_key, LOWER(display_name)));

CREATE TABLE IF NOT EXISTS asset_avatars (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  avatar_id INTEGER NOT NULL REFERENCES avatars(id) ON DELETE CASCADE,
  entry_prefix TEXT,
  confidence REAL NOT NULL DEFAULT 0,
  evidence TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_asset_avatar_prefix ON asset_avatars(asset_id, avatar_id, IFNULL(entry_prefix, ''));

CREATE TABLE IF NOT EXISTS tags (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL, namespace TEXT, color TEXT, sort INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_tags_ns_name ON tags(IFNULL(namespace, ''), name);

CREATE TABLE IF NOT EXISTS item_tags (
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  source TEXT NOT NULL DEFAULT 'manual',
  PRIMARY KEY (item_id, tag_id)
);

CREATE TABLE IF NOT EXISTS collections (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE, kind TEXT NOT NULL DEFAULT 'manual', query TEXT, sort INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS collection_items (
  collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  position INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (collection_id, item_id)
);

CREATE TABLE IF NOT EXISTS projects (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL, path TEXT NOT NULL, path_norm TEXT NOT NULL UNIQUE,
  unity_version TEXT, last_scan_at TEXT, created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS project_imports (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  asset_id INTEGER REFERENCES assets(id) ON DELETE RESTRICT,
  imported_at TEXT NOT NULL, note TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_proj_item_asset ON project_imports(project_id, item_id, IFNULL(asset_id, 0));

-- 工程**实际引用**（project_imports 是"登记导入"，不代表工程里真的有）
-- 一行 = 一个 GUID 同时出现在某素材包里 + 该工程 Assets/ 下；由 POST /projects/:id/scan-usage 整表替换。
CREATE TABLE IF NOT EXISTS project_refs (
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL,
  guid TEXT NOT NULL,
  file_path TEXT,
  scanned_at TEXT NOT NULL,
  PRIMARY KEY (project_id, item_id, guid)
);
CREATE INDEX IF NOT EXISTS ix_pref_project ON project_refs(project_id);
CREATE INDEX IF NOT EXISTS ix_pref_item ON project_refs(item_id);

CREATE TABLE IF NOT EXISTS jobs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  item_id INTEGER REFERENCES items(id) ON DELETE CASCADE,
  payload TEXT,
  state TEXT NOT NULL DEFAULT 'queued',
  attempts INTEGER NOT NULL DEFAULT 0,
  priority INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  created_at TEXT NOT NULL, started_at TEXT, finished_at TEXT,
  -- v6 租约/心跳：只是 jobs 状态机的**辅助元数据**，不新增状态、不改变转移表。
  -- holder=实例身份（host#pid#rand）；lease_until=租约到期（ISO UTC，NULL=旧库未领取）；
  -- lease_token=fencing token（每次领取/接管+1，旧持有者的迟到写入按它被 CAS 拒绝）；heartbeat_at=最近一次续租。
  holder TEXT, lease_until TEXT, lease_token INTEGER NOT NULL DEFAULT 0, heartbeat_at TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_jobs_inflight ON jobs(item_id, kind)
  WHERE item_id IS NOT NULL AND state IN ('queued','resolving','fetching','materializing','indexing','matching','releasing','releasing_done','paused');
CREATE INDEX IF NOT EXISTS ix_jobs_state ON jobs(state, priority DESC, id);
CREATE INDEX IF NOT EXISTS ix_jobs_lease ON jobs(state, lease_until);

CREATE TABLE IF NOT EXISTS job_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  job_id INTEGER NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
  at TEXT NOT NULL, from_state TEXT, to_state TEXT NOT NULL, event TEXT NOT NULL, detail TEXT
);
CREATE INDEX IF NOT EXISTS ix_job_events_job ON job_events(job_id, id);

CREATE TABLE IF NOT EXISTS source_snapshots (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  captured_at TEXT NOT NULL, provider TEXT NOT NULL,
  json_hash TEXT, files_json TEXT, price_text TEXT, image_urls_json TEXT
);
CREATE INDEX IF NOT EXISTS ix_snapshots_item ON source_snapshots(item_id, id DESC);

CREATE TABLE IF NOT EXISTS updates (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  detected_at TEXT NOT NULL, kind TEXT NOT NULL, detail_json TEXT,
  applied INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ix_updates_item ON updates(item_id, applied);

CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS audit_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at TEXT NOT NULL, actor TEXT NOT NULL DEFAULT 'user', action TEXT NOT NULL,
  entity TEXT NOT NULL, entity_id TEXT, before_json TEXT, after_json TEXT
);
CREATE INDEX IF NOT EXISTS ix_audit_ownership ON audit_log(entity_id) WHERE action='item.asset_ownership_split';
CREATE INDEX IF NOT EXISTS ix_audit_scan_ownership ON audit_log(entity_id) WHERE action='asset.scan_ownership_confirmed';

-- ===== 扫描变更中心（M1）：持久化预览 + 应用批次 =====
-- 一轮扫描 = 一个 preview：先把「这次会变成什么」落库供确认，用户勾选后再 apply。
-- 只做登记/索引/标记缺失，**不移动、不删除原始文件**，也不自动合并重复项。
CREATE TABLE IF NOT EXISTS scan_previews (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  uid TEXT NOT NULL UNIQUE,
  root_id INTEGER REFERENCES library_roots(id) ON DELETE SET NULL,
  path TEXT NOT NULL,
  path_norm TEXT NOT NULL,
  deep INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL DEFAULT 'scanning',
  plan_hash TEXT,
  generator_version INTEGER NOT NULL DEFAULT 1,
  truncated INTEGER NOT NULL DEFAULT 0,
  complete INTEGER NOT NULL DEFAULT 0,
  files INTEGER NOT NULL DEFAULT 0,
  dirs INTEGER NOT NULL DEFAULT 0,
  bytes INTEGER NOT NULL DEFAULT 0,
  error_count INTEGER NOT NULL DEFAULT 0,
  counts_json TEXT,
  scan_json TEXT,
  error TEXT,
  apply_job_id INTEGER,
  created_at TEXT NOT NULL,
  finished_at TEXT,
  expires_at TEXT
);
-- 幂等：同一「根路径 + 深度」同时只允许一个活跃预览（重复创建返回已有的一条）
CREATE UNIQUE INDEX IF NOT EXISTS ux_preview_active ON scan_previews(path_norm, deep)
  WHERE state IN ('scanning','ready','partial','applying');
CREATE INDEX IF NOT EXISTS ix_preview_state ON scan_previews(state, id DESC);

CREATE TABLE IF NOT EXISTS scan_preview_items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  preview_id INTEGER NOT NULL REFERENCES scan_previews(id) ON DELETE CASCADE,
  item_key TEXT NOT NULL,
  path TEXT NOT NULL,
  path_norm TEXT NOT NULL,
  change TEXT NOT NULL,
  size INTEGER, mtime TEXT,
  prev_size INTEGER, prev_mtime TEXT,
  asset_id INTEGER, item_id INTEGER,
  container TEXT, kind TEXT,
  decision TEXT NOT NULL DEFAULT 'pending',
  applied INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  detail_json TEXT,
  created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_preview_item ON scan_preview_items(preview_id, item_key);
CREATE INDEX IF NOT EXISTS ix_preview_item_filter ON scan_preview_items(preview_id, change, id);
CREATE INDEX IF NOT EXISTS ix_preview_item_applied ON scan_preview_items(preview_id, applied);

CREATE TABLE IF NOT EXISTS scan_preview_errors (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  preview_id INTEGER NOT NULL REFERENCES scan_previews(id) ON DELETE CASCADE,
  at TEXT NOT NULL, stage TEXT NOT NULL, path TEXT, code TEXT, message TEXT
);
CREATE INDEX IF NOT EXISTS ix_preview_err ON scan_preview_errors(preview_id, id);

CREATE TABLE IF NOT EXISTS scan_apply_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  preview_id INTEGER NOT NULL REFERENCES scan_previews(id) ON DELETE CASCADE,
  job_id INTEGER,
  idempotency_key TEXT,
  state TEXT NOT NULL DEFAULT 'running',
  requested INTEGER NOT NULL DEFAULT 0,
  applied INTEGER NOT NULL DEFAULT 0,
  failed INTEGER NOT NULL DEFAULT 0,
  stale INTEGER NOT NULL DEFAULT 0,
  skipped INTEGER NOT NULL DEFAULT 0,
  detail_json TEXT,
  created_at TEXT NOT NULL, finished_at TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_apply_idem ON scan_apply_runs(preview_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS ix_apply_preview ON scan_apply_runs(preview_id, id DESC);

-- ===== 深度索引流水线（v5）=====
-- 一条 = 一个资产的一个处理阶段（hash/archive/unitypackage/thumbs/meta/categorize/fts）。
-- pipeline worker 用 CAS 领取；depends_on 显式表达阶段依赖，避免隐式等待死锁。
CREATE TABLE IF NOT EXISTS index_tasks (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  item_id INTEGER,
  stage TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'queued',
  priority INTEGER NOT NULL DEFAULT 0,
  attempts INTEGER NOT NULL DEFAULT 0,
  max_attempts INTEGER NOT NULL DEFAULT 3,
  depends_on INTEGER,
  fingerprint TEXT,
  version_key TEXT,
  bytes_done INTEGER NOT NULL DEFAULT 0,
  bytes_total INTEGER NOT NULL DEFAULT 0,
  items_done INTEGER NOT NULL DEFAULT 0,
  items_total INTEGER NOT NULL DEFAULT 0,
  error_code TEXT,
  error TEXT,
  created_at TEXT NOT NULL,
  started_at TEXT,
  finished_at TEXT,
  next_retry_at TEXT,
  -- v7 租约围栏：owner=领取者实例；lease_token=每次领取/接管+1（旧持有者按它被 CAS 拒绝）；
  -- job_id=顶层作业 id（reap 时按 job 重置其 running 子任务；旧行为 NULL）。
  owner TEXT,
  lease_token INTEGER NOT NULL DEFAULT 0,
  job_id INTEGER
);
-- 同一资产的同一阶段同时只允许一条活跃任务（排队/运行/等待重试）→ 天然去重
CREATE UNIQUE INDEX IF NOT EXISTS ux_index_task_active ON index_tasks(asset_id, stage)
  WHERE state IN ('queued','running','waiting_retry');
CREATE INDEX IF NOT EXISTS ix_index_task_pick ON index_tasks(state, stage, priority DESC, id);
CREATE INDEX IF NOT EXISTS ix_index_task_asset ON index_tasks(asset_id, stage);
CREATE INDEX IF NOT EXISTS ix_index_task_dep ON index_tasks(depends_on);
CREATE INDEX IF NOT EXISTS ix_index_task_job ON index_tasks(job_id, state);

-- 流水线诊断事件（崩溃恢复、取消、超限降级、缓存命中/失效都留痕；只增不改）
CREATE TABLE IF NOT EXISTS pipeline_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at TEXT NOT NULL,
  task_id INTEGER,
  asset_id INTEGER,
  item_id INTEGER,
  stage TEXT,
  event TEXT NOT NULL,
  detail TEXT
);
CREATE INDEX IF NOT EXISTS ix_pipeline_events_at ON pipeline_events(id DESC);
CREATE INDEX IF NOT EXISTS ix_pipeline_events_asset ON pipeline_events(asset_id, id);

-- 派生缓存索引（v5）：缓存本体是 data/cache/<kind>/<key>.json；这里只存元数据，
-- 便于统计命中率、按 LRU 淘汰与"写到一半不算有效"的原子替换审计。
CREATE TABLE IF NOT EXISTS cache_entries (
  key TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  content_sha TEXT,
  version_key TEXT NOT NULL,
  file_path TEXT NOT NULL,
  bytes INTEGER NOT NULL DEFAULT 0,
  hits INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL DEFAULT 'ready',
  -- v6：weak=身份来自 size/mtime 的弱候选（内容未必相同），供缓存诊断/淘汰区分强键与弱键。
  weak INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  last_used_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_cache_kind ON cache_entries(kind, last_used_at);

-- ===== 容器/资源单元 + 导入计划/执行（v8，工作台）=====
-- asset_units：一个资产内可独立识别的资源单元（unitypackage 本体，或压缩包里的一个 .unitypackage）。
-- mixed 单元仍指向**原始整包**（importable=1，policy=mixed_unitypackage），绝不产生筛选包。
CREATE TABLE IF NOT EXISTS asset_units (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  item_id INTEGER,
  rel_path TEXT NOT NULL,
  format TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  size INTEGER NOT NULL DEFAULT 0,
  fingerprint TEXT,
  policy TEXT NOT NULL DEFAULT 'unknown_structure',
  importable INTEGER NOT NULL DEFAULT 0,
  parse_state TEXT NOT NULL DEFAULT 'ok',
  parse_error TEXT,
  avatar_json TEXT,
  evidence_json TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(asset_id, rel_path)
);
CREATE INDEX IF NOT EXISTS ix_asset_units_item ON asset_units(item_id);
CREATE INDEX IF NOT EXISTS ix_asset_units_policy ON asset_units(policy, importable);

-- 单元之间的关系建议（伴生/变体）；confirmed 只在有显式证据时由上层置位
CREATE TABLE IF NOT EXISTS unit_relations (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  from_unit_id INTEGER NOT NULL REFERENCES asset_units(id) ON DELETE CASCADE,
  to_unit_id INTEGER NOT NULL REFERENCES asset_units(id) ON DELETE CASCADE,
  type TEXT NOT NULL,
  evidence TEXT,
  confidence TEXT NOT NULL DEFAULT 'probable',
  confirmed INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  UNIQUE(from_unit_id, to_unit_id, type)
);
CREATE INDEX IF NOT EXISTS ix_unit_relations_to ON unit_relations(to_unit_id);

-- 导入计划：一次"用户确认后要导入 Unity 工程"的快照（含指纹与 precheck）
CREATE TABLE IF NOT EXISTS import_plans (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  project_path TEXT NOT NULL,
  policy TEXT,
  status TEXT NOT NULL DEFAULT 'ready',
  user_confirmed INTEGER NOT NULL DEFAULT 0,
  precheck_json TEXT,
  -- v9：风险扫描摘要与状态（ok/warning/unknown/blocked；未知必须人工确认）
  risk_json TEXT,
  risk_state TEXT,
  -- task-2（可加列，不改 schema 版本）：建计划时的源文件物理快照（全内容 sha256；建后只读，执行前比对）
  source_snapshot_json TEXT,
  created_at TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS ix_import_plans_item ON import_plans(item_id);

-- 计划条目：每单元独立状态；path 永远指向原始资产（整包/原容器），不指向任何筛选产物
CREATE TABLE IF NOT EXISTS import_plan_items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  plan_id INTEGER NOT NULL REFERENCES import_plans(id) ON DELETE CASCADE,
  unit_id INTEGER NOT NULL REFERENCES asset_units(id) ON DELETE CASCADE,
  asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  policy TEXT,
  fingerprint TEXT,
  status TEXT NOT NULL DEFAULT 'pending',
  error TEXT,
  UNIQUE(plan_id, unit_id)
);
CREATE INDEX IF NOT EXISTS ix_import_plan_items_plan ON import_plan_items(plan_id, status);

-- 执行批次与逐单元状态（import_command_completed 只代表 Unity 接受了命令，验证另算）
CREATE TABLE IF NOT EXISTS import_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  plan_id INTEGER NOT NULL REFERENCES import_plans(id) ON DELETE CASCADE,
  project_id INTEGER,
  project_path TEXT,
  status TEXT NOT NULL DEFAULT 'running',
  started_at TEXT NOT NULL,
  finished_at TEXT,
  console_errors TEXT,
  summary_json TEXT,
  -- v9：验证覆盖（all/sampled）与 GUID 覆盖计数；verified 仅当 missing=0 且无 console error
  verification_scope TEXT,
  checked_count INTEGER NOT NULL DEFAULT 0,
  expected_count INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ix_import_runs_plan ON import_runs(plan_id, id DESC);

CREATE TABLE IF NOT EXISTS import_run_items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id INTEGER NOT NULL REFERENCES import_runs(id) ON DELETE CASCADE,
  plan_item_id INTEGER NOT NULL REFERENCES import_plan_items(id) ON DELETE CASCADE,
  unit_id INTEGER NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending',
  started_at TEXT,
  finished_at TEXT,
  error TEXT,
  detail_json TEXT,
  UNIQUE(run_id, plan_item_id)
);
CREATE INDEX IF NOT EXISTS ix_import_run_items_run ON import_run_items(run_id, status);

-- v9：Unity staging 台账（只登记本服务在 dataDir/unity-staging 下创建的文件；清理只删登记行）
CREATE TABLE IF NOT EXISTS staging_files (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  path_norm TEXT NOT NULL UNIQUE,
  path TEXT NOT NULL,
  size INTEGER NOT NULL DEFAULT 0,
  plan_id INTEGER,
  run_id INTEGER,
  job_id INTEGER,
  state TEXT NOT NULL DEFAULT 'in_use',
  created_at TEXT NOT NULL,
  last_used_at TEXT NOT NULL,
  cleanup_error TEXT,
  cleanup_attempts INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ix_staging_state ON staging_files(state, last_used_at);
CREATE INDEX IF NOT EXISTS ix_staging_run ON staging_files(run_id);

-- 全文检索：trigram 支持中日文子串（>=3 字符走 FTS，<3 字符回退 LIKE）
CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
  title, shop_name, author, description, notes, tags_text,
  tokenize='trigram'
);

-- Search 2.0 derived data. The old index remains available during backfill.
CREATE TABLE IF NOT EXISTS search_documents (
  item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
  title_key TEXT NOT NULL,
  path_limited INTEGER NOT NULL DEFAULT 0,
  version INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_search_title ON search_documents(title_key);
CREATE INDEX IF NOT EXISTS ix_search_limited_path ON search_documents(item_id) WHERE path_limited=1;
CREATE INDEX IF NOT EXISTS ix_items_title_search ON items(title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS ix_items_search_page ON items(id, status, favorite, updated_at, cat_id, cat_sub_id);
CREATE VIRTUAL TABLE IF NOT EXISTS search_text_fts USING fts5(
  title, tags, author, description, files, contents, tokenize='trigram'
);
CREATE VIRTUAL TABLE IF NOT EXISTS search_terms_fts USING fts5(
  title, tags, author, description, files, contents, typos, formats, tokenize='unicode61'
);
CREATE TABLE IF NOT EXISTS search_dirty (
  item_id INTEGER PRIMARY KEY,
  failures INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  refresh_only INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ix_search_dirty_changed ON search_dirty(item_id) WHERE refresh_only=0;
CREATE TABLE IF NOT EXISTS search_lexicon (
  id TEXT PRIMARY KEY,
  concept_json TEXT NOT NULL
);

CREATE TRIGGER IF NOT EXISTS search_items_insert AFTER INSERT ON items BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) VALUES(new.id);
END;
CREATE TRIGGER IF NOT EXISTS search_items_update AFTER UPDATE OF title,title_ja,author,shop_name,description,notes ON items BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) VALUES(new.id);
END;
CREATE TRIGGER IF NOT EXISTS search_items_delete AFTER DELETE ON items BEGIN
  DELETE FROM search_documents WHERE item_id=old.id;
  DELETE FROM search_text_fts WHERE rowid=old.id;
  DELETE FROM search_terms_fts WHERE rowid=old.id;
  DELETE FROM search_dirty WHERE item_id=old.id;
END;
CREATE TRIGGER IF NOT EXISTS search_item_tags_insert AFTER INSERT ON item_tags BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) VALUES(new.item_id);
END;
CREATE TRIGGER IF NOT EXISTS search_item_tags_delete AFTER DELETE ON item_tags BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT old.item_id WHERE EXISTS (SELECT 1 FROM items WHERE id=old.item_id);
END;
CREATE TRIGGER IF NOT EXISTS search_item_tags_update AFTER UPDATE OF item_id,tag_id ON item_tags BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) VALUES(old.item_id),(new.item_id);
END;
CREATE TRIGGER IF NOT EXISTS search_tags_rename AFTER UPDATE OF name,namespace ON tags BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM item_tags WHERE tag_id=new.id;
END;
CREATE TRIGGER IF NOT EXISTS search_assets_insert AFTER INSERT ON assets BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) VALUES(new.item_id);
END;
CREATE TRIGGER IF NOT EXISTS search_assets_update AFTER UPDATE OF item_id,path,path_norm,status,content_version,index_state ON assets BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) VALUES(old.item_id),(new.item_id);
END;
CREATE TRIGGER IF NOT EXISTS search_assets_delete AFTER DELETE ON assets BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT old.item_id WHERE EXISTS (SELECT 1 FROM items WHERE id=old.item_id);
END;
CREATE TRIGGER IF NOT EXISTS search_archive_insert AFTER INSERT ON archive_entries BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=new.asset_id;
END;
CREATE TRIGGER IF NOT EXISTS search_archive_update AFTER UPDATE OF entry_path,ext ON archive_entries BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=new.asset_id;
END;
CREATE TRIGGER IF NOT EXISTS search_archive_delete AFTER DELETE ON archive_entries BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=old.asset_id;
END;
CREATE TRIGGER IF NOT EXISTS search_unity_insert AFTER INSERT ON unitypackage_assets BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=new.asset_id;
END;
CREATE TRIGGER IF NOT EXISTS search_unity_update AFTER UPDATE OF asset_path,type ON unitypackage_assets BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=new.asset_id;
END;
CREATE TRIGGER IF NOT EXISTS search_unity_delete AFTER DELETE ON unitypackage_assets BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=old.asset_id;
END;
CREATE TRIGGER IF NOT EXISTS search_unit_insert AFTER INSERT ON asset_units BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=new.asset_id;
END;
CREATE TRIGGER IF NOT EXISTS search_unit_update AFTER UPDATE OF asset_id,rel_path ON asset_units BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id IN (old.asset_id,new.asset_id);
END;
CREATE TRIGGER IF NOT EXISTS search_unit_delete AFTER DELETE ON asset_units BEGIN
  INSERT OR REPLACE INTO search_dirty(item_id) SELECT item_id FROM assets WHERE id=old.asset_id;
END;
CREATE INDEX IF NOT EXISTS ix_project_imports_item ON project_imports(item_id);
CREATE INDEX IF NOT EXISTS ix_item_avatars_search ON item_avatars(avatar_id,match,item_id);
CREATE INDEX IF NOT EXISTS ix_item_tags_search ON item_tags(tag_id,item_id);

-- ===== v10：导入预检/版本关系（import-precheck §5.1/§5.2/§5.4）=====
-- 同一 item 内两个 asset 的版本/配套关系；规范顺序 asset_a_id < asset_b_id 避免 (A,B)/(B,A) 重复行
CREATE TABLE IF NOT EXISTS asset_version_links (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  asset_a_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  asset_b_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  relation TEXT NOT NULL CHECK (relation IN ('a_newer','b_newer','same','companion')),
  basis TEXT NOT NULL CHECK (basis IN ('filename','title','manual')),
  evidence_json TEXT,
  state TEXT NOT NULL DEFAULT 'candidate' CHECK (state IN ('candidate','confirmed','revoked')),
  version INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  decided_at TEXT,
  CHECK (asset_a_id < asset_b_id),
  UNIQUE (asset_a_id, asset_b_id)
);
CREATE INDEX IF NOT EXISTS ix_avlink_item ON asset_version_links(item_id, state);
CREATE INDEX IF NOT EXISTS ix_avlink_a ON asset_version_links(asset_a_id);
CREATE INDEX IF NOT EXISTS ix_avlink_b ON asset_version_links(asset_b_id);

-- Append-only record of changes made to version relationships. This deliberately
-- records metadata only; it never snapshots, replaces, or rewrites source files.
CREATE TABLE IF NOT EXISTS asset_version_link_history (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  link_id INTEGER NOT NULL,
  event_type TEXT NOT NULL CHECK (event_type IN ('created','updated','rollback')),
  changed_at TEXT NOT NULL,
  before_json TEXT,
  after_json TEXT,
  rollback_of INTEGER
);
CREATE INDEX IF NOT EXISTS ix_avlink_history_item ON asset_version_link_history(item_id, id DESC);
CREATE INDEX IF NOT EXISTS ix_avlink_history_link ON asset_version_link_history(link_id, id DESC);
CREATE TRIGGER IF NOT EXISTS trg_avlink_history_ins
AFTER INSERT ON asset_version_links
FOR EACH ROW
BEGIN
  INSERT INTO asset_version_link_history(item_id,link_id,event_type,changed_at,before_json,after_json)
  VALUES(NEW.item_id,NEW.id,'created',NEW.created_at,NULL,
    json_object('relation',NEW.relation,'basis',NEW.basis,'state',NEW.state,'version',NEW.version,
      'updatedAt',NEW.updated_at,'decidedAt',NEW.decided_at,'evidence',NEW.evidence_json,
      'assetAId',NEW.asset_a_id,'assetBId',NEW.asset_b_id));
END;
CREATE TRIGGER IF NOT EXISTS trg_avlink_history_upd
AFTER UPDATE OF relation,basis,evidence_json,state,version,updated_at,decided_at ON asset_version_links
FOR EACH ROW
WHEN OLD.relation IS NOT NEW.relation OR OLD.basis IS NOT NEW.basis OR OLD.evidence_json IS NOT NEW.evidence_json
  OR OLD.state IS NOT NEW.state OR OLD.version IS NOT NEW.version OR OLD.updated_at IS NOT NEW.updated_at
  OR OLD.decided_at IS NOT NEW.decided_at
BEGIN
  INSERT INTO asset_version_link_history(item_id,link_id,event_type,changed_at,before_json,after_json)
  VALUES(NEW.item_id,NEW.id,'updated',NEW.updated_at,
    json_object('relation',OLD.relation,'basis',OLD.basis,'state',OLD.state,'version',OLD.version,
      'updatedAt',OLD.updated_at,'decidedAt',OLD.decided_at,'evidence',OLD.evidence_json,
      'assetAId',OLD.asset_a_id,'assetBId',OLD.asset_b_id),
    json_object('relation',NEW.relation,'basis',NEW.basis,'state',NEW.state,'version',NEW.version,
      'updatedAt',NEW.updated_at,'decidedAt',NEW.decided_at,'evidence',NEW.evidence_json,
      'assetAId',NEW.asset_a_id,'assetBId',NEW.asset_b_id));
END;

-- 同一 item 的数据库级约束（CHECK 不能子查询；assets 无 (item_id,id) 唯一索引）
CREATE TRIGGER IF NOT EXISTS trg_avlink_same_item_ins
BEFORE INSERT ON asset_version_links
FOR EACH ROW
WHEN (SELECT item_id FROM assets WHERE id = NEW.asset_a_id) IS NOT NEW.item_id
  OR (SELECT item_id FROM assets WHERE id = NEW.asset_b_id) IS NOT NEW.item_id
BEGIN
  SELECT RAISE(ABORT, 'asset_version_links: both assets must belong to item_id');
END;

CREATE TRIGGER IF NOT EXISTS trg_avlink_same_item_upd
BEFORE UPDATE OF item_id, asset_a_id, asset_b_id ON asset_version_links
FOR EACH ROW
WHEN (SELECT item_id FROM assets WHERE id = NEW.asset_a_id) IS NOT NEW.item_id
  OR (SELECT item_id FROM assets WHERE id = NEW.asset_b_id) IS NOT NEW.item_id
BEGIN
  SELECT RAISE(ABORT, 'asset_version_links: both assets must belong to item_id');
END;

-- stage 回执表（技术回执：nonce 消费与已入库指针重放；不暴露产品 API）
CREATE TABLE IF NOT EXISTS import_stage_commits (
  nonce TEXT PRIMARY KEY,
  token_hash TEXT NOT NULL,
  decision TEXT NOT NULL CHECK (decision IN ('import','skip')),
  item_id INTEGER REFERENCES items(id) ON DELETE SET NULL,
  asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_stage_commits_created ON import_stage_commits(created_at);

-- ===== v10：按模型搭配清单（avatar-loadouts §5.1/§5.2）=====
CREATE TABLE IF NOT EXISTS loadouts (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  avatar_id INTEGER NOT NULL REFERENCES avatars(id) ON DELETE CASCADE,
  name TEXT NOT NULL COLLATE NOCASE,
  note TEXT,
  cover_image_id INTEGER,
  avatar_version TEXT CHECK (avatar_version IS NULL OR length(avatar_version) <= 80),
  sort INTEGER NOT NULL DEFAULT 0,
  version INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (avatar_id, name)
);
CREATE INDEX IF NOT EXISTS ix_loadouts_avatar ON loadouts(avatar_id, sort, id);

CREATE TABLE IF NOT EXISTS loadout_items (
  loadout_id INTEGER NOT NULL REFERENCES loadouts(id) ON DELETE CASCADE,
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  state TEXT NOT NULL DEFAULT 'planned' CHECK (state IN ('planned','imported','verified')),
  note TEXT,
  package_pin_json TEXT,
  position INTEGER NOT NULL DEFAULT 0,
  version INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  deleted_at TEXT,
  PRIMARY KEY (loadout_id, item_id)
);
CREATE INDEX IF NOT EXISTS ix_loadout_items_item ON loadout_items(item_id);
CREATE INDEX IF NOT EXISTS ix_loadout_items_state ON loadout_items(loadout_id, state, position, item_id);
CREATE INDEX IF NOT EXISTS ix_loadout_items_live ON loadout_items(loadout_id, deleted_at, position, item_id);

CREATE TABLE IF NOT EXISTS loadout_import_plans (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  loadout_id INTEGER NOT NULL REFERENCES loadouts(id) ON DELETE CASCADE,
  plan_id INTEGER NOT NULL UNIQUE REFERENCES import_plans(id) ON DELETE CASCADE,
  loadout_version INTEGER NOT NULL,
  avatar_version TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_loadout_import_plans_loadout ON loadout_import_plans(loadout_id, id DESC);

-- ===== v10：整理待办（cleanup-todos §5.1/§5.2）=====
CREATE TABLE IF NOT EXISTS cleanup_ignores (
  item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  rule TEXT NOT NULL CHECK (rule IN ('missing_cover','missing_source','unlinked_model','missing_file')),
  note TEXT,
  ignored_at TEXT NOT NULL,
  PRIMARY KEY (item_id, rule)
);
CREATE INDEX IF NOT EXISTS ix_cleanup_ignores_rule ON cleanup_ignores(rule, ignored_at);

CREATE TABLE IF NOT EXISTS cleanup_saved_filters (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL COLLATE NOCASE UNIQUE,
  filter_json TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

-- ===== v11：可撤销操作 =====
CREATE TABLE IF NOT EXISTS undo_operations (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  label TEXT NOT NULL,
  created_at TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'available',
  payload_json TEXT NOT NULL,
  applied_by TEXT,
  undone_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_undo_operations_status ON undo_operations(status, id DESC);
CREATE TABLE IF NOT EXISTS undo_operation_chunks (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  operation_id INTEGER NOT NULL REFERENCES undo_operations(id) ON DELETE CASCADE,
  payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_undo_operation_chunks ON undo_operation_chunks(operation_id, id);
