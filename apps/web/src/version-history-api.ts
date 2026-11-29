import { request } from "./api";

export interface VersionHistoryEvent {
  id: number; linkId: number; eventType: "created" | "updated" | "rollback"; changedAt: string;
  before: Record<string, unknown> | null; after: Record<string, unknown> | null; rollbackOf: number | null;
  assetAPath: string | null; assetBPath: string | null;
}
export async function getVersionHistory(itemId: number): Promise<{ itemId: number; events: VersionHistoryEvent[] }> {
  return request("GET", "/items/" + itemId + "/version-history");
}
export async function rollbackVersionHistory(itemId: number, eventId: number, expectedVersion: number): Promise<{ rolledBack: true; eventId: number; rollbackEventId: number; linkId: number }> {
  return request("POST", "/items/" + itemId + "/version-history/" + eventId + "/rollback", { confirm: true, expectedVersion });
}
