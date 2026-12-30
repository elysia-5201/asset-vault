import {
  useRef,
  useState,
  type ClipboardEvent,
  type Dispatch,
  type DragEvent,
  type KeyboardEvent,
  type RefObject,
  type SetStateAction,
} from "react";
import { describeError } from "../../api";
import {
  estimateCostText,
  formatTokenCount,
  type getModelCapabilities,
} from "../../ai-providers";
import type {
  AgentAttachment,
  AgentQueuedItem,
  AgentQuotaResponse,
  AgentSkill,
  AgentThread,
} from "../../types";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";
import {
  compressImageToDataUrl,
  currencySymbol,
  type QuickPromptItem,
} from "./agentRenderers";

export type AgentComposerProps = {
  isEmpty: boolean;
  quickPrompts: QuickPromptItem[];
  sending: boolean;
  onSendMessage: (text: string) => void;
  onStopStreaming: () => void;
  usedCtxTokens: number;
  ctxPct: number;
  ctxTone: "ok" | "warn" | "bad";
  modelCaps: ReturnType<typeof getModelCapabilities>;
  modelName: string;
  canCompact: boolean;
  compacting: boolean;
  onCompact: (compactAll?: boolean) => void;
  quotaOpen: boolean;
  onToggleQuotaOpen: () => void;
  quotaLoading: boolean;
  quota: AgentQuotaResponse | null;
  balanceText: string;
  activeThread: AgentThread | null;
  activeThreadId: number | null;
  hasMessages: boolean;
  onRefreshQuota: (tid: number | null, refreshBalance: boolean) => void;
  onCloseQuota: () => void;
  ctxWarnDismissed: boolean;
  onDismissCtxWarn: () => void;
  contextParts: string[];
  pinnedSkills: AgentSkill[];
  onTogglePinSkill: (id: string) => void;
  pendingAttachments: AgentAttachment[];
  setPendingAttachments: Dispatch<SetStateAction<AgentAttachment[]>>;
  queuedFollowups: AgentQueuedItem[];
  pendingSteers: AgentQueuedItem[];
  runInputMode: "queue" | "steer";
  onChangeRunInputMode: (mode: "queue" | "steer") => void;
  onRemoveQueued: (id: string) => void;
  input: string;
  setInput: Dispatch<SetStateAction<string>>;
  textareaRef: RefObject<HTMLTextAreaElement | null>;
  onOpenAiSettings?: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
};

export function AgentComposer(props: AgentComposerProps) {
  const {
    isEmpty,
    quickPrompts,
    sending,
    onSendMessage,
    onStopStreaming,
    usedCtxTokens,
    ctxPct,
    ctxTone,
    modelCaps,
    modelName,
    canCompact,
    compacting,
    onCompact,
    quotaOpen,
    onToggleQuotaOpen,
    quotaLoading,
    quota,
    balanceText,
    activeThread,
    activeThreadId,
    hasMessages,
    onRefreshQuota,
    onCloseQuota,
    ctxWarnDismissed,
    onDismissCtxWarn,
    contextParts,
    pinnedSkills,
    onTogglePinSkill,
    pendingAttachments,
    setPendingAttachments,
    queuedFollowups,
    pendingSteers,
    runInputMode,
    onChangeRunInputMode,
    onRemoveQueued,
    input,
    setInput,
    textareaRef,
    onOpenAiSettings,
    onToast,
  } = props;

  const { t } = useI18n();
  const tw = useWorkbenchT();

  const [fileDropHover, setFileDropHover] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const hasPendingImages = pendingAttachments.some((a) => a.kind === "image");

  const addImageFiles = async (files: File[]) => {
    const imgs = files.filter((f) => f.type.startsWith("image/"));
    if (!imgs.length) return;
    const remaining = Math.max(0, 6 - pendingAttachments.length);
    if (remaining <= 0) {
      onToast("info", tw("ag.maxAttachments"));
      return;
    }
    const picked = imgs.slice(0, remaining);
    const added: AgentAttachment[] = [];
    for (const file of picked) {
      try {
        const { dataUrl, mime, name } = await compressImageToDataUrl(file);
        added.push({ kind: "image", name, mime, dataUrl });
      } catch (e) {
        onToast("bad", tw("ag.imgProcessErr", { err: describeError(e) }));
      }
    }
    if (added.length) {
      setPendingAttachments((prev) => [...prev, ...added].slice(0, 6));
    }
  };

  const handlePaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const items = Array.from(e.clipboardData?.items ?? []);
    const imageFiles: File[] = [];
    for (const it of items) {
      if (it.kind === "file" && it.type.startsWith("image/")) {
        const f = it.getAsFile();
        if (f) imageFiles.push(f);
      }
    }
    if (imageFiles.length > 0) {
      e.preventDefault();
      void addImageFiles(imageFiles);
    }
  };

  const handleComposerDragOver = (e: DragEvent<HTMLDivElement>) => {
    if (Array.from(e.dataTransfer.types).includes("Files")) {
      e.preventDefault();
      setFileDropHover(true);
    }
  };

  const handleComposerDragLeave = () => {
    setFileDropHover(false);
  };

  const handleComposerDrop = (e: DragEvent<HTMLDivElement>) => {
    setFileDropHover(false);
    const files = Array.from(e.dataTransfer?.files ?? []);
    if (files.some((f) => f.type.startsWith("image/"))) {
      e.preventDefault();
      void addImageFiles(files);
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      onSendMessage(input);
    }
  };

  return (
    <>
      {/* Quick prompts bar */}
      {!isEmpty && (
        <div className="agent-chip-row">
          {quickPrompts.map((q) => (
            <button
              key={q.label}
              type="button"
              className="agent-chip-mini"
              disabled={sending}
              onClick={() => onSendMessage(q.prompt)}
            >
              {q.label}
            </button>
          ))}
        </div>
      )}

      {/* Context & quota status bar */}
      <div className="agent-status-bar">
        <div
          className="agent-ctx-meter"
          title={tw("ag.ctxTooltip", { used: usedCtxTokens.toLocaleString(), max: modelCaps.contextWindow.toLocaleString(), pct: ctxPct })}
        >
          <span className="agent-ctx-label">
            {t("agent.contextLabel")} {formatTokenCount(usedCtxTokens)} / {formatTokenCount(modelCaps.contextWindow)} ({ctxPct}%)
          </span>
          <div className="agent-ctx-track">
            <div className={`agent-ctx-fill ${ctxTone}`} style={{ width: `${Math.max(ctxPct, usedCtxTokens > 0 ? 3 : 0)}%` }} />
          </div>
        </div>

        <button
          type="button"
          className={"btn tiny" + (ctxPct >= 70 ? " primary" : " ghost")}
          disabled={!canCompact}
          onClick={() => onCompact(false)}
          title={t("agent.compact")}
        >
          {compacting ? t("agent.compacting") : `🗜️ ${t("agent.compact")}`}
        </button>

        <button
          type="button"
          className={"agent-quota-pill" + (quotaOpen ? " open" : "")}
          onClick={onToggleQuotaOpen}
          title={t("agent.quota")}
        >
          {quotaLoading && !quota ? t("common.loading") : balanceText}
        </button>
      </div>

      {/* Quota & token usage popover card */}
      {quotaOpen && (
        <div className="agent-quota-card">
          <div className="agent-quota-head">
            <b>{t("agent.quota")}</b>
            <div className="row" style={{ gap: "6px" }}>
              <button
                type="button"
                className="btn tiny ghost"
                disabled={quotaLoading}
                onClick={() => onRefreshQuota(activeThreadId, true)}
              >
                {quotaLoading ? t("common.loading") : t("agent.refreshBalance")}
              </button>
              <button type="button" className="btn tiny ghost" onClick={onCloseQuota}>
                {t("common.close")}
              </button>
            </div>
          </div>

          <div className="agent-quota-grid">
            <div className="agent-quota-block">
              <div className="agent-quota-k">{t("agent.liveBalance")}</div>
              {quota?.balance.supported ? (
                quota.balance.error ? (
                  <div className="agent-quota-v warn">{quota.balance.error}</div>
                ) : (
                  <>
                    <div className="agent-quota-v ok">
                      {currencySymbol(quota.balance.currency)}{quota.balance.totalBalance ?? "0"}
                    </div>
                    <div className="hint" style={{ fontSize: "10.5px" }}>
                      {quota.balance.note ||
                        [
                          quota.balance.toppedUpBalance ? tw("ag.toppedUp", { val: quota.balance.toppedUpBalance }) : "",
                          quota.balance.grantedBalance ? tw("ag.granted", { val: quota.balance.grantedBalance }) : "",
                        ]
                          .filter(Boolean)
                          .join(" · ") ||
                        tw("ag.balanceLive")}
                    </div>
                  </>
                )
              ) : (
                <div className="hint" style={{ fontSize: "11px" }}>
                  {quota?.balance.note || tw("ag.balanceUnsupported")}
                </div>
              )}
            </div>

            <div className="agent-quota-block">
              <div className="agent-quota-k">{t("agent.threadTotal")}</div>
              <div className="agent-quota-v">
                {formatTokenCount(
                  (activeThread?.totalPromptTokens ?? 0) + (activeThread?.totalCompletionTokens ?? 0),
                )}{" "}
                tok
              </div>
              <div className="hint" style={{ fontSize: "10.5px" }}>
                {t("agent.inputTok")} {formatTokenCount(activeThread?.totalPromptTokens ?? 0)} · {t("agent.outputTok")}{" "}
                {formatTokenCount(activeThread?.totalCompletionTokens ?? 0)}
                {(activeThread?.totalReasoningTokens ?? 0) > 0
                  ? ` · ${t("agent.reasoningTok")} ${formatTokenCount(activeThread?.totalReasoningTokens ?? 0)}`
                  : ""}
                {(() => {
                  const c = estimateCostText(
                    activeThread?.totalPromptTokens ?? 0,
                    activeThread?.totalCompletionTokens ?? 0,
                    modelCaps,
                  );
                  return c ? ` · ~${c}` : "";
                })()}
              </div>
            </div>

            <div className="agent-quota-block">
              <div className="agent-quota-k">{t("agent.todayTotal", { count: quota?.today.requests ?? 0 })}</div>
              <div className="agent-quota-v">
                {formatTokenCount(
                  (quota?.today.promptTokens ?? 0) + (quota?.today.completionTokens ?? 0),
                )}{" "}
                tok
              </div>
              <div className="hint" style={{ fontSize: "10.5px" }}>
                {t("agent.inputTok")} {formatTokenCount(quota?.today.promptTokens ?? 0)} · {t("agent.outputTok")}{" "}
                {formatTokenCount(quota?.today.completionTokens ?? 0)}
                {(() => {
                  const c = estimateCostText(
                    quota?.today.promptTokens ?? 0,
                    quota?.today.completionTokens ?? 0,
                    modelCaps,
                  );
                  return c ? ` · ~${c}` : "";
                })()}
              </div>
            </div>

            <div className="agent-quota-block">
              <div className="agent-quota-k">{t("agent.allTimeTotal", { count: quota?.allTime.requests ?? 0 })}</div>
              <div className="agent-quota-v">
                {formatTokenCount(
                  (quota?.allTime.promptTokens ?? 0) + (quota?.allTime.completionTokens ?? 0),
                )}{" "}
                tok
              </div>
              <div className="hint" style={{ fontSize: "10.5px" }}>
                {t("agent.contextLabel")} {formatTokenCount(modelCaps.contextWindow)} · Vision:{" "}
                {modelCaps.supportsVision === true ? t("agent.visionSupported") : modelCaps.supportsVision === false ? t("agent.visionUnsupported") : t("common.unknown")}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* High context (>= 80%) soft compaction warning bar */}
      {!sending && ctxPct >= 80 && !ctxWarnDismissed && activeThreadId !== null && hasMessages && (
        <div className="agent-ctx-warn-bar" role="status">
          <span className="agent-ctx-warn-text">{t("agent.ctxHighWarn", { pct: ctxPct })}</span>
          <div className="agent-ctx-warn-actions">
            <button
              type="button"
              className="btn tiny primary"
              disabled={compacting}
              onClick={() => onCompact(false)}
            >
              {compacting ? t("agent.compacting") : t("agent.ctxCompactNow")}
            </button>
            <button
              type="button"
              className="agent-ctx-warn-dismiss"
              onClick={onDismissCtxWarn}
              aria-label={t("common.close")}
            >
              ×
            </button>
          </div>
        </div>
      )}

      {/* Composer input area */}
      <div
        className={"agent-composer" + (fileDropHover ? " file-hover" : "")}
        onDragOver={handleComposerDragOver}
        onDragLeave={handleComposerDragLeave}
        onDrop={handleComposerDrop}
      >
        {(contextParts.length > 0 || pinnedSkills.length > 0) && (
          <div className="agent-context-row">
            {contextParts.length > 0 && (
              <div className="agent-context-pill" title={contextParts.join(" · ")}>
                {tw("ag.contextPrefix", { parts: contextParts.join(" · ") })}
              </div>
            )}
            {pinnedSkills.map((sk) => (
              <span key={sk.id} className="agent-pinned-skill-chip" title={tw("ag.pinnedSkillTitle", { name: sk.name })}>
                📚 {sk.name}
                <button
                  type="button"
                  onClick={() => onTogglePinSkill(sk.id)}
                  aria-label={tw("ag.unpinSkillAria", { name: sk.name })}
                >
                  ×
                </button>
              </span>
            ))}
          </div>
        )}

        {pendingAttachments.length > 0 && (
          <div className="agent-pending-atts">
            {pendingAttachments.map((att, idx) =>
              att.kind === "item" ? (
                <div key={`p-item-${att.itemId}-${idx}`} className="agent-pending-item">
                  {att.coverUrl && <img src={att.coverUrl} alt="" />}
                  <span className="agent-pending-name" title={att.title}>
                    📦 {att.titleZh && att.titleZh !== att.title ? att.titleZh : att.title}
                  </span>
                  <button
                    type="button"
                    className="agent-pending-rm"
                    onClick={() => setPendingAttachments((prev) => prev.filter((_, i) => i !== idx))}
                    aria-label={tw("ag.removeAssetAria")}
                  >
                    ×
                  </button>
                </div>
              ) : (
                <div key={`p-img-${idx}`} className="agent-pending-img">
                  <img src={att.dataUrl || att.url} alt={att.name} />
                  <button
                    type="button"
                    className="agent-pending-rm"
                    onClick={() => setPendingAttachments((prev) => prev.filter((_, i) => i !== idx))}
                    aria-label={tw("ag.removeImgAria")}
                  >
                    ×
                  </button>
                </div>
              ),
            )}
          </div>
        )}

        {hasPendingImages && modelCaps.supportsVision === false && (
          <div className="agent-vision-warn">
            <span>
              {tw("ag.visionWarnPre")}<code>{modelName}</code>{tw("ag.visionWarnPost")}
            </span>
            <button type="button" className="btn tiny" onClick={() => onOpenAiSettings?.()}>
              {tw("ag.switchModel")}
            </button>
          </div>
        )}

        {(pendingSteers.length > 0 || queuedFollowups.length > 0) && (
          <div className="agent-queue-bar">
            {pendingSteers.map((st) => (
              <div key={`steer-${st.id}`} className="agent-queue-chip is-steer" title={st.message}>
                <span className="agent-queue-chip-tag">⚡ {tw("ag.steerBadge")}</span>
                <span className="agent-queue-chip-text">{st.message}</span>
              </div>
            ))}
            {queuedFollowups.map((item, idx) => (
              <div key={`queue-${item.id}`} className="agent-queue-chip" title={item.message}>
                <span className="agent-queue-chip-tag">{tw("ag.queueBadge", { index: idx + 1 })}</span>
                <span className="agent-queue-chip-text">{item.message}</span>
                <button
                  type="button"
                  className="agent-queue-chip-rm"
                  onClick={() => onRemoveQueued(item.id)}
                  aria-label={tw("ag.queueRemoveAria")}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        )}

        {sending && (
          <div className="agent-steer-toggle" role="group" aria-label={tw("ag.modeQueue")}>
            <button
              type="button"
              className={"agent-steer-toggle-btn" + (runInputMode === "queue" ? " active" : "")}
              aria-pressed={runInputMode === "queue"}
              onClick={() => onChangeRunInputMode("queue")}
              title={tw("ag.modeQueueHint")}
            >
              {tw("ag.modeQueue")}
            </button>
            <button
              type="button"
              className={"agent-steer-toggle-btn is-steer" + (runInputMode === "steer" ? " active" : "")}
              aria-pressed={runInputMode === "steer"}
              onClick={() => onChangeRunInputMode("steer")}
              title={tw("ag.modeSteerHint")}
            >
              ⚡ {tw("ag.modeSteer")}
            </button>
            <span className="agent-steer-toggle-hint">
              {runInputMode === "steer" ? tw("ag.modeSteerHint") : tw("ag.modeQueueHint")}
            </span>
          </div>
        )}

        <div className="agent-input-row">
          <input
            ref={fileInputRef}
            type="file"
            accept="image/*"
            multiple
            style={{ display: "none" }}
            onChange={(e) => {
              const files = Array.from(e.target.files ?? []);
              e.target.value = "";
              if (files.length) void addImageFiles(files);
            }}
          />
          <button
            type="button"
            className="btn ghost agent-attach-btn"
            onClick={() => fileInputRef.current?.click()}
            title={t("agent.attachImage")}
          >
            🖼️
          </button>
          <textarea
            ref={textareaRef}
            className="agent-textarea"
            rows={2}
            placeholder={
              sending
                ? runInputMode === "steer"
                  ? tw("ag.steerPlaceholder")
                  : tw("ag.queuePlaceholder")
                : t("agent.inputPlaceholder")
            }
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
          />
          {sending ? (
            <div className="agent-inflight-actions">
              <button
                type="button"
                className={"btn agent-send-btn" + (runInputMode === "steer" ? " agent-steer-submit" : " primary")}
                disabled={!input.trim() && pendingAttachments.length === 0}
                onClick={() => onSendMessage(input)}
              >
                {runInputMode === "steer" ? `⚡ ${tw("ag.modeSteer")}` : tw("ag.modeQueue")}
              </button>
              <button
                type="button"
                className="btn danger agent-send-btn agent-stop-btn"
                onClick={onStopStreaming}
              >
                {t("agent.stop")}
              </button>
            </div>
          ) : (
            <button
              type="button"
              className="btn primary agent-send-btn"
              disabled={!input.trim() && pendingAttachments.length === 0}
              onClick={() => onSendMessage(input)}
            >
              {t("agent.send")}
            </button>
          )}
        </div>
      </div>
    </>
  );
}
