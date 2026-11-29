import { request } from "./api";

export type BackupRow = { id: string; createdAt: string; mediaFiles: number; mediaBytes: number; databaseBytes: number };
export type BackupPreflight = { valid: true; backup: BackupRow; summary: { items: number; assets: number; avatars: number; settings: number }; confirmationToken: string };
export const listBackups = () => request<{ backups: BackupRow[] }>("GET", "/backups");
export const restoreStatus = () => request<{ queued: boolean; backupId?: string | null; queuedAt?: string | null }>("GET", "/backups/restore");
export const createBackup = () => request<{ backup: BackupRow }>("POST", "/backups", undefined, { timeoutMs: 0 });
export const preflightBackup = (backupId: string) => request<BackupPreflight>("POST", "/backups/preflight", { backupId }, { timeoutMs: 0 });
export const queueBackupRestore = (backupId: string, confirmationToken: string) =>
  request<{ queued: true; restartRequired: true; backup: BackupRow; summary: BackupPreflight["summary"] }>("POST", "/backups/restore", { backupId, confirmationToken }, { timeoutMs: 0 });
export const cancelBackupRestore = () => request<{ cancelled: boolean }>("DELETE", "/backups/restore");
