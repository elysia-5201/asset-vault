import type { LoadoutImportState, LoadoutPackagePin } from "../../../../packages/core/src/loadout-outfit";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import type { Repo } from "../db/repo";

export interface LoadoutImportRequest { loadoutId: number; expectedVersion: number }

interface LoadoutRow { version: number; avatar_id: number; avatar_version: string | null }
interface UnitSource { assetId: number; relPath: string; containerPath: string }
interface ContainerSource { path: string; ok: boolean; sha256: string; size: number }
interface SourceSnapshot { units: UnitSource[]; containers: ContainerSource[] }
interface PlanHistory {
  plan_id: number; item_id: number; avatar_version: string | null; project_path: string;
  plan_status: string; source_snapshot_json: string | null; run_id: number | null;
  run_status: string | null; verification_scope: string | null; checked_count: number | null; expected_count: number | null;
}

function conflict(message: string, code: string): Error {
  return Object.assign(new Error(message), { code, status: 409 });
}

function readLoadout(repo: Repo, id: number, expectedVersion?: number): LoadoutRow {
  const row = repo.connection.prepare("SELECT version,avatar_id,avatar_version FROM loadouts WHERE id=?").get(id) as LoadoutRow | undefined;
  if (!row) throw Object.assign(new Error("搭配方案不存在"), { code: "NOT_FOUND", status: 404 });
  if (expectedVersion !== undefined && row.version !== expectedVersion) {
    throw conflict("搭配方案已更新，请返回搭配清单重新检查", "LOADOUT_VERSION_CONFLICT");
  }
  return row;
}

function parseJson<T>(value: string | null): T | null {
  if (!value) return null;
  try { return JSON.parse(value) as T | null; } catch { return null; }
}

function readPins(repo: Repo, id: number): Map<number, LoadoutPackagePin> {
  const rows = repo.connection.prepare(
    "SELECT li.item_id,li.package_pin_json FROM loadout_items li JOIN items i ON i.id=li.item_id " +
    "WHERE li.loadout_id=? AND li.deleted_at IS NULL AND i.status<>'trashed' AND li.package_pin_json IS NOT NULL",
  ).all(id) as { item_id: number; package_pin_json: string }[];
  const pins = new Map<number, LoadoutPackagePin>();
  for (const row of rows) {
    const pin = parseJson<LoadoutPackagePin>(row.package_pin_json);
    if (pin && Number.isSafeInteger(pin.assetId) && typeof pin.relPath === "string" &&
      typeof pin.sha256 === "string" && /^[a-f0-9]{64}$/i.test(pin.sha256) && Number.isSafeInteger(pin.size)) pins.set(row.item_id, pin);
  }
  return pins;
}

function matchesPin(snapshot: SourceSnapshot | null, pin: LoadoutPackagePin | undefined): boolean {
  if (!pin || !Array.isArray(snapshot?.units) || !snapshot.units.length || !Array.isArray(snapshot.containers)) return false;
  return snapshot.units.every((unit) => {
    if (unit?.assetId !== pin.assetId || unit.relPath !== pin.relPath || typeof unit.containerPath !== "string") return false;
    const container = snapshot.containers.find((file) => typeof file?.path === "string" && normalizePath(file.path) === normalizePath(unit.containerPath));
    return container?.ok === true && container.size === pin.size && container.sha256?.toLowerCase() === pin.sha256.toLowerCase();
  });
}

export function validateLoadoutImportRequest(repo: Repo, request: LoadoutImportRequest): void {
  readLoadout(repo, request.loadoutId, request.expectedVersion);
}

export function validateLoadoutImportUnits(repo: Repo, request: LoadoutImportRequest, unitIds: number[]): void {
  const loadout = readLoadout(repo, request.loadoutId, request.expectedVersion);
  const pins = readPins(repo, request.loadoutId);
  const findUnit = repo.connection.prepare("SELECT item_id,asset_id,rel_path FROM asset_units WHERE id=?");
  const excluded = repo.connection.prepare("SELECT 1 FROM item_avatars WHERE item_id=? AND avatar_id=? AND match='exclude'");
  for (const unitId of unitIds) {
    const unit = findUnit.get(unitId) as { item_id: number; asset_id: number; rel_path: string } | undefined;
    const pin = unit && pins.get(unit.item_id);
    if (!unit || !pin || unit.asset_id !== pin.assetId || unit.rel_path !== pin.relPath) {
      throw conflict("所选素材包与搭配中锁定的包不符，请返回搭配清单检查", "OUTFIT_PIN_MISMATCH");
    }
    if (excluded.get(unit.item_id, loadout.avatar_id)) {
      throw conflict("所选素材已标记为不适配这套搭配的 Avatar", "OUTFIT_INCOMPATIBLE");
    }
  }
}

export function associateLoadoutImportPlans(repo: Repo, request: LoadoutImportRequest, planIds: number[]): { associated: number[]; unmatched: number[] } {
  return repo.connection.transaction(() => {
    const loadout = readLoadout(repo, request.loadoutId, request.expectedVersion);
    const pins = readPins(repo, request.loadoutId);
    const excluded = repo.connection.prepare("SELECT 1 FROM item_avatars WHERE item_id=? AND avatar_id=? AND match='exclude'");
    const insert = repo.connection.prepare("INSERT INTO loadout_import_plans(loadout_id,plan_id,loadout_version,avatar_version,created_at) VALUES(?,?,?,?,?)");
    const createdAt = new Date().toISOString();
    for (const planId of planIds) {
      const plan = repo.getImportPlan(planId);
      if (!plan || excluded.get(plan.item_id, loadout.avatar_id) ||
        !matchesPin(parseJson<SourceSnapshot>(plan.source_snapshot_json), pins.get(plan.item_id))) {
        throw conflict("素材包已变化或适配标记已更新，请返回搭配清单重新检查", "OUTFIT_PIN_MISMATCH");
      }
      insert.run(request.loadoutId, planId, request.expectedVersion, loadout.avatar_version, createdAt);
    }
    return { associated: planIds, unmatched: [] };
  }).immediate();
}

export function getOutfitImportStates(repo: Repo, loadoutId: number, projectPath: string): { items: Array<{ assetId: number; relPath: string; sha256: string; status: LoadoutImportState; planId: number; runId?: number }> } {
  const loadout = readLoadout(repo, loadoutId);
  const pins = readPins(repo, loadoutId);
  const rows = repo.connection.prepare(
    "SELECT lp.plan_id,lp.avatar_version,p.item_id,p.project_path,p.status AS plan_status,p.source_snapshot_json," +
    "r.id AS run_id,r.status AS run_status,r.verification_scope,r.checked_count,r.expected_count " +
    "FROM loadout_import_plans lp JOIN import_plans p ON p.id=lp.plan_id " +
    "LEFT JOIN import_runs r ON r.id=(SELECT id FROM import_runs WHERE plan_id=p.id ORDER BY id DESC LIMIT 1) " +
    "WHERE lp.loadout_id=? ORDER BY (r.id IS NULL),lp.id DESC",
  ).all(loadoutId) as PlanHistory[];
  const targetPath = normalizePath(projectPath);
  const seen = new Set<number>();
  return { items: rows.flatMap((row) => {
    if (seen.has(row.item_id) || row.avatar_version !== loadout.avatar_version || normalizePath(row.project_path) !== targetPath) return [];
    const pin = pins.get(row.item_id);
    if (!pin || !matchesPin(parseJson<SourceSnapshot>(row.source_snapshot_json), pin)) return [];
    seen.add(row.item_id);
    return [{ assetId: pin.assetId, relPath: pin.relPath, sha256: pin.sha256, status: importStatus(row),
      planId: row.plan_id, ...(row.run_id !== null ? { runId: row.run_id } : {}) }];
  }) };
}

function importStatus(row: PlanHistory): LoadoutImportState {
  const state = row.run_status ?? row.plan_status;
  if (state === "verified") {
    return row.verification_scope === "all" && (row.expected_count ?? 0) > 0 && row.checked_count === row.expected_count ? "verified" : "partial_success";
  }
  if (["partial_success", "partial", "sampled", "verified_sampled"].includes(state)) return "partial_success";
  if (["failed", "blocked", "source_changed", "source_unavailable"].includes(state)) return "failed";
  if (state === "cancelled" || state === "canceled") return "cancelled";
  if (["running", "executing", "importing", "verifying"].includes(state)) return "importing";
  if (["planned", "ready", "needs_confirmation"].includes(state)) return "pending";
  return "unknown";
}
