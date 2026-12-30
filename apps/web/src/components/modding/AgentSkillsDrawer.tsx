import { useMemo, useState } from "react";
import { deleteAgentSkill, describeError, saveAgentSkill } from "../../api";
import type { AgentSkill } from "../../types";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";

export type AgentSkillsDrawerProps = {
  skills: AgentSkill[];
  pinnedSkillIds: string[];
  onTogglePinSkill: (id: string) => void;
  onSkillSaved: (skill: AgentSkill) => void;
  onSkillDeleted: (id: string) => void;
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
};

export function AgentSkillsDrawer(props: AgentSkillsDrawerProps) {
  const {
    skills,
    pinnedSkillIds,
    onTogglePinSkill,
    onSkillSaved,
    onSkillDeleted,
    onClose,
    onToast,
  } = props;
  const { t } = useI18n();
  const tw = useWorkbenchT();

  const [previewSkillId, setPreviewSkillId] = useState<string | null>(null);
  const [addingSkill, setAddingSkill] = useState(false);
  const [newSkillId, setNewSkillId] = useState("");
  const [newSkillName, setNewSkillName] = useState("");
  const [newSkillSummary, setNewSkillSummary] = useState("");
  const [newSkillContent, setNewSkillContent] = useState("");
  const [savingSkill, setSavingSkill] = useState(false);

  const previewSkill = useMemo(
    () => skills.find((s) => s.id === previewSkillId) ?? null,
    [skills, previewSkillId],
  );

  const handleCreateCustomSkill = async () => {
    if (savingSkill) return;
    if (!newSkillId.trim() || !newSkillName.trim() || !newSkillContent.trim()) {
      onToast("bad", tw("ag.skillFieldsRequired"));
      return;
    }
    setSavingSkill(true);
    try {
      const res = await saveAgentSkill({
        id: newSkillId.trim(),
        name: newSkillName.trim(),
        category: tw("ag.skillCategoryCustom"),
        summary: newSkillSummary.trim(),
        content: newSkillContent.trim(),
      });
      onSkillSaved(res.skill);
      setAddingSkill(false);
      setNewSkillId("");
      setNewSkillName("");
      setNewSkillSummary("");
      setNewSkillContent("");
      onToast("ok", tw("ag.skillSaved", { name: res.skill.name }));
    } catch (e) {
      onToast("bad", tw("ag.skillSaveErr", { err: describeError(e) }));
    } finally {
      setSavingSkill(false);
    }
  };

  const handleDeleteCustomSkill = async (id: string) => {
    try {
      await deleteAgentSkill(id);
      onSkillDeleted(id);
      if (previewSkillId === id) setPreviewSkillId(null);
      onToast("ok", tw("ag.skillDeleted"));
    } catch (e) {
      onToast("bad", tw("ag.skillDeleteErr", { err: describeError(e) }));
    }
  };

  return (
    <div className="agent-skills-drawer">
      <div className="agent-skills-head">
        <div>
          <b>{t("agent.skillsTitle")}</b>
          <span className="hint" style={{ marginLeft: "6px" }}>
            {t("agent.skillsHint")}
          </span>
        </div>
        <div className="row" style={{ gap: "6px" }}>
          <button
            type="button"
            className="btn tiny"
            onClick={() => setAddingSkill((v) => !v)}
          >
            {addingSkill ? t("agent.cancelNewSkill") : t("agent.addCustomSkill")}
          </button>
          <button type="button" className="btn tiny ghost" onClick={onClose}>
            {t("modding.collapse")}
          </button>
        </div>
      </div>

      {addingSkill && (
        <div className="agent-skill-form">
          <div className="agent-skill-form-row">
            <input
              type="text"
              placeholder={tw("ag.skillIdPlaceholder")}
              value={newSkillId}
              onChange={(e) => setNewSkillId(e.target.value)}
            />
            <input
              type="text"
              placeholder={tw("ag.skillNamePlaceholder")}
              value={newSkillName}
              onChange={(e) => setNewSkillName(e.target.value)}
            />
          </div>
          <input
            type="text"
            placeholder={tw("ag.skillSummaryPlaceholder")}
            value={newSkillSummary}
            onChange={(e) => setNewSkillSummary(e.target.value)}
          />
          <textarea
            rows={4}
            placeholder={tw("ag.skillContentPlaceholder")}
            value={newSkillContent}
            onChange={(e) => setNewSkillContent(e.target.value)}
          />
          <div className="row" style={{ justifyContent: "flex-end", gap: "6px" }}>
            <button
              type="button"
              className="btn tiny primary"
              disabled={savingSkill}
              onClick={() => void handleCreateCustomSkill()}
            >
              {savingSkill ? tw("ag.savingSkill") : tw("ag.saveSkill")}
            </button>
          </div>
        </div>
      )}

      <div className="agent-skills-list">
        {skills.map((sk) => {
          const pinned = pinnedSkillIds.includes(sk.id);
          const isPrev = previewSkillId === sk.id;
          return (
            <div key={sk.id} className={"agent-skill-card" + (pinned ? " pinned" : "")}>
              <label className="agent-skill-check">
                <input
                  type="checkbox"
                  checked={pinned}
                  onChange={() => onTogglePinSkill(sk.id)}
                />
                <div className="agent-skill-meta">
                  <div className="agent-skill-title-row">
                    <span className="agent-skill-name">{sk.name}</span>
                    <span className="agent-skill-cat">{sk.category}</span>
                  </div>
                  <div className="agent-skill-summary">{sk.summary}</div>
                </div>
              </label>
              <div className="agent-skill-actions">
                <button
                  type="button"
                  className="btn tiny ghost"
                  onClick={() => setPreviewSkillId(isPrev ? null : sk.id)}
                >
                  {isPrev ? tw("ag.collapse") : tw("ag.view")}
                </button>
                {!sk.builtin && (
                  <button
                    type="button"
                    className="btn tiny ghost"
                    onClick={() => void handleDeleteCustomSkill(sk.id)}
                  >
                    {tw("ag.delete")}
                  </button>
                )}
              </div>
            </div>
          );
        })}
      </div>

      {previewSkill && (
        <div className="agent-skill-preview">
          <div className="agent-skill-preview-head">
            <b>{previewSkill.name}</b>
            <span className="hint mono">{previewSkill.id}</span>
          </div>
          <pre>{previewSkill.content}</pre>
        </div>
      )}
    </div>
  );
}
