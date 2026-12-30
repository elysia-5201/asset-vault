import { useState } from "react";
import { describeError, pingUnityAsset, restoreUnitySceneBackup } from "../../api";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";
import type { AgentChangelogSummary } from "./agentChangelog";

export type AgentChangelogCardProps = {
  changelog: AgentChangelogSummary;
  defaultOpen: boolean;
  unityConnected: boolean;
  projectPath: string;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
};

export function AgentChangelogCard(props: AgentChangelogCardProps) {
  const { changelog, defaultOpen, unityConnected, projectPath, onToast } = props;
  const { t } = useI18n();
  const tw = useWorkbenchT();

  const [open, setOpen] = useState(defaultOpen);
  const [pingingKey, setPingingKey] = useState<string | null>(null);
  const [confirmRollback, setConfirmRollback] = useState(false);
  const [rollingBack, setRollingBack] = useState(false);

  const handlePingAsset = async (assetPath: string) => {
    if (!unityConnected) {
      onToast("info", tw("mw.needUnityMcp"));
      return;
    }
    const key = `asset:${assetPath}`;
    if (pingingKey) return;
    setPingingKey(key);
    try {
      const res = await pingUnityAsset({ assetPath });
      onToast("ok", tw("mw.pingedToast", { path: res.pingedPath || assetPath }));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setPingingKey(null);
    }
  };

  const handlePingScene = async (sceneObjectPath: string) => {
    if (!unityConnected) {
      onToast("info", tw("mw.needUnityMcp"));
      return;
    }
    const key = `scene:${sceneObjectPath}`;
    if (pingingKey) return;
    setPingingKey(key);
    try {
      const res = await pingUnityAsset({ sceneObjectPath });
      onToast("ok", tw("mw.pingedToast", { path: res.pingedPath || sceneObjectPath }));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setPingingKey(null);
    }
  };

  const canRollback = unityConnected && Boolean(projectPath.trim());

  const handleRestoreBackup = async () => {
    const bk = changelog.sceneBackup;
    if (!bk || rollingBack) return;
    if (!canRollback) {
      onToast("info", tw("mw.needUnityMcp"));
      return;
    }
    setRollingBack(true);
    try {
      const res = await restoreUnitySceneBackup({
        backupName: bk.backupName,
        originalName: bk.originalName,
        projectPath: projectPath.trim(),
      });
      setConfirmRollback(false);
      onToast(
        "ok",
        tw("ag.changelogRollbackDone", {
          backup: res.backupName || bk.backupName,
          avatar: res.restoredName || bk.originalName,
        }),
      );
    } catch (e) {
      onToast("bad", tw("ag.changelogRollbackErr", { err: describeError(e) }));
    } finally {
      setRollingBack(false);
    }
  };

  const hasTargets = changelog.assetPaths.length > 0 || changelog.scenePaths.length > 0;

  return (
    <div className="agent-changelog-card">
      <button
        type="button"
        className="agent-changelog-head"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="agent-changelog-title">
          🛠️ {tw("ag.changelogTitle", { count: changelog.writes.length })}
        </span>
        <span className="agent-changelog-meta">
          {changelog.sceneBackup && (
            <span className="agent-changelog-badge">
              💾 {changelog.sceneBackup.backupName}
            </span>
          )}
          <span aria-hidden="true">{open ? "▾" : "▸"}</span>
        </span>
      </button>

      {open && (
        <div className="agent-changelog-body">
          <ul className="agent-changelog-ops">
            {changelog.writes.map((w, idx) => (
              <li key={`${w.name}-${idx}`}>
                <span className="agent-changelog-op-label">{w.label}</span>
                {w.summary && <span className="agent-changelog-op-summary">{w.summary}</span>}
              </li>
            ))}
          </ul>

          {hasTargets && (
            <div className="agent-changelog-targets">
              <span className="agent-changelog-sublabel">{tw("ag.changelogLocateLabel")}</span>
              <div className="agent-changelog-chips">
                {changelog.scenePaths.map((sp) => {
                  const key = `scene:${sp}`;
                  return (
                    <button
                      key={key}
                      type="button"
                      className="agent-changelog-chip"
                      disabled={Boolean(pingingKey)}
                      title={tw("ag.changelogPingSceneTip", { path: sp })}
                      onClick={() => void handlePingScene(sp)}
                    >
                      🎯 {sp}
                    </button>
                  );
                })}
                {changelog.assetPaths.map((ap) => {
                  const key = `asset:${ap}`;
                  const shortName = ap.split("/").pop() || ap;
                  return (
                    <button
                      key={key}
                      type="button"
                      className="agent-changelog-chip"
                      disabled={Boolean(pingingKey)}
                      title={tw("ag.changelogPingAssetTip", { path: ap })}
                      onClick={() => void handlePingAsset(ap)}
                    >
                      📄 {shortName}
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {changelog.sceneBackup && (
            <div className="agent-changelog-rollback">
              <button
                type="button"
                className="btn tiny ghost"
                disabled={Boolean(pingingKey)}
                title={tw("ag.changelogPingSceneTip", { path: changelog.sceneBackup.backupName })}
                onClick={() => void handlePingScene(changelog.sceneBackup!.backupName)}
              >
                🔍 {tw("ag.changelogLocateBackup")}
              </button>
              {confirmRollback ? (
                <div className="agent-changelog-confirm">
                  <span className="agent-changelog-confirm-hint">
                    {tw("ag.changelogRollbackConfirm", { backup: changelog.sceneBackup.backupName })}
                  </span>
                  <button
                    type="button"
                    className="btn tiny danger"
                    disabled={rollingBack}
                    onClick={() => void handleRestoreBackup()}
                  >
                    {rollingBack ? t("common.loading") : t("common.confirm")}
                  </button>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    disabled={rollingBack}
                    onClick={() => setConfirmRollback(false)}
                  >
                    {t("common.cancel")}
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="btn tiny"
                  disabled={!canRollback || rollingBack}
                  title={
                    canRollback
                      ? tw("ag.changelogRollbackTip", { backup: changelog.sceneBackup.backupName })
                      : tw("mw.needUnityMcp")
                  }
                  onClick={() => setConfirmRollback(true)}
                >
                  ⏪ {tw("ag.changelogRollbackBtn")}
                </button>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
