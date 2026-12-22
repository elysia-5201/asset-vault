import { request } from "./api";

export type MigrationCandidate = { assetId: number; itemId: number; title: string; oldPath: string; newPath: string; sha256: string; size: number; sourceUnavailable: boolean };
export type MigrationRoot = { id: number; path: string; enabled: number; mode: string; assetCount?: number };
export type MigrationPreview = { previewId: string; sourceRootId: number; sourceDirectory: string; directory: string; visited: number; hashed: number; skipped: number; truncated: boolean; candidates: MigrationCandidate[]; available: number; ambiguous: number; applyLimit: number; note: string };
export const listMigrationRoots = () => request<{ roots: MigrationRoot[] }>("GET", "/library-migration/roots");
export const previewLibraryMigration = (sourceRootId: number, directory: string) =>
  request<MigrationPreview>("POST", "/library-migration/preview", { sourceRootId, directory }, { timeoutMs: 0 });
export const applyLibraryMigration = (previewId: string, selections: number[]) =>
  request<{ results: { assetId: number; ok: boolean; message?: string }[]; applied: number; failed: number; directory: string; remainingCandidates: number }>(
    "POST", "/library-migration/apply", { previewId, selections }, { timeoutMs: 0 });

export interface FullMigrationSampleItem {
  assetId: number;
  itemId: number;
  title: string;
  relPath: string;
  size: number;
  action: "copy" | "verify_existing" | "missing_source";
}

export interface FullMigrationPlan {
  planId: string;
  sourceRootId: number;
  sourcePath: string;
  destPath: string;
  destExists: boolean;
  destFreeBytes: number | null;
  spaceSufficient: boolean;
  totalAssets: number;
  copyCount: number;
  alreadyAtDestCount: number;
  missingSourceCount: number;
  totalBytes: number;
  bytesToCopy: number;
  warnings: string[];
  sampleItems: FullMigrationSampleItem[];
}

export interface FullMigrationError {
  assetId: number;
  itemId: number;
  title: string;
  relPath: string;
  reason: string;
  corrupted: boolean;
}

export interface FullMigrationTaskStatus {
  taskId: string;
  state: "running" | "done" | "done_with_errors" | "cancelled" | "failed";
  sourcePath: string;
  destPath: string;
  deleteSourceAfterVerify: boolean;
  totalFiles: number;
  processedFiles: number;
  verifiedOk: number;
  reusedExisting: number;
  skippedMissing: number;
  corruptedCount: number;
  failedCount: number;
  sourceDeletedCount: number;
  reboundAssets: number;
  totalBytes: number;
  copiedBytes: number;
  currentFile: string;
  currentStep: string;
  startedAt: string;
  finishedAt: string | null;
  errors: FullMigrationError[];
}

export const planFullLibraryMigration = (sourceRootId: number, directory: string, deleteSourceAfterVerify = false) =>
  request<FullMigrationPlan>("POST", "/library-migration/full-plan", { sourceRootId, directory, deleteSourceAfterVerify }, { timeoutMs: 60000 });

export const startFullLibraryMigration = (planId: string, deleteSourceAfterVerify: boolean) =>
  request<{ task: FullMigrationTaskStatus }>("POST", "/library-migration/full-start", { planId, confirm: true, deleteSourceAfterVerify }, { timeoutMs: 30000 });

export const getFullMigrationStatus = (taskId: string) =>
  request<{ task: FullMigrationTaskStatus }>("GET", "/library-migration/full-status/" + encodeURIComponent(taskId));

export const getActiveFullMigration = () =>
  request<{ task: FullMigrationTaskStatus | null }>("GET", "/library-migration/full-active");

export const cancelFullLibraryMigration = (taskId: string) =>
  request<{ ok: boolean; task: FullMigrationTaskStatus }>("POST", "/library-migration/full-cancel/" + encodeURIComponent(taskId), {});
