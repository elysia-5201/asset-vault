import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  createAgentStreamHandlers,
  sleepWithAbort,
  syncThreadRunSnapshot,
  type AgentStreamHandlerDeps,
  type WorkbenchT,
} from "../../apps/web/src/components/modding/agentStreamHandlers";
import type { AgentStreamStep } from "../../apps/web/src/api";
import type {
  AgentApprovalRequest,
  AgentAskUserRequest,
  AgentContextBreakdown,
  AgentMessage,
  AgentQueuedItem,
  AgentThread,
} from "../../apps/web/src/types";
import type { OptimisticUserMessage } from "../../apps/web/src/components/modding/agentRenderers";

function createTestHarness() {
  const state = {
    sending: true,
    optimisticUser: { text: "pending", attachments: [] } as OptimisticUserMessage | null,
    liveThinking: "",
    liveContent: "",
    liveSteps: [] as AgentStreamStep[],
    pendingApproval: null as AgentApprovalRequest | null,
    pendingAskUser: null as AgentAskUserRequest | null,
    interactionBusy: false,
    lastPrunedTokens: 0,
    liveBreakdown: null as AgentContextBreakdown | null,
    queuedFollowups: [] as AgentQueuedItem[],
    pendingSteers: [] as AgentQueuedItem[],
    messages: [] as AgentMessage[],
    threads: [] as AgentThread[],
    ctxWarnDismissed: false,
    errorMsg: "",
    toasts: [] as Array<{ kind: "ok" | "bad" | "info"; text: string }>,
    quotaCalls: [] as Array<{ tid: number | null; refreshBalance: boolean }>,
  };

  function makeSetter<K extends keyof typeof state>(key: K) {
    return (value: (typeof state)[K] | ((prev: (typeof state)[K]) => (typeof state)[K])) => {
      state[key] = typeof value === "function"
        ? (value as (prev: (typeof state)[K]) => (typeof state)[K])(state[key])
        : value;
    };
  }

  const fakeTw = ((key: string, vars?: Record<string, string | number>) =>
    vars ? `${key}:${JSON.stringify(vars)}` : key) as unknown as WorkbenchT;

  const deps: AgentStreamHandlerDeps = {
    lastEventSeqRef: { current: 0 },
    activeStreamThreadIdRef: { current: 42 },
    streamAbortRef: { current: null },
    attachGenRef: { current: 1 },
    interactionBusyRef: { current: false },
    twRef: { current: fakeTw },
    onToastRef: { current: (kind, text) => state.toasts.push({ kind, text }) },
    refreshQuotaRef: {
      current: async (tid, refreshBalance) => {
        state.quotaCalls.push({ tid, refreshBalance });
      },
    },
    supportsLiveBalanceRef: { current: true },
    setSending: makeSetter("sending"),
    setOptimisticUser: makeSetter("optimisticUser"),
    setLiveThinking: makeSetter("liveThinking"),
    setLiveContent: makeSetter("liveContent"),
    setLiveSteps: makeSetter("liveSteps"),
    setPendingApproval: makeSetter("pendingApproval"),
    setPendingAskUser: makeSetter("pendingAskUser"),
    setInteractionBusy: makeSetter("interactionBusy"),
    setLastPrunedTokens: makeSetter("lastPrunedTokens"),
    setLiveBreakdown: makeSetter("liveBreakdown"),
    setQueuedFollowups: makeSetter("queuedFollowups"),
    setPendingSteers: makeSetter("pendingSteers"),
    setMessages: makeSetter("messages"),
    setThreads: makeSetter("threads"),
    setCtxWarnDismissed: makeSetter("ctxWarnDismissed"),
    setErrorMsg: makeSetter("errorMsg"),
  };

  return { state, deps };
}

function makeThread(id: number, title = `Thread ${id}`): AgentThread {
  return {
    id,
    projectKey: "d:/projects/manuka",
    projectName: "Manuka",
    title,
    createdAt: "2026-12-30T00:00:00Z",
    updatedAt: "2026-12-30T00:00:00Z",
  };
}

function makeMsg(id: number, role: "user" | "assistant", content: string): AgentMessage {
  return {
    id,
    threadId: 42,
    role,
    content,
    createdAt: "2026-12-30T00:00:00Z",
  };
}

describe("createAgentStreamHandlers", () => {
  test("onEventSeq deduplicates replayed sequence numbers monotonically", () => {
    const { deps } = createTestHarness();
    let anyCount = 0;
    const h = createAgentStreamHandlers(deps, { threadId: 42, onAnyEvent: () => { anyCount += 1; } });

    assert.equal(h.onEventSeq?.(1), true);
    assert.equal(deps.lastEventSeqRef.current, 1);
    assert.equal(anyCount, 1);

    // Duplicate or older seq rejected
    assert.equal(h.onEventSeq?.(1), false);
    assert.equal(h.onEventSeq?.(0), true); // seq === 0 is untagged heartbeat/event
    assert.equal(h.onEventSeq?.(3), true);
    assert.equal(deps.lastEventSeqRef.current, 3);
    assert.equal(h.onEventSeq?.(2), false);
    assert.equal(anyCount, 2);
  });

  test("handles start, streaming deltas, step updates, interactions, done, and runEnd", () => {
    const { state, deps } = createTestHarness();
    state.threads = [makeThread(10), makeThread(42, "Old")];

    let userReceived = false;
    let finished = false;
    let runEnded = false;
    const h = createAgentStreamHandlers(deps, {
      threadId: 42,
      onUserReceived: () => { userReceived = true; },
      onFinished: () => { finished = true; },
      onRunEnded: () => { runEnded = true; },
    });

    const userMsg = makeMsg(100, "user", "Check PhysBones");
    h.onStart?.({ thread: makeThread(42, "Updated"), userMessage: userMsg });
    assert.equal(userReceived, true);
    assert.equal(state.optimisticUser, null);
    assert.equal(state.messages.length, 1);
    assert.equal(state.threads[0]!.id, 42);
    assert.equal(state.threads[0]!.title, "Updated");

    // Duplicate start does not duplicate user message
    h.onStart?.({ thread: makeThread(42, "Updated"), userMessage: userMsg });
    assert.equal(state.messages.length, 1);

    h.onThinking?.("Inspecting ");
    h.onThinking?.("avatar...");
    assert.equal(state.liveThinking, "Inspecting avatar...");

    h.onContent?.("Found ");
    h.onContent?.("2 issues.");
    assert.equal(state.liveContent, "Found 2 issues.");

    h.onStep?.({ id: "s1", kind: "tool", name: "unity_inspect", label: "Inspect", status: "running" });
    h.onStep?.({ id: "s1", kind: "tool", name: "unity_inspect", label: "Inspect", status: "done", summary: "done" });
    assert.equal(state.liveSteps.length, 1);
    assert.equal(state.liveSteps[0]!.status, "done");
    assert.equal(state.liveSteps[0]!.summary, "done");

    const approval: AgentApprovalRequest = {
      interactionId: "int-1",
      toolName: "unity_backup_avatar_in_scene",
      label: "Backup Avatar",
      targetProject: "Manuka",
      argsSummary: "Manuka",
    };
    h.onApprovalRequest?.(approval);
    assert.equal(state.pendingApproval?.interactionId, "int-1");

    // Unrelated resolution does not clear active approval
    h.onInteractionResolved?.({ interactionId: "other", kind: "approval", status: "approved" });
    assert.equal(state.pendingApproval?.interactionId, "int-1");

    h.onInteractionResolved?.({ interactionId: "int-1", kind: "approval", status: "approved" });
    assert.equal(state.pendingApproval, null);

    h.onDone?.({
      thread: makeThread(42, "Updated"),
      assistantMessage: makeMsg(101, "assistant", "All fixed."),
    });
    assert.equal(finished, true);
    assert.equal(state.liveContent, "");
    assert.equal(state.liveThinking, "");
    assert.equal(state.liveSteps.length, 0);
    assert.equal(state.messages.length, 2);
    assert.equal(state.quotaCalls.length, 1);
    assert.deepEqual(state.quotaCalls[0], { tid: 42, refreshBalance: true });

    h.onSteerQueued?.({ id: "st-1", message: "focus on hair", createdAt: "2026-12-30T00:00:00Z" });
    assert.equal(state.pendingSteers.length, 1);
    h.onRunEnd?.({});
    assert.equal(runEnded, true);
    assert.equal(state.sending, false);
    assert.equal(state.pendingSteers.length, 0);
  });

  test("handles error callback and records toast", () => {
    const { state, deps } = createTestHarness();
    let errSeen = "";
    const h = createAgentStreamHandlers(deps, {
      threadId: 42,
      onStreamErr: (m) => { errSeen = m; },
    });
    h.onError?.("LLM timeout");
    assert.equal(errSeen, "LLM timeout");
    assert.equal(state.errorMsg, "LLM timeout");
    assert.equal(state.toasts.length, 1);
    assert.equal(state.toasts[0]!.kind, "bad");
  });
});

describe("syncThreadRunSnapshot", () => {
  test("syncs active run with pending ask_user interaction and clears live state when inactive", async () => {
    const originalFetch = globalThis.fetch;
    try {
      const { state, deps } = createTestHarness();
      const askReq: AgentAskUserRequest = {
        interactionId: "ask-7",
        question: "Target performance rank?",
        options: [{ id: "good", label: "Good" }],
        multiSelect: false,
        allowCustom: true,
      };

      globalThis.fetch = (async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.endsWith("/run")) {
          return new Response(
            JSON.stringify({
              ok: true,
              active: true,
              queuedFollowups: [{ id: "q1", message: "next", createdAt: "2026-12-30T00:00:00Z" }],
              pendingSteers: [],
              pendingInteraction: { kind: "ask_user", payload: askReq },
            }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          );
        }
        return new Response(
          JSON.stringify({
            ok: true,
            thread: makeThread(42),
            messages: [makeMsg(1, "user", "hi")],
          }),
          { status: 200, headers: { "Content-Type": "application/json" } },
        );
      }) as typeof fetch;

      const activeRes = await syncThreadRunSnapshot(deps, 42, 1);
      assert.deepEqual(activeRes, { synced: true, active: true });
      assert.equal(state.messages.length, 1);
      assert.equal(state.queuedFollowups.length, 1);
      assert.equal(state.pendingAskUser?.interactionId, "ask-7");
      assert.equal(state.pendingApproval, null);

      // Now simulate stale generation: result must be discarded
      deps.attachGenRef.current = 2;
      const staleRes = await syncThreadRunSnapshot(deps, 42, 1);
      assert.deepEqual(staleRes, { synced: false, active: false });

      // Now simulate inactive backend run
      globalThis.fetch = (async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.endsWith("/run")) {
          return new Response(
            JSON.stringify({ ok: true, active: false, queuedFollowups: [], pendingSteers: [] }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          );
        }
        return new Response(
          JSON.stringify({
            ok: true,
            thread: makeThread(42),
            messages: [makeMsg(1, "user", "hi"), makeMsg(2, "assistant", "done")],
          }),
          { status: 200, headers: { "Content-Type": "application/json" } },
        );
      }) as typeof fetch;

      const doneRes = await syncThreadRunSnapshot(deps, 42, 2);
      assert.deepEqual(doneRes, { synced: true, active: false });
      assert.equal(state.sending, false);
      assert.equal(state.pendingAskUser, null);
      assert.equal(state.messages.length, 2);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });
});

describe("sleepWithAbort", () => {
  test("resolves immediately when signal is aborted", async () => {
    const ctl = new AbortController();
    ctl.abort();
    const start = Date.now();
    await sleepWithAbort(5_000, ctl.signal);
    assert.ok(Date.now() - start < 200);

    const ctl2 = new AbortController();
    const p = sleepWithAbort(5_000, ctl2.signal);
    setTimeout(() => ctl2.abort(), 15);
    const start2 = Date.now();
    await p;
    assert.ok(Date.now() - start2 < 500);
  });
});
