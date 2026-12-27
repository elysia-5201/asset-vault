import { describeError, getItem, workbenchItems, type ProjectRow } from "./api";
import { tHelper } from "./i18n/modules/helpers";
import type { WorkbenchItem } from "./types";
import type { LoadoutCompatibility, LoadoutPackagePin } from "@core/loadout-outfit";
import { sameSlot } from "./workbench-focus";

type Material = { id: number; title: string; packagePin?: LoadoutPackagePin | null; compatibility?: LoadoutCompatibility };

export interface LoadoutWorkbenchScope {
  id: number;
  name: string;
  avatarId: number;
  items: Material[];
  expectedVersion?: number;
  avatarVersion?: string | null;
  project?: Pick<ProjectRow, "name" | "path">;
}

export interface LoadoutPackages extends Material {
  units: WorkbenchItem[];
  notice?: string;
  canAnalyze?: boolean;
}

async function loadMaterial(item: Material): Promise<LoadoutPackages> {
  const units: WorkbenchItem[] = [];
  const limit = 500;
  try {
    for (let offset = 0; ; offset += limit) {
      const page = await workbenchItems({ itemId: item.id, limit, offset });
      units.push(...page.items.filter((unit) => unit.itemId === item.id));
      if (page.items.length < limit) break;
    }
    if (units.some((unit) => unit.importable)) return { ...item, units };
    if (units.length) {
      if (units.every((unit) => unit.assetStatus === "missing")) return { ...item, units, notice: tHelper("loadoutWb.missingSource") };
      const unknown = units.some((unit) => unit.policy === "unknown_structure" && unit.assetStatus !== "missing");
      return { ...item, units, notice: tHelper(unknown ? "loadoutWb.structurePending" : "loadoutWb.noUnityPackage"), canAnalyze: unknown };
    }
    const detail = await getItem(item.id);
    if (detail.item.status === "trashed") return { ...item, units, notice: tHelper("loadoutWb.inTrash") };
    if (!detail.assets.length) return { ...item, units, notice: tHelper("loadoutWb.noLocalFile") };
    if (detail.assets.every((asset) => asset.status === "missing")) return { ...item, units, notice: tHelper("loadoutWb.missingSource") };
    return { ...item, units, notice: tHelper("loadoutWb.needsAnalysis"), canAnalyze: true };
  } catch (error) {
    return { ...item, units: [], notice: tHelper("loadoutWb.readFailed", { error: describeError(error) }) };
  }
}

export async function loadLoadoutPackages(scope: LoadoutWorkbenchScope, isActive: () => boolean): Promise<LoadoutPackages[]> {
  const results: LoadoutPackages[] = [];
  const concurrency = 4;
  for (let i = 0; i < scope.items.length && isActive(); i += concurrency) {
    results.push(...await Promise.all(scope.items.slice(i, i + concurrency).map(loadMaterial)));
  }
  return results;
}

/** 只有唯一且明确适配的普通包才预选，其余交给用户选择。 */
export function defaultLoadoutPackage(row: LoadoutPackages, avatarId: number, allUnits: WorkbenchItem[]): WorkbenchItem | undefined {
  if (row.packagePin) {
    const matches = row.units.filter((unit) => unit.importable && unit.assetId === row.packagePin!.assetId && unit.relPath === row.packagePin!.relPath);
    if (matches.length !== 1) return;
    const unit = matches[0];
    const avatarMatch = unit.avatarMatches?.find((avatar) => avatar.id === avatarId);
    if (avatarMatch?.level === "incompatible") return;
    return unit;
  }
  const packageUnits = row.units.filter((unit) => unit.importable
    || unit.policy === "single_unitypackage" || unit.policy === "mixed_unitypackage");
  if (packageUnits.length !== 1) return;
  const unit = packageUnits[0];
  if (!unit.importable || unit.mixed || unit.suggested || unit.policy !== "single_unitypackage") return;
  const matches = unit.avatarMatches?.some((avatar) => avatar.id === avatarId && avatar.level === "confirmed")
    ?? (unit.avatarId === avatarId && unit.level === "confirmed");
  if (matches && !allUnits.some((other) => other.unitId !== unit.unitId && sameSlot(unit, other))) return unit;
}
