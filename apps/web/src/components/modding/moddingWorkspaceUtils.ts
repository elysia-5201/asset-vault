import { createElement, type ReactNode } from "react";
import type { AvatarCard } from "../../types";

export type ModdingRightTab = "inspect" | "agent" | "workbench" | "lookup" | "timeline" | "tools";
export type ModdingToolsSubTab = "inventory" | "avatar-health" | "history" | "mcp-install";
export type LeftScope = "avatar" | "installed" | "loadouts" | "all";

export const VIRTUAL_MOD_GRID_THRESHOLD = 60;

export const RIGHT_TAB_ORDER_KEY = "av.modding.rightTabOrder";
export const DEFAULT_RIGHT_TABS: ModdingRightTab[] = ["inspect", "agent", "workbench", "lookup", "timeline", "tools"];
export const TAB_DRAG_THRESHOLD_PX = 5;

export const SPLIT_STORAGE_KEY = "av.modding.splitPct";
export const SPLIT_DEFAULT_PCT = 54;
export const SPLIT_MIN_PCT = 28;
export const SPLIT_MAX_PCT = 74;

const URL_RE = /(https?:\/\/[^\s<>"'\uFF09)\]]+)/gu;

export function renderLinkedText(text: string): ReactNode[] {
  const parts = text.split(URL_RE);
  return parts.map((part, idx) =>
    idx % 2 === 1
      ? createElement("a", { key: idx, href: part, target: "_blank", rel: "noreferrer" }, part)
      : createElement("span", { key: idx }, part),
  );
}

export function readInitialRightTabOrder(): ModdingRightTab[] {
  try {
    const raw = window.localStorage.getItem(RIGHT_TAB_ORDER_KEY);
    if (!raw) return [...DEFAULT_RIGHT_TABS];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [...DEFAULT_RIGHT_TABS];
    const validSet = new Set<string>(DEFAULT_RIGHT_TABS);
    const seen = new Set<ModdingRightTab>();
    const result: ModdingRightTab[] = [];
    for (const entry of parsed) {
      if (typeof entry === "string" && validSet.has(entry)) {
        const tab = entry as ModdingRightTab;
        if (!seen.has(tab)) {
          seen.add(tab);
          result.push(tab);
        }
      }
    }
    for (const tab of DEFAULT_RIGHT_TABS) {
      if (!seen.has(tab)) {
        result.push(tab);
      }
    }
    return result;
  } catch {
    return [...DEFAULT_RIGHT_TABS];
  }
}

export function saveRightTabOrder(order: ModdingRightTab[]): void {
  try {
    window.localStorage.setItem(RIGHT_TAB_ORDER_KEY, JSON.stringify(order));
  } catch {
    /* ignore storage errors */
  }
}

export function clampSplitPct(val: number): number {
  if (!Number.isFinite(val)) return SPLIT_DEFAULT_PCT;
  return Math.min(SPLIT_MAX_PCT, Math.max(SPLIT_MIN_PCT, val));
}

export function readInitialSplitPct(): number {
  try {
    const raw = window.localStorage.getItem(SPLIT_STORAGE_KEY);
    if (!raw) return SPLIT_DEFAULT_PCT;
    return clampSplitPct(Number(raw));
  } catch {
    return SPLIT_DEFAULT_PCT;
  }
}

export function saveSplitPct(val: number): void {
  try {
    window.localStorage.setItem(SPLIT_STORAGE_KEY, String(Math.round(clampSplitPct(val) * 10) / 10));
  } catch {
    /* ignore storage errors */
  }
}

export function normalizePathKey(raw: string): string {
  return raw.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase();
}

export function guessAvatarForProject(
  editorAvatarId: number | null | undefined,
  projectName: string | undefined,
  avatars: AvatarCard[],
): number | null {
  if (editorAvatarId && avatars.some((a) => a.id === editorAvatarId)) {
    return editorAvatarId;
  }
  const needle = (projectName ?? "").trim().toLowerCase();
  if (!needle) return null;
  const exact = avatars.find((a) =>
    a.name.trim().toLowerCase() === needle
    || (a.aliases ?? []).some((al) => al.trim().toLowerCase() === needle),
  );
  if (exact) return exact.id;
  const partial = avatars.find((a) => {
    const n = a.name.trim().toLowerCase();
    return n.length >= 2 && (needle.includes(n) || n.includes(needle));
  });
  return partial ? partial.id : null;
}
