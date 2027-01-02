import { tHelper } from "../i18n/modules/helpers";
import type {
  AgentApprovalRequest,
  AgentAskUserRequest,
  AgentAttachment,
  AgentGoal,
  AgentMessage,
  AgentQueuedItem,
  AgentQuotaResponse,
  AgentRunStatus,
  AgentSkill,
  AgentThread,
  AgentTokenUsage,
  UnityWritePolicy,
} from "../types";
import { API_BASE, ApiError, queryString, readHttpError, rec, request } from "./http";

// ---------------- 改模模式 AI Agent 接口 ----------------

export interface AgentThreadsResponse {
  projectKey: string;
  projectName: string;
  threads: AgentThread[];
  configReady: boolean;
  provider?: string;
  model: string;
  allowUnityWrite: boolean;
  unityWritePolicy?: UnityWritePolicy;
}

export interface AgentTestConnectionResponse {
  ok: boolean;
  provider: string;
  model: string;
  endpoint: string;
  latencyMs: number;
  reply: string;
}

export function testAgentConnection(opts: {
  provider?: string;
  apiBase?: string;
  apiKey?: string;
  model?: string;
}): Promise<AgentTestConnectionResponse> {
  return request<AgentTestConnectionResponse>("POST", "/agent/test-connection", opts, { timeoutMs: 30000 });
}

export function listAgentThreads(projectPath?: string, projectName?: string): Promise<AgentThreadsResponse> {
  return request<AgentThreadsResponse>(
    "GET",
    "/agent/threads" + queryString({ projectPath: projectPath || undefined, projectName: projectName || undefined }),
  );
}

export function createAgentThread(body: { projectPath?: string; projectName?: string; title?: string }): Promise<{ thread: AgentThread }> {
  return request("POST", "/agent/threads", body);
}

export function renameAgentThread(id: number, title: string): Promise<{ thread: AgentThread }> {
  return request("PATCH", "/agent/threads/" + id, { title });
}

export function deleteAgentThread(id: number): Promise<{ ok: boolean }> {
  return request("DELETE", "/agent/threads/" + id);
}

export function getAgentMessages(threadId: number): Promise<{ thread: AgentThread; messages: AgentMessage[] }> {
  return request("GET", "/agent/threads/" + threadId + "/messages");
}

export function listAgentSkills(): Promise<{ skills: AgentSkill[] }> {
  return request("GET", "/agent/skills");
}

export function saveAgentSkill(body: {
  id: string;
  name: string;
  category?: string;
  summary?: string;
  triggers?: string[];
  content: string;
}): Promise<{ skill: AgentSkill }> {
  return request("POST", "/agent/skills", body);
}

export function deleteAgentSkill(id: string): Promise<{ ok: boolean }> {
  return request("DELETE", "/agent/skills/" + encodeURIComponent(id));
}

export function getAgentQuota(opts?: { threadId?: number | null; refreshBalance?: boolean }): Promise<AgentQuotaResponse> {
  return request(
    "GET",
    "/agent/quota" + queryString({
      threadId: opts?.threadId ?? undefined,
      refreshBalance: opts?.refreshBalance ? 1 : undefined,
    }),
  );
}

export function compactAgentThread(
  threadId: number,
  opts?: { compactAll?: boolean },
): Promise<{ ok: boolean; thread: AgentThread; compactedCount: number; summary: string; estimatedTokensAfter: number }> {
  return request("POST", "/agent/threads/" + threadId + "/compact", opts ?? {}, { timeoutMs: 90000 });
}

export type AgentInteractionResponseBody =
  | { kind: "approval"; decision: "approve_once" | "approve_session" | "reject"; reason?: string }
  | { kind: "ask_user"; selectedIds: string[]; customText?: string };

export function respondAgentInteraction(
  threadId: number,
  interactionId: string,
  body: AgentInteractionResponseBody,
): Promise<{ ok: boolean }> {
  return request("POST", `/agent/threads/${threadId}/interaction/${encodeURIComponent(interactionId)}`, body);
}

export function cancelAgentRun(threadId: number): Promise<{ ok: boolean; cancelled: boolean }> {
  return request("POST", `/agent/threads/${threadId}/cancel`, {});
}

export function updateAgentGoal(
  threadId: number,
  goal: Partial<AgentGoal> & { objective: string },
  expectedRevision?: number,
): Promise<{ ok: boolean; thread: AgentThread; goal: AgentGoal; goalRevision?: number }> {
  const payload = expectedRevision !== undefined ? { ...goal, expectedRevision } : goal;
  return request("PUT", `/agent/threads/${threadId}/goal`, payload);
}

export function clearAgentGoal(
  threadId: number,
  expectedRevision?: number,
): Promise<{ ok: boolean; thread: AgentThread; goalRevision?: number }> {
  const qs = expectedRevision !== undefined ? queryString({ expectedRevision }) : "";
  return request("DELETE", `/agent/threads/${threadId}/goal${qs}`);
}

export function getAgentRunStatus(threadId: number): Promise<AgentRunStatus> {
  return request("GET", `/agent/threads/${threadId}/run`);
}

export function steerAgentRun(
  threadId: number,
  body: { message: string; attachments?: AgentAttachment[] },
): Promise<{ ok: boolean; steer: AgentQueuedItem }> {
  return request("POST", `/agent/threads/${threadId}/steer`, body);
}

export function queueAgentFollowup(
  threadId: number,
  body: { message: string; attachments?: AgentAttachment[] },
): Promise<{ ok: boolean; item: AgentQueuedItem; queuedFollowups: AgentQueuedItem[] }> {
  return request("POST", `/agent/threads/${threadId}/queue`, body);
}

export function removeAgentQueuedFollowup(
  threadId: number,
  qid: string,
): Promise<{ ok: boolean; removed: boolean; queuedFollowups: AgentQueuedItem[] }> {
  return request("DELETE", `/agent/threads/${threadId}/queue/${encodeURIComponent(qid)}`);
}

export function recordAgentRollbackNote(
  threadId: number,
  body: {
    action: "rollback" | "redo";
    snapshotId: string;
    snapshotName?: string;
    backupSnapshotId?: string;
    backupSnapshotName?: string;
    locale?: string;
  },
): Promise<{ ok: boolean; message: AgentMessage; thread?: AgentThread }> {
  return request("POST", `/agent/threads/${threadId}/rollback-note`, body);
}

export function optimizeAgentPrompt(
  body: {
    draft: string;
    locale?: string;
    context?: {
      selectedItemId?: number | null;
      avatarName?: string | null;
      projectPath?: string | null;
      projectName?: string | null;
      attachedItemIds?: number[];
    };
  },
  signal?: AbortSignal,
): Promise<{ ok: boolean; optimizedPrompt: string; usage?: AgentTokenUsage }> {
  return request("POST", "/agent/optimize-prompt", body, { timeoutMs: 35000, signal });
}

export interface AgentStreamStep {
  id: string;
  kind: "llm" | "tool" | "status";
  name?: string;
  label: string;
  status: "running" | "done" | "error";
  summary?: string;
  args?: unknown;
  durationMs?: number;
  preview?: string;
  screenshotUrl?: string;
}

export interface AgentStreamHandlers {
  onEventSeq?: (seq: number) => boolean | void;
  onStart?: (data: { thread: AgentThread; userMessage: AgentMessage }) => void;
  onTitle?: (data: { thread: AgentThread }) => void;
  onThinking?: (delta: string) => void;
  onContent?: (delta: string) => void;
  onStep?: (step: AgentStreamStep) => void;
  onUsage?: (usage: AgentTokenUsage) => void;
  onApprovalRequest?: (req: AgentApprovalRequest) => void;
  onAskUserRequest?: (req: AgentAskUserRequest) => void;
  onInteractionResolved?: (data: { interactionId: string; kind: string; status: string }) => void;
  onCompacted?: (data: {
    thread: AgentThread;
    compactedCount: number;
    summary: string;
    estimatedTokensAfter: number;
    prunedTokensSaved?: number;
    automatic?: boolean;
  }) => void;
  onContextPruned?: (data: { prunedCount: number; tokensSaved: number; totalPrunedSaved: number }) => void;
  onGoalUpdated?: (data: { thread: AgentThread; goal: AgentGoal | null }) => void;
  onSteerQueued?: (item: AgentQueuedItem) => void;
  onSteerApplied?: (data: { id: string; message: string; userMessage?: AgentMessage }) => void;
  onQueueUpdated?: (data: { queuedFollowups: AgentQueuedItem[] }) => void;
  onQueueDequeued?: (data: { id: string; message: string; remainingCount: number }) => void;
  onRunEnd?: (data: { runId?: string; reason?: string }) => void;
  onResync?: (skipped: number) => void;
  onDone?: (data: { thread: AgentThread; assistantMessage: AgentMessage }) => void;
  onError?: (message: string) => void;
}

function dispatchSseFrame(frame: string, handlers: AgentStreamHandlers): void {
  const lines = frame.split("\n");
  let eventName = "message";
  let frameSeq: number | null = null;
  const dataLines: string[] = [];
  for (const rawLine of lines) {
    if (!rawLine || rawLine.startsWith(":")) continue;
    if (rawLine.startsWith("id:")) {
      const parsed = Number(rawLine.slice(3).trim());
      if (Number.isFinite(parsed)) frameSeq = parsed;
    } else if (rawLine.startsWith("event:")) {
      eventName = rawLine.slice(6).trim();
    } else if (rawLine.startsWith("data:")) {
      dataLines.push(rawLine.slice(5).trimStart());
    }
  }
  if (!dataLines.length) return;
  const rawData = dataLines.join("\n");
  let payload: unknown;
  try {
    payload = JSON.parse(rawData);
  } catch {
    return;
  }
  const isControlEvent =
    eventName === "done"
    || eventName === "run_end"
    || eventName === "error"
    || eventName === "resync";
  if (frameSeq !== null && frameSeq > 0) {
    const accept = handlers.onEventSeq?.(frameSeq);
    if (accept === false && !isControlEvent) {
      return;
    }
  }
  const obj = rec(payload);
  switch (eventName) {
    case "start":
      if (obj.thread && obj.userMessage) {
        handlers.onStart?.({
          thread: obj.thread as AgentThread,
          userMessage: obj.userMessage as AgentMessage,
        });
      }
      break;
    case "title":
      if (obj.thread) {
        handlers.onTitle?.({
          thread: obj.thread as AgentThread,
        });
      }
      break;
    case "thinking":
      if (typeof obj.delta === "string") handlers.onThinking?.(obj.delta);
      break;
    case "content":
      if (typeof obj.delta === "string") handlers.onContent?.(obj.delta);
      break;
    case "step":
      if (typeof obj.id === "string" && typeof obj.label === "string") {
        handlers.onStep?.(obj as unknown as AgentStreamStep);
      }
      break;
    case "usage":
      handlers.onUsage?.(obj as unknown as AgentTokenUsage);
      break;
    case "approval_request":
      if (typeof obj.interactionId === "string" && typeof obj.toolName === "string") {
        handlers.onApprovalRequest?.(obj as unknown as AgentApprovalRequest);
      }
      break;
    case "ask_user_request":
      if (typeof obj.interactionId === "string" && typeof obj.question === "string") {
        handlers.onAskUserRequest?.({
          interactionId: obj.interactionId,
          question: obj.question,
          options: Array.isArray(obj.options) ? (obj.options as AgentAskUserRequest["options"]) : [],
          allowCustom: typeof obj.allowCustom === "boolean" ? obj.allowCustom : undefined,
          multiSelect: typeof obj.multiSelect === "boolean" ? obj.multiSelect : undefined,
        });
      }
      break;
    case "interaction_resolved":
      if (typeof obj.interactionId === "string") {
        handlers.onInteractionResolved?.({
          interactionId: obj.interactionId,
          kind: typeof obj.kind === "string" ? obj.kind : "",
          status: typeof obj.status === "string" ? obj.status : "",
        });
      }
      break;
    case "compacted":
      if (obj.thread) {
        handlers.onCompacted?.({
          thread: obj.thread as AgentThread,
          compactedCount: typeof obj.compactedCount === "number" ? obj.compactedCount : 0,
          summary: typeof obj.summary === "string" ? obj.summary : "",
          estimatedTokensAfter: typeof obj.estimatedTokensAfter === "number" ? obj.estimatedTokensAfter : 0,
          prunedTokensSaved: typeof obj.prunedTokensSaved === "number" ? obj.prunedTokensSaved : undefined,
          automatic: typeof obj.automatic === "boolean" ? obj.automatic : undefined,
        });
      }
      break;
    case "context_pruned":
      handlers.onContextPruned?.({
        prunedCount: typeof obj.prunedCount === "number" ? obj.prunedCount : 0,
        tokensSaved: typeof obj.tokensSaved === "number" ? obj.tokensSaved : 0,
        totalPrunedSaved: typeof obj.totalPrunedSaved === "number" ? obj.totalPrunedSaved : 0,
      });
      break;
    case "goal_updated":
      if (obj.thread) {
        handlers.onGoalUpdated?.({
          thread: obj.thread as AgentThread,
          goal: (obj.goal ?? null) as AgentGoal | null,
        });
      }
      break;
    case "steer_queued":
      if (typeof obj.id === "string" && typeof obj.message === "string") {
        handlers.onSteerQueued?.({
          id: obj.id,
          message: obj.message,
          createdAt: typeof obj.createdAt === "string" ? obj.createdAt : "",
        });
      }
      break;
    case "steer_applied":
      if (typeof obj.id === "string") {
        handlers.onSteerApplied?.({
          id: obj.id,
          message: typeof obj.message === "string" ? obj.message : "",
          userMessage: obj.userMessage ? (obj.userMessage as AgentMessage) : undefined,
        });
      }
      break;
    case "queue_updated":
      handlers.onQueueUpdated?.({
        queuedFollowups: Array.isArray(obj.queuedFollowups) ? (obj.queuedFollowups as AgentQueuedItem[]) : [],
      });
      break;
    case "queue_dequeued":
      if (typeof obj.id === "string") {
        handlers.onQueueDequeued?.({
          id: obj.id,
          message: typeof obj.message === "string" ? obj.message : "",
          remainingCount: typeof obj.remainingCount === "number" ? obj.remainingCount : 0,
        });
      }
      break;
    case "run_end":
      handlers.onRunEnd?.({
        runId: typeof obj.runId === "string" ? obj.runId : undefined,
        reason: typeof obj.reason === "string" ? obj.reason : undefined,
      });
      break;
    case "resync":
      handlers.onResync?.(typeof obj.skipped === "number" ? obj.skipped : 0);
      break;
    case "done":
      if (obj.thread && obj.assistantMessage) {
        handlers.onDone?.({
          thread: obj.thread as AgentThread,
          assistantMessage: obj.assistantMessage as AgentMessage,
        });
      }
      break;
    case "error":
      handlers.onError?.(typeof obj.message === "string" ? obj.message : tHelper("api.streamError"));
      break;
    default:
      break;
  }
}

async function consumeSseResponse(res: Response, handlers: AgentStreamHandlers): Promise<void> {
  if (!res.body) {
    throw new ApiError("UPSTREAM_ERROR", tHelper("api.noReadableStream"), 502);
  }

  const reader = res.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      buffer = buffer.replace(/\r\n/g, "\n");
      let sepIdx = buffer.indexOf("\n\n");
      while (sepIdx >= 0) {
        const frame = buffer.slice(0, sepIdx);
        buffer = buffer.slice(sepIdx + 2);
        if (frame.trim()) dispatchSseFrame(frame, handlers);
        sepIdx = buffer.indexOf("\n\n");
      }
    }
    buffer += decoder.decode();
    buffer = buffer.replace(/\r\n/g, "\n");
    if (buffer.trim()) {
      for (const frame of buffer.split("\n\n")) {
        if (frame.trim()) dispatchSseFrame(frame, handlers);
      }
    }
  } finally {
    try { reader.releaseLock(); } catch { /* ignore */ }
  }
}

export async function streamAgentChat(
  threadId: number,
  body: {
    message?: string;
    regenerate?: boolean;
    locale?: string;
    context?: { selectedItemId?: number | null; avatarName?: string | null; projectPath?: string | null };
    skillIds?: string[];
    attachments?: AgentAttachment[];
    contextWindow?: number;
  },
  handlers: AgentStreamHandlers,
  signal?: AbortSignal,
): Promise<void> {
  const path = "/agent/threads/" + threadId + "/chat/stream";
  const res = await fetch(API_BASE + path, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      accept: "text/event-stream",
    },
    body: JSON.stringify(body),
    signal,
  });
  if (!res.ok) {
    throw await readHttpError(res, "POST " + path + " → HTTP " + res.status);
  }
  await consumeSseResponse(res, handlers);
}

export async function reconnectAgentStream(
  threadId: number,
  afterSeq: number,
  handlers: AgentStreamHandlers,
  signal?: AbortSignal,
): Promise<void> {
  const path = `/agent/threads/${threadId}/stream?after=${Math.max(0, Math.floor(afterSeq))}`;
  const res = await fetch(API_BASE + path, {
    method: "GET",
    headers: {
      accept: "text/event-stream",
    },
    signal,
  });
  if (!res.ok) {
    throw await readHttpError(res, "GET " + path + " → HTTP " + res.status);
  }
  await consumeSseResponse(res, handlers);
}

export function sendAgentChat(
  threadId: number,
  body: {
    message: string;
    context?: { selectedItemId?: number | null; avatarName?: string | null; projectPath?: string | null };
  },
): Promise<{ ok: boolean; thread: AgentThread; userMessage: AgentMessage; assistantMessage: AgentMessage }> {
  return request("POST", "/agent/threads/" + threadId + "/chat", body, { timeoutMs: 120000 });
}
