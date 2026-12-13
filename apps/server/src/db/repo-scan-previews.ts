import type Database from "better-sqlite3";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { now, sha256Text, uid } from "../util";

const SCAN_OWNER_PENDING = "COALESCE(json_extract(detail_json,'$.ownership.review'),0)=1 AND json_extract(detail_json,'$.ownership.confirmed') IS NULL";
const ACTIVE_JOB_STATES_SQL = "'queued','resolving','fetching','materializing','indexing','matching','releasing','releasing_done','paused'";

export interface ScanPreviewsRepoHost {
  db: Database.Database;
  stmt: (sql: string) => any;
  transactionIfNeeded: <T>(fn: () => T) => T;
}

export class RepoScanPreviews {
  constructor(private host: ScanPreviewsRepoHost) {}

  findActiveScanPreview(pathNorm: string, deep: boolean): any {
    return this.host.stmt(
      "SELECT * FROM scan_previews WHERE path_norm=? AND deep=? AND state IN ('scanning','ready','partial','applying') ORDER BY id DESC LIMIT 1"
    ).get(normalizePath(pathNorm), deep ? 1 : 0) ?? null;
  }

  createScanPreview(input: { rootId: number | null; path: string; deep: boolean; ttlMs?: number; refresh?: boolean }): any {
    const pn = normalizePath(input.path);
    return this.host.transactionIfNeeded(() => {
      const active = this.findActiveScanPreview(pn, input.deep);
      if (active) {
        if (!input.refresh || (active.state !== "ready" && active.state !== "partial")) return active;
        this.host.stmt("UPDATE scan_previews SET state='expired', scan_json=json_set(COALESCE(scan_json,'{}'), '$.superseded', 1) WHERE id=?")
          .run(active.id);
      }
      const ttl = input.ttlMs ?? 24 * 3600 * 1000;
      const info = this.host.stmt(
        "INSERT INTO scan_previews(uid, root_id, path, path_norm, deep, state, generator_version, created_at, expires_at) VALUES (?,?,?,?,?,'scanning',1,?,?)"
      ).run(uid(), input.rootId, input.path, pn, input.deep ? 1 : 0, now(), new Date(Date.now() + ttl).toISOString());
      return this.getScanPreview(Number(info.lastInsertRowid));
    });
  }

  getScanPreview(id: number): any {
    return this.host.stmt("SELECT * FROM scan_previews WHERE id=?").get(id) ?? null;
  }

  listScanPreviews(limit = 50): any[] {
    return this.host.stmt("SELECT * FROM scan_previews ORDER BY id DESC LIMIT ?").all(Math.min(200, Math.max(1, limit)));
  }

  updateScanPreview(id: number, patch: Record<string, unknown>): any {
    const allowed = ["state", "plan_hash", "truncated", "complete", "files", "dirs", "bytes", "error_count",
      "counts_json", "scan_json", "error", "apply_job_id", "finished_at", "expires_at"];
    const sets: string[] = []; const params: unknown[] = [];
    for (const [k, v] of Object.entries(patch)) { if (allowed.includes(k) && v !== undefined) { sets.push(k + " = ?"); params.push(v as any); } }
    if (sets.length) { params.push(id); this.host.stmt("UPDATE scan_previews SET " + sets.join(", ") + " WHERE id=?").run(...params as any[]); }
    return this.getScanPreview(id);
  }

  replaceScanPreviewItems(previewId: number, rows: { path: string; path_norm: string; change: string; size?: number | null; mtime?: string | null;
    prevSize?: number | null; prevMtime?: string | null; assetId?: number | null; itemId?: number | null;
    container?: string | null; kind?: string | null; detail?: unknown }[]): number {
    const t = now();
    const ins = this.host.stmt(
      "INSERT OR REPLACE INTO scan_preview_items(preview_id, item_key, path, path_norm, change, size, mtime, prev_size, prev_mtime, asset_id, item_id, container, kind, decision, applied, detail_json, created_at) " +
      "VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,'pending',0,?,?)"
    );
    let n = 0;
    const tx = this.host.db.transaction((batch: typeof rows) => {
      for (const r of batch) {
        ins.run(previewId, r.path_norm, r.path, r.path_norm, r.change, r.size ?? null, r.mtime ?? null, r.prevSize ?? null, r.prevMtime ?? null,
          r.assetId ?? null, r.itemId ?? null, r.container ?? null, r.kind ?? null, r.detail === undefined ? null : JSON.stringify(r.detail), t);
        n++;
      }
    });
    this.host.stmt("DELETE FROM scan_preview_items WHERE preview_id=?").run(previewId);
    for (let i = 0; i < rows.length; i += 500) tx(rows.slice(i, i + 500));
    return n;
  }

  countScanPreviewItems(previewId: number): Record<string, number> {
    const out: Record<string, number> = {};
    for (const r of this.host.stmt("SELECT change, COUNT(*) c FROM scan_preview_items WHERE preview_id=? GROUP BY change").all(previewId) as any[]) out[r.change] = r.c;
    return out;
  }

  scanPreviewItemCounts(previewId: number) {
    const one = (sql: string) => (this.host.stmt(sql).get(previewId) as any).c as number;
    const acceptedRows = this.host.stmt(`SELECT id, change, json_extract(detail_json,'$.ownership.confirmed') AS owner FROM scan_preview_items
      WHERE preview_id=? AND decision='accept' AND applied=0 AND change IN ('new','changed','duplicate_suspected','missing')
      ORDER BY id`).all(previewId) as { id: number; change: string; owner: string | null }[];
    const byChange: Record<string, number> = {};
    for (const row of acceptedRows) byChange[row.change] = (byChange[row.change] ?? 0) + 1;
    return {
      total: one("SELECT COUNT(*) c FROM scan_preview_items WHERE preview_id=?"),
      accepted: acceptedRows.length,
      byChange,
      selectionToken: sha256Text(JSON.stringify(acceptedRows.map((row) => [row.id, row.owner]))),
      ownershipReview: one(`SELECT COUNT(*) c FROM scan_preview_items WHERE preview_id=? AND applied=0 AND decision<>'skip' AND ${SCAN_OWNER_PENDING}`),
      ownershipTotal: one("SELECT COUNT(*) c FROM scan_preview_items WHERE preview_id=? AND change IN ('new','changed','duplicate_suspected') AND json_extract(detail_json,'$.ownership') IS NOT NULL"),
      applied: one("SELECT COUNT(*) c FROM scan_preview_items WHERE preview_id=? AND applied=1"),
      pending: one("SELECT COUNT(*) c FROM scan_preview_items WHERE preview_id=? AND applied=0 AND decision<>'skip'"),
      failed: one("SELECT COUNT(*) c FROM scan_preview_items WHERE preview_id=? AND applied=0 AND error IS NOT NULL AND error NOT LIKE 'stale:%' AND change IN ('new','changed','duplicate_suspected','missing')"),
    };
  }

  listScanPreviewItems(previewId: number, opts: { cursor?: number; limit?: number; change?: string } = {}): { items: any[]; nextCursor: number | null } {
    const limit = Math.min(500, Math.max(1, opts.limit ?? 100));
    const w = ["preview_id = ?"]; const p: unknown[] = [previewId];
    if (opts.change === "ownership" || opts.change === "ownership_review") {
      w.push("json_extract(detail_json,'$.ownership') IS NOT NULL");
      if (opts.change === "ownership_review") w.push("applied=0 AND decision<>'skip' AND " + SCAN_OWNER_PENDING);
    } else if (opts.change) {
      const changes = opts.change === "changes" ? ["new", "changed"] : opts.change.split(",").filter(Boolean);
      w.push("change IN (" + changes.map(() => "?").join(",") + ")"); p.push(...changes);
    }
    if (opts.cursor && opts.cursor > 0) { w.push("id > ?"); p.push(opts.cursor); }
    const rows = this.host.stmt("SELECT * FROM scan_preview_items WHERE " + w.join(" AND ") + " ORDER BY id LIMIT ?").all(...p as any[], limit + 1) as any[];
    const more = rows.length > limit;
    const items = more ? rows.slice(0, limit) : rows;
    return { items, nextCursor: more ? items[items.length - 1].id : null };
  }

  setScanPreviewDecisions(previewId: number, keys: string[], decision: "accept" | "skip" | "pending"): number {
    if (keys.length === 0) return 0;
    const upd = this.host.stmt("UPDATE scan_preview_items SET decision=? WHERE preview_id=? AND item_key=? AND applied=0"
      + (decision === "accept" ? " AND NOT (" + SCAN_OWNER_PENDING + ")" : ""));
    const tx = this.host.db.transaction(() => {
      let n = 0;
      for (const k of keys) n += upd.run(decision, previewId, k).changes;
      return n;
    });
    return tx();
  }

  setScanPreviewDecisionsByChange(previewId: number, changes: string[], decision: "accept" | "skip" | "pending"): number {
    const allowed = changes.filter((c) => ["new", "unchanged", "changed", "missing", "duplicate_suspected", "unreadable", "error"].includes(c));
    if (!allowed.length) return 0;
    return this.host.stmt("UPDATE scan_preview_items SET decision=? WHERE preview_id=? AND applied=0 AND change IN (" + allowed.map(() => "?").join(",") + ")"
      + (decision === "accept" ? " AND NOT (" + SCAN_OWNER_PENDING + ")" : ""))
      .run(decision, previewId, ...allowed).changes;
  }

  listFailedScanPreviewItems(previewId: number): any[] {
    return this.host.stmt("SELECT * FROM scan_preview_items WHERE preview_id=? AND applied=0 AND error IS NOT NULL AND error NOT LIKE 'stale:%' AND change IN ('new','changed','duplicate_suspected','missing') ORDER BY id").all(previewId) as any[];
  }

  scanPreviewItemsForApply(previewId: number, opts: { keys?: string[]; retryFailedOnly?: boolean } = {}): any[] {
    const base = "SELECT * FROM scan_preview_items WHERE preview_id=? AND decision='accept' AND applied=0 AND change IN ('new','changed','duplicate_suspected','missing')";
    if (opts.retryFailedOnly) {
      return this.host.stmt(base + " AND error IS NOT NULL AND error NOT LIKE 'stale:%' ORDER BY id").all(previewId) as any[];
    }
    if (opts.keys) {
      if (!opts.keys.length) return [];
      return this.host.stmt(base + " AND item_key IN (" + opts.keys.map(() => "?").join(",") + ") ORDER BY id").all(previewId, ...opts.keys) as any[];
    }
    return this.host.stmt(base + " ORDER BY id").all(previewId) as any[];
  }

  setScanPreviewItemResult(itemId: number, applied: boolean, error: string | null): void {
    this.host.stmt("UPDATE scan_preview_items SET applied=?, error=? WHERE id=?").run(applied ? 1 : 0, error, itemId);
  }

  addScanPreviewErrors(previewId: number, rows: { stage: string; path?: string | null; code?: string | null; message: string }[]): void {
    if (rows.length === 0) return;
    const t = now();
    const ins = this.host.stmt("INSERT INTO scan_preview_errors(preview_id, at, stage, path, code, message) VALUES (?,?,?,?,?,?)");
    const tx = this.host.db.transaction(() => { for (const r of rows) ins.run(previewId, t, r.stage, r.path ?? null, r.code ?? null, r.message); });
    tx();
  }

  listScanPreviewErrors(previewId: number, limit = 100): any[] {
    return this.host.stmt("SELECT * FROM scan_preview_errors WHERE preview_id=? ORDER BY id LIMIT ?").all(previewId, Math.min(500, limit));
  }

  createScanApplyRun(input: { previewId: number; idempotencyKey?: string | null; requested: number; jobId?: number | null }): any {
    const info = this.host.stmt(
      "INSERT INTO scan_apply_runs(preview_id, job_id, idempotency_key, state, requested, created_at) VALUES (?,?,?,'running',?,?)"
    ).run(input.previewId, input.jobId ?? null, input.idempotencyKey ?? null, input.requested, now());
    return this.host.stmt("SELECT * FROM scan_apply_runs WHERE id=?").get(Number(info.lastInsertRowid));
  }

  getScanApplyRun(id: number): any {
    return this.host.stmt("SELECT * FROM scan_apply_runs WHERE id=?").get(id) ?? null;
  }

  listScanApplyRuns(previewId: number, limit = 20): any[] {
    return this.host.stmt("SELECT * FROM scan_apply_runs WHERE preview_id=? ORDER BY id DESC LIMIT ?").all(previewId, Math.min(100, limit));
  }

  findScanApplyRunByKey(previewId: number, key: string): any {
    return this.host.stmt("SELECT * FROM scan_apply_runs WHERE preview_id=? AND idempotency_key=?").get(previewId, key) ?? null;
  }

  updateScanApplyRun(id: number, patch: Record<string, unknown>): any {
    const allowed = ["state", "job_id", "applied", "failed", "stale", "skipped", "detail_json", "finished_at"];
    const sets: string[] = []; const params: unknown[] = [];
    for (const [k, v] of Object.entries(patch)) { if (allowed.includes(k) && v !== undefined) { sets.push(k + " = ?"); params.push(v as any); } }
    if (sets.length) { params.push(id); this.host.stmt("UPDATE scan_apply_runs SET " + sets.join(", ") + " WHERE id=?").run(...params as any[]); }
    return this.getScanApplyRun(id);
  }

  deleteScanPreview(id: number): boolean {
    return this.host.stmt("DELETE FROM scan_previews WHERE id=?").run(id).changes > 0;
  }

  updateScanPreviewIf(id: number, expectedStates: string[], patch: Record<string, unknown>): any | null {
    const allowed = ["state", "plan_hash", "truncated", "complete", "files", "dirs", "bytes", "error_count",
      "counts_json", "scan_json", "error", "apply_job_id", "finished_at", "expires_at"];
    const sets: string[] = []; const params: unknown[] = [];
    for (const [k, v] of Object.entries(patch)) { if (allowed.includes(k) && v !== undefined) { sets.push(k + " = ?"); params.push(v as any); } }
    if (!sets.length || expectedStates.length === 0) return null;
    params.push(id, ...expectedStates);
    const changes = this.host.stmt(
      "UPDATE scan_previews SET " + sets.join(", ") + " WHERE id=? AND state IN (" + expectedStates.map(() => "?").join(",") + ")"
    ).run(...params as any[]).changes;
    return changes === 1 ? this.getScanPreview(id) : null;
  }

  updateScanApplyRunIf(id: number, expectedStates: string[], patch: Record<string, unknown>): any | null {
    const allowed = ["state", "job_id", "applied", "failed", "stale", "skipped", "detail_json", "finished_at"];
    const sets: string[] = []; const params: unknown[] = [];
    for (const [k, v] of Object.entries(patch)) { if (allowed.includes(k) && v !== undefined) { sets.push(k + " = ?"); params.push(v as any); } }
    if (!sets.length || expectedStates.length === 0) return null;
    params.push(id, ...expectedStates);
    const changes = this.host.stmt(
      "UPDATE scan_apply_runs SET " + sets.join(", ") + " WHERE id=? AND state IN (" + expectedStates.map(() => "?").join(",") + ")"
    ).run(...params as any[]).changes;
    return changes === 1 ? this.getScanApplyRun(id) : null;
  }

  isJobActive(jobId: number | null | undefined): boolean {
    if (!jobId) return false;
    const row = this.host.stmt("SELECT 1 AS x FROM jobs WHERE id=? AND state IN (" + ACTIVE_JOB_STATES_SQL + ")").get(jobId);
    return !!row;
  }

  findActiveJobByPreview(previewId: number): any {
    return this.host.stmt(
      "SELECT * FROM jobs WHERE json_extract(payload,'$.previewId')=? AND state IN (" + ACTIVE_JOB_STATES_SQL + ") ORDER BY id DESC LIMIT 1"
    ).get(previewId) ?? null;
  }

  expireScanPreviews(): number {
    const at = now();
    let n = 0;
    n += this.host.stmt(
      "UPDATE scan_previews SET state='expired', finished_at=?, error=COALESCE(error,'扫描超时（无在飞作业）') " +
      "WHERE state='ready' AND expires_at IS NOT NULL AND expires_at < ?"
    ).run(at, at).changes;
    n += this.host.stmt(
      "UPDATE scan_previews SET state='expired', finished_at=?, error=COALESCE(error,'扫描超时（无在飞作业）') " +
      "WHERE state='partial' AND expires_at IS NOT NULL AND expires_at < ?"
    ).run(at, at).changes;
    n += this.host.stmt(
      "UPDATE scan_previews SET state='expired', finished_at=?, error=COALESCE(error,'扫描超时（无在飞作业）') " +
      "WHERE state='scanning' AND expires_at IS NOT NULL AND expires_at < ? " +
      "AND NOT EXISTS (SELECT 1 FROM jobs j WHERE json_extract(j.payload,'$.previewId')=scan_previews.id AND j.state IN (" + ACTIVE_JOB_STATES_SQL + "))"
    ).run(at, at).changes;
    n += this.host.stmt(
      "UPDATE scan_previews SET state='failed', finished_at=?, error=COALESCE(error,'应用中断（作业已失效）') " +
      "WHERE state='applying' AND (apply_job_id IS NULL OR NOT EXISTS (" +
      "SELECT 1 FROM jobs j WHERE j.id=scan_previews.apply_job_id AND j.state IN (" + ACTIVE_JOB_STATES_SQL + ")))"
    ).run(at).changes;
    n += this.host.stmt(
      "UPDATE scan_apply_runs SET state='failed', finished_at=?, detail_json=COALESCE(detail_json,'apply job dead') " +
      "WHERE state='running' AND (job_id IS NULL OR NOT EXISTS (" +
      "SELECT 1 FROM jobs j WHERE j.id=scan_apply_runs.job_id AND j.state IN (" + ACTIVE_JOB_STATES_SQL + ")))"
    ).run(at).changes;
    return n;
  }
}
