import type { RefObject } from "react";
import type { AgentThread, UnityWritePolicy } from "../../types";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";

export interface ConfiguredProviderOption {
  id: string;
  name: string;
  models: string[];
}

export type AgentHeaderProps = {
  unityConnected: boolean;
  projectPath: string;
  displayProject: string;
  threads: AgentThread[];
  activeThreadId: number | null;
  loadingThreads: boolean;
  sending: boolean;
  // Rename & delete
  editingTitle: boolean;
  titleDraft: string;
  savingTitle: boolean;
  onChangeTitleDraft: (v: string) => void;
  onBeginRenameTitle: () => void;
  onCommitRenameTitle: () => void;
  onCancelRenameTitle: () => void;
  creatingThread: boolean;
  onNewThread: () => void;
  confirmDelete: boolean;
  deletingThread: boolean;
  onDeleteThread: () => void;
  onCancelDeleteThread: () => void;
  onSelectThread: (id: number) => void;
  // Write policy
  unityWritePolicy: UnityWritePolicy;
  savingWriteToggle: boolean;
  onChangeWritePolicy: (next: UnityWritePolicy) => void;
  // Skills drawer toggle
  skillsCount: number;
  pinnedSkillCount: number;
  skillsOpen: boolean;
  onToggleSkillsOpen: () => void;
  // Scene backups drawer toggle
  sceneBackupsOpen: boolean;
  onToggleSceneBackupsOpen: () => void;
  // Prefs popover
  prefsOpen: boolean;
  prefsMenuRef: RefObject<HTMLDivElement | null>;
  autoSnapshot: boolean;
  savingAutoSnapshot: boolean;
  customInstructions: string;
  customInstructionsDraft: string;
  savingCustomInstructions: boolean;
  onTogglePrefsOpen: () => void;
  onClosePrefs: () => void;
  onToggleAutoSnapshot: (next: boolean) => void;
  onChangeCustomInstructionsDraft: (v: string) => void;
  onSaveCustomInstructions: () => void;
  // Model switcher popover
  modelMenuOpen: boolean;
  modelMenuRef: RefObject<HTMLDivElement | null>;
  switchingModel: boolean;
  supportsVision: boolean | "unknown";
  providerId: string;
  providerLabel: string;
  modelName: string;
  configuredProviders: ConfiguredProviderOption[];
  onToggleModelMenuOpen: () => void;
  onQuickSwitchModel: (pid: string, model: string) => void;
  onOpenAiSettings?: () => void;
  onCloseModelMenu: () => void;
};

export function AgentHeader(props: AgentHeaderProps) {
  const {
    unityConnected,
    projectPath,
    displayProject,
    threads,
    activeThreadId,
    loadingThreads,
    sending,
    editingTitle,
    titleDraft,
    savingTitle,
    onChangeTitleDraft,
    onBeginRenameTitle,
    onCommitRenameTitle,
    onCancelRenameTitle,
    creatingThread,
    onNewThread,
    confirmDelete,
    deletingThread,
    onDeleteThread,
    onCancelDeleteThread,
    onSelectThread,
    unityWritePolicy,
    savingWriteToggle,
    onChangeWritePolicy,
    skillsCount,
    pinnedSkillCount,
    skillsOpen,
    onToggleSkillsOpen,
    sceneBackupsOpen,
    onToggleSceneBackupsOpen,
    prefsOpen,
    prefsMenuRef,
    autoSnapshot,
    savingAutoSnapshot,
    customInstructions,
    customInstructionsDraft,
    savingCustomInstructions,
    onTogglePrefsOpen,
    onClosePrefs,
    onToggleAutoSnapshot,
    onChangeCustomInstructionsDraft,
    onSaveCustomInstructions,
    modelMenuOpen,
    modelMenuRef,
    switchingModel,
    supportsVision,
    providerId,
    providerLabel,
    modelName,
    configuredProviders,
    onToggleModelMenuOpen,
    onQuickSwitchModel,
    onOpenAiSettings,
    onCloseModelMenu,
  } = props;
  const { t } = useI18n();
  const tw = useWorkbenchT();

  return (
    <div className="agent-header">
      <div className="agent-header-row">
        <span
          className={"agent-project-badge" + (unityConnected ? " connected" : "")}
          title={projectPath || t("agent.noProject")}
        >
          📁 {unityConnected ? t("agent.projectTag", { name: displayProject }) : t("agent.noProject")}
        </span>

        {editingTitle ? (
          <div className="agent-title-edit-wrap">
            <input
              className="agent-title-input"
              type="text"
              autoFocus
              maxLength={40}
              value={titleDraft}
              disabled={savingTitle}
              onChange={(e) => onChangeTitleDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  onCommitRenameTitle();
                } else if (e.key === "Escape") {
                  onCancelRenameTitle();
                }
              }}
            />
            <button
              type="button"
              className="btn tiny primary"
              disabled={savingTitle || !titleDraft.trim()}
              onClick={onCommitRenameTitle}
              title={tw("ag.saveTitle")}
            >
              ✓
            </button>
            <button
              type="button"
              className="btn tiny ghost"
              disabled={savingTitle}
              onClick={onCancelRenameTitle}
              title={tw("ag.cancel")}
            >
              ✕
            </button>
          </div>
        ) : (
          <>
            <select
              className="agent-thread-select"
              aria-label={tw("ag.selectThreadAria")}
              disabled={loadingThreads || threads.length === 0}
              value={activeThreadId ?? ""}
              onChange={(e) => {
                const id = Number(e.target.value);
                if (Number.isFinite(id) && id > 0) onSelectThread(id);
              }}
            >
              {threads.length === 0 ? (
                <option value="">{t("agent.noThreads")}</option>
              ) : (
                threads.map((th) => (
                  <option key={th.id} value={th.id}>
                    {th.title}{typeof th.messageCount === "number" ? ` (${th.messageCount})` : ""}
                  </option>
                ))
              )}
            </select>
            {activeThreadId !== null && (
              <button
                type="button"
                className="btn tiny ghost"
                disabled={sending}
                onClick={onBeginRenameTitle}
                title={t("agent.renameThread")}
              >
                ✎
              </button>
            )}
          </>
        )}

        <button
          type="button"
          className="btn tiny"
          disabled={creatingThread || sending}
          onClick={onNewThread}
          title={t("agent.newThread")}
        >
          {creatingThread ? t("common.loading") : t("agent.newThread")}
        </button>
        {activeThreadId !== null && (
          confirmDelete ? (
            <>
              <button
                type="button"
                className="btn tiny danger"
                disabled={deletingThread || sending}
                onClick={onDeleteThread}
              >
                {deletingThread ? t("common.loading") : t("common.confirm")}
              </button>
              <button
                type="button"
                className="btn tiny ghost"
                disabled={deletingThread}
                onClick={onCancelDeleteThread}
              >
                {t("common.cancel")}
              </button>
            </>
          ) : (
            <button
              type="button"
              className="btn tiny ghost"
              disabled={sending}
              onClick={onDeleteThread}
              title={t("agent.deleteThread")}
            >
              {t("agent.deleteThread")}
            </button>
          )
        )}
      </div>

      <div className="agent-header-row">
        <div className="agent-policy-seg" role="group" aria-label={t("settings.aiWritePolicy")}>
          {(
            [
              ["readonly", t("agent.policyReadonly"), t("agent.policyReadonlyTip")],
              ["approve", t("agent.policyApprove"), t("agent.policyApproveTip")],
              ["auto", t("agent.policyAuto"), t("agent.policyAutoTip")],
            ] as const
          ).map(([val, label, tip]) => (
            <button
              key={val}
              type="button"
              className={`agent-policy-btn tone-${val}${unityWritePolicy === val ? " active" : ""}`}
              disabled={savingWriteToggle}
              aria-pressed={unityWritePolicy === val}
              title={tip}
              onClick={() => onChangeWritePolicy(val)}
            >
              {label}
            </button>
          ))}
        </div>

        <button
          type="button"
          className={"btn tiny" + (skillsOpen || pinnedSkillCount > 0 ? " primary" : " ghost")}
          onClick={onToggleSkillsOpen}
          title={t("agent.skills")}
        >
          📚 {t("agent.skills")}{pinnedSkillCount > 0 ? ` (${pinnedSkillCount})` : ` · ${skillsCount}`}
        </button>
        <button
          type="button"
          className={"btn tiny" + (sceneBackupsOpen ? " primary" : " ghost")}
          disabled={!unityConnected && !projectPath.trim()}
          onClick={onToggleSceneBackupsOpen}
          title={tw("ag.sceneBackupsBtnTip")}
        >
          💾 {tw("ag.sceneBackupsBtn")}
        </button>

        <div className="agent-prefs-wrap" ref={prefsMenuRef}>
          <button
            type="button"
            className={"btn tiny" + (prefsOpen ? " primary" : " ghost")}
            onClick={onTogglePrefsOpen}
            title={t("agent.prefsTitle")}
          >
            ⚙ {t("agent.prefsBtn")}
            {customInstructions.trim().length > 0 && (
              <span className="agent-prefs-dot" aria-hidden="true" />
            )}
          </button>
          {prefsOpen && (
            <div className="agent-prefs-popover" role="dialog">
              <div className="agent-prefs-head">
                <b>{t("agent.prefsTitle")}</b>
                <button
                  type="button"
                  className="btn tiny ghost"
                  onClick={onClosePrefs}
                  aria-label={t("common.close")}
                >
                  ×
                </button>
              </div>
              <label className="agent-prefs-check">
                <input
                  type="checkbox"
                  checked={autoSnapshot}
                  disabled={savingAutoSnapshot}
                  onChange={(e) => onToggleAutoSnapshot(e.target.checked)}
                />
                <span>{t("agent.autoSnapshotLabel")}</span>
              </label>
              <div className="agent-prefs-field">
                <label htmlFor="agent-custom-instructions-input">
                  {t("settings.aiCustomInstructions")}
                </label>
                <textarea
                  id="agent-custom-instructions-input"
                  rows={4}
                  value={customInstructionsDraft}
                  disabled={savingCustomInstructions}
                  placeholder={t("settings.aiCustomInstructionsPlaceholder")}
                  onChange={(e) => onChangeCustomInstructionsDraft(e.target.value)}
                />
              </div>
              <div className="agent-prefs-actions">
                <button
                  type="button"
                  className="btn tiny primary"
                  disabled={savingCustomInstructions}
                  onClick={onSaveCustomInstructions}
                >
                  {t("agent.prefsSave")}
                </button>
              </div>
            </div>
          )}
        </div>

        <span className="spacer" />

        <div className="agent-model-menu-wrap" ref={modelMenuRef}>
          <button
            type="button"
            className={"agent-model-pill agent-model-pill-btn" + (modelMenuOpen ? " open" : "")}
            disabled={switchingModel}
            onClick={onToggleModelMenuOpen}
            title={t("agent.switchModelTip")}
          >
            {supportsVision === true ? "👁 " : ""}
            {providerLabel} · {modelName || "..."} ▾
          </button>
          {modelMenuOpen && (
            <div className="agent-model-menu" role="menu">
              {configuredProviders.length === 0 ? (
                <div className="agent-model-menu-empty">{t("agent.noOtherProviders")}</div>
              ) : (
                configuredProviders.map((prov) => (
                  <div key={prov.id} className="agent-model-menu-group">
                    <div className="agent-model-menu-provider">{prov.name}</div>
                    <div className="agent-model-menu-models">
                      {prov.models.map((m) => {
                        const isActive = prov.id === providerId && m === modelName;
                        return (
                          <button
                            key={`${prov.id}:${m}`}
                            type="button"
                            className={"agent-model-option" + (isActive ? " active" : "")}
                            disabled={switchingModel}
                            onClick={() => onQuickSwitchModel(prov.id, m)}
                          >
                            {m}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                ))
              )}
              <div className="agent-model-menu-footer">
                <button
                  type="button"
                  className="btn tiny ghost"
                  onClick={() => {
                    onCloseModelMenu();
                    onOpenAiSettings?.();
                  }}
                >
                  {t("agent.openFullSettings")}
                </button>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
