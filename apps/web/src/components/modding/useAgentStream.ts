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
  respondAgentInteraction,
  streamAgentChat,
  type AgentStreamStep,
} from "../../api";
import { formatTokenCount } from "../../ai-providers";
import type {
  AgentApprovalRequest,
  AgentAskUserRequest,
  AgentAttachment,
  AgentMessage,
  AgentThread,
} from "../../types";
import { useI18n } from "../../i18n";
import { useWorkbenchT } from "../../i18n/modules/workbench";
import type { OptimisticUserMessage } from "./agentRenderers";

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

  // Smart sticky auto-scroll state
  const messagesBoxRef = useRef<HTMLDivElement | null>(null);
  const stickyBottomRef = useRef(true);
  const [showScrollDown, setShowScrollDown] = useState(false);
  const streamAbortRef = useRef<AbortController | null>(null);
  const activeStreamThreadIdRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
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
    streamAbortRef.current?.abort();
    streamAbortRef.current = null;
    activeStreamThreadIdRef.current = null;
    setSending(false);
    setOptimisticUser(null);
    setLiveThinking("");
    setLiveContent("");
    setLiveSteps([]);
    setPendingApproval(null);
    setPendingAskUser(null);
    setInteractionBusy(false);
    setLastPrunedTokens(0);
  }, []);

  const stopStreaming = useCallback(() => {
    const tid = activeStreamThreadIdRef.current ?? activeThreadId;
    if (tid) {
      void cancelAgentRun(tid).catch(() => { /* ignore */ });
    }
    setPendingApproval(null);
    setPendingAskUser(null);
    setInteractionBusy(false);
    streamAbortRef.current?.abort();
  }, [activeThreadId]);

  const submitApproval = useCallback(
    async (decision: "approve_once" | "approve_session" | "reject", reason?: string) => {
      const req = pendingApproval;
      const tid = activeStreamThreadIdRef.current ?? activeThreadId;
      if (!req || !tid || interactionBusy) return;
      setInteractionBusy(true);
      try {
        await respondAgentInteraction(tid, req.interactionId, {
          kind: "approval",
          decision,
          reason,
        });
        setPendingApproval((prev) => (prev?.interactionId === req.interactionId ? null : prev));
      } catch (e) {
        onToast("bad", tw("ag.interactionErr", { err: describeError(e) }));
      } finally {
        setInteractionBusy(false);
      }
    },
    [pendingApproval, activeThreadId, interactionBusy, onToast, tw],
  );

  const submitAskUser = useCallback(
    async (selectedIds: string[], customText?: string) => {
      const req = pendingAskUser;
      const tid = activeStreamThreadIdRef.current ?? activeThreadId;
      if (!req || !tid || interactionBusy) return;
      setInteractionBusy(true);
      try {
        await respondAgentInteraction(tid, req.interactionId, {
          kind: "ask_user",
          selectedIds,
          customText,
        });
        setPendingAskUser((prev) => (prev?.interactionId === req.interactionId ? null : prev));
      } catch (e) {
        onToast("bad", tw("ag.interactionErr", { err: describeError(e) }));
      } finally {
        setInteractionBusy(false);
      }
    },
    [pendingAskUser, activeThreadId, interactionBusy, onToast, tw],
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

  const buildStreamHandlers = (state: {
    onUserReceived?: () => void;
    onFinished?: () => void;
    onStreamErr?: (msg: string) => void;
  }) => ({
    onStart: (data: { thread: AgentThread; userMessage?: AgentMessage }) => {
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
      onToast(
        "info",
        tw(data.automatic ? "ag.autoCompacted" : "ag.compacted", {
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
    onDone: (data: { thread: AgentThread; assistantMessage: AgentMessage }) => {
      state.onFinished?.();
      setOptimisticUser(null);
      setLiveThinking("");
      setLiveContent("");
      setLiveSteps([]);
      setPendingApproval(null);
      setPendingAskUser(null);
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
      void refreshQuota(data.thread.id, supportsLiveBalance);
    },
    onError: (msg: string) => {
      state.onStreamErr?.(msg);
      setErrorMsg(msg);
      onToast("bad", tw("ag.genErr", { err: msg }));
    },
  });

  const sendMessage = async (rawText: string, overrideAttachments?: AgentAttachment[]) => {
    const text = rawText.trim();
    const atts = overrideAttachments ?? pendingAttachments;
    if ((!text && atts.length === 0) || sending) return;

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

    try {
      let threadId = activeThreadId;
      if (!threadId) {
        const created = await createAgentThread({
          projectPath: projectPath || undefined,
          projectName: projectName || undefined,
        });
        threadId = created.thread.id;
        setThreads((prev) => [created.thread, ...prev.filter((t) => t.id !== created.thread.id)]);
        setActiveThreadId(threadId);
      }

      activeStreamThreadIdRef.current = threadId;

      await streamAgentChat(
        threadId,
        {
          message: text,
          skillIds: pinnedSkillIds,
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
          onUserReceived: () => { receivedUserMessage = true; },
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );

      if (!receivedDone || streamErrorText) {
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
      if (ctl.signal.aborted) {
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
        if (!receivedUserMessage && streamAbortRef.current === ctl) {
          setInput(text);
          if (!overrideAttachments && atts.length) setPendingAttachments(atts);
        }
        if (streamAbortRef.current === ctl) {
          onToast("info", tw("ag.stopped"));
        }
      } else {
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
        if (!receivedUserMessage) {
          setInput(text);
          if (!overrideAttachments && atts.length) setPendingAttachments(atts);
        }
        const msg = describeError(e);
        setErrorMsg(msg);
        onToast("bad", tw("ag.sendErr", { err: msg }));
      }
    } finally {
      if (streamAbortRef.current === ctl) {
        streamAbortRef.current = null;
      }
      activeStreamThreadIdRef.current = null;
      setPendingApproval(null);
      setPendingAskUser(null);
      setInteractionBusy(false);
      setSending(false);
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

    try {
      activeStreamThreadIdRef.current = activeThreadId;
      await streamAgentChat(
        activeThreadId,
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
          onFinished: () => { receivedDone = true; },
          onStreamErr: (msg) => { streamErrorText = msg; },
        }),
        ctl.signal,
      );

      if (!receivedDone || streamErrorText) {
        setOptimisticUser(null);
        setLiveThinking("");
        setLiveContent("");
        setLiveSteps([]);
        setMessages(prevMessages);
      }
    } catch (e) {
      setOptimisticUser(null);
      setLiveThinking("");
      setLiveContent("");
      setLiveSteps([]);
      if (!receivedDone) {
        setMessages(prevMessages);
      }
      if (ctl.signal.aborted) {
        if (streamAbortRef.current === ctl) {
          onToast("info", tw("ag.stopped"));
        }
      } else {
        const msg = describeError(e);
        setErrorMsg(msg);
        onToast("bad", tw("ag.sendErr", { err: msg }));
      }
    } finally {
      if (streamAbortRef.current === ctl) {
        streamAbortRef.current = null;
      }
      activeStreamThreadIdRef.current = null;
      setPendingApproval(null);
      setPendingAskUser(null);
      setInteractionBusy(false);
      setSending(false);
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
    messagesBoxRef,
    showScrollDown,
    lastAssistantMsgId,
    jumpToBottom,
    handleMessagesScroll,
    handleMessagesWheel,
    abortAndResetStream,
    stopStreaming,
    handleCompactThread,
    sendMessage,
    regenerateLastReply,
    submitApproval,
    submitAskUser,
  };
}
