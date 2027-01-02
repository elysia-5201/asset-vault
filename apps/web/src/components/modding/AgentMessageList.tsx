import { useEffect, useState, type RefObject, type WheelEvent } from "react";
import type { AgentStreamStep } from "../../api";
import { formatTokenCount } from "../../ai-providers";
import type {
  AgentApprovalRequest,
  AgentAskUserRequest,
  AgentAttachment,
  AgentMessage,
  AgentThread,
} from "../../types";
import { Spinner } from "../ui";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";
import { AgentApprovalCard, AgentAskUserCard } from "./AgentInteractionCards";
import { AgentChangelogCard } from "./AgentChangelogCard";
import { extractAgentChangelog } from "./agentChangelog";
import {
  renderAgentMarkdown,
  renderStepsTimeline,
  renderThinkingBox,
  toolCallsToSteps,
  type OptimisticUserMessage,
  type QuickPromptItem,
} from "./agentRenderers";

export type AgentMessageListProps = {
  messagesBoxRef: RefObject<HTMLDivElement | null>;
  onScroll: () => void;
  onWheel: (e: WheelEvent<HTMLDivElement>) => void;
  showScrollDown: boolean;
  onJumpToBottom: () => void;
  configReady: boolean;
  loadingThreads: boolean;
  loadingMessages: boolean;
  isEmpty: boolean;
  unityConnected: boolean;
  projectPath: string;
  displayProject: string;
  skillsCount: number;
  quickPrompts: QuickPromptItem[];
  sending: boolean;
  activeThread: AgentThread | null;
  activeThreadId: number | null;
  compactedMsgs: AgentMessage[];
  activeMsgs: AgentMessage[];
  compactedBeforeId: number;
  contextSummary?: string | null;
  lastAssistantMsgId: number | null;
  optimisticUser: OptimisticUserMessage | null;
  liveThinking: string;
  liveContent: string;
  liveSteps: AgentStreamStep[];
  pendingApproval: AgentApprovalRequest | null;
  pendingAskUser: AgentAskUserRequest | null;
  interactionBusy: boolean;
  lastPrunedTokens: number;
  errorMsg: string;
  onOpenAiSettings?: () => void;
  onOpenInspectItem?: (itemId: number) => void;
  onSendMessage: (prompt: string) => void;
  onCopyCode: (code: string) => void;
  onCopyReply: (content: string) => void;
  onRegenerate: () => void;
  onPreviewImage: (url: string) => void;
  onSubmitApproval: (decision: "approve_once" | "approve_session" | "reject", reason?: string) => void;
  onSubmitAskUser: (selectedIds: string[], customText?: string) => void;
  onRollbackNoteRecorded?: (msg: AgentMessage, thread?: AgentThread) => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
};

export function AgentMessageList(props: AgentMessageListProps) {
  const {
    messagesBoxRef,
    onScroll,
    onWheel,
    showScrollDown,
    onJumpToBottom,
    configReady,
    loadingThreads,
    loadingMessages,
    isEmpty,
    unityConnected,
    projectPath,
    displayProject,
    skillsCount,
    quickPrompts,
    sending,
    activeThread,
    activeThreadId,
    compactedMsgs,
    activeMsgs,
    compactedBeforeId,
    contextSummary,
    lastAssistantMsgId,
    optimisticUser,
    liveThinking,
    liveContent,
    liveSteps,
    pendingApproval,
    pendingAskUser,
    interactionBusy,
    lastPrunedTokens,
    errorMsg,
    onOpenAiSettings,
    onOpenInspectItem,
    onSendMessage,
    onCopyCode,
    onCopyReply,
    onRegenerate,
    onPreviewImage,
    onSubmitApproval,
    onSubmitAskUser,
    onRollbackNoteRecorded,
    onToast,
  } = props;

  const { t } = useI18n();
  const tw = useWorkbenchT();
  const [compactedExpanded, setCompactedExpanded] = useState(false);

  useEffect(() => {
    setCompactedExpanded(false);
  }, [activeThreadId]);

  const effectiveContextSummary = contextSummary ?? activeThread?.contextSummary ?? null;

  const renderMessageAttachments = (atts?: AgentAttachment[]) => {
    if (!atts || atts.length === 0) return null;
    return (
      <div className="agent-msg-attachments">
        {atts.map((a, idx) =>
          a.kind === "item" ? (
            <button
              key={`item-${a.itemId}-${idx}`}
              type="button"
              className="agent-att-item-chip"
              onClick={() => onOpenInspectItem?.(a.itemId)}
              title={tw("ag.attItemTitle", { title: a.title })}
            >
              {a.coverUrl && <img src={a.coverUrl} alt="" />}
              <span className="agent-att-item-title">
                📦 {a.titleZh && a.titleZh !== a.title ? a.titleZh : a.title}
              </span>
            </button>
          ) : (
            <button
              key={`img-${idx}`}
              type="button"
              className="agent-att-img-thumb"
              onClick={() => {
                const url = a.url || a.dataUrl;
                if (url) onPreviewImage(url);
              }}
              title={tw("ag.attImgTitle", { name: a.name })}
            >
              <img src={a.url || a.dataUrl} alt={a.name} />
            </button>
          ),
        )}
      </div>
    );
  };

  const renderSingleMessage = (m: AgentMessage) => (
    <div key={m.id} className={`agent-msg ${m.role}`}>
      <div className="agent-msg-role">
        <span>{m.role === "user" ? t("agent.roleUser") : m.role === "assistant" ? t("agent.roleAssistant") : t("agent.roleTool")}</span>
        {m.role === "assistant" && (m.promptTokens || m.completionTokens) ? (
          <span
            className="agent-msg-tok-meta"
            title={
              tw("ag.tokMeta", { prompt: m.promptTokens ?? 0, completion: m.completionTokens ?? 0 }) +
              (m.reasoningTokens ? tw("ag.tokReasoning", { tokens: m.reasoningTokens }) : "")
            }
          >
            {formatTokenCount((m.promptTokens ?? 0) + (m.completionTokens ?? 0))} tok
          </span>
        ) : null}
      </div>
      {m.role === "user" && renderMessageAttachments(m.attachments)}
      {m.role === "assistant" && m.thinking && renderThinkingBox(m.thinking, false, true, m.reasoningTokens, t("agent.thinking"))}
      {m.role === "assistant" && m.toolCalls && m.toolCalls.length > 0 && (
        renderStepsTimeline(
          toolCallsToSteps(m.toolCalls, `msg-${m.id}`),
          t("agent.stepsDone", { count: m.toolCalls.length }),
          onPreviewImage,
        )
      )}
      <div className="agent-bubble">{renderAgentMarkdown(m.content, onCopyCode, t("common.copy"))}</div>
      {(() => {
        const changelog = extractAgentChangelog(m);
        if (!changelog) return null;
        return (
          <AgentChangelogCard
            changelog={changelog}
            defaultOpen={m.id === lastAssistantMsgId}
            unityConnected={unityConnected}
            projectPath={projectPath}
            activeThreadId={activeThreadId}
            onRollbackNoteRecorded={onRollbackNoteRecorded}
            onToast={onToast}
          />
        );
      })()}
      {m.role === "assistant" && (
        <div className="agent-msg-actions">
          <button
            type="button"
            className="agent-msg-action-btn"
            onClick={() => onCopyReply(m.content)}
          >
            {t("agent.copyReply")}
          </button>
          {m.id === lastAssistantMsgId && m.id > compactedBeforeId && !sending && activeThreadId !== null && (
            <button
              type="button"
              className="agent-msg-action-btn"
              onClick={onRegenerate}
            >
              {t("agent.regenerate")}
            </button>
          )}
        </div>
      )}
    </div>
  );

  return (
    <div className="agent-messages-wrap">
      <div
        ref={messagesBoxRef}
        className="agent-messages"
        onScroll={onScroll}
        onWheel={onWheel}
      >
        {!configReady && !loadingThreads && (
          <div className="agent-unconfigured-card">
            <p>{t("agent.unconfiguredHint")}</p>
            <button
              type="button"
              className="btn tiny primary"
              onClick={() => onOpenAiSettings?.()}
            >
              {t("agent.goConfigureApi")}
            </button>
          </div>
        )}
        {loadingThreads || loadingMessages ? (
          <div className="empty">
            <Spinner /> {t("agent.loadingChat")}
          </div>
        ) : isEmpty ? (
          <div className="agent-welcome">
            <div className="row wrap" style={{ gap: "6px" }}>
              <span className={"agent-project-badge" + (unityConnected ? " connected" : "")}>
                📁 {unityConnected ? t("agent.projectTag", { name: displayProject }) : t("agent.noProject")}
              </span>
              <span className="agent-project-badge">
                📚 {t("agent.skills")} · {skillsCount}
              </span>
            </div>
            <div className="agent-welcome-title">{t("agent.emptyTitle")}</div>
            <div className="hint">
              {t("agent.emptyHint")}
            </div>
            <div className="agent-chips-grid">
              {quickPrompts.map((q) => (
                <button
                  key={q.label}
                  type="button"
                  className="agent-chip"
                  disabled={sending}
                  onClick={() => onSendMessage(q.prompt)}
                >
                  {q.label}
                </button>
              ))}
            </div>
          </div>
        ) : (
          <>
            {compactedBeforeId > 0 && compactedMsgs.length > 0 ? (
              <>
                {compactedExpanded && (
                  <div className="agent-compacted-history-panel">
                    {compactedMsgs.map(renderSingleMessage)}
                  </div>
                )}
                <button
                  type="button"
                  className="agent-compacted-divider"
                  aria-expanded={compactedExpanded}
                  onClick={() => setCompactedExpanded((v) => !v)}
                >
                  <span>
                    {compactedExpanded ? "▴" : "▾"}{" "}
                    {compactedExpanded
                      ? tw("ag.compactedHistoryHide")
                      : tw("ag.compactedHistoryShow", { count: compactedMsgs.length })}
                  </span>
                  {lastPrunedTokens > 0 && (
                    <span className="agent-pruned-tag">
                      ✂ {tw("ag.prunedBadge", { tokens: formatTokenCount(lastPrunedTokens) })}
                    </span>
                  )}
                </button>
                {effectiveContextSummary && (
                  <details className="agent-compacted-banner">
                    <summary>
                      <span>🗜️ {tw("ag.compactedSummary", { count: compactedMsgs.length })}</span>
                    </summary>
                    <div className="agent-compacted-summary">
                      <div className="agent-compacted-label">{tw("ag.workingMemory")}</div>
                      <div className="agent-compacted-text">{effectiveContextSummary}</div>
                    </div>
                  </details>
                )}
              </>
            ) : lastPrunedTokens > 0 ? (
              <div className="agent-compacted-banner agent-pruned-banner">
                <span>✂ {tw("ag.prunedBadge", { tokens: formatTokenCount(lastPrunedTokens) })}</span>
              </div>
            ) : null}

            {activeMsgs.map(renderSingleMessage)}

            {optimisticUser && (
              <div className="agent-msg user">
                <div className="agent-msg-role">{t("agent.roleUser")}</div>
                {renderMessageAttachments(optimisticUser.attachments)}
                <div className="agent-bubble">{renderAgentMarkdown(optimisticUser.text, onCopyCode, t("common.copy"))}</div>
              </div>
            )}

            {sending && (
              <div className="agent-msg assistant">
                <div className="agent-msg-role">{t("agent.roleAssistant")}</div>
                {liveThinking && renderThinkingBox(liveThinking, true, Boolean(liveContent), undefined, t("agent.thinking"))}
                {liveSteps.length > 0 &&
                  renderStepsTimeline(
                    liveSteps,
                    t("agent.stepsDone", { count: liveSteps.length }),
                    onPreviewImage,
                  )}
                {pendingApproval && (
                  <AgentApprovalCard
                    request={pendingApproval}
                    submitting={interactionBusy}
                    onSubmit={onSubmitApproval}
                  />
                )}
                {pendingAskUser && (
                  <AgentAskUserCard
                    request={pendingAskUser}
                    submitting={interactionBusy}
                    onSubmit={onSubmitAskUser}
                  />
                )}
                {liveContent ? (
                  <div className="agent-bubble">{renderAgentMarkdown(liveContent, onCopyCode, t("common.copy"))}</div>
                ) : !liveThinking && liveSteps.length === 0 && !pendingApproval && !pendingAskUser ? (
                  <div className="agent-thinking" role="status">
                    <span className="agent-dots" aria-hidden="true">
                      <span />
                      <span />
                      <span />
                    </span>
                    {t("agent.thinkingNow")}
                  </div>
                ) : null}
              </div>
            )}
          </>
        )}

        {errorMsg && (
          <div className="err" style={{ fontSize: "12px" }}>
            {errorMsg}
          </div>
        )}
      </div>

      {showScrollDown && (
        <button
          type="button"
          className="agent-scroll-bottom-btn"
          onClick={onJumpToBottom}
          title={t("agent.scrollBottom")}
        >
          {t("agent.scrollBottom")}
        </button>
      )}
    </div>
  );
}
