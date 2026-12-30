export interface OwnershipFile {
  assetId: number;
  name: string;
  path: string;
  family: string | null;
  evidence: string[];
  avatars: string[];
}

export interface OwnershipCandidate {
  itemId: number;
  title: string;
  sourceUrl: string | null;
  revision: string;
  files: OwnershipFile[];
  assetCount: number;
}

export interface OwnershipReport {
  candidates: OwnershipCandidate[];
  nextOffset: number | null;
}

export interface OwnershipSelection {
  itemId: number;
  revision: string;
  assetIds: number[];
  destination: { itemId: number } | { title: string; boothUrl?: string; shopName?: string; categoryName?: string };
}

export interface OwnershipResult {
  itemId: number;
  title: string;
  moved: number;
  undoId: number;
  galleryJobId?: number;
}
