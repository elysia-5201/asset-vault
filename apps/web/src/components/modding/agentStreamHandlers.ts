import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import {
  getAgentMessages,
  getAgentRunStatus,
  reconnectAgentStream,
  type AgentStreamHandlers,
  type AgentStreamStep,
} from "../../api";
import { formatTokenCount } from "../../ai-providers";
import type {
  AgentApprovalRequest,
  AgentAskUserRequest,
  AgentContextBreakdown,
  AgentGoal,
  AgentMessage,
  AgentQueuedItem,
  AgentThread,
  AgentTokenUsage,
} from "../../types";
import type { useWorkbenchT } from "../../i18n/modules/workbench";
import type { OptimisticUserMessage } from "./agentRenderers";

export type WorkbenchT = ReturnType<typeof useWorkbenchT>;

export const STREAM_RECONNECT_DELAYS_MS = [800, 1600, 3200] as const;

export function sleepWithAbort(ms: number, signal: AbortSignal): Promise<void> {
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

export interface AgentStreamHandlerDeps {
  lastEventSeqRef: MutableRefObject<number>;
  activeStreamThreadIdRef: MutableRefObject<number | null>;
  streamAbortRef: MutableRefObject<AbortController | null>;
  attachGenRef: MutableRefObject<number>;
  interactionBusyRef: MutableRefObject<boolean>;
  twRef: MutableRefObject<WorkbenchT>;
  onToastRef: MutableRefObject<(kind: "ok" | "bad" | "info", text: string) => void>;
  refreshQuotaRef: MutableRefObject<(tid: number | null, refreshBalance: boolean) => Promise<void>>;
  supportsLiveBalanceRef: MutableRefObject<boolean>;
  setSending: Dispatch<SetStateAction<boolean>>;
  setOptimisticUser: Dispatch<SetStateAction<OptimisticUserMessage | null>>;
  setLiveThinking: Dispatch<SetStateAction<string>>;
  setLiveContent: Dispatch<SetStateAction<string>>;
  setLiveSteps: Dispatch<SetStateAction<AgentStreamStep[]>>;
  setPendingApproval: Dispatch<SetStateAction<AgentApprovalRequest | null>>;
  setPendingAskUser: Dispatch<SetStateAction<AgentAskUserRequest | null>>;
  setInteractionBusy: Dispatch<SetStateAction<boolean>>;
  setLastPrunedTokens: Dispatch<SetStateAction<number>>;
  setLiveBreakdown: Dispatch<SetStateAction<AgentContextBreakdown | null>>;
  setQueuedFollowups: Dispatch<SetStateAction<AgentQueuedItem[]>>;
  setPendingSteers: Dispatch<SetStateAction<AgentQueuedItem[]>>;
  setMessages: Dispatch<SetStateAction<AgentMessage[]>>;
  setThreads: Dispatch<SetStateAction<AgentThread[]>>;
  setCtxWarnDismissed: Dispatch<SetStateAction<boolean>>;
  setErrorMsg: Dispatch<SetStateAction<string>>;
}

export interface AgentStreamCallbacks {
  threadId?: number;
  onAnyEvent?: () => void;
  onUserReceived?: () => void;
  onFinished?: () => void;
  onRunEnded?: () => void;
  onStreamErr?: (msg: string) => void;
}

export interface AgentReconnectCallbacks extends AgentStreamCallbacks {
  isDone?: () => boolean;
  hasStreamErr?: () => boolean;
}

export function clearLiveRunDisplay(deps: AgentStreamHandlerDeps): void {
  deps.setOptimisticUser(null);
  deps.setLiveThinking("");
  deps.setLiveContent("");
  deps.setLiveSteps([]);
}

export function clearInteractionState(deps: AgentStreamHandlerDeps): void {
  deps.setPendingApproval(null);
  deps.setPendingAskUser(null);
  deps.interactionBusyRef.current = false;
  deps.setInteractionBusy(false);
}

/**
 * Fetches latest run status & persisted messages for `threadId` after a resync or
 * reconnect, guarding against stale stream/thread switches. Returns whether the
 * snapshot was applied and whether the backend run is still active.
 */
export async function syncThreadRunSnapshot(
  deps: AgentStreamHandlerDeps,
  threadId: number,
  gen: number,
): Promise<{ synced: boolean; active: boolean }> {
  try {
    const [latestStatus, msgRes] = await Promise.all([
      getAgentRunStatus(threadId),
      getAgentMessages(threadId),
    ]);
    if (
      deps.activeStreamThreadIdRef.current !== threadId
      || deps.attachGenRef.current !== gen
    ) {
      return { synced: false, active: false };
    }
    deps.setMessages(msgRes.messages);
    deps.setQueuedFollowups(latestStatus.queuedFollowups ?? []);
    deps.setPendingSteers(latestStatus.pendingSteers ?? []);
    if (latestStatus.active) {
      if (latestStatus.pendingInteraction?.kind === "approval") {
        deps.setPendingApproval(latestStatus.pendingInteraction.payload);
        deps.setPendingAskUser(null);
      } else if (latestStatus.pendingInteraction?.kind === "ask_user") {
        deps.setPendingAskUser(latestStatus.pendingInteraction.payload);
        deps.setPendingApproval(null);
      } else {
        deps.setPendingApproval(null);
        deps.setPendingAskUser(null);
      }
      return { synced: true, active: true };
    }
    clearLiveRunDisplay(deps);
    clearInteractionState(deps);
    deps.setSending(false);
    return { synced: true, active: false };
  } catch {
    return { synced: false, active: false };
  }
}

export function createAgentStreamHandlers(
  deps: AgentStreamHandlerDeps,
  state: AgentStreamCallbacks,
): AgentStreamHandlers {
  return {
    onEventSeq: (seq: number): boolean => {
      if (seq > 0 && seq <= deps.lastEventSeqRef.current) {
        return false;
      }
      if (seq > deps.lastEventSeqRef.current) {
        deps.lastEventSeqRef.current = seq;
        state.onAnyEvent?.();
      }
      return true;
    },
    onStart: (data: { thread: AgentThread; userMessage?: AgentMessage }) => {
      state.onAnyEvent?.();
      state.onUserReceived?.();
      deps.setOptimisticUser(null);
      if (data.userMessage) {
        const um = data.userMessage;
        deps.setMessages((prev) => (
          prev.some((m) => m.id === um.id) ? prev : [...prev, um]
        ));
      }
      deps.setThreads((prev) => {
        const rest = prev.filter((t) => t.id !== data.thread.id);
        return [data.thread, ...rest];
      });
    },
    onThinking: (delta: string) => {
      deps.setLiveThinking((prev) => prev + delta);
    },
    onContent: (delta: string) => {
      deps.setLiveContent((prev) => prev + delta);
    },
    onStep: (step: AgentStreamStep) => {
      deps.setLiveSteps((prev) => {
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
      deps.setThreads((prev) => prev.map((t) => (t.id === thread.id ? thread : t)));
    },
    onUsage: (usage: AgentTokenUsage) => {
      if (usage.breakdown) {
        deps.setLiveBreakdown(usage.breakdown);
      }
    },
    onApprovalRequest: (req: AgentApprovalRequest) => {
      deps.setPendingApproval(req);
    },
    onAskUserRequest: (req: AgentAskUserRequest) => {
      deps.setPendingAskUser(req);
    },
    onInteractionResolved: (data: { interactionId: string; kind: string; status: string }) => {
      deps.setPendingApproval((prev) => (prev?.interactionId === data.interactionId ? null : prev));
      deps.setPendingAskUser((prev) => (prev?.interactionId === data.interactionId ? null : prev));
    },
    onCompacted: (data: {
      thread: AgentThread;
      compactedCount: number;
      summary: string;
      estimatedTokensAfter: number;
      prunedTokensSaved?: number;
      automatic?: boolean;
    }) => {
      deps.setThreads((prev) => prev.map((t) => (t.id === data.thread.id ? data.thread : t)));
      deps.setCtxWarnDismissed(false);
      if (typeof data.prunedTokensSaved === "number" && data.prunedTokensSaved > 0) {
        deps.setLastPrunedTokens((prev) => Math.max(prev, data.prunedTokensSaved!));
      }
      deps.onToastRef.current(
        "info",
        deps.twRef.current(data.automatic ? "ag.autoCompacted" : "ag.compacted", {
          count: data.compactedCount,
          tokens: formatTokenCount(data.estimatedTokensAfter),
        }),
      );
    },
    onContextPruned: (data: { prunedCount: number; tokensSaved: number; totalPrunedSaved: number }) => {
      if (data.totalPrunedSaved > 0) {
        deps.setLastPrunedTokens(data.totalPrunedSaved);
      }
    },
    onGoalUpdated: (data: { thread: AgentThread; goal: AgentGoal | null }) => {
      deps.setThreads((prev) =>
        prev.map((t) => (t.id === data.thread.id ? { ...data.thread, goal: data.goal } : t)),
      );
    },
    onSteerQueued: (item: AgentQueuedItem) => {
      deps.setPendingSteers((prev) => (prev.some((s) => s.id === item.id) ? prev : [...prev, item]));
    },
    onSteerApplied: (data: { id: string; message: string; userMessage?: AgentMessage }) => {
      deps.setPendingSteers((prev) => prev.filter((s) => s.id !== data.id));
      if (data.userMessage) {
        const um = data.userMessage;
        deps.setMessages((prev) => (prev.some((m) => m.id === um.id) ? prev : [...prev, um]));
      }
    },
    onQueueUpdated: (data: { queuedFollowups: AgentQueuedItem[] }) => {
      deps.setQueuedFollowups(data.queuedFollowups ?? []);
    },
    onQueueDequeued: (data: { id: string; message: string; remainingCount: number }) => {
      deps.setQueuedFollowups((prev) => prev.filter((q) => q.id !== data.id));
    },
    onResync: () => {
      const tid = state.threadId ?? deps.activeStreamThreadIdRef.current;
      if (!tid) return;
      const gen = deps.attachGenRef.current;
      void syncThreadRunSnapshot(deps, tid, gen);
    },
    onDone: (data: { thread: AgentThread; assistantMessage: AgentMessage }) => {
      state.onFinished?.();
      clearLiveRunDisplay(deps);
      clearInteractionState(deps);
      deps.setMessages((prev) => (
        prev.some((m) => m.id === data.assistantMessage.id)
          ? prev
          : [...prev, data.assistantMessage]
      ));
      deps.setThreads((prev) => {
        const rest = prev.filter((t) => t.id !== data.thread.id);
        return [data.thread, ...rest];
      });
      void deps.refreshQuotaRef.current(data.thread.id, deps.supportsLiveBalanceRef.current);
    },
    onRunEnd: () => {
      state.onRunEnded?.();
      clearLiveRunDisplay(deps);
      clearInteractionState(deps);
      deps.setPendingSteers([]);
      deps.setSending(false);
    },
    onError: (msg: string) => {
      state.onStreamErr?.(msg);
      deps.setErrorMsg(msg);
      deps.onToastRef.current("bad", deps.twRef.current("ag.genErr", { err: msg }));
    },
  };
}

export async function reconnectAgentStreamWithBackoff(
  deps: AgentStreamHandlerDeps,
  threadId: number,
  ctl: AbortController,
  state: AgentReconnectCallbacks,
): Promise<{ reconnected: boolean; lastError: unknown }> {
  let lastError: unknown = null;
  for (let attempt = 0; attempt < STREAM_RECONNECT_DELAYS_MS.length; attempt++) {
    if (
      ctl.signal.aborted
      || deps.streamAbortRef.current !== ctl
      || deps.activeStreamThreadIdRef.current !== threadId
    ) {
      return { reconnected: false, lastError };
    }
    await sleepWithAbort(STREAM_RECONNECT_DELAYS_MS[attempt]!, ctl.signal);
    if (
      ctl.signal.aborted
      || deps.streamAbortRef.current !== ctl
      || deps.activeStreamThreadIdRef.current !== threadId
    ) {
      return { reconnected: false, lastError };
    }
    try {
      let toasted = false;
      let receivedFreshEvent = false;
      const markReconnected = () => {
        receivedFreshEvent = true;
        if (
          !toasted
          && deps.streamAbortRef.current === ctl
          && deps.activeStreamThreadIdRef.current === threadId
        ) {
          toasted = true;
          deps.onToastRef.current("info", deps.twRef.current("ag.reconnected"));
        }
      };
      await reconnectAgentStream(
        threadId,
        deps.lastEventSeqRef.current,
        createAgentStreamHandlers(deps, {
          threadId,
          onAnyEvent: markReconnected,
          onUserReceived: state.onUserReceived,
          onFinished: state.onFinished,
          onRunEnded: state.onRunEnded,
          onStreamErr: state.onStreamErr,
        }),
        ctl.signal,
      );
      if (
        deps.streamAbortRef.current === ctl
        && deps.activeStreamThreadIdRef.current === threadId
      ) {
        if (receivedFreshEvent && !toasted) {
          toasted = true;
          deps.onToastRef.current("info", deps.twRef.current("ag.reconnected"));
        }
        return { reconnected: true, lastError: null };
      }
      return { reconnected: false, lastError: null };
    } catch (e) {
      lastError = e;
      if (
        ctl.signal.aborted
        || deps.streamAbortRef.current !== ctl
        || deps.activeStreamThreadIdRef.current !== threadId
        || state.isDone?.()
        || state.hasStreamErr?.()
      ) {
        return { reconnected: false, lastError };
      }
    }
  }
  return { reconnected: false, lastError };
}
