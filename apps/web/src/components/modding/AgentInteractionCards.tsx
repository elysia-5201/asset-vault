import { useEffect, useState } from "react";
import type { AgentApprovalRequest, AgentAskUserRequest } from "../../types";
import { useWorkbenchT } from "../../i18n/modules/workbench";

export interface AgentApprovalCardProps {
  request: AgentApprovalRequest;
  submitting: boolean;
  onSubmit: (decision: "approve_once" | "approve_session" | "reject", reason?: string) => void;
}

export function AgentApprovalCard(props: AgentApprovalCardProps) {
  const { request, submitting, onSubmit } = props;
  const tw = useWorkbenchT();
  const [rejectOpen, setRejectOpen] = useState(false);
  const [rejectReason, setRejectReason] = useState("");

  useEffect(() => {
    setRejectOpen(false);
    setRejectReason("");
  }, [request.interactionId]);

  const handleConfirmReject = () => {
    if (submitting) return;
    onSubmit("reject", rejectReason.trim() || undefined);
  };

  return (
    <div className="agent-interaction-card agent-approval-card" role="region" aria-label={tw("ag.approvalTitle")}>
      <div className="agent-interaction-head">
        <span className="agent-interaction-title">
          <span aria-hidden="true">⚠</span> {tw("ag.approvalTitle")}
        </span>
        <span className="agent-interaction-tool-badge">{request.toolName}</span>
      </div>

      {request.label && (
        <div className="agent-interaction-label">{request.label}</div>
      )}

      <div className="agent-interaction-meta">
        {request.targetProject && (
          <div className="agent-interaction-meta-row">
            <span className="agent-interaction-meta-key">{tw("ag.approvalProject")}:</span>
            <span className="agent-interaction-meta-val mono" title={request.targetProject}>
              {request.targetProject}
            </span>
          </div>
        )}
        {request.reason && (
          <div className="agent-interaction-meta-row">
            <span className="agent-interaction-meta-key">{tw("ag.approvalReason")}:</span>
            <span className="agent-interaction-meta-val">{request.reason}</span>
          </div>
        )}
      </div>

      {request.autoSnapshotEnabled && (
        <div className="agent-approval-snapshot-badge">
          <span aria-hidden="true">🛡</span> {tw("ag.approvalAutoSnapshot")}
        </div>
      )}

      {request.codePreview && (
        <details className="agent-approval-code">
          <summary>{tw("ag.approvalCodePreview")}</summary>
          <pre>
            <code>{request.codePreview}</code>
          </pre>
        </details>
      )}

      {request.argsSummary && (
        <details className="agent-approval-code">
          <summary>{tw("ag.approvalArgsPreview")}</summary>
          <pre>
            <code>{request.argsSummary}</code>
          </pre>
        </details>
      )}

      <div className="agent-interaction-actions">
        <button
          type="button"
          className="btn tiny primary"
          disabled={submitting}
          onClick={() => onSubmit("approve_once")}
        >
          {submitting ? tw("ag.submitting") : tw("ag.approveOnce")}
        </button>
        <button
          type="button"
          className="btn tiny"
          disabled={submitting}
          title={tw("ag.approveSessionTip")}
          onClick={() => onSubmit("approve_session")}
        >
          {tw("ag.approveSession")}
        </button>
        <button
          type="button"
          className={"btn tiny" + (rejectOpen ? " danger" : " ghost")}
          disabled={submitting}
          onClick={() => setRejectOpen((v) => !v)}
        >
          {tw("ag.reject")}
        </button>
      </div>

      {rejectOpen && (
        <div className="agent-reject-row">
          <input
            type="text"
            value={rejectReason}
            disabled={submitting}
            placeholder={tw("ag.rejectReasonPlaceholder")}
            onChange={(e) => setRejectReason(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                handleConfirmReject();
              }
            }}
          />
          <button
            type="button"
            className="btn tiny danger"
            disabled={submitting}
            onClick={handleConfirmReject}
          >
            {submitting ? tw("ag.submitting") : tw("ag.confirmReject")}
          </button>
        </div>
      )}
    </div>
  );
}

export interface AgentAskUserCardProps {
  request: AgentAskUserRequest;
  submitting: boolean;
  onSubmit: (selectedIds: string[], customText?: string) => void;
}

export function AgentAskUserCard(props: AgentAskUserCardProps) {
  const { request, submitting, onSubmit } = props;
  const tw = useWorkbenchT();
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [customText, setCustomText] = useState("");

  useEffect(() => {
    setSelectedIds([]);
    setCustomText("");
  }, [request.interactionId]);

  const toggleOption = (id: string) => {
    if (submitting) return;
    if (request.multiSelect) {
      setSelectedIds((prev) =>
        prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
      );
    } else {
      setSelectedIds((prev) => (prev.length === 1 && prev[0] === id ? [] : [id]));
    }
  };

  const allowCustom = request.allowCustom !== false || request.options.length === 0;
  const canSubmit = !submitting && (selectedIds.length > 0 || (allowCustom && customText.trim().length > 0));

  const handleConfirm = () => {
    if (!canSubmit) return;
    onSubmit(selectedIds, allowCustom && customText.trim() ? customText.trim() : undefined);
  };

  return (
    <div className="agent-interaction-card agent-ask-card" role="region" aria-label={tw("ag.askTitle")}>
      <div className="agent-interaction-head">
        <span className="agent-interaction-title">
          <span aria-hidden="true">💬</span> {tw("ag.askTitle")}
        </span>
        {request.multiSelect && (
          <span className="agent-interaction-tool-badge">{tw("ag.askMultiHint")}</span>
        )}
      </div>

      <div className="agent-ask-question">{request.question}</div>

      {request.options.length > 0 && (
        <div className="agent-ask-options">
          {request.options.map((opt) => {
            const selected = selectedIds.includes(opt.id);
            return (
              <button
                key={opt.id}
                type="button"
                className={"agent-ask-option" + (selected ? " selected" : "")}
                disabled={submitting}
                aria-pressed={selected}
                onClick={() => toggleOption(opt.id)}
              >
                <span className="agent-ask-option-label">{opt.label}</span>
                {opt.description && (
                  <span className="agent-ask-option-desc">{opt.description}</span>
                )}
              </button>
            );
          })}
        </div>
      )}

      {allowCustom && (
        <div className="agent-ask-custom">
          <input
            type="text"
            value={customText}
            disabled={submitting}
            placeholder={tw("ag.askCustomPlaceholder")}
            onChange={(e) => setCustomText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && canSubmit) {
                e.preventDefault();
                handleConfirm();
              }
            }}
          />
        </div>
      )}

      <div className="agent-interaction-actions">
        <button
          type="button"
          className="btn tiny primary"
          disabled={!canSubmit}
          onClick={handleConfirm}
        >
          {submitting ? tw("ag.submitting") : tw("ag.askSubmit")}
        </button>
      </div>
    </div>
  );
}
