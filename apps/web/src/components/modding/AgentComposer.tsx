import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type Dispatch,
  type DragEvent,
  type KeyboardEvent,
  type RefObject,
  type SetStateAction,
} from "react";
import { describeError, optimizeAgentPrompt } from "../../api";
import {
  estimateCostText,
  formatTokenCount,
  type getModelCapabilities,
} from "../../ai-providers";
import type {
  AgentAttachment,
  AgentAttachmentItem,
  AgentContextBreakdown,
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
import {
  isSopTemplateText,
  resolveSopWorkflows,
  type ResolvedSopWorkflow,
} from "./sopWorkflows";

export type AgentComposerProps = {
  isEmpty: boolean;
  quickPrompts: QuickPromptItem[];
  sending: boolean;
  onSendMessage: (text: string, extraSkillIds?: string[]) => void;
  onStopStreaming: () => void;
  usedCtxTokens: number;
  ctxPct: number;
  ctxTone: "ok" | "warn" | "bad";
  contextBreakdown: AgentContextBreakdown | null;
  lastPrunedTokens: number;
  modelCaps: ReturnType<typeof getModelCapabilities>;
  modelName: string;
  configReady: boolean;
  selectedItemId: number | null;
  activeAvatarName?: string | null;
  projectPath: string;
  projectName: string;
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
  skills: AgentSkill[];
  pinnedSkills: AgentSkill[];
  onTogglePinSkill: (id: string) => void;
  onPinSkills: (ids: string[]) => void;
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
    contextBreakdown,
    lastPrunedTokens,
    modelCaps,
    modelName,
    configReady,
    selectedItemId,
    activeAvatarName,
    projectPath,
    projectName,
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
    skills,
    pinnedSkills,
    onTogglePinSkill,
    onPinSkills,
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

  const { t, locale } = useI18n();
  const tw = useWorkbenchT();

  const [fileDropHover, setFileDropHover] = useState(false);
  const [optimizingPrompt, setOptimizingPrompt] = useState(false);
  const [undoDraft, setUndoDraft] = useState<string | null>(null);
  const [xrayOpen, setXrayOpen] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const optGenRef = useRef(0);
  const optAbortRef = useRef<AbortController | null>(null);
  const optBusyRef = useRef(false);
  const latestInputRef = useRef(input);
  latestInputRef.current = input;
  const latestThreadIdRef = useRef(activeThreadId);
  latestThreadIdRef.current = activeThreadId;
  const hasPendingImages = pendingAttachments.some((a) => a.kind === "image");
  const sopWorkflows = useMemo(() => resolveSopWorkflows(skills, locale), [skills, locale]);
  const pinnedIdSet = useMemo(() => new Set(pinnedSkills.map((s) => s.id)), [pinnedSkills]);

  const buildSopMessage = (wf: ResolvedSopWorkflow): string => {
    const trimmed = input.trim();
    if (!trimmed || isSopTemplateText(trimmed)) {
      return wf.prompt;
    }
    if (trimmed.includes(wf.prompt)) {
      return trimmed;
    }
    return `${wf.prompt}\n\n${tw("ag.sopExtraPrefix")}${trimmed}`;
  };

  const handleSelectSop = (wf: ResolvedSopWorkflow, runImmediately: boolean) => {
    onPinSkills(wf.skillIds);
    const nextText = buildSopMessage(wf);
    if (runImmediately) {
      if (sending) return;
      setUndoDraft(null);
      onSendMessage(nextText, wf.skillIds);
      return;
    }
    setUndoDraft(null);
    setInput(nextText);
    onToast("info", tw("ag.sopPinnedToast", { name: wf.label }));
    window.requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(el.value.length, el.value.length);
      }
    });
  };

  useEffect(() => {
    return () => {
      optAbortRef.current?.abort();
      optAbortRef.current = null;
    };
  }, []);

  useEffect(() => {
    optGenRef.current += 1;
    optAbortRef.current?.abort();
    optAbortRef.current = null;
    optBusyRef.current = false;
    setOptimizingPrompt(false);
    setUndoDraft(null);
  }, [activeThreadId]);

  useEffect(() => {
    if (quotaOpen) {
      setXrayOpen(false);
    }
  }, [quotaOpen]);

  const handleSubmitMessage = (text: string) => {
    setUndoDraft(null);
    onSendMessage(text);
  };

  const handleOptimizePrompt = async () => {
    const draft = input.trim();
    if (!draft || optimizingPrompt || optBusyRef.current) return;
    const prevDraft = input;
    const startThreadId = activeThreadId;
    const gen = ++optGenRef.current;
    optAbortRef.current?.abort();
    const ctl = new AbortController();
    optAbortRef.current = ctl;
    optBusyRef.current = true;
    setOptimizingPrompt(true);
    try {
      const attachedItemIds = pendingAttachments
        .filter((a): a is AgentAttachmentItem => a.kind === "item")
        .map((a) => a.itemId);
      const res = await optimizeAgentPrompt(
        {
          draft: prevDraft,
          locale,
          context: {
            selectedItemId,
            avatarName: activeAvatarName ?? null,
            projectPath: projectPath || null,
            projectName: projectName || null,
            attachedItemIds: attachedItemIds.length > 0 ? attachedItemIds : undefined,
          },
        },
        ctl.signal,
      );
      if (
        optGenRef.current !== gen ||
        latestThreadIdRef.current !== startThreadId ||
        latestInputRef.current !== prevDraft
      ) {
        return;
      }
      const nextPrompt = res.optimizedPrompt?.trim();
      if (nextPrompt) {
        setUndoDraft(prevDraft);
        setInput(nextPrompt);
        onToast("ok", tw("ag.optimizePromptDone"));
        requestAnimationFrame(() => textareaRef.current?.focus());
      }
    } catch (e) {
      const isAbort =
        ctl.signal.aborted ||
        (e instanceof DOMException && e.name === "AbortError") ||
        (typeof e === "object" && e !== null && (e as { name?: string }).name === "AbortError");
      if (isAbort || optGenRef.current !== gen || latestThreadIdRef.current !== startThreadId) {
        return;
      }
      onToast("bad", tw("ag.optimizePromptErr", { err: describeError(e) }));
    } finally {
      if (optAbortRef.current === ctl) {
        optAbortRef.current = null;
      }
      if (optGenRef.current === gen) {
        optBusyRef.current = false;
        setOptimizingPrompt(false);
      }
    }
  };

  const handleUndoOptimize = () => {
    if (undoDraft === null) return;
    setInput(undoDraft);
    setUndoDraft(null);
    requestAnimationFrame(() => textareaRef.current?.focus());
  };

  const safe = (v?: number) => (typeof v === "number" && Number.isFinite(v) ? Math.max(0, v) : 0);
  const xrayUsedTokens = safe(contextBreakdown?.totalEstimated ?? usedCtxTokens);
  const xrayMaxTokens = Math.max(1, safe(modelCaps.contextWindow));
  const xrayPct = Math.min(100, Math.round((xrayUsedTokens / xrayMaxTokens) * 100));
  const xraySegments =
    contextBreakdown && safe(contextBreakdown.totalEstimated) > 0
      ? [
          { key: "systemAndSkills", label: tw("ag.xraySystem"), color: "#6366f1", tokens: safe(contextBreakdown.systemAndSkills) },
          { key: "goal", label: tw("ag.xrayGoal"), color: "#a855f7", tokens: safe(contextBreakdown.goal) },
          { key: "attachmentsAndReadme", label: tw("ag.xrayAttachments"), color: "#06b6d4", tokens: safe(contextBreakdown.attachmentsAndReadme) },
          { key: "toolOutputs", label: tw("ag.xrayToolOutputs"), color: "#f59e0b", tokens: safe(contextBreakdown.toolOutputs) },
          { key: "history", label: tw("ag.xrayHistory"), color: "#22c55e", tokens: safe(contextBreakdown.history) },
        ]
      : null;
  const xraySegSum = xraySegments ? Math.max(1, xraySegments.reduce((sum, s) => sum + s.tokens, 0)) : 0;
  const xrayTotalBarPct = Math.max(safe(ctxPct), safe(usedCtxTokens) > 0 ? 3 : 0);
  const prunedSavedTokens = Math.max(safe(contextBreakdown?.prunedSaved), safe(lastPrunedTokens));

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
      handleSubmitMessage(input);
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

      {/* Context composition X-Ray popover */}
      {xrayOpen && (
        <div className="agent-xray-card" role="region" aria-label={tw("ag.xrayTitle")}>
          <div className="agent-xray-head">
            <b>{tw("ag.xrayTitle")}</b>
            <div className="row" style={{ gap: "8px", alignItems: "center" }}>
              <span className="agent-xray-total">
                {formatTokenCount(xrayUsedTokens)} / {formatTokenCount(xrayMaxTokens)} ({xrayPct}%)
              </span>
              <button
                type="button"
                className="btn tiny ghost"
                onClick={() => setXrayOpen(false)}
                aria-label={t("common.close")}
              >
                ×
              </button>
            </div>
          </div>

          {xraySegments ? (
            <div className="agent-xray-rows">
              {xraySegments.map((seg) => {
                const sharePct = Math.round((seg.tokens / xraySegSum) * 100);
                return (
                  <div key={seg.key} className="agent-xray-row">
                    <span className="agent-xray-dot" style={{ background: seg.color }} />
                    <span className="agent-xray-label">{seg.label}</span>
                    <span className="agent-xray-val">{formatTokenCount(seg.tokens)} tok</span>
                    <span className="agent-xray-pct">{sharePct}%</span>
                  </div>
                );
              })}
            </div>
          ) : (
            <div className="hint" style={{ fontSize: "11px" }}>
              {tw("ag.xrayEmpty")}
            </div>
          )}

          {prunedSavedTokens > 0 && (
            <div className="agent-xray-saved">
              ✂️ {tw("ag.xrayPrunedSaved", { tokens: formatTokenCount(prunedSavedTokens) })}
            </div>
          )}
        </div>
      )}

      {/* Context & quota status bar */}
      <div className="agent-status-bar">
        <button
          type="button"
          className={"agent-ctx-meter clickable" + (xrayOpen ? " open" : "")}
          aria-expanded={xrayOpen}
          onClick={() => {
            const next = !xrayOpen;
            setXrayOpen(next);
            if (next && quotaOpen) onCloseQuota();
          }}
          title={tw("ag.ctxXrayTooltip", { used: usedCtxTokens.toLocaleString(), max: modelCaps.contextWindow.toLocaleString(), pct: ctxPct })}
        >
          <span className="agent-ctx-label">
            {t("agent.contextLabel")} {formatTokenCount(usedCtxTokens)} / {formatTokenCount(modelCaps.contextWindow)} ({ctxPct}%)
          </span>
          <div className="agent-ctx-track">
            {xraySegments ? (
              xraySegments.map((seg) =>
                seg.tokens > 0 ? (
                  <div
                    key={seg.key}
                    className="agent-ctx-seg"
                    style={{
                      width: `${(seg.tokens / xraySegSum) * xrayTotalBarPct}%`,
                      background: seg.color,
                    }}
                  />
                ) : null,
              )
            ) : (
              <div className={`agent-ctx-fill ${ctxTone}`} style={{ width: `${xrayTotalBarPct}%` }} />
            )}
          </div>
        </button>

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
          onClick={() => {
            setXrayOpen(false);
            onToggleQuotaOpen();
          }}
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

      {/* Common modding SOP quick workflows (backed by agent_skills) */}
      <div className="agent-sop-bar" role="toolbar" aria-label={tw("ag.sopBarLabel")}>
        <span className="agent-sop-label">{tw("ag.sopBarLabel")}</span>
        <div className="agent-sop-list">
          {sopWorkflows.map((wf) => {
            const isPinned = wf.skillIds.length > 0 && wf.skillIds.every((id) => pinnedIdSet.has(id));
            const skillNames = wf.matchedSkills.map((s) => s.name).join(" + ");
            const tooltip = [
              wf.desc,
              skillNames ? `📚 ${skillNames}` : "",
              tw("ag.sopFillHint"),
            ]
              .filter(Boolean)
              .join("\n");
            return (
              <div
                key={wf.id}
                className={"agent-sop-chip" + (isPinned ? " active" : "")}
              >
                <button
                  type="button"
                  className="agent-sop-chip-main"
                  title={tooltip}
                  onClick={(e) => handleSelectSop(wf, e.shiftKey)}
                >
                  <span className="agent-sop-chip-icon" aria-hidden="true">{wf.icon}</span>
                  <span>{wf.label}</span>
                </button>
                <button
                  type="button"
                  className="agent-sop-chip-run"
                  disabled={sending}
                  title={tw("ag.sopRunNowAria", { name: wf.label })}
                  aria-label={tw("ag.sopRunNowAria", { name: wf.label })}
                  onClick={() => handleSelectSop(wf, true)}
                >
                  ▶
                </button>
              </div>
            );
          })}
        </div>
      </div>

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

        {undoDraft !== null && (
          <div className="agent-undo-opt-bar" role="status">
            <span className="agent-undo-opt-text">{tw("ag.optimizeApplied")}</span>
            <div className="agent-undo-opt-actions">
              <button
                type="button"
                className="btn tiny ghost"
                onClick={handleUndoOptimize}
              >
                ↩ {tw("ag.undoOptimize")}
              </button>
              <button
                type="button"
                className="agent-undo-opt-dismiss"
                onClick={() => setUndoDraft(null)}
                aria-label={t("common.close")}
              >
                ×
              </button>
            </div>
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
          {configReady && (
            <button
              type="button"
              className={"btn ghost agent-opt-btn" + (optimizingPrompt ? " busy" : "")}
              disabled={!input.trim() || optimizingPrompt}
              onClick={() => void handleOptimizePrompt()}
              title={optimizingPrompt ? tw("ag.optimizingPrompt") : tw("ag.optimizePromptTitle")}
              aria-label={optimizingPrompt ? tw("ag.optimizingPrompt") : tw("ag.optimizePromptTitle")}
            >
              {optimizingPrompt ? "⏳" : "✨"}
            </button>
          )}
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
                onClick={() => handleSubmitMessage(input)}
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
              onClick={() => handleSubmitMessage(input)}
            >
              {t("agent.send")}
            </button>
          )}
        </div>
      </div>
    </>
  );
}
