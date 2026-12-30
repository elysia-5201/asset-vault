import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
  type WheelEvent,
} from "react";
import {
  cancelAgentRun,
  compactAgentThread,
  createAgentThread,
  describeError,
  getAgentMessages,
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
  AgentGoal,
  AgentMessage,
  AgentQueuedItem,
  AgentThread,
  AgentTokenUsage,
} from "../../types";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";
import type { OptimisticUserMessage } from "./agentRenderers";

const STREAM_RECONNECT_DELAYS_MS = [800, 1600, 3200] as const;

function sleepWithAbort(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) {
      resolve();
      return;
    }
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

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

  // Smart sticky auto-scroll state
  const messagesBoxRef = useRef<HTMLDivElement | null>(null);
  const stickyBottomRef = useRef(true);
  const [showScrollDown, setShowScrollDown] = useState(false);
  const streamAbortRef = useRef<AbortController | null>(null);
  const activeStreamThreadIdRef = useRef<number | null>(null);
  const activeThreadIdRef = useRef<number | null>(activeThreadId);
  activeThreadIdRef.current = activeThreadId;
  const lastEventSeqRef = useRef(0);
  const attachGenRef = useRef(0);
  const interactionBusyRef = useRef(false);

  useEffect(() => {
    setLiveBreakdown(null);
  }, [activeThreadId]);

  useEffect(() => {
    return () => {
      // Detached unmount: only abort client SSE reader, never cancel the backend run.
      streamAbortRef.current?.abort();
    };
  }, []);

  const scrollToBottom = useCallback((force = false) => {
    const el = messagesBoxRef.current;
    if (!el) return;
    if (!force && !stickyBottomRef.current) return;
    requestAnimationFrame(() => {
      const box = messagesBoxRef.current;
      if (!box) return;
      if (!force && !stickyBottomRef.current) return;
      box.scrollTop = box.scrollHeight;
    });
  }, []);

  const jumpToBottom = useCallback(() => {
    stickyBottomRef.current = true;
    setShowScrollDown(false);
    scrollToBottom(true);
  }, [scrollToBottom]);

  const handleMessagesScroll = useCallback(() => {
    const el = messagesBoxRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    if (dist > 56) {
      stickyBottomRef.current = false;
      setShowScrollDown(true);
    } else if (dist < 28) {
      stickyBottomRef.current = true;
      setShowScrollDown(false);
    }
  }, []);

  const handleMessagesWheel = useCallback((e: WheelEvent<HTMLDivElement>) => {
    if (e.deltaY < 0) {
      // Immediately release sticky lock on upward wheel scroll so it never fights the user
      stickyBottomRef.current = false;
      setShowScrollDown(true);
    }
  }, []);

  useEffect(() => {
    scrollToBottom(false);
  }, [
    messages.length,
    optimisticUser,
    sending,
    liveThinking,
    liveContent,
    liveSteps.length,
    pendingApproval,
    pendingAskUser,
    scrollToBottom,
  ]);

  const abortAndResetStream = useCallback(() => {
    attachGenRef.current += 1;
    // Detached reset: only abort client SSE reader, never call cancelAgentRun.
    streamAbortRef.current?.abort();
    streamAbortRef.current = null;
    activeStreamThreadIdRef.current = null;
    lastEventSeqRef.current = 0;
    setSending(false);
    setOptimisticUser(null);
    setLiveThinking("");
    setLiveContent("");
    setLiveSteps([]);
    setPendingApproval(null);
    setPendingAskUser(null);
    interactionBusyRef.current = false;
    setInteractionBusy(false);
    setLastPrunedTokens(0);
    setLiveBreakdown(null);
    setQueuedFollowups([]);
    setPendingSteers([]);
  }, []);

  const stopStreaming = useCallback(() => {
    const tid = activeStreamThreadIdRef.current ?? activeThreadId;
    if (tid) {
      void cancelAgentRun(tid).catch(() => { /* ignore */ });
    }
    setPendingApproval(null);
    setPendingAskUser(null);
    interactionBusyRef.current = false;
    setInteractionBusy(false);
    setQueuedFollowups([]);
    setPendingSteers([]);
    streamAbortRef.current?.abort();
  }, [activeThreadId]);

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

  const buildStreamHandlers = useCallback((state: {
    threadId?: number;
    onAnyEvent?: () => void;
    onUserReceived?: () => void;
    onFinished?: () => void;
    onRunEnded?: () => void;
    onStreamErr?: (msg: string) => void;
  }) => {
    return {
      onEventSeq: (seq: number): boolean => {
        if (seq > 0 && seq <= lastEventSeqRef.current) {
          return false;
        }
        if (seq > lastEventSeqRef.current) {
          lastEventSeqRef.current = seq;
          state.onAnyEvent?.();
        }
        return true;
      },
      onStart: (data: { thread: AgentThread; userMessage?: AgentMessage }) => {
        state.onAnyEvent?.();
        state.onUserReceived?.();
        setOptimisticUser(null);
        if (data.userMessage) {
          const um = data.userMessage;
          setMessages((prev) => (
            prev.some((m) => m.id === um.id)
              ? prev
              : [...prev, um]
          ));
        }
        setThreads((prev) => {
          const rest = prev.filter((t) => t.id !== data.thread.id);
          return [data.thread, ...rest];
        });
      },
      onThinking: (delta: string) => {
        setLiveThinking((prev) => prev + delta);
      },
      onContent: (delta: string) => {
        setLiveContent((prev) => prev + delta);
      },
      onStep: (step: AgentStreamStep) => {
        setLiveSteps((prev) => {
          const idx = prev.findIndex((s) => s.id === step.id);
          if (idx >= 0) {
            const next = prev.slice();
            next[idx] = { ...next[idx], ...step };
            return next;
          }
          return [...prev, step];
        });
      },
      onTitle: ({ thread }: { thread: AgentThread }) => {
        setThreads((prev) => prev.map((t) => (t.id === thread.id ? thread : t)));
      },
      onUsage: (usage: AgentTokenUsage) => {
        if (usage.breakdown) {
          setLiveBreakdown(usage.breakdown);
        }
      },
      onApprovalRequest: (req: AgentApprovalRequest) => {
        setPendingApproval(req);
      },
      onAskUserRequest: (req: AgentAskUserRequest) => {
        setPendingAskUser(req);
      },
      onInteractionResolved: (data: { interactionId: string; kind: string; status: string }) => {
        setPendingApproval((prev) => (prev?.interactionId === data.interactionId ? null : prev));
        setPendingAskUser((prev) => (prev?.interactionId === data.interactionId ? null : prev));
      },
      onCompacted: (data: {
        thread: AgentThread;
        compactedCount: number;
        summary: string;
        estimatedTokensAfter: number;
        prunedTokensSaved?: number;
        automatic?: boolean;
      }) => {
        setThreads((prev) => prev.map((t) => (t.id === data.thread.id ? data.thread : t)));
        setCtxWarnDismissed(false);
        if (typeof data.prunedTokensSaved === "number" && data.prunedTokensSaved > 0) {
          setLastPrunedTokens((prev) => Math.max(prev, data.prunedTokensSaved!));
        }
        onToastRef.current(
          "info",
          twRef.current(data.automatic ? "ag.autoCompacted" : "ag.compacted", {
            count: data.compactedCount,
            tokens: formatTokenCount(data.estimatedTokensAfter),
          }),
        );
      },
      onContextPruned: (data: { prunedCount: number; tokensSaved: number; totalPrunedSaved: number }) => {
        if (data.totalPrunedSaved > 0) {
          setLastPrunedTokens(data.totalPrunedSaved);
        }
      },
      onGoalUpdated: (data: { thread: AgentThread; goal: AgentGoal | null }) => {
        setThreads((prev) =>
          prev.map((t) => (t.id === data.thread.id ? { ...data.thread, goal: data.goal } : t)),
        );
      },
      onSteerQueued: (item: AgentQueuedItem) => {
        setPendingSteers((prev) => (prev.some((s) => s.id === item.id) ? prev : [...prev, item]));
      },
      onSteerApplied: (data: { id: string; message: string; userMessage?: AgentMessage }) => {
        setPendingSteers((prev) => prev.filter((s) => s.id !== data.id));
        if (data.userMessage) {
          const um = data.userMessage;
          setMessages((prev) => (prev.some((m) => m.id === um.id) ? prev : [...prev, um]));
        }
      },
      onQueueUpdated: (data: { queuedFollowups: AgentQueuedItem[] }) => {
        setQueuedFollowups(data.queuedFollowups ?? []);
      },
      onQueueDequeued: (data: { id: string; message: string; remainingCount: number }) => {
        setQueuedFollowups((prev) => prev.filter((q) => q.id !== data.id));
      },
      onResync: () => {
        const tid = state.threadId ?? activeStreamThreadIdRef.current;
        if (!tid) return;
        const gen = attachGenRef.current;
        void (async () => {
          try {
            const [status, msgRes] = await Promise.all([
              getAgentRunStatus(tid),
              getAgentMessages(tid),
            ]);
            if (activeStreamThreadIdRef.current !== tid || attachGenRef.current !== gen) return;
            setMessages(msgRes.messages);
            setQueuedFollowups(status.queuedFollowups ?? []);
            setPendingSteers(status.pendingSteers ?? []);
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
            if (!status.active) {
              setOptimisticUser(null);
              setLiveThinking("");
              setLiveContent("");
              setLiveSteps([]);
              interactionBusyRef.current = false;
              setInteractionBusy(false);
              setSending(false);
            }
          } catch {
            // ignore transient resync fetch errors
          }
        })();
      },
      onDone: (data: { thread: AgentThread; assistantMessage: AgentMessage }) => {
        state.onFinished?.();
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
        setPendingApproval(null);
        setPendingAskUser(null);
        interactionBusyRef.current = false;
        setInteractionBusy(false);
        setMessages((prev) => (
          prev.some((m) => m.id === data.assistantMessage.id)
            ? prev
            : [...prev, data.assistantMessage]
        ));
        setThreads((prev) => {
          const rest = prev.filter((t) => t.id !== data.thread.id);
          return [data.thread, ...rest];
        });
        void refreshQuotaRef.current(data.thread.id, supportsLiveBalanceRef.current);
      },
      onRunEnd: () => {
        state.onRunEnded?.();
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
        setPendingApproval(null);
        setPendingAskUser(null);
        interactionBusyRef.current = false;
        setInteractionBusy(false);
        setPendingSteers([]);
        setSending(false);
      },
      onError: (msg: string) => {
        state.onStreamErr?.(msg);
        setErrorMsg(msg);
        onToastRef.current("bad", twRef.current("ag.genErr", { err: msg }));
      },
    };
  }, [setMessages, setThreads, setCtxWarnDismissed, setErrorMsg]);

  const reconnectWithBackoff = useCallback(async (
    threadId: number,
    ctl: AbortController,
    state: {
      onUserReceived?: () => void;
      onFinished?: () => void;
      onRunEnded?: () => void;
      onStreamErr?: (msg: string) => void;
      isDone?: () => boolean;
      hasStreamErr?: () => boolean;
    },
  ): Promise<{ reconnected: boolean; lastError: unknown }> => {
    let lastError: unknown = null;
    for (let attempt = 0; attempt < STREAM_RECONNECT_DELAYS_MS.length; attempt++) {
      if (
        ctl.signal.aborted
        || streamAbortRef.current !== ctl
        || activeStreamThreadIdRef.current !== threadId
      ) {
        return { reconnected: false, lastError };
      }
      await sleepWithAbort(STREAM_RECONNECT_DELAYS_MS[attempt]!, ctl.signal);
      if (
        ctl.signal.aborted
        || streamAbortRef.current !== ctl
        || activeStreamThreadIdRef.current !== threadId
      ) {
        return { reconnected: false, lastError };
      }
      try {
        let toasted = false;
        let receivedFreshEvent = false;
        const markReconnected = () => {
          receivedFreshEvent = true;
          if (!toasted && streamAbortRef.current === ctl && activeStreamThreadIdRef.current === threadId) {
            toasted = true;
            onToastRef.current("info", twRef.current("ag.reconnected"));
          }
        };
        await reconnectAgentStream(
          threadId,
          lastEventSeqRef.current,
          buildStreamHandlers({
            threadId,
            onAnyEvent: markReconnected,
            onUserReceived: state.onUserReceived,
            onFinished: state.onFinished,
            onRunEnded: state.onRunEnded,
            onStreamErr: state.onStreamErr,
          }),
          ctl.signal,
        );
        if (streamAbortRef.current === ctl && activeStreamThreadIdRef.current === threadId) {
          if (receivedFreshEvent && !toasted) {
            toasted = true;
            onToastRef.current("info", twRef.current("ag.reconnected"));
          }
          return { reconnected: true, lastError: null };
        }
        return { reconnected: false, lastError: null };
      } catch (e) {
        lastError = e;
        if (
          ctl.signal.aborted
          || streamAbortRef.current !== ctl
          || activeStreamThreadIdRef.current !== threadId
          || state.isDone?.()
          || state.hasStreamErr?.()
        ) {
          return { reconnected: false, lastError };
        }
      }
    }
    return { reconnected: false, lastError };
  }, [buildStreamHandlers]);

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
    setOptimisticUser(null);
    setLiveThinking("");
    setLiveContent("");
    setLiveSteps([]);

    const ctl = new AbortController();
    streamAbortRef.current = ctl;
    activeStreamThreadIdRef.current = threadId;

    let receivedDone = false;
    let streamErrorText = "";

    try {
      await reconnectAgentStream(
        threadId,
        lastEventSeqRef.current,
        buildStreamHandlers({
          threadId,
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );
    } catch (e) {
      if (!ctl.signal.aborted && !receivedDone && !streamErrorText && streamAbortRef.current === ctl) {
        const { reconnected, lastError } = await reconnectWithBackoff(threadId, ctl, {
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
          isDone: () => receivedDone,
          hasStreamErr: () => Boolean(streamErrorText),
        });
        if (reconnected) {
          if (!receivedDone && activeStreamThreadIdRef.current === threadId && attachGenRef.current === gen) {
            try {
              const [latestStatus, msgRes] = await Promise.all([
                getAgentRunStatus(threadId),
                getAgentMessages(threadId),
              ]);
              if (activeStreamThreadIdRef.current === threadId && attachGenRef.current === gen) {
                setMessages(msgRes.messages);
                setQueuedFollowups(latestStatus.queuedFollowups ?? []);
                setPendingSteers(latestStatus.pendingSteers ?? []);
                if (!latestStatus.active) {
                  setOptimisticUser(null);
                  setLiveThinking("");
                  setLiveContent("");
                  setLiveSteps([]);
                  setPendingApproval(null);
                  setPendingAskUser(null);
                  interactionBusyRef.current = false;
                  setInteractionBusy(false);
                  setSending(false);
                }
              }
            } catch {
              // ignore transient sync errors
            }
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
        setPendingApproval(null);
        setPendingAskUser(null);
        interactionBusyRef.current = false;
        setInteractionBusy(false);
        setPendingSteers([]);
        setSending(false);
      }
    }
  }, [buildStreamHandlers, reconnectWithBackoff, setErrorMsg]);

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
        buildStreamHandlers({
          threadId,
          onUserReceived: () => { receivedUserMessage = true; },
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );

      if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl) {
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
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
        const { reconnected, lastError } = await reconnectWithBackoff(threadId, ctl, {
          onUserReceived: () => { receivedUserMessage = true; },
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
          isDone: () => receivedDone,
          hasStreamErr: () => Boolean(streamErrorText),
        });
        if (reconnected) {
          if (!receivedDone && activeStreamThreadIdRef.current === threadId) {
            const gen = attachGenRef.current;
            try {
              const [latestStatus, msgRes] = await Promise.all([
                getAgentRunStatus(threadId),
                getAgentMessages(threadId),
              ]);
              if (activeStreamThreadIdRef.current === threadId && attachGenRef.current === gen) {
                setMessages(msgRes.messages);
                setQueuedFollowups(latestStatus.queuedFollowups ?? []);
                setPendingSteers(latestStatus.pendingSteers ?? []);
                if (latestStatus.active) {
                  keepActiveRun = true;
                  if (latestStatus.pendingInteraction?.kind === "approval") {
                    setPendingApproval(latestStatus.pendingInteraction.payload);
                    setPendingAskUser(null);
                  } else if (latestStatus.pendingInteraction?.kind === "ask_user") {
                    setPendingAskUser(latestStatus.pendingInteraction.payload);
                    setPendingApproval(null);
                  } else {
                    setPendingApproval(null);
                    setPendingAskUser(null);
                  }
                  // Hand off to a fresh live SSE stream so the UI never stays stuck on a dead controller.
                  void attachActiveRun(threadId);
                } else {
                  setOptimisticUser(null);
                  setLiveThinking("");
                  setLiveContent("");
                  setLiveSteps([]);
                  setPendingApproval(null);
                  setPendingAskUser(null);
                  interactionBusyRef.current = false;
                  setInteractionBusy(false);
                  setSending(false);
                }
              }
            } catch {
              // ignore transient sync errors
            }
          }
          if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl && !keepActiveRun) {
            setOptimisticUser(null);
            setLiveThinking("");
            setLiveContent("");
            setLiveSteps([]);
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
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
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
        setPendingApproval(null);
        setPendingAskUser(null);
        interactionBusyRef.current = false;
        setInteractionBusy(false);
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
        buildStreamHandlers({
          threadId,
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );

      if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl) {
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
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
        const { reconnected, lastError } = await reconnectWithBackoff(threadId, ctl, {
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
          isDone: () => receivedDone,
          hasStreamErr: () => Boolean(streamErrorText),
        });
        if (reconnected) {
          let syncedFromServer = false;
          if (!receivedDone && activeStreamThreadIdRef.current === threadId) {
            const gen = attachGenRef.current;
            try {
              const [latestStatus, msgRes] = await Promise.all([
                getAgentRunStatus(threadId),
                getAgentMessages(threadId),
              ]);
              if (activeStreamThreadIdRef.current === threadId && attachGenRef.current === gen) {
                setMessages(msgRes.messages);
                syncedFromServer = true;
                setQueuedFollowups(latestStatus.queuedFollowups ?? []);
                setPendingSteers(latestStatus.pendingSteers ?? []);
                if (latestStatus.active) {
                  keepActiveRun = true;
                  if (latestStatus.pendingInteraction?.kind === "approval") {
                    setPendingApproval(latestStatus.pendingInteraction.payload);
                    setPendingAskUser(null);
                  } else if (latestStatus.pendingInteraction?.kind === "ask_user") {
                    setPendingAskUser(latestStatus.pendingInteraction.payload);
                    setPendingApproval(null);
                  } else {
                    setPendingApproval(null);
                    setPendingAskUser(null);
                  }
                  // Hand off to a fresh live SSE stream so the UI never stays stuck on a dead controller.
                  void attachActiveRun(threadId);
                } else {
                  setOptimisticUser(null);
                  setLiveThinking("");
                  setLiveContent("");
                  setLiveSteps([]);
                  setPendingApproval(null);
                  setPendingAskUser(null);
                  interactionBusyRef.current = false;
                  setInteractionBusy(false);
                  setSending(false);
                }
              }
            } catch {
              // ignore transient sync errors
            }
          }
          if ((!receivedDone || streamErrorText) && streamAbortRef.current === ctl && !keepActiveRun) {
            setOptimisticUser(null);
            setLiveThinking("");
            setLiveContent("");
            setLiveSteps([]);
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
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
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
        setPendingApproval(null);
        setPendingAskUser(null);
        interactionBusyRef.current = false;
        setInteractionBusy(false);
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
