import { tHelper } from "../i18n/modules/helpers";
import type { AgentAttachment, AgentMessage, AgentQuotaResponse, AgentSkill, AgentThread, AgentTokenUsage } from "../types";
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

export interface AgentStreamStep {
  id: string;
  kind: "llm" | "tool";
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
  onStart?: (data: { thread: AgentThread; userMessage: AgentMessage }) => void;
  onTitle?: (data: { thread: AgentThread }) => void;
  onThinking?: (delta: string) => void;
  onContent?: (delta: string) => void;
  onStep?: (step: AgentStreamStep) => void;
  onUsage?: (usage: AgentTokenUsage) => void;
  onDone?: (data: { thread: AgentThread; assistantMessage: AgentMessage }) => void;
  onError?: (message: string) => void;
}

function dispatchSseFrame(frame: string, handlers: AgentStreamHandlers): void {
  const lines = frame.split("\n");
  let eventName = "message";
  const dataLines: string[] = [];
  for (const rawLine of lines) {
    if (!rawLine || rawLine.startsWith(":")) continue;
    if (rawLine.startsWith("event:")) {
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

export async function streamAgentChat(
  threadId: number,
  body: {
    message?: string;
    regenerate?: boolean;
    locale?: string;
    context?: { selectedItemId?: number | null; avatarName?: string | null; projectPath?: string | null };
    skillIds?: string[];
    attachments?: AgentAttachment[];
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

export function sendAgentChat(
  threadId: number,
  body: {
    message: string;
    context?: { selectedItemId?: number | null; avatarName?: string | null; projectPath?: string | null };
  },
): Promise<{ ok: boolean; thread: AgentThread; userMessage: AgentMessage; assistantMessage: AgentMessage }> {
  return request("POST", "/agent/threads/" + threadId + "/chat", body, { timeoutMs: 120000 });
}
