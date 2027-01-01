import { useCallback, useEffect, useRef, useState } from "react";
import {
  deleteUnitySceneBackups,
  describeError,
  listUnitySceneBackups,
  pingUnityAsset,
  restoreUnitySceneBackup,
  type UnitySceneBackupItem,
} from "../../api";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";

export function formatSceneBackupTimestamp(ts: string): string {
  if (!/^\d{14}$/.test(ts)) return ts;
  return `${ts.slice(0, 4)}-${ts.slice(4, 6)}-${ts.slice(6, 8)} ${ts.slice(8, 10)}:${ts.slice(10, 12)}:${ts.slice(12, 14)}`;
}

export interface AgentSceneBackupsDrawerProps {
  projectPath: string;
  unityConnected: boolean;
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}

export function AgentSceneBackupsDrawer(props: AgentSceneBackupsDrawerProps) {
  const { projectPath, unityConnected, onClose, onToast } = props;
  const { t } = useI18n();
  const tw = useWorkbenchT();

  const [loading, setLoading] = useState(false);
  const [sceneName, setSceneName] = useState("");
  const [backups, setBackups] = useState<UnitySceneBackupItem[]>([]);
  const [error, setError] = useState("");
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [confirmAction, setConfirmAction] = useState<{ kind: "restore" | "delete" | "cleanAll"; target?: string } | null>(null);
  const loadGenRef = useRef(0);
  const mountedRef = useRef(true);
  const canOperate = unityConnected && Boolean(projectPath.trim());

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      loadGenRef.current += 1;
    };
  }, []);

  const loadBackups = useCallback(async () => {
    const gen = ++loadGenRef.current;
    if (!unityConnected || !projectPath.trim()) {
      setBackups([]);
      setSceneName("");
      setError("");
      setLoading(false);
      return;
    }
    setLoading(true);
    setError("");
    try {
      const res = await listUnitySceneBackups(projectPath);
      if (!mountedRef.current || loadGenRef.current !== gen) return;
      setSceneName(res.sceneName || "");
      setBackups(res.backups ?? []);
    } catch (e) {
      if (!mountedRef.current || loadGenRef.current !== gen) return;
      setError(describeError(e));
    } finally {
      if (mountedRef.current && loadGenRef.current === gen) {
        setLoading(false);
      }
    }
  }, [projectPath, unityConnected]);

  useEffect(() => {
    void loadBackups();
  }, [loadBackups]);

  const handlePing = async (backupName: string) => {
    if (busyKey) return;
    setBusyKey(`ping:${backupName}`);
    try {
      await pingUnityAsset({ sceneObjectPath: backupName });
      onToast("ok", tw("ag.changelogPingSceneTip", { path: backupName }));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleRestore = async (backupName: string) => {
    if (busyKey || !projectPath.trim()) return;
    setBusyKey(`restore:${backupName}`);
    try {
      const res = await restoreUnitySceneBackup({ backupName, projectPath });
      onToast("ok", tw("ag.changelogRollbackDone", { avatar: res.restoredName, backup: res.backupName }));
      setConfirmAction(null);
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleDelete = async (names: string[]) => {
    if (busyKey || !projectPath.trim() || names.length === 0) return;
    setBusyKey(names.length === 1 ? `delete:${names[0]}` : "cleanAll");
    try {
      const res = await deleteUnitySceneBackups({ projectPath, backupNames: names });
      onToast("ok", tw("ag.sceneBackupsDeleteOk", { count: res.deleted.length }));
      setConfirmAction(null);
      await loadBackups();
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setBusyKey(null);
    }
  };

  return (
    <div className="agent-skills-drawer agent-backups-drawer">
      <div className="agent-skills-drawer-head">
        <strong>
          💾 {tw("ag.sceneBackupsTitle")}
          {sceneName ? ` · ${sceneName}` : ""}
        </strong>
        <div className="row" style={{ gap: "4px" }}>
          <button
            type="button"
            className="btn tiny ghost"
            disabled={loading || !!busyKey || !canOperate}
            onClick={() => void loadBackups()}
          >
            {loading ? t("common.loading") : tw("ag.sceneBackupsRefresh")}
          </button>
          {backups.length > 0 && (
            confirmAction?.kind === "cleanAll" ? (
              <>
                <button
                  type="button"
                  className="btn tiny danger"
                  disabled={!!busyKey}
                  onClick={() => void handleDelete(backups.map((b) => b.backupName))}
                >
                  {busyKey === "cleanAll" ? t("common.loading") : tw("ag.sceneBackupsCleanAllConfirm", { count: backups.length })}
                </button>
                <button
                  type="button"
                  className="btn tiny ghost"
                  disabled={!!busyKey}
                  onClick={() => setConfirmAction(null)}
                >
                  {t("common.cancel")}
                </button>
              </>
            ) : (
              <button
                type="button"
                className="btn tiny ghost"
                disabled={loading || !!busyKey}
                onClick={() => setConfirmAction({ kind: "cleanAll" })}
              >
                🗑 {tw("ag.sceneBackupsCleanAll")}
              </button>
            )
          )}
          <button type="button" className="btn tiny ghost" onClick={onClose}>
            ✕
          </button>
        </div>
      </div>

      <div className="agent-backups-body">
        {!canOperate ? (
          <div className="hint">{tw("ag.sceneBackupsNoUnity")}</div>
        ) : error ? (
          <div className="err">{error}</div>
        ) : loading && backups.length === 0 ? (
          <div className="hint">{t("common.loading")}</div>
        ) : backups.length === 0 ? (
          <div className="hint">{tw("ag.sceneBackupsEmpty")}</div>
        ) : (
          <div className="agent-backups-list">
            {backups.map((bk) => {
              const isRestoring = busyKey === `restore:${bk.backupName}`;
              const isDeleting = busyKey === `delete:${bk.backupName}`;
              const confirmingRestore = confirmAction?.kind === "restore" && confirmAction.target === bk.backupName;
              const confirmingDelete = confirmAction?.kind === "delete" && confirmAction.target === bk.backupName;
              return (
                <div key={bk.backupName} className="agent-backup-row">
                  <div className="agent-backup-meta">
                    <div className="agent-backup-title">
                      <strong>{bk.originalName}</strong>
                      <span className="hint">{formatSceneBackupTimestamp(bk.timestamp)}</span>
                    </div>
                    <div className="agent-backup-sub hint">
                      <code>{bk.backupName}</code>
                      <span>· {tw("ag.sceneBackupsChildCount", { count: bk.childCount })}</span>
                    </div>
                  </div>
                  <div className="agent-backup-actions">
                    <button
                      type="button"
                      className="btn tiny ghost"
                      disabled={!!busyKey}
                      title={tw("ag.changelogPingSceneTip", { path: bk.backupName })}
                      onClick={() => void handlePing(bk.backupName)}
                    >
                      🎯
                    </button>
                    {confirmingRestore ? (
                      <>
                        <button
                          type="button"
                          className="btn tiny primary"
                          disabled={!!busyKey}
                          onClick={() => void handleRestore(bk.backupName)}
                        >
                          {isRestoring ? t("common.loading") : t("common.confirm")}
                        </button>
                        <button
                          type="button"
                          className="btn tiny ghost"
                          disabled={!!busyKey}
                          onClick={() => setConfirmAction(null)}
                        >
                          {t("common.cancel")}
                        </button>
                      </>
                    ) : confirmingDelete ? (
                      <>
                        <button
                          type="button"
                          className="btn tiny danger"
                          disabled={!!busyKey}
                          onClick={() => void handleDelete([bk.backupName])}
                        >
                          {isDeleting ? t("common.loading") : t("common.confirm")}
                        </button>
                        <button
                          type="button"
                          className="btn tiny ghost"
                          disabled={!!busyKey}
                          onClick={() => setConfirmAction(null)}
                        >
                          {t("common.cancel")}
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          type="button"
                          className="btn tiny"
                          disabled={!!busyKey}
                          onClick={() => setConfirmAction({ kind: "restore", target: bk.backupName })}
                        >
                          ↩️ {tw("ag.changelogRollbackBtn")}
                        </button>
                        <button
                          type="button"
                          className="btn tiny ghost"
                          disabled={!!busyKey}
                          title={tw("ag.sceneBackupsDeleteTip")}
                          onClick={() => setConfirmAction({ kind: "delete", target: bk.backupName })}
                        >
                          🗑
                        </button>
                      </>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
