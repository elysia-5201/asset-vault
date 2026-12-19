import type { Repo } from "../db/repo";
import { AppError } from "../../../../packages/core/src/contracts";

type Row = Record<string, unknown>;
export interface UndoChange {
  table: "assets" | "items" | "item_tags" | "item_avatars" | "item_images" | "asset_version_links"
    | "asset_version_link_history" | "project_imports" | "project_refs" | "import_plans";
  key: Row;
  before: Row | null;
  after: Row | null;
  columns: string[];
}
export interface UndoDraft { kind: "scan" | "category_batch" | "tag_batch" | "safe_cleanup" | "ownership_split"; label: string; changes: UndoChange[]; appliedBy?: string | number | null }
const ALLOWED: Record<UndoChange["table"], Set<string>> = {
  assets: new Set(["item_id", "status", "size", "mtime", "path", "path_norm", "root_id", "discovered_by", "sha256"]),
  items: new Set(["cat_id", "cat_sub_id", "cat_source", "cat_confidence", "cat_reason", "cat_evidence", "cat_assigned_at", "cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason", "cat_suggest_evidence", "cat_suggest_at", "compat_declared_count", "status", "source_site", "source_item_id", "source_url", "canonical_url", "updated_at"]),
  item_tags: new Set(["source"]),
  item_images: new Set(["item_id", "role", "origin", "source_url", "file_path", "thumb_path", "width", "height", "bytes", "sha256", "position", "created_at"]),
  item_avatars: new Set(["match", "confidence", "evidence", "source"]),
  asset_version_links: new Set(["item_id"]),
  asset_version_link_history: new Set(["item_id"]),
  project_imports: new Set(["item_id"]),
  project_refs: new Set(["asset_id", "file_path", "scanned_at"]),
  import_plans: new Set(["status", "version"]),
};
const RELATION_KEYS: Partial<Record<UndoChange["table"], string[]>> = {
  item_tags: ["item_id", "tag_id"],
  item_avatars: ["item_id", "avatar_id"],
  project_refs: ["project_id", "item_id", "guid"],
};

const tx = <T>(repo: Repo, fn: () => T): T => repo.connection.inTransaction ? fn() : repo.connection.transaction(fn).immediate();
const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);
const scanIsSettled = (repo: Repo, jobId: unknown): boolean => {
  const id = Number(jobId);
  if (!Number.isSafeInteger(id) || id <= 0) return false;
  const job = repo.connection.prepare("SELECT state FROM jobs WHERE id=?").get(id) as { state: string } | undefined;
  if (!job || !["done", "failed", "cancelled", "abandoned"].includes(job.state)) return false;
  const active = repo.connection.prepare("SELECT 1 FROM index_tasks WHERE job_id=? AND state IN ('queued','running','waiting_retry') LIMIT 1").get(id);
  return !active;
};

/** Write an inverse journal entry inside the same SQLite transaction as the mutation. */
export function recordUndo(repo: Repo, draft: UndoDraft): number | null {
  const changes = draft.changes.filter((c) => c.columns.length > 0 && !same(c.before, c.after));
  if (!changes.length) return null;
  for (const c of changes) for (const col of c.columns) {
    if (!ALLOWED[c.table].has(col) || (c.before && !(col in c.before)) || (c.after && !(col in c.after))) throw new Error(`unsupported undo field ${c.table}.${col}`);
  }
  const result = repo.connection.prepare(
    "INSERT INTO undo_operations(kind,label,created_at,status,payload_json,applied_by) VALUES (?,?,?,'available',?,?)",
  ).run(draft.kind, draft.label.slice(0, 160), new Date().toISOString(), JSON.stringify({ version: 1, changes: [] }), draft.appliedBy == null ? null : String(draft.appliedBy));
  repo.connection.prepare("INSERT INTO undo_operation_chunks(operation_id,payload_json) VALUES (?,?)")
    .run(Number(result.lastInsertRowid), JSON.stringify({ version: 1, changes }));
  return Number(result.lastInsertRowid);
}

/** Append a committed chunk to a scan-level journal from inside that chunk's transaction. */
export function appendUndo(repo: Repo, operationId: number | null, draft: UndoDraft): number | null {
  const changes = draft.changes.filter((c) => c.columns.length > 0 && !same(c.before, c.after));
  if (!changes.length) return operationId;
  if (operationId === null) return recordUndo(repo, { ...draft, changes });
  const row = repo.connection.prepare("SELECT payload_json,status FROM undo_operations WHERE id=?").get(operationId) as Row | undefined;
  if (!row || row.status !== "available") throw new Error("scan undo journal unavailable");
  const payload = JSON.parse(String(row.payload_json)) as { version: number; changes: UndoChange[] };
  if (payload.version !== 1 || !Array.isArray(payload.changes)) throw new Error("scan undo journal invalid");
  repo.connection.prepare("INSERT INTO undo_operation_chunks(operation_id,payload_json) VALUES (?,?)")
    .run(operationId, JSON.stringify({ version: 1, changes }));
  return operationId;
}

export function listUndoOperations(repo: Repo, limit = 20): Row[] {
  const n = Math.max(1, Math.min(100, Math.floor(limit) || 20));
  return repo.connection.prepare(`SELECT u.id,u.kind,u.label,u.created_at,u.status,u.undone_at FROM undo_operations u
    WHERE u.status='available' AND (u.kind<>'scan' OR (
      u.applied_by IS NOT NULL AND EXISTS(SELECT 1 FROM jobs j WHERE j.id=CAST(u.applied_by AS INTEGER) AND j.state IN ('done','failed','cancelled','abandoned'))
      AND NOT EXISTS(SELECT 1 FROM index_tasks t WHERE t.job_id=CAST(u.applied_by AS INTEGER) AND t.state IN ('queued','running','waiting_retry'))
    )) ORDER BY u.id DESC LIMIT ?`).all(n) as Row[];
}

/** Strict compare-and-set rollback. It never deletes records, cascades relations, or touches files. */
export function undoOperation(repo: Repo, id: number): { undone: true; id: number; restored: number } {
  if (!Number.isSafeInteger(id) || id <= 0) throw new AppError("INVALID_INPUT", "撤销记录编号无效", 400);
  return tx(repo, () => {
    const db = repo.connection;
    const row = db.prepare("SELECT id,status,payload_json,kind,applied_by FROM undo_operations WHERE id=?").get(id) as Row | undefined;
    if (!row) throw new AppError("NOT_FOUND", "撤销记录不存在", 404);
    if (row.status !== "available") throw new AppError("CONFLICT", "这条撤销记录已不可用", 409, { code: "UNDO_NOT_AVAILABLE" });
    if (row.kind === "scan" && !scanIsSettled(repo, row.applied_by)) throw new AppError("CONFLICT", "扫描任务或索引任务仍在运行，请稍后再撤销", 409, { code: "UNDO_SCAN_ACTIVE" });
    let payload: { version: number; changes: UndoChange[] };
    try { payload = JSON.parse(String(row.payload_json)); } catch { throw new AppError("CONFLICT", "撤销记录格式无效", 409); }
    if (payload.version !== 1 || !Array.isArray(payload.changes)) throw new AppError("CONFLICT", "撤销记录版本不受支持", 409);
    const chunks = db.prepare("SELECT payload_json FROM undo_operation_chunks WHERE operation_id=? ORDER BY id").all(id) as { payload_json: string }[];
    for (const chunk of chunks) {
      const parsed = JSON.parse(chunk.payload_json) as { version: number; changes: UndoChange[] };
      if (parsed.version !== 1 || !Array.isArray(parsed.changes)) throw new AppError("CONFLICT", "撤销记录分段无效", 409);
      payload.changes.push(...parsed.changes);
    }
    for (const c of payload.changes) {
      if (!(c.table in ALLOWED) || !c.columns.every((col) => ALLOWED[c.table].has(col))) throw new AppError("CONFLICT", "撤销记录包含不支持的字段", 409);
      const where = Object.keys(c.key);
      const expectedKeys = RELATION_KEYS[c.table] ?? ["id"];
      if (where.length !== expectedKeys.length || expectedKeys.some((k) => !where.includes(k))) throw new AppError("CONFLICT", "撤销记录标识无效", 409);
      if (!where.length || where.some((k) => !/^[a-z_]+$/.test(k))) throw new AppError("CONFLICT", "撤销记录标识无效", 409);
      const current = db.prepare(`SELECT ${c.columns.join(",")} FROM ${c.table} WHERE ${where.map((k) => `${k}=?`).join(" AND ")}`).get(...where.map((k) => c.key[k])) as Row | undefined;
      const expectedMissing = c.after === null;
      if ((expectedMissing && !!current) || (!expectedMissing && (!current || c.columns.some((col) => !same(current[col], c.after![col]))))) {
        throw new AppError("CONFLICT", "记录已有更新，未执行撤销", 409, { code: "UNDO_STALE", table: c.table, key: c.key });
      }
    }
    const movedAssets = row.kind === "ownership_split" ? assertOwnershipUndoReady(repo, id, payload.changes) : [];
    const retagged = new Set<number>();
    for (const c of payload.changes) {
      const where = Object.keys(c.key);
      const keyValues = where.map((col) => c.key[col]);
      const predicate = where.map((col) => `${col}=?`).join(" AND ");
      if (c.table === "item_tags") retagged.add(Number(c.key.item_id));
      if (c.table === "item_images") {
        if (row.kind !== "ownership_split" || c.before !== null || !c.after ||
            db.prepare("SELECT 1 FROM items WHERE cover_image_id=?").get(c.key.id)) {
          throw new AppError("CONFLICT", "此图集已有新的使用或封面设置，请先核对", 409, { code: "UNDO_STALE" });
        }
        repo.deleteImage(Number(c.after.item_id), Number(c.key.id));
        continue;
      }
      if (RELATION_KEYS[c.table] && (c.before === null || c.after === null)) {
        if (c.before === null) db.prepare(`DELETE FROM ${c.table} WHERE ${predicate}`).run(...keyValues);
        else {
          const columns = [...where, ...c.columns];
          db.prepare(`INSERT INTO ${c.table}(${columns.join(",")}) VALUES (${columns.map(() => "?").join(",")})`)
            .run(...keyValues, ...c.columns.map((col) => c.before![col]));
        }
        continue;
      }
      db.prepare(`UPDATE ${c.table} SET ${c.columns.map((col) => `${col}=?`).join(",")} WHERE ${where.map((k) => `${k}=?`).join(" AND ")}`)
        .run(...c.columns.map((col) => c.before![col]), ...where.map((k) => c.key[k]));
      if (c.table === "assets" && (c.before!.status === "trashed" || c.before!.size !== c.after!.size || c.before!.mtime !== c.after!.mtime)) {
        db.prepare("UPDATE assets SET sha256=NULL,sha256_state='pending',index_state='pending',index_error=NULL,indexed_at=NULL,content_version=NULL,archive_listing=NULL WHERE id=?")
          .run(c.key.id);
      }
    }
    if (movedAssets.length) db.prepare(`UPDATE asset_units SET item_id=(SELECT a.item_id FROM assets a WHERE a.id=asset_units.asset_id)
      WHERE asset_id IN (${movedAssets.map(() => "?").join(",")})`).run(...movedAssets);
    for (const itemId of retagged) repo.syncFts(itemId);
    const changed = db.prepare("UPDATE undo_operations SET status='undone',undone_at=? WHERE id=? AND status='available'").run(new Date().toISOString(), id);
    if (Number(changed.changes) !== 1) throw new AppError("CONFLICT", "撤销记录已被其他操作更新", 409);
    return { undone: true, id, restored: payload.changes.length };
  });
}

function assertOwnershipUndoReady(repo: Repo, undoId: number, changes: UndoChange[]): number[] {
  const db = repo.connection;
  const moves = changes.filter((c) => c.table === "assets" && c.columns.includes("item_id"));
  const ids = moves.map((c) => Number(c.key.id));
  if (!ids.length) return [];
  const marks = ids.map(() => "?").join(",");
  if (db.prepare(`SELECT 1 FROM index_tasks WHERE asset_id IN (${marks}) AND state IN ('queued','running','waiting_retry') LIMIT 1`).get(...ids) ||
      db.prepare(`SELECT 1 FROM import_plan_items p JOIN import_plans h ON h.id=p.plan_id WHERE p.asset_id IN (${marks}) AND h.status IN ('planned','ready','needs_confirmation','executing') LIMIT 1`).get(...ids)) {
    throw new AppError("CONFLICT", "相关素材仍在索引或有待执行的导入计划，请完成后再撤销", 409);
  }
  const destination = moves[0]?.after?.item_id;
  if (db.prepare("SELECT 1 FROM jobs WHERE kind='structure' AND state NOT IN ('done','failed','cancelled','abandoned') AND (item_id IS NULL OR item_id=?) LIMIT 1").get(destination)) {
    throw new AppError("CONFLICT", "结构分析仍在运行，请完成后再撤销", 409);
  }
  const count = (table: string, where: string, params: unknown[]) => (db.prepare(`SELECT COUNT(*) AS count FROM ${table} WHERE ${where}`).get(...params) as { count: number }).count;
  const recorded = (table: UndoChange["table"]) => changes.filter((c) => c.table === table && (c.after?.item_id === destination || (!c.before && c.key.item_id === destination))).length;
  const dependent = ["project_imports", "project_refs"] as const;
  const stale = dependent.some((table) => count(table, `item_id=? AND asset_id IN (${marks})`, [destination, ...ids]) !== recorded(table)) ||
    count("asset_version_links", `item_id=? AND (asset_a_id IN (${marks}) OR asset_b_id IN (${marks}))`, [destination, ...ids, ...ids]) !== recorded("asset_version_links") ||
    count("loadout_items", `item_id=? AND deleted_at IS NULL AND CASE WHEN json_valid(package_pin_json) THEN json_extract(package_pin_json,'$.assetId') END IN (${marks})`, [destination, ...ids]) > 0;
  const created = changes.some((c) => c.table === "items" && c.before?.status === "trashed");
  if (stale || (created && (
    count("assets", "item_id=?", [destination]) !== ids.length ||
    dependent.some((table) => count(table, "item_id=?", [destination]) !== recorded(table)) ||
    ["loadout_items", "collection_items", "import_plans", "item_tags"].some((table) => count(table, "item_id=?", [destination]) > 0) ||
    count("item_images", "item_id=?", [destination]) !== recorded("item_images") ||
    count("jobs", `item_id=? AND kind<>'structure'
      AND NOT (kind='import_url' AND COALESCE(json_extract(payload,'$.ownershipGallery.undoId'),0)=?)`, [destination, undoId]) > 0
  ))) throw new AppError("CONFLICT", "拆分后出现新的文件或使用记录，请先核对", 409, { code: "UNDO_STALE" });
  return ids;
}
