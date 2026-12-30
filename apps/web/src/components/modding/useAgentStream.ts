import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import {
  cancelAgentRun,
  compactAgentThread,
  createAgentThread,
  describeError,
  getAgentRunStatus,
  queueAgentFollowup,
  reconnectAgentStream,
  removeAgentQueuedFollowup,
  respondAgentInteraction,
  steerAgentRun,
  streamAgentChat,
  type AgentStreamStep,
} from "../../api";
import { formatTokenCount } from "../../ai-providers";
import type {
  AgentApprovalRequest,
  AgentAskUserRequest,
  AgentAttachment,
  AgentContextBreakdown,
  AgentMessage,
  AgentQueuedItem,
  AgentThread,
} from "../../types";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";
import type { OptimisticUserMessage } from "./agentRenderers";
import { useAgentAutoScroll } from "./useAgentAutoScroll";
import {
  clearInteractionState,
  clearLiveRunDisplay,
  createAgentStreamHandlers,
  reconnectAgentStreamWithBackoff,
  syncThreadRunSnapshot,
  type AgentStreamHandlerDeps,
} from "./agentStreamHandlers";

export type UseAgentStreamParams = {
  projectPath: string;
  projectName: string;
  selectedItemId: number | null;
  activeAvatarName?: string | null;
  activeThreadId: number | null;
  setActiveThreadId: Dispatch<SetStateAction<number | null>>;
  messages: AgentMessage[];
  setMessages: Dispatch<SetStateAction<AgentMessage[]>>;
  setThreads: Dispatch<SetStateAction<AgentThread[]>>;
  pinnedSkillIds: string[];
  pendingAttachments: AgentAttachment[];
  setPendingAttachments: Dispatch<SetStateAction<AgentAttachment[]>>;
  setInput: Dispatch<SetStateAction<string>>;
  setErrorMsg: Dispatch<SetStateAction<string>>;
  setCtxWarnDismissed: Dispatch<SetStateAction<boolean>>;
  supportsLiveBalance: boolean;
  contextWindow: number;
  refreshQuota: (tid: number | null, refreshBalance: boolean) => Promise<void>;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
};

export function useAgentStream(params: UseAgentStreamParams) {
  const {
    projectPath,
    projectName,
    selectedItemId,
    activeAvatarName,
    activeThreadId,
    setActiveThreadId,
    messages,
    setMessages,
    setThreads,
    pinnedSkillIds,
    pendingAttachments,
    setPendingAttachments,
    setInput,
    setErrorMsg,
    setCtxWarnDismissed,
    supportsLiveBalance,
    contextWindow,
    refreshQuota,
    onToast,
  } = params;

  const { locale } = useI18n();
  const tw = useWorkbenchT();
  const twRef = useRef(tw);
  twRef.current = tw;
  const onToastRef = useRef(onToast);
  onToastRef.current = onToast;
  const refreshQuotaRef = useRef(refreshQuota);
  refreshQuotaRef.current = refreshQuota;
  const supportsLiveBalanceRef = useRef(supportsLiveBalance);
  supportsLiveBalanceRef.current = supportsLiveBalance;

  const [sending, setSending] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const [optimisticUser, setOptimisticUser] = useState<OptimisticUserMessage | null>(null);
  const [liveThinking, setLiveThinking] = useState("");
  const [liveContent, setLiveContent] = useState("");
  const [liveSteps, setLiveSteps] = useState<AgentStreamStep[]>([]);
  const [pendingApproval, setPendingApproval] = useState<AgentApprovalRequest | null>(null);
  const [pendingAskUser, setPendingAskUser] = useState<AgentAskUserRequest | null>(null);
  const [interactionBusy, setInteractionBusy] = useState(false);
  const [lastPrunedTokens, setLastPrunedTokens] = useState(0);
  const [liveBreakdown, setLiveBreakdown] = useState<AgentContextBreakdown | null>(null);
  const [queuedFollowups, setQueuedFollowups] = useState<AgentQueuedItem[]>([]);
  const [pendingSteers, setPendingSteers] = useState<AgentQueuedItem[]>([]);
  const [runInputMode, setRunInputMode] = useState<"queue" | "steer">("queue");

  const streamAbortRef = useRef<AbortController | null>(null);
  const activeStreamThreadIdRef = useRef<number | null>(null);
  const activeThreadIdRef = useRef<number | null>(activeThreadId);
  activeThreadIdRef.current = activeThreadId;
  const lastEventSeqRef = useRef(0);
  const attachGenRef = useRef(0);
  const interactionBusyRef = useRef(false);

  const {
    messagesBoxRef,
    stickyBottomRef,
    showScrollDown,
    setShowScrollDown,
    scrollToBottom,
    jumpToBottom,
    handleMessagesScroll,
    handleMessagesWheel,
  } = useAgentAutoScroll([
    messages.length,
    optimisticUser,
    sending,
    liveThinking,
    liveContent,
    liveSteps.length,
    pendingApproval,
    pendingAskUser,
  ]);

  const handlerDeps = useMemo<AgentStreamHandlerDeps>(
    () => ({
      lastEventSeqRef,
      activeStreamThreadIdRef,
      streamAbortRef,
      attachGenRef,
      interactionBusyRef,
      twRef,
      onToastRef,
      refreshQuotaRef,
      supportsLiveBalanceRef,
      setSending,
      setOptimisticUser,
      setLiveThinking,
      setLiveContent,
      setLiveSteps,
      setPendingApproval,
      setPendingAskUser,
      setInteractionBusy,
      setLastPrunedTokens,
      setLiveBreakdown,
      setQueuedFollowups,
      setPendingSteers,
      setMessages,
      setThreads,
      setCtxWarnDismissed,
      setErrorMsg,
    }),
    [setMessages, setThreads, setCtxWarnDismissed, setErrorMsg],
  );

  useEffect(() => {
    setLiveBreakdown(null);
  }, [activeThreadId]);

  useEffect(() => {
    return () => {
      // Detached unmount: only abort client SSE reader, never cancel the backend run.
      streamAbortRef.current?.abort();
    };
  }, []);

  const abortAndResetStream = useCallback(() => {
    attachGenRef.current += 1;
    // Detached reset: only abort client SSE reader, never call cancelAgentRun.
    streamAbortRef.current?.abort();
    streamAbortRef.current = null;
    activeStreamThreadIdRef.current = null;
    lastEventSeqRef.current = 0;
    setSending(false);
    clearLiveRunDisplay(handlerDeps);
    clearInteractionState(handlerDeps);
    setLastPrunedTokens(0);
    setLiveBreakdown(null);
    setQueuedFollowups([]);
    setPendingSteers([]);
  }, [handlerDeps]);

  const stopStreaming = useCallback(() => {
    const tid = activeStreamThreadIdRef.current ?? activeThreadId;
    if (tid) {
      void cancelAgentRun(tid).catch(() => { /* ignore */ });
    }
    clearInteractionState(handlerDeps);
    setQueuedFollowups([]);
    setPendingSteers([]);
    streamAbortRef.current?.abort();
  }, [activeThreadId, handlerDeps]);

  const submitApproval = useCallback(
    async (decision: "approve_once" | "approve_session" | "reject", reason?: string) => {
      const req = pendingApproval;
      const tid = activeStreamThreadIdRef.current ?? activeThreadId;
      if (!req || !tid || interactionBusyRef.current) return;
      const gen = attachGenRef.current;
      interactionBusyRef.current = true;
      setInteractionBusy(true);
      try {
        await respondAgentInteraction(tid, req.interactionId, {
          kind: "approval",
          decision,
          reason,
        });
        if (attachGenRef.current === gen) {
          setPendingApproval((prev) => (prev?.interactionId === req.interactionId ? null : prev));
        }
      } catch (e) {
        if (attachGenRef.current === gen) {
          onToast("bad", tw("ag.interactionErr", { err: describeError(e) }));
        }
      } finally {
        if (attachGenRef.current === gen) {
          interactionBusyRef.current = false;
          setInteractionBusy(false);
        }
      }
    },
    [pendingApproval, activeThreadId, onToast, tw],
  );

  const submitAskUser = useCallback(
    async (selectedIds: string[], customText?: string) => {
      const req = pendingAskUser;
      const tid = activeStreamThreadIdRef.current ?? activeThreadId;
      if (!req || !tid || interactionBusyRef.current) return;
      const gen = attachGenRef.current;
      interactionBusyRef.current = true;
      setInteractionBusy(true);
      try {
        await respondAgentInteraction(tid, req.interactionId, {
          kind: "ask_user",
          selectedIds,
          customText,
        });
        if (attachGenRef.current === gen) {
          setPendingAskUser((prev) => (prev?.interactionId === req.interactionId ? null : prev));
        }
      } catch (e) {
        if (attachGenRef.current === gen) {
          onToast("bad", tw("ag.interactionErr", { err: describeError(e) }));
        }
      } finally {
        if (attachGenRef.current === gen) {
          interactionBusyRef.current = false;
          setInteractionBusy(false);
        }
      }
    },
    [pendingAskUser, activeThreadId, onToast, tw],
  );

  const handleCompactThread = async (compactAll = false) => {
    if (!activeThreadId || compacting || sending) return;
    setCompacting(true);
    setErrorMsg("");
    try {
      const res = await compactAgentThread(activeThreadId, { compactAll });
      setThreads((prev) => prev.map((t) => (t.id === res.thread.id ? res.thread : t)));
      setCtxWarnDismissed(false);
      onToast(
        "ok",
        tw("ag.compacted", { count: res.compactedCount, tokens: formatTokenCount(res.estimatedTokensAfter) }),
      );
      void refreshQuota(activeThreadId, supportsLiveBalance);
    } catch (e) {
      onToast("bad", tw("ag.compactErr", { err: describeError(e) }));
    } finally {
      setCompacting(false);
    }
  };

  const attachActiveRun = useCallback(async (threadId: number) => {
    const gen = ++attachGenRef.current;
    // Detach any prior client SSE reader without cancelling backend runs.
    streamAbortRef.current?.abort();
    streamAbortRef.current = null;
    activeStreamThreadIdRef.current = null;
    lastEventSeqRef.current = 0;

    let status;
    try {
      status = await getAgentRunStatus(threadId);
    } catch {
      return;
    }
    if (attachGenRef.current !== gen) return;

    setQueuedFollowups(status.queuedFollowups ?? []);
    setPendingSteers(status.pendingSteers ?? []);

    if (!status.active) {
      setSending(false);
      setPendingApproval(null);
      setPendingAskUser(null);
      return;
    }

    if (status.pendingInteraction?.kind === "approval") {
      setPendingApproval(status.pendingInteraction.payload);
      setPendingAskUser(null);
    } else if (status.pendingInteraction?.kind === "ask_user") {
      setPendingAskUser(status.pendingInteraction.payload);
      setPendingApproval(null);
    } else {
      setPendingApproval(null);
      setPendingAskUser(null);
    }

    setErrorMsg("");
    setSending(true);
    clearLiveRunDisplay(handlerDeps);

    const ctl = new AbortController();
    streamAbortRef.current = ctl;
    activeStreamThreadIdRef.current = threadId;

    let receivedDone = false;
    let streamErrorText = "";

    try {
      await reconnectAgentStream(
        threadId,
        lastEventSeqRef.current,
        createAgentStreamHandlers(handlerDeps, {
          threadId,
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );
    } catch (e) {
      if (!ctl.signal.aborted && !receivedDone && !streamErrorText && streamAbortRef.current === ctl) {
        const { reconnected, lastError } = await reconnectAgentStreamWithBackoff(handlerDeps, threadId, ctl, {
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
          isDone: () => receivedDone,
          hasStreamErr: () => Boolean(streamErrorText),
        });
        if (reconnected) {
          if (!receivedDone && activeStreamThreadIdRef.current === threadId && attachGenRef.current === gen) {
            await syncThreadRunSnapshot(handlerDeps, threadId, gen);
          }
        } else if (!ctl.signal.aborted && streamAbortRef.current === ctl) {
          const msg = describeError(lastError ?? e);
          setErrorMsg(msg);
          onToastRef.current("bad", twRef.current("ag.sendErr", { err: msg }));
        }
      } else if (!ctl.signal.aborted && streamAbortRef.current === ctl) {
        const msg = describeError(e);
        setErrorMsg(msg);
        onToastRef.current("bad", twRef.current("ag.sendErr", { err: msg }));
      }
    } finally {
      if (streamAbortRef.current === ctl) {
        streamAbortRef.current = null;
        activeStreamThreadIdRef.current = null;
        clearInteractionState(handlerDeps);
        setPendingSteers([]);
        setSending(false);
      }
    }
  }, [handlerDeps, setErrorMsg]);

  const removeQueuedFollowup = useCallback(async (qid: string) => {
    const tid = activeStreamThreadIdRef.current ?? activeThreadId;
    if (!tid) return;
    try {
      const res = await removeAgentQueuedFollowup(tid, qid);
      setQueuedFollowups(res.queuedFollowups ?? []);
    } catch (e) {
      onToast("bad", tw("ag.queueErr", { err: describeError(e) }));
    }
  }, [activeThreadId, onToast, tw]);

  const sendMessage = async (
    rawText: string,
    overrideAttachments?: AgentAttachment[],
    extraSkillIds?: string[],
  ) => {
    const text = rawText.trim();
    const atts = overrideAttachments ?? pendingAttachments;
    if (!text && atts.length === 0) return;

    // In-flight submission: route to Steer or Queue instead of blocking
    if (sending) {
      const tid = activeStreamThreadIdRef.current ?? activeThreadId;
      if (!tid) return;
      const explicitSteer = text.startsWith("/steer ") || text === "/steer";
      const isSteer = runInputMode === "steer" || explicitSteer;
      const payloadText = explicitSteer ? text.slice(6).trim() : text;
      if (!payloadText && atts.length === 0) {
        if (explicitSteer) {
          onToast("info", tw("ag.steerPlaceholder"));
        }
        return;
      }

      setInput("");
      if (!overrideAttachments) {
        setPendingAttachments([]);
      }
      if (isSteer) {
        try {
          const res = await steerAgentRun(tid, {
            message: payloadText,
            attachments: atts.length > 0 ? atts : undefined,
          });
          if (res.steer) {
            setPendingSteers((prev) =>
              prev.some((s) => s.id === res.steer.id) ? prev : [...prev, res.steer],
            );
          }
          onToast("info", tw("ag.steerSent"));
        } catch (e) {
          if (activeThreadIdRef.current === tid) {
            setInput((prev) => (prev ? prev : text));
            if (!overrideAttachments && atts.length) {
              setPendingAttachments((prev) => (prev.length > 0 ? prev : atts));
            }
          }
          onToast("bad", tw("ag.steerErr", { err: describeError(e) }));
        }
      } else {
        try {
          const res = await queueAgentFollowup(tid, {
            message: payloadText,
            attachments: atts.length > 0 ? atts : undefined,
          });
          setQueuedFollowups(res.queuedFollowups ?? []);
          onToast("info", tw("ag.queueAdded"));
        } catch (e) {
          if (activeThreadIdRef.current === tid) {
            setInput((prev) => (prev ? prev : text));
            if (!overrideAttachments && atts.length) {
              setPendingAttachments((prev) => (prev.length > 0 ? prev : atts));
            }
          }
          onToast("bad", tw("ag.queueErr", { err: describeError(e) }));
        }
      }
      return;
    }

    // Built-in slash command: /compact
    if (text === "/compact" || text === "/compact all") {
      setInput("");
      await handleCompactThread(text === "/compact all");
      return;
    }

    const displayText = text || tw("ag.defaultAttachPrompt");
    setErrorMsg("");
    setSending(true);
    setOptimisticUser({ text: displayText, attachments: atts });
    setLiveThinking("");
    setLiveContent("");
    setLiveSteps([]);
    setInput("");
    if (!overrideAttachments) {
      setPendingAttachments([]);
    }
    stickyBottomRef.current = true;
    setShowScrollDown(false);
    scrollToBottom(true);

    const ctl = new AbortController();
    streamAbortRef.current = ctl;
    let receivedUserMessage = false;
    let receivedDone = false;
    let streamErrorText = "";
    let keepActiveRun = false;
    let threadId = activeThreadId;

    try {
      if (!threadId) {
        const created = await createAgentThread({
          projectPath: projectPath || undefined,
          projectName: projectName || undefined,
        });
        if (ctl.signal.aborted || streamAbortRef.current !== ctl) return;
        threadId = created.thread.id;
        setThreads((prev) => [created.thread, ...prev.filter((t) => t.id !== created.thread.id)]);
        setActiveThreadId(threadId);
      }

      activeStreamThreadIdRef.current = threadId;
      lastEventSeqRef.current = 0;

      await streamAgentChat(
        threadId,
        {
          message: text,
          skillIds: extraSkillIds?.length
            ? Array.from(new Set([...pinnedSkillIds, ...extraSkillIds]))
            : pinnedSkillIds,
          attachments: atts,
          locale,
          contextWindow,
          context: {
            selectedItemId: selectedItemId ?? null,
            avatarName: activeAvatarName ?? null,
            projectPath: projectPath || null,
          },
        },
        createAgentStreamHandlers(handlerDeps, {
          threadId,
          onUserReceived: () => { receivedUserMessage = true; },
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );

      if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl) {
        clearLiveRunDisplay(handlerDeps);
        if (!receivedUserMessage && !ctl.signal.aborted) {
          setInput(text);
          if (!overrideAttachments && atts.length) setPendingAttachments(atts);
        }
      }
    } catch (e) {
      if (
        !ctl.signal.aborted
        && !receivedDone
        && !streamErrorText
        && threadId
        && streamAbortRef.current === ctl
        && activeStreamThreadIdRef.current === threadId
      ) {
        const { reconnected, lastError } = await reconnectAgentStreamWithBackoff(handlerDeps, threadId, ctl, {
          onUserReceived: () => { receivedUserMessage = true; },
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
          isDone: () => receivedDone,
          hasStreamErr: () => Boolean(streamErrorText),
        });
        if (reconnected) {
          if (!receivedDone && activeStreamThreadIdRef.current === threadId) {
            const snap = await syncThreadRunSnapshot(handlerDeps, threadId, attachGenRef.current);
            if (snap.synced && snap.active) {
              keepActiveRun = true;
              // Hand off to a fresh live SSE stream so the UI never stays stuck on a dead controller.
              void attachActiveRun(threadId);
            }
          }
          if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl && !keepActiveRun) {
            clearLiveRunDisplay(handlerDeps);
            if (!receivedUserMessage && !ctl.signal.aborted) {
              setInput(text);
              if (!overrideAttachments && atts.length) setPendingAttachments(atts);
            }
          }
          return;
        }
        e = lastError ?? e;
      }

      if (streamAbortRef.current === ctl) {
        clearLiveRunDisplay(handlerDeps);
        if (ctl.signal.aborted) {
          if (!receivedUserMessage) {
            setInput(text);
            if (!overrideAttachments && atts.length) setPendingAttachments(atts);
          }
          onToast("info", tw("ag.stopped"));
        } else {
          if (!receivedUserMessage) {
            setInput(text);
            if (!overrideAttachments && atts.length) setPendingAttachments(atts);
          }
          const msg = describeError(e);
          setErrorMsg(msg);
          onToast("bad", tw("ag.sendErr", { err: msg }));
        }
      }
    } finally {
      if (!keepActiveRun && streamAbortRef.current === ctl) {
        streamAbortRef.current = null;
        activeStreamThreadIdRef.current = null;
        clearInteractionState(handlerDeps);
        setPendingSteers([]);
        setSending(false);
      }
    }
  };

  const lastAssistantMsgId = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i]!.role === "assistant") return messages[i]!.id;
    }
    return null;
  }, [messages]);

  const regenerateLastReply = async () => {
    if (sending || !activeThreadId || lastAssistantMsgId === null) return;
    const prevMessages = messages;
    setErrorMsg("");
    setSending(true);
    setMessages((prev) => prev.filter((m) => m.id !== lastAssistantMsgId));
    setLiveThinking("");
    setLiveContent("");
    setLiveSteps([]);
    stickyBottomRef.current = true;
    setShowScrollDown(false);
    scrollToBottom(true);

    const ctl = new AbortController();
    streamAbortRef.current = ctl;
    let receivedDone = false;
    let streamErrorText = "";
    let keepActiveRun = false;
    const threadId = activeThreadId;

    try {
      activeStreamThreadIdRef.current = threadId;
      lastEventSeqRef.current = 0;
      await streamAgentChat(
        threadId,
        {
          regenerate: true,
          skillIds: pinnedSkillIds,
          locale,
          contextWindow,
          context: {
            selectedItemId: selectedItemId ?? null,
            avatarName: activeAvatarName ?? null,
            projectPath: projectPath || null,
          },
        },
        createAgentStreamHandlers(handlerDeps, {
          threadId,
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );

      if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl) {
        clearLiveRunDisplay(handlerDeps);
        setMessages(prevMessages);
      }
    } catch (e) {
      if (
        !ctl.signal.aborted
        && !receivedDone
        && !streamErrorText
        && streamAbortRef.current === ctl
        && activeStreamThreadIdRef.current === threadId
      ) {
        const { reconnected, lastError } = await reconnectAgentStreamWithBackoff(handlerDeps, threadId, ctl, {
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
          isDone: () => receivedDone,
          hasStreamErr: () => Boolean(streamErrorText),
        });
        if (reconnected) {
          let syncedFromServer = false;
          if (!receivedDone && activeStreamThreadIdRef.current === threadId) {
            const snap = await syncThreadRunSnapshot(handlerDeps, threadId, attachGenRef.current);
            syncedFromServer = snap.synced;
            if (snap.synced && snap.active) {
              keepActiveRun = true;
              // Hand off to a fresh live SSE stream so the UI never stays stuck on a dead controller.
              void attachActiveRun(threadId);
            }
          }
          if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl && !keepActiveRun) {
            clearLiveRunDisplay(handlerDeps);
            if (!receivedDone && !syncedFromServer) {
              setMessages(prevMessages);
              const msg = streamErrorText || "Stream interrupted";
              setErrorMsg(msg);
              onToast("bad", tw("ag.sendErr", { err: msg }));
            }
          }
          return;
        }
        e = lastError ?? e;
      }

      if (streamAbortRef.current === ctl) {
        clearLiveRunDisplay(handlerDeps);
        if (!receivedDone) {
          setMessages(prevMessages);
        }
        if (ctl.signal.aborted) {
          onToast("info", tw("ag.stopped"));
        } else {
          const msg = describeError(e);
          setErrorMsg(msg);
          onToast("bad", tw("ag.sendErr", { err: msg }));
        }
      }
    } finally {
      if (!keepActiveRun && streamAbortRef.current === ctl) {
        streamAbortRef.current = null;
        activeStreamThreadIdRef.current = null;
        clearInteractionState(handlerDeps);
        setSending(false);
      }
    }
  };

  return {
    sending,
    compacting,
    optimisticUser,
    liveThinking,
    liveContent,
    liveSteps,
    pendingApproval,
    pendingAskUser,
    interactionBusy,
    lastPrunedTokens,
    liveBreakdown,
    queuedFollowups,
    pendingSteers,
    runInputMode,
    setRunInputMode,
    messagesBoxRef,
    showScrollDown,
    lastAssistantMsgId,
    jumpToBottom,
    handleMessagesScroll,
    handleMessagesWheel,
    abortAndResetStream,
    attachActiveRun,
    removeQueuedFollowup,
    stopStreaming,
    handleCompactThread,
    sendMessage,
    regenerateLastReply,
    submitApproval,
    submitAskUser,
  };
}
