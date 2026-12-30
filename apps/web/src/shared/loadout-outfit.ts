export interface LoadoutPackagePin {
  assetId: number;
  relPath: string;
  sha256: string;
  size: number;
  label: string;
  versionKey: string | null;
  avatarVersion: string | null;
  confirmedForAvatarVersion?: boolean;
}

export type LoadoutCompatibility = "confirmed" | "needs_confirmation" | "incompatible";
export type LoadoutCheckState = "ready" | "missing" | "needs_choice" | "changed" | "unindexed";
export type LoadoutImportState = "pending" | "importing" | "verified" | "partial_success" | "failed" | "unknown" | "cancelled";

export interface LoadoutPackageOption {
  unitId: number;
  assetId: number;
  label: string;
  compatibility: LoadoutCompatibility;
  versionKey: string | null;
}

export interface LoadoutCheckItem {
  itemId: number;
  state: LoadoutCheckState;
  compatibility: LoadoutCompatibility;
  pin: LoadoutPackagePin | null;
  unitId: number | null;
  options: LoadoutPackageOption[];
  verified: boolean;
  localAvailable: boolean;
  importState?: LoadoutImportState;
  evidence?: string;
}

export interface LoadoutCheck {
  loadoutId: number;
  version: number;
  avatarVersion: string | null;
  total: number;
  localReady: number;
  importReady: number;
  verified: number;
  items: LoadoutCheckItem[];
  collected?: number;
}
