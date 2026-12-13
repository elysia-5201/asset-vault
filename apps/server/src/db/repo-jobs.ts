import type Database from "better-sqlite3";
import { resolveTransition, type JobEvent, type JobKind, type JobRow, type JobState } from "../../../../packages/core/src/contracts";
import { now } from "../util";
import {
  DEFAULT_JOB_LEASE_MS, LeaseLostError,
  type EventRetentionConfig, type JobLease, type JobWithLease,
} from "./repo";

/** 在飞（可被过期回收）的状态集合；paused 是用户显式暂停，绝不自动回收。 */
const LEASABLE_JOB_STATES = "'resolving','fetching','materializing','indexing','matching','releasing','releasing_done'";
const leaseUntilOf = (atIso: string, leaseMs: number): string => new Date(Date.parse(atIso) + Math.max(1, leaseMs)).toISOString();

export interface JobsRepoHost {
  db: Database.Database;
  stmt: (sql: string) => any;
  resetRunningTasksForJob: (jobId: number) => void;
  getEventRetentionConfig: () => EventRetentionConfig;
}

export class RepoJobs {
  constructor(private host: JobsRepoHost) {}

  createJob(kind: JobKind, itemId: number | null, payload: unknown, priority = 0): JobRow {
    if (itemId !== null) {
      const existing = this.host.stmt(`SELECT * FROM jobs WHERE item_id=? AND kind=? AND state IN ('queued','resolving','fetching','materializing','indexing','matching','releasing','releasing_done','paused')`).get(itemId, kind) as JobRow | undefined;
      if (existing) return existing;
    }
    const info = this.host.stmt("INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES (?,?,?,'queued',0,?,?)")
      .run(kind, itemId, payload === undefined ? null : JSON.stringify(payload), priority, now());
    return this.getJob(Number(info.lastInsertRowid))!;
  }

  getJob(id: number): JobRow | null {
    return (this.host.stmt("SELECT * FROM jobs WHERE id=?").get(id) as JobRow) ?? null;
  }

  listJobs(state?: string, limit = 100): JobRow[] {
    if (state) return this.host.stmt("SELECT * FROM jobs WHERE state=? ORDER BY priority DESC, id DESC LIMIT ?").all(state, limit) as JobRow[];
    return this.host.stmt("SELECT * FROM jobs ORDER BY id DESC LIMIT ?").all(limit) as JobRow[];
  }

  nextQueuedJob(): JobRow | null {
    return (this.host.stmt("SELECT * FROM jobs WHERE state='queued' ORDER BY priority DESC, id ASC LIMIT 1").get() as JobRow) ?? null;
  }

  claimNextJob(holder: string = "local#" + process.pid, opts: { leaseMs?: number; now?: string } = {}): JobWithLease | null {
    const pick = this.host.stmt("SELECT id FROM jobs WHERE state='queued' ORDER BY priority DESC, id ASC LIMIT 1").get() as { id: number } | undefined;
    if (!pick) return null;
    const at = opts.now ?? now();
    const until = leaseUntilOf(at, opts.leaseMs ?? DEFAULT_JOB_LEASE_MS);
    const tx = this.host.db.transaction(() => {
      const info = this.host.stmt(
        "UPDATE jobs SET state='resolving', started_at=?, attempts=attempts+1, holder=?, lease_until=?, heartbeat_at=?, lease_token=lease_token+1 " +
        "WHERE id=? AND state='queued'"
      ).run(at, holder, until, at, pick.id);
      if (info.changes !== 1) return null;
      this.host.stmt("INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) VALUES (?,?,?,?,?,?)").run(pick.id, at, "queued", "resolving", "start", null);
      return this.getJob(pick.id) as JobWithLease;
    });
    return tx() as JobWithLease | null;
  }

  renewLease(id: number, lease: JobLease, opts: { leaseMs?: number; now?: string } = {}): boolean {
    const at = opts.now ?? now();
    const until = leaseUntilOf(at, opts.leaseMs ?? DEFAULT_JOB_LEASE_MS);
    const info = this.host.stmt("UPDATE jobs SET lease_until=?, heartbeat_at=? WHERE id=? AND holder=? AND lease_token=?")
      .run(until, at, id, lease.holder, lease.token);
    return info.changes === 1;
  }

  holdsLease(id: number, lease: JobLease): boolean {
    const row = this.host.stmt("SELECT holder, lease_token FROM jobs WHERE id=?").get(id) as { holder: string | null; lease_token: number } | undefined;
    return !!row && row.holder === lease.holder && Number(row.lease_token) === Number(lease.token);
  }

  reapExpiredLeases(opts: { now?: string; reason?: "service restart" | "lease expired"; protectHolder?: string } = {}): number {
    const at = opts.now ?? now();
    const reason = opts.reason ?? "lease expired";
    const stamp = " AND (holder IS NULL OR holder <> ?)";
    const rows = this.host.stmt(
      `SELECT id, state, holder, lease_token, lease_until FROM jobs
       WHERE state IN (${LEASABLE_JOB_STATES}) AND (lease_until IS NULL OR lease_until < ?)` + (opts.protectHolder ? stamp : "")
    ).all(...(opts.protectHolder ? [at, opts.protectHolder] : [at])) as { id: number; state: JobState; holder: string | null; lease_token: number; lease_until: string | null }[];
    let requeued = 0;
    const tx = this.host.db.transaction(() => {
      for (const j of rows) {
        const rec = this.host.stmt("SELECT COUNT(*) c FROM job_events WHERE job_id=? AND event='recovered'").get(j.id) as any;
        if (Number(rec?.c) >= 3) {
          const info = this.host.stmt("UPDATE jobs SET state='failed', finished_at=?, error=?, holder=NULL, lease_until=NULL WHERE id=? AND state=? AND lease_token=?")
            .run(at, "反复崩溃（已恢复 " + Number(rec.c) + " 次），自动放弃以免无限重启", j.id, j.state, j.lease_token);
          if (info.changes === 1) {
            this.host.stmt("INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) VALUES (?,?,?,?,?,?)")
              .run(j.id, at, j.state, "failed", "abandoned_after_recoveries", "too many recoveries");
            this.host.resetRunningTasksForJob(j.id);
          }
          continue;
        }
        const detail = reason === "service restart"
          ? "service restart"
          : "lease expired (holder=" + (j.holder ?? "?") + ", token=" + j.lease_token + ", until=" + (j.lease_until ?? "null") + ")";
        const info = opts.protectHolder
          ? this.host.stmt(
              "UPDATE jobs SET state='queued', started_at=NULL, error=NULL, holder=NULL, lease_until=NULL, lease_token=lease_token+1 " +
              "WHERE id=? AND state=? AND lease_token=? AND (lease_until IS NULL OR lease_until < ?) AND (holder IS NULL OR holder <> ?)"
            ).run(j.id, j.state, j.lease_token, at, opts.protectHolder)
          : this.host.stmt(
              "UPDATE jobs SET state='queued', started_at=NULL, error=NULL, holder=NULL, lease_until=NULL, lease_token=lease_token+1 " +
              "WHERE id=? AND state=? AND lease_token=? AND (lease_until IS NULL OR lease_until < ?)"
            ).run(j.id, j.state, j.lease_token, at);
        if (info.changes !== 1) continue;
        this.host.resetRunningTasksForJob(j.id);
        this.host.stmt("INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) VALUES (?,?,?,?,?,?)")
          .run(j.id, at, j.state, "queued", "recovered", detail);
        requeued++;
      }
    });
    tx();
    return requeued;
  }

  transitionJob(id: number, event: JobEvent, detail?: string, lease?: JobLease): JobRow {
    const job = this.getJob(id);
    if (!job) throw Object.assign(new Error("job not found"), { code: "NOT_FOUND", status: 404 });
    const to = resolveTransition(job.state, event, { attempts: job.attempts });
    if (!to) throw Object.assign(new Error(`非法转移: ${job.state} --${event}-->`), { code: "INVALID_TRANSITION", status: 409 });
    const attempts = event === "retry" && to === "queued" ? job.attempts + 1 : job.attempts;
    const started = job.started_at ?? (to === "resolving" ? now() : null);
    const finished = (to === "done" || to === "cancelled" || to === "abandoned" || to === "failed") ? now() : null;
    const errorValue = to === "failed" ? (detail ?? job.error ?? null) : (to === "done" ? null : job.error);
    const release = (to === "done" || to === "failed" || to === "cancelled" || to === "abandoned" || to === "paused") ? 1 : 0;
    const tx = this.host.db.transaction(() => {
      const info = lease
        ? this.host.stmt("UPDATE jobs SET state=?, attempts=?, started_at=?, finished_at=?, error=?, " +
            "holder=CASE WHEN ?=1 THEN NULL ELSE holder END, lease_until=CASE WHEN ?=1 THEN NULL ELSE lease_until END " +
            "WHERE id=? AND state=? AND holder=? AND lease_token=?")
          .run(to, attempts, started, finished, errorValue, release, release, id, job.state, lease.holder, lease.token)
        : this.host.stmt("UPDATE jobs SET state=?, attempts=?, started_at=?, finished_at=?, error=?, " +
            "holder=CASE WHEN ?=1 THEN NULL ELSE holder END, lease_until=CASE WHEN ?=1 THEN NULL ELSE lease_until END " +
            "WHERE id=? AND state=?")
          .run(to, attempts, started, finished, errorValue, release, release, id, job.state);
      if (info.changes !== 1) {
        if (lease) throw new LeaseLostError("租约已失效：job " + id + " 已不属于 " + lease.holder + "#" + lease.token);
        throw Object.assign(new Error("状态已被并发修改"), { code: "CONFLICT", status: 409 });
      }
      this.host.stmt("INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) VALUES (?,?,?,?,?,?)").run(id, now(), job.state, to, event, detail ?? null);
    });
    tx();
    return this.getJob(id)!;
  }

  logJobEvent(id: number, from: JobState | null, to: JobState, event: string, detail?: string, lease?: JobLease): boolean {
    if (event === "discovery_throttled") {
      if (lease && !this.holdsLease(id, lease)) return false;
      if (this.coalesceJobEvent(id, event, detail, lease)) return true;
    }
    if (lease) {
      const info = this.host.stmt(
        "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) " +
        "SELECT ?,?,?,?,?,? WHERE EXISTS (SELECT 1 FROM jobs WHERE id=? AND holder=? AND lease_token=?)"
      ).run(id, now(), from, to, event, detail ?? null, id, lease.holder, lease.token);
      return info.changes === 1;
    }
    this.host.stmt("INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) VALUES (?,?,?,?,?,?)").run(id, now(), from, to, event, detail ?? null);
    return true;
  }

  private coalesceJobEvent(id: number, event: string, detail: string | undefined, lease?: JobLease): boolean {
    const cfg = this.host.getEventRetentionConfig();
    if (!(cfg.coalesceWindowMs > 0)) return false;
    const atIso = now();
    const last = this.host.stmt("SELECT id, at, detail FROM job_events WHERE job_id=? AND event=? ORDER BY id DESC LIMIT 1").get(id, event) as any;
    if (!last) return false;
    const lastAt = Date.parse(String(last.at));
    if (!Number.isFinite(lastAt) || Date.parse(atIso) - lastAt > cfg.coalesceWindowMs) return false;
    let prev: any = null, next: any = null;
    try { prev = JSON.parse(String(last.detail ?? "{}")); } catch { return false; }
    try { next = JSON.parse(String(detail ?? "{}")); } catch { return false; }
    if (!prev || typeof prev !== "object" || Array.isArray(prev) || !next || typeof next !== "object" || Array.isArray(next)) return false;
    const merged = { ...prev, ...next, count: Number(prev.count ?? 1) + 1, lastAt: atIso };
    const info = lease
      ? this.host.stmt(
          "UPDATE job_events SET detail=? WHERE id=? AND EXISTS (SELECT 1 FROM jobs WHERE id=? AND holder=? AND lease_token=?)"
        ).run(JSON.stringify(merged), last.id, id, lease.holder, lease.token)
      : this.host.stmt("UPDATE job_events SET detail=? WHERE id=?").run(JSON.stringify(merged), last.id);
    return info.changes === 1;
  }

  listJobEvents(id: number) {
    return this.host.stmt("SELECT * FROM job_events WHERE job_id=? ORDER BY id").all(id);
  }
}
