export type ScanOwnershipTarget =
  | { kind: "existing"; itemId: number; title: string; boothId: string | null }
  | { kind: "booth"; boothId: string; title: string }
  | { kind: "local"; key: string; title: string };

export interface ScanOwnership {
  group: string;
  proposed: ScanOwnershipTarget;
  evidence: string[];
  review: boolean;
  editable: boolean;
  confirmed?: ScanOwnershipTarget;
}

export type ScanOwnershipDecision =
  | { action: "confirm" | "separate" }
  | { action: "merge"; title: string }
  | { action: "existing"; itemId: number }
  | { action: "booth"; reference: string; title?: string };

export interface ScanApplyEntry {
  id: number;
  pathNorm: string;
  change: string;
  assetId?: number;
  ownership?: {
    target: ScanOwnershipTarget;
    size: number;
    mtime: string;
    confirmed: boolean;
  };
}
