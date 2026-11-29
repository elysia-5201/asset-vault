import { request } from "./api";

export type MigrationCandidate = { assetId: number; itemId: number; title: string; oldPath: string; newPath: string; sha256: string; size: number; sourceUnavailable: boolean };
export type MigrationRoot = { id: number; path: string; enabled: number; mode: string };
export type MigrationPreview = { previewId: string; sourceRootId: number; sourceDirectory: string; directory: string; visited: number; hashed: number; skipped: number; truncated: boolean; candidates: MigrationCandidate[]; available: number; ambiguous: number; applyLimit: number; note: string };
export const listMigrationRoots = () => request<{ roots: MigrationRoot[] }>("GET", "/library-migration/roots");
export const previewLibraryMigration = (sourceRootId: number, directory: string) =>
  request<MigrationPreview>("POST", "/library-migration/preview", { sourceRootId, directory }, { timeoutMs: 0 });
export const applyLibraryMigration = (previewId: string, selections: number[]) =>
  request<{ results: { assetId: number; ok: boolean; message?: string }[]; applied: number; failed: number; directory: string; remainingCandidates: number }>(
    "POST", "/library-migration/apply", { previewId, selections }, { timeoutMs: 0 });
