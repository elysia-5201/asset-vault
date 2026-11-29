import { stat } from "node:fs/promises";
import type { LoadoutCheck, LoadoutCheckItem, LoadoutCompatibility, LoadoutPackageOption, LoadoutPackagePin } from "../../../../packages/core/src/loadout-outfit";
import { AppError } from "../../../../packages/core/src/contracts";
import { parseVersionKey } from "../../../../packages/core/src/dedupe";
import { patchLoadoutItem } from "../db/loadouts";
import type { Repo } from "../db/repo";
import { getOutfitImportStates } from "./loadout-imports";

interface Outfit {
  id: number;
  version: number;
  avatar_id: number;
  avatar_version: string | null;
}

interface Member {
  item_id: number;
  version: number;
  status: string;
  package_pin_json: string | null;
  avatar_match: string | null;
}

interface FileRow {
  id: number;
  item_id: number;
  path: string;
  size: number;
  mtime: string | null;
  container: string;
  sha256: string | null;
  sha256_state: string;
  version_key: string | null;
}

interface UnitRow {
  id: number;
  asset_id: number;
  rel_path: string;
  policy: string;
  avatar_json: string | null;
}

function readOutfit(repo: Repo, id: number): Outfit {
  const row = repo.connection.prepare("SELECT id,version,avatar_id,avatar_version FROM loadouts WHERE id=?").get(id) as Outfit | undefined;
  if (!row) throw new AppError("NOT_FOUND", "搭配方案不存在", 404);
  return row;
}

function parsePin(raw: string | null): LoadoutPackagePin | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as LoadoutPackagePin | null;
    if (parsed && Number.isSafeInteger(parsed.assetId) && parsed.assetId > 0 && typeof parsed.relPath === "string"
      && typeof parsed.sha256 === "string" && /^[a-f0-9]{64}$/i.test(parsed.sha256)
      && Number.isSafeInteger(parsed.size) && parsed.size >= 0 && typeof parsed.label === "string") return parsed;
  } catch { /* Invalid persisted pins need selection again. */ }
  return null;
}

function confirmedAvatar(unit: UnitRow, avatarId: number): boolean {
  try {
    const evidence = JSON.parse(unit.avatar_json ?? "[]") as { avatarId: number; level: string }[] | null;
    return Array.isArray(evidence) && evidence.some((row) => row?.avatarId === avatarId && row.level === "confirmed");
  } catch { return false; }
}

const nameOf = (path: string) => path.split(/[\\/]/).at(-1) ?? path;

function versionConflict() {
  return new AppError("CONFLICT", "搭配方案已更新，请刷新后重试", 409, { code: "LOADOUT_VERSION_CONFLICT" });
}

async function inspectOutfit(repo: Repo, id: number) {
  const outfit = readOutfit(repo, id);
  const db = repo.connection;
  const members = db.prepare(`SELECT li.item_id,li.version,li.package_pin_json,i.status,ia.match AS avatar_match
    FROM loadout_items li JOIN items i ON i.id=li.item_id
    LEFT JOIN item_avatars ia ON ia.item_id=i.id AND ia.avatar_id=?
    WHERE li.loadout_id=? AND li.deleted_at IS NULL ORDER BY li.position,li.item_id`).all(outfit.avatar_id, id) as Member[];
  const files = db.prepare(`SELECT a.id,a.item_id,a.path,a.size,a.mtime,a.container,a.sha256,a.sha256_state,s.version_key
    FROM loadout_items li JOIN items i ON i.id=li.item_id AND i.status<>'trashed'
    JOIN assets a ON a.item_id=i.id LEFT JOIN asset_signatures s ON s.asset_id=a.id
    WHERE li.loadout_id=? AND li.deleted_at IS NULL AND a.status='present'`).all(id) as FileRow[];
  const units = db.prepare(`SELECT u.id,u.asset_id,u.rel_path,u.policy,u.avatar_json
    FROM loadout_items li JOIN items i ON i.id=li.item_id AND i.status<>'trashed'
    JOIN assets a ON a.item_id=i.id AND a.status='present'
    JOIN asset_units u ON u.asset_id=a.id AND u.item_id=i.id
    WHERE li.loadout_id=? AND li.deleted_at IS NULL AND u.importable=1
    ORDER BY a.id,u.rel_path,u.id`).all(id) as UnitRow[];

  const available = new Map<number, { local: boolean; fingerprint: boolean }>();
  for (let i = 0; i < files.length; i += 8) {
    await Promise.all(files.slice(i, i + 8).map(async (file) => {
      const current = await stat(file.path).catch(() => null);
      const local = file.container === "dir" ? current?.isDirectory() === true : current?.isFile() === true;
      const fingerprint = current?.isFile() === true && current.size === file.size && file.mtime === current.mtime.toISOString()
        && file.sha256_state === "ok" && !!file.sha256 && /^[a-f0-9]{64}$/i.test(file.sha256);
      available.set(file.id, { local, fingerprint });
    }));
  }
  const filesById = new Map(files.map((file) => [file.id, file]));
  const filesByItem = new Map<number, FileRow[]>();
  for (const file of files) {
    const group = filesByItem.get(file.item_id) ?? [];
    group.push(file);
    filesByItem.set(file.item_id, group);
  }
  const unitsByItem = new Map<number, UnitRow[]>();
  for (const unit of units) {
    const file = filesById.get(unit.asset_id);
    if (!file) continue;
    const group = unitsByItem.get(file.item_id) ?? [];
    group.push(unit);
    unitsByItem.set(file.item_id, group);
  }
  const autoPicks: { itemId: number; unitId: number; assetId: number; relPath: string; sha256: string; expectedVersion: number }[] = [];
  const items = members.map((member): LoadoutCheckItem => {
    const pin = parsePin(member.package_pin_json);
    const unpinned = member.package_pin_json === null;
    const excluded = member.avatar_match === "exclude";
    const itemFiles = filesByItem.get(member.item_id) ?? [];
    const localAvailable = pin ? filesById.get(pin.assetId)?.item_id === member.item_id && available.get(pin.assetId)?.local === true
      : itemFiles.some((file) => available.get(file.id)?.local);
    const candidates = (unitsByItem.get(member.item_id) ?? []).filter((unit) => available.get(unit.asset_id)?.fingerprint);
    const options = candidates.map((unit): LoadoutPackageOption => {
      const file = filesById.get(unit.asset_id)!;
      return { unitId: unit.id, assetId: file.id, label: unit.rel_path ? nameOf(file.path) + " › " + unit.rel_path : nameOf(file.path),
        compatibility: excluded ? "incompatible" : confirmedAvatar(unit, outfit.avatar_id) && !outfit.avatar_version ? "confirmed" : "needs_confirmation",
        versionKey: file.version_key ?? parseVersionKey(nameOf(file.path)) };
    });
    const pinnedUnit = candidates.find((unit) => {
      if (!pin || pin.assetId !== unit.asset_id || pin.relPath !== unit.rel_path) return false;
      const file = filesById.get(unit.asset_id)!;
      return pin.size === file.size && pin.sha256.toLowerCase() === file.sha256?.toLowerCase();
    });
    const pinnedOption = options.find((option) => option.unitId === pinnedUnit?.id);
    const compatibility: LoadoutCompatibility = excluded ? "incompatible"
      : pinnedOption && outfit.avatar_version && pin?.avatarVersion === outfit.avatar_version && pin.confirmedForAvatarVersion === true
        ? "confirmed" : pinnedOption?.compatibility ?? (options.length === 1 ? options[0].compatibility : "needs_confirmation");
    if (unpinned && !excluded && candidates.length === 1 && candidates[0].policy === "single_unitypackage"
        && confirmedAvatar(candidates[0], outfit.avatar_id)) {
      const unit = candidates[0];
      autoPicks.push({ itemId: member.item_id, unitId: unit.id, assetId: unit.asset_id, relPath: unit.rel_path,
        sha256: filesById.get(unit.asset_id)!.sha256!, expectedVersion: member.version });
    }
    const state = member.status === "trashed" || !localAvailable ? "missing"
      : !unpinned ? pinnedOption ? "ready" : "changed"
        : options.length > 0 ? "needs_choice" : "unindexed";
    const evidence = excluded ? "素材已被标为不适配此 Avatar"
      : state === "changed" ? "已锁定的包或文件指纹发生变化，请重新选择"
        : state === "unindexed" ? "请先分析包内结构并完成文件指纹计算"
          : outfit.avatar_version && compatibility !== "confirmed" ? "目标 Avatar 版本待确认"
            : state === "needs_choice" && options.length > 1 ? "有多个包可选，请指定这套搭配使用的包" : undefined;
    return { itemId: member.item_id, state, compatibility, pin, unitId: pinnedOption?.unitId ?? null, options, verified: false, localAvailable, evidence };
  });
  return { outfit, items, autoPicks };
}

export async function checkOutfit(repo: Repo, id: number, projectPath?: string): Promise<LoadoutCheck> {
  const { outfit, items } = await inspectOutfit(repo, id);
  if (projectPath) {
    const key = (pin: Pick<LoadoutPackagePin, "assetId" | "relPath" | "sha256">) =>
      JSON.stringify([pin.assetId, pin.relPath, pin.sha256.toLowerCase()]);
    const states = new Map(getOutfitImportStates(repo, id, projectPath).items.map((row) => [key(row), row.status]));
    for (const row of items) {
      row.importState = row.pin && row.state === "ready" ? states.get(key(row.pin)) ?? "pending" : "pending";
      row.verified = row.importState === "verified";
    }
  }
  return {
    loadoutId: id, version: outfit.version, avatarVersion: outfit.avatar_version, total: items.length,
    localReady: items.filter((row) => row.localAvailable).length,
    importReady: items.filter((row) => row.state === "ready" && row.compatibility !== "incompatible").length,
    verified: items.filter((row) => row.verified).length,
    items,
  };
}

export async function collectOutfit(repo: Repo, id: number, expectedVersion: number, projectPath?: string): Promise<LoadoutCheck> {
  if (readOutfit(repo, id).version !== expectedVersion) throw versionConflict();
  const { autoPicks } = await inspectOutfit(repo, id);
  repo.connection.transaction(() => {
    if (readOutfit(repo, id).version !== expectedVersion) throw versionConflict();
    for (const pick of autoPicks) {
      const asset = repo.getAsset(pick.assetId);
      const unit = repo.getUnitsByIds([pick.unitId])[0];
      if (!asset || asset.sha256_state !== "ok" || asset.sha256 !== pick.sha256
        || !unit || unit.asset_id !== pick.assetId || unit.rel_path !== pick.relPath) throw versionConflict();
      patchLoadoutItem(repo, id, pick.itemId, { packageUnitId: pick.unitId, expectedVersion: pick.expectedVersion });
    }
  }).immediate();
  return { ...await checkOutfit(repo, id, projectPath), collected: autoPicks.length };
}
