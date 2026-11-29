import type { Repo } from "../db/repo";
import { AppError } from "../../../../packages/core/src/contracts";

type Snapshot = {
  relation: string; basis: string; state: string; version: number;
  updatedAt: string; decidedAt: string | null; evidence: string | null;
  assetAId: number; assetBId: number;
};
type HistoryRow = { id: number; item_id: number; link_id: number; event_type: string; changed_at: string; before_json: string | null; after_json: string | null; rollback_of: number | null };
const bad = (message: string) => new AppError("INVALID_INPUT", message, 400);
const conflict = (message: string, code: string) => new AppError("CONFLICT", message, 409, { code });

export function listVersionHistory(repo: Repo, itemId: number, limit = 100): { itemId: number; events: unknown[] } {
  if (!Number.isSafeInteger(itemId) || itemId < 1) throw bad("Invalid item id");
  const max = Math.max(1, Math.min(500, Math.floor(limit) || 100));
  const events = repo.connection.prepare(`SELECT h.id,h.item_id,h.link_id,h.event_type,h.changed_at,h.before_json,h.after_json,h.rollback_of,
    a.path AS asset_a_path,b.path AS asset_b_path
    FROM asset_version_link_history h LEFT JOIN asset_version_links l ON l.id=h.link_id
    LEFT JOIN assets a ON a.id=json_extract(COALESCE(h.after_json,h.before_json),'$.assetAId')
    LEFT JOIN assets b ON b.id=json_extract(COALESCE(h.after_json,h.before_json),'$.assetBId')
    WHERE h.item_id=? ORDER BY h.id DESC LIMIT ?`).all(itemId, max) as (HistoryRow & { asset_a_path?: string; asset_b_path?: string })[];
  return { itemId, events: events.map((e) => ({ id: e.id, linkId: e.link_id, eventType: e.event_type, changedAt: e.changed_at,
    before: e.before_json ? JSON.parse(e.before_json) : null, after: e.after_json ? JSON.parse(e.after_json) : null,
    rollbackOf: e.rollback_of, assetAPath: e.asset_a_path ?? null, assetBPath: e.asset_b_path ?? null })) };
}

/** Revert only the latest recorded relationship change. This is a CAS metadata operation; files are never touched. */
export function rollbackVersionHistory(repo: Repo, itemId: number, eventId: number, expectedVersion: number): { rolledBack: true; eventId: number; rollbackEventId: number; linkId: number } {
  if (![itemId, eventId, expectedVersion].every((n) => Number.isSafeInteger(n) && n > 0)) throw bad("Invalid rollback identifiers");
  return repo.connection.transaction(() => {
    const db = repo.connection;
    const event = db.prepare("SELECT * FROM asset_version_link_history WHERE id=? AND item_id=?").get(eventId, itemId) as HistoryRow | undefined;
    if (!event) throw new AppError("NOT_FOUND", "Version history event not found", 404);
    const latest = db.prepare("SELECT id FROM asset_version_link_history WHERE link_id=? ORDER BY id DESC LIMIT 1").get(event.link_id) as { id: number } | undefined;
    if (latest?.id !== event.id) throw conflict("Only the latest relationship change can be rolled back", "VERSION_HISTORY_STALE");
    const link = db.prepare("SELECT * FROM asset_version_links WHERE id=? AND item_id=?").get(event.link_id, itemId) as Record<string, unknown> | undefined;
    if (!link) throw conflict("The version relationship no longer exists", "VERSION_LINK_MISSING");
    if (Number(link.version) !== expectedVersion) throw conflict("The version relationship changed; refresh before rollback", "VERSION_LINK_STALE");
    const after = event.after_json ? JSON.parse(event.after_json) as Snapshot : null;
    if (!after) throw conflict("This history entry has no rollback state", "VERSION_HISTORY_NO_SNAPSHOT");
    const matches = link.relation === after.relation && link.basis === after.basis && link.state === after.state
      && Number(link.version) === after.version && String(link.evidence_json ?? "") === String(after.evidence ?? "");
    if (!matches) throw conflict("Current relationship differs from the recorded change", "VERSION_HISTORY_STALE");
    const before = event.before_json ? JSON.parse(event.before_json) as Snapshot : null;
    const now = new Date().toISOString();
    const relation = before?.relation ?? link.relation;
    const basis = before?.basis ?? link.basis;
    // A newly created link is retained and marked revoked, never deleted.
    const state = before?.state ?? "revoked";
    const evidence = before ? before.evidence : link.evidence_json;
    const decidedAt = state === "candidate" ? null : now;
    const changed = db.prepare(`UPDATE asset_version_links SET relation=?,basis=?,evidence_json=?,state=?,version=version+1,updated_at=?,decided_at=?
      WHERE id=? AND item_id=? AND version=?`).run(relation, basis, evidence, state, now, decidedAt, event.link_id, itemId, expectedVersion);
    if (Number(changed.changes) !== 1) throw conflict("The version relationship changed during rollback", "VERSION_LINK_STALE");
    const current = db.prepare("SELECT relation,basis,state,version,updated_at,decided_at,evidence_json,asset_a_id,asset_b_id FROM asset_version_links WHERE id=?").get(event.link_id) as Record<string, unknown>;
    const snapshot = (r: Record<string, unknown>) => JSON.stringify({ relation:r.relation,basis:r.basis,state:r.state,version:r.version,
      updatedAt:r.updated_at,decidedAt:r.decided_at,evidence:r.evidence_json,assetAId:r.asset_a_id,assetBId:r.asset_b_id });
    const inserted = db.prepare(`INSERT INTO asset_version_link_history(item_id,link_id,event_type,changed_at,before_json,after_json,rollback_of)
      VALUES(?,?,'rollback',?,?,?,?)`).run(itemId,event.link_id,now,event.after_json,snapshot(current),event.id);
    return { rolledBack: true as const, eventId, rollbackEventId: Number(inserted.lastInsertRowid), linkId: event.link_id };
  }).immediate();
}
