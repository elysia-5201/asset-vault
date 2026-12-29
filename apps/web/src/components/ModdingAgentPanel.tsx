import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import {
  compactAgentThread,
  createAgentThread,
  deleteAgentSkill,
  deleteAgentThread,
  describeError,
  getAgentMessages,
  getAgentQuota,
  getSettings,
  listAgentSkills,
  listAgentThreads,
  renameAgentThread,
  saveAgentSkill,
  streamAgentChat,
  updateSettings,
  type AgentStreamStep,
} from "../api";
import {
  estimateCostText,
  estimateTokens,
  formatTokenCount,
  getAiProviderPreset,
  getModelCapabilities,
  localizeAiProvider,
} from "../ai-providers";
import type {
  AgentAttachment,
  AgentMessage,
  AgentQuotaResponse,
  AgentSkill,
  AgentThread,
  AgentToolCallRecord,
  AiProviderSavedProfile,
} from "../types";
import { Spinner } from "./ui";
import { useI18n } from "../i18n";
import { tWorkbench, useWorkbenchT } from "../i18n/modules/workbench";

const URL_RE = /(https?:\/\/[^\s<>"'）)\]]+)/gu;
const PINNED_SKILLS_KEY = "av.agent.pinnedSkills";

function normalizePathKey(raw: string): string {
  return raw.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase();
}

function readPinnedSkills(): string[] {
  try {
    const raw = localStorage.getItem(PINNED_SKILLS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return parsed.filter((x): x is string => typeof x === "string" && x.trim().length > 0);
    }
  } catch { /* ignore */ }
  return [];
}

function savePinnedSkills(ids: string[]): void {
  try {
    localStorage.setItem(PINNED_SKILLS_KEY, JSON.stringify(ids));
  } catch { /* ignore */ }
}

async function compressImageToDataUrl(file: File): Promise<{ dataUrl: string; mime: string; name: string }> {
  const name = file.name?.trim() || `image-${Date.now()}.png`;
  const rawDataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ""));
    reader.onerror = () => reject(new Error(tWorkbench("ag.imgReadErr")));
    reader.readAsDataURL(file);
  });
  // If GIF or small enough (<700 KB), keep original directly
  if (file.type === "image/gif" || file.size <= 700 * 1024) {
    return { dataUrl: rawDataUrl, mime: file.type || "image/png", name };
  }
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error(tWorkbench("ag.imgDecodeErr")));
      el.src = rawDataUrl;
    });
    const maxEdge = 1600;
    const scale = Math.min(1, maxEdge / Math.max(img.width || 1, img.height || 1));
    const w = Math.max(1, Math.round(img.width * scale));
    const h = Math.max(1, Math.round(img.height * scale));
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx) return { dataUrl: rawDataUrl, mime: file.type || "image/png", name };
    ctx.drawImage(img, 0, 0, w, h);
    const targetMime = file.type === "image/png" && file.size < 1_500_000 ? "image/png" : "image/jpeg";
    const compressed = canvas.toDataURL(targetMime, targetMime === "image/jpeg" ? 0.86 : undefined);
    return { dataUrl: compressed, mime: targetMime, name };
  } catch {
    return { dataUrl: rawDataUrl, mime: file.type || "image/png", name };
  }
}

function renderInlineFormatting(text: string, keyPrefix: string): ReactNode[] {
  const tokens = text.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/gu);
  const out: ReactNode[] = [];
  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i]!;
    if (!tok) continue;
    if (tok.startsWith("`") && tok.endsWith("`") && tok.length >= 2) {
      out.push(
        <code key={`${keyPrefix}-c-${i}`} className="agent-inline-code">
          {tok.slice(1, -1)}
        </code>,
      );
      continue;
    }
    if (tok.startsWith("**") && tok.endsWith("**") && tok.length >= 4) {
      out.push(
        <strong key={`${keyPrefix}-b-${i}`}>
          {tok.slice(2, -2)}
        </strong>,
      );
      continue;
    }
    const urlParts = tok.split(URL_RE);
    for (let j = 0; j < urlParts.length; j++) {
      const p = urlParts[j]!;
      if (!p) continue;
      if (j % 2 === 1) {
        out.push(
          <a key={`${keyPrefix}-u-${i}-${j}`} href={p} target="_blank" rel="noreferrer">
            {p}
          </a>,
        );
      } else {
        out.push(<span key={`${keyPrefix}-t-${i}-${j}`}>{p}</span>);
      }
    }
  }
  return out;
}

function renderMarkdownTextBlock(block: string, keyPrefix: string): ReactNode[] {
  const lines = block.replace(/\r\n/g, "\n").split("\n");
  const out: ReactNode[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i]!;
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    // Horizontal rule
    if (/^(-{3,}|\*{3,}|_{3,})$/u.test(trimmed)) {
      out.push(<hr key={`${keyPrefix}-hr-${i}`} className="agent-md-hr" />);
      i += 1;
      continue;
    }

    // Headings (# .. ####)
    const hMatch = /^(#{1,4})\s+(.+)$/u.exec(trimmed);
    if (hMatch) {
      const level = hMatch[1]!.length;
      const body = hMatch[2]!.trim();
      out.push(
        <div key={`${keyPrefix}-h-${i}`} className={`agent-md-h agent-md-h${level}`}>
          {renderInlineFormatting(body, `${keyPrefix}-hi-${i}`)}
        </div>,
      );
      i += 1;
      continue;
    }

    // Markdown table (header row + separator row)
    if (
      trimmed.includes("|") &&
      i + 1 < lines.length &&
      /^\s*\|?[\s:-]+\|[\s|:-]*$/u.test(lines[i + 1]!)
    ) {
      const parseRow = (row: string) =>
        row
          .trim()
          .replace(/^\|/u, "")
          .replace(/\|$/u, "")
          .split("|")
          .map((c) => c.trim());
      const headers = parseRow(line);
      i += 2;
      const bodyRows: string[][] = [];
      while (i < lines.length && lines[i]!.includes("|") && lines[i]!.trim().length > 0) {
        bodyRows.push(parseRow(lines[i]!));
        i += 1;
      }
      out.push(
        <div key={`${keyPrefix}-tbl-${i}`} className="agent-md-table-wrap">
          <table className="agent-md-table">
            <thead>
              <tr>
                {headers.map((h, hi) => (
                  <th key={hi}>{renderInlineFormatting(h, `${keyPrefix}-th-${i}-${hi}`)}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {bodyRows.map((r, ri) => (
                <tr key={ri}>
                  {headers.map((_, ci) => (
                    <td key={ci}>{renderInlineFormatting(r[ci] ?? "", `${keyPrefix}-td-${i}-${ri}-${ci}`)}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // Blockquote
    if (trimmed.startsWith("> ")) {
      const qLines: string[] = [];
      while (i < lines.length && lines[i]!.trim().startsWith(">")) {
        qLines.push(lines[i]!.trim().replace(/^>\s?/u, ""));
        i += 1;
      }
      out.push(
        <blockquote key={`${keyPrefix}-bq-${i}`} className="agent-md-quote">
          {renderInlineFormatting(qLines.join("\n"), `${keyPrefix}-bqi-${i}`)}
        </blockquote>,
      );
      continue;
    }

    // Unordered list
    if (/^[-*•]\s+/u.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^[-*•]\s+/u.test(lines[i]!.trim())) {
        items.push(lines[i]!.trim().replace(/^[-*•]\s+/u, ""));
        i += 1;
      }
      out.push(
        <ul key={`${keyPrefix}-ul-${i}`} className="agent-md-list">
          {items.map((it, idx) => (
            <li key={idx}>{renderInlineFormatting(it, `${keyPrefix}-uli-${i}-${idx}`)}</li>
          ))}
        </ul>,
      );
      continue;
    }

    // Ordered list
    if (/^\d+\.\s+/u.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^\d+\.\s+/u.test(lines[i]!.trim())) {
        items.push(lines[i]!.trim().replace(/^\d+\.\s+/u, ""));
        i += 1;
      }
      out.push(
        <ol key={`${keyPrefix}-ol-${i}`} className="agent-md-list">
          {items.map((it, idx) => (
            <li key={idx}>{renderInlineFormatting(it, `${keyPrefix}-oli-${i}-${idx}`)}</li>
          ))}
        </ol>,
      );
      continue;
    }

    // Plain paragraph lines until next blank/structural line
    const paraLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i]!;
      const ct = cur.trim();
      if (
        !ct ||
        /^#{1,4}\s+/u.test(ct) ||
        /^(-{3,}|\*{3,}|_{3,})$/u.test(ct) ||
        /^[-*•]\s+/u.test(ct) ||
        /^\d+\.\s+/u.test(ct) ||
        ct.startsWith("> ") ||
        (ct.includes("|") && i + 1 < lines.length && /^\s*\|?[\s:-]+\|[\s|:-]*$/u.test(lines[i + 1]!))
      ) {
        break;
      }
      paraLines.push(cur);
      i += 1;
    }
    out.push(
      <div key={`${keyPrefix}-p-${i}`} className="agent-md-para">
        {renderInlineFormatting(paraLines.join("\n"), `${keyPrefix}-pi-${i}`)}
      </div>,
    );
  }
  return out;
}

function renderAgentMarkdown(content: string, onCopyCode?: (code: string) => void, copyLabel = tWorkbench("ag.copy")): ReactNode[] {
  const segments = content.split(/(```[\s\S]*?```)/gu);
  const nodes: ReactNode[] = [];
  for (let i = 0; i < segments.length; i++) {
    const seg = segments[i]!;
    if (!seg) continue;
    if (seg.startsWith("```") && seg.endsWith("```") && seg.length >= 6) {
      const inner = seg.slice(3, -3);
      const nlIdx = inner.indexOf("\n");
      const lang = nlIdx >= 0 ? inner.slice(0, nlIdx).trim() : "";
      const code = (nlIdx >= 0 ? inner.slice(nlIdx + 1) : inner).replace(/\n$/u, "");
      nodes.push(
        <div key={`code-${i}`} className="agent-code-wrap">
          <div className="agent-code-bar">
            <span className="agent-code-lang">{lang || "code"}</span>
            {onCopyCode && (
              <button
                type="button"
                className="agent-code-copy"
                onClick={() => onCopyCode(code)}
              >
                {copyLabel}
              </button>
            )}
          </div>
          <pre className="agent-code">
            <code>{code}</code>
          </pre>
        </div>,
      );
    } else {
      nodes.push(...renderMarkdownTextBlock(seg, `seg-${i}`));
    }
  }
  return nodes;
}

function formatDurationMs(ms?: number): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return "";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}

function formatStepArgs(args: unknown): string {
  if (args === undefined || args === null) return "";
  if (typeof args === "string") return args.trim();
  try {
    const s = JSON.stringify(args, null, 2);
    return s === "{}" || s === "[]" ? "" : s;
  } catch {
    return String(args);
  }
}

function toolCallsToSteps(toolCalls: AgentToolCallRecord[], keyPrefix: string): AgentStreamStep[] {
  return toolCalls.map((tc, idx) => ({
    id: `${keyPrefix}-${idx}`,
    kind: "tool",
    name: tc.name,
    label: tc.label || tc.name,
    status: tc.status ?? (tc.ok ? "done" : "error"),
    summary: tc.summary,
    args: tc.args,
    durationMs: tc.durationMs,
    preview: tc.preview,
    screenshotUrl: tc.screenshotUrl,
  }));
}

function renderThinkingBox(
  thinking: string,
  isLive: boolean,
  hasContent: boolean,
  reasoningTokens?: number,
  thinkingLabel = tWorkbench("ag.thinking"),
) {
  const text = thinking;
  if (!text.trim()) return null;
  const exact = typeof reasoningTokens === "number" && reasoningTokens > 0;
  const tokCount = exact ? reasoningTokens : estimateTokens(text);
  const tokLabel = `${exact ? "" : "~"}${formatTokenCount(tokCount)} token`;
  return (
    <details className="agent-thinking-box" open={isLive && !hasContent}>
      <summary>
        {isLive && !hasContent ? (
          <>
            <Spinner /> 💭 {thinkingLabel}… ({tokLabel})
          </>
        ) : (
          <>💭 {thinkingLabel} ({tokLabel})</>
        )}
      </summary>
      <div className="agent-thinking-body">{text}</div>
    </details>
  );
}

function renderStepsTimeline(
  steps: AgentStreamStep[],
  stepsDoneLabel?: string,
  onPreviewImage?: (url: string) => void,
) {
  if (!steps.length) return null;
  return (
    <div className="agent-steps-timeline">
      {stepsDoneLabel && <div className="hint" style={{ fontSize: "11px", marginBottom: "4px" }}>{stepsDoneLabel}</div>}
      {steps.map((step) => {
        const isRunning = step.status === "running";
        const isOk = step.status === "done";
        const dur = formatDurationMs(step.durationMs);
        const argsStr = formatStepArgs(step.args);
        const previewStr = (step.preview ?? "").trim();
        const hasDetail = step.kind === "tool" && Boolean(argsStr || previewStr);

        return (
          <div key={step.id} className={"agent-step-row " + step.status}>
            <div className="agent-step-main">
              <span className={"agent-step-icon " + step.status} aria-hidden="true">
                {isRunning ? <Spinner /> : isOk ? "✓" : "✕"}
              </span>
              <span className="agent-step-label">{step.label || step.name || tWorkbench("ag.stepFallback")}</span>
              {step.summary && (
                <span className="agent-step-summary" title={step.summary}>
                  {step.summary}
                </span>
              )}
              {dur && <span className="agent-step-dur">{dur}</span>}
            </div>
            {step.screenshotUrl && (
              <img
                src={step.screenshotUrl}
                alt={step.label || step.name || tWorkbench("ag.stepFallback")}
                className="agent-step-shot"
                onClick={() => onPreviewImage?.(step.screenshotUrl!)}
              />
            )}
            {hasDetail && (
              <details className="agent-step-detail">
                <summary>{tWorkbench("ag.stepPreview")}</summary>
                <div className="agent-step-detail-body">
                  {argsStr && (
                    <div className="agent-step-detail-sec">
                      <div className="agent-step-detail-title">{tWorkbench("ag.stepArgs")}</div>
                      <pre>{argsStr}</pre>
                    </div>
                  )}
                  {previewStr && (
                    <div className="agent-step-detail-sec">
                      <div className="agent-step-detail-title">{tWorkbench("ag.stepResult")}</div>
                      <pre>{previewStr}</pre>
                    </div>
                  )}
                </div>
              </details>
            )}
          </div>
        );
      })}
    </div>
  );
}

function currencySymbol(code?: string): string {
  if (!code) return "";
  const c = code.toUpperCase();
  if (c === "CNY" || c === "RMB") return "¥";
  if (c === "USD") return "$";
  return c + " ";
}

export function ModdingAgentPanel(props: {
  projectPath: string;
  projectName: string;
  unityConnected: boolean;
  selectedItemId: number | null;
  selectedItemTitle?: string | null;
  activeAvatarName?: string | null;
  pendingAttachItem?: {
    id: number;
    title: string;
    titleZh?: string | null;
    coverUrl?: string | null;
    seq: number;
  } | null;
  onClearPendingAttachItem?: () => void;
  onOpenInspectItem?: (itemId: number) => void;
  onOpenAiSettings?: () => void;
  configRefreshKey?: number;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}) {
  const {
    projectPath,
    projectName,
    unityConnected,
    selectedItemId,
    selectedItemTitle,
    activeAvatarName,
    pendingAttachItem,
    onClearPendingAttachItem,
    onOpenInspectItem,
    onOpenAiSettings,
    configRefreshKey,
    onToast,
  } = props;
  const { t, locale } = useI18n();
  const tw = useWorkbenchT();
  const projectKey = useMemo(() => normalizePathKey(projectPath), [projectPath]);
  const displayProject = projectName.trim() || (unityConnected ? tw("ag.currentProject") : t("agent.noProject"));

  const [threads, setThreads] = useState<AgentThread[]>([]);
  const [activeThreadId, setActiveThreadId] = useState<number | null>(null);
  const [messages, setMessages] = useState<AgentMessage[]>([]);
  const [loadingThreads, setLoadingThreads] = useState(false);
  const [loadingMessages, setLoadingMessages] = useState(false);

  const [configReady, setConfigReady] = useState(true);
  const [providerId, setProviderId] = useState("");
  const [modelName, setModelName] = useState("");
  const [allowUnityWrite, setAllowUnityWrite] = useState(false);
  const [savingWriteToggle, setSavingWriteToggle] = useState(false);

  // Quick provider/model switcher & preferences popover
  const [savedProviders, setSavedProviders] = useState<Record<string, AiProviderSavedProfile>>({});
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const [switchingModel, setSwitchingModel] = useState(false);
  const [prefsOpen, setPrefsOpen] = useState(false);
  const [autoSnapshot, setAutoSnapshot] = useState(true);
  const [savingAutoSnapshot, setSavingAutoSnapshot] = useState(false);
  const [customInstructions, setCustomInstructions] = useState("");
  const [customInstructionsDraft, setCustomInstructionsDraft] = useState("");
  const [savingCustomInstructions, setSavingCustomInstructions] = useState(false);
  const [ctxWarnDismissed, setCtxWarnDismissed] = useState(false);
  const modelMenuRef = useRef<HTMLDivElement | null>(null);
  const prefsMenuRef = useRef<HTMLDivElement | null>(null);

  // Thread rename & delete
  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState("");
  const [savingTitle, setSavingTitle] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deletingThread, setDeletingThread] = useState(false);
  const [creatingThread, setCreatingThread] = useState(false);

  // Skills drawer & pinned skills
  const [skills, setSkills] = useState<AgentSkill[]>([]);
  const [pinnedSkillIds, setPinnedSkillIds] = useState<string[]>(readPinnedSkills);
  const [skillsOpen, setSkillsOpen] = useState(false);
  const [previewSkillId, setPreviewSkillId] = useState<string | null>(null);
  const [addingSkill, setAddingSkill] = useState(false);
  const [newSkillId, setNewSkillId] = useState("");
  const [newSkillName, setNewSkillName] = useState("");
  const [newSkillSummary, setNewSkillSummary] = useState("");
  const [newSkillContent, setNewSkillContent] = useState("");
  const [savingSkill, setSavingSkill] = useState(false);

  // Quota, usage & compaction
  const [quota, setQuota] = useState<AgentQuotaResponse | null>(null);
  const [quotaLoading, setQuotaLoading] = useState(false);
  const [quotaOpen, setQuotaOpen] = useState(false);
  const [compacting, setCompacting] = useState(false);

  // Composer, attachments & streaming
  const [input, setInput] = useState("");
  const [pendingAttachments, setPendingAttachments] = useState<AgentAttachment[]>([]);
  const [fileDropHover, setFileDropHover] = useState(false);
  const [lightboxUrl, setLightboxUrl] = useState<string | null>(null);

  const [sending, setSending] = useState(false);
  const [optimisticUser, setOptimisticUser] = useState<{ text: string; attachments: AgentAttachment[] } | null>(null);
  const [liveThinking, setLiveThinking] = useState("");
  const [liveContent, setLiveContent] = useState("");
  const [liveSteps, setLiveSteps] = useState<AgentStreamStep[]>([]);
  const [errorMsg, setErrorMsg] = useState("");

  // Smart sticky auto-scroll state
  const messagesBoxRef = useRef<HTMLDivElement | null>(null);
  const stickyBottomRef = useRef(true);
  const [showScrollDown, setShowScrollDown] = useState(false);

  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const loadGenRef = useRef(0);
  const streamAbortRef = useRef<AbortController | null>(null);
  const activeThreadIdRef = useRef<number | null>(activeThreadId);
  activeThreadIdRef.current = activeThreadId;

  const activeThread = useMemo(
    () => threads.find((t) => t.id === activeThreadId) ?? null,
    [threads, activeThreadId],
  );
  const modelCaps = useMemo(
    () => getModelCapabilities(providerId, modelName),
    [providerId, modelName],
  );

  useEffect(() => {
    return () => {
      streamAbortRef.current?.abort();
    };
  }, []);

  const loadAgentSettings = useCallback(() => {
    void getSettings()
      .then((s) => {
        setSavedProviders(s.aiProviders ?? {});
        setAutoSnapshot(s.agentAutoSnapshot ?? true);
        const ci = s.agentCustomInstructions ?? "";
        setCustomInstructions(ci);
        setCustomInstructionsDraft(ci);
      })
      .catch(() => { /* ignore */ });
  }, []);

  useEffect(() => {
    loadAgentSettings();
  }, [loadAgentSettings]);

  // Close popovers on outside click or Escape
  useEffect(() => {
    if (!modelMenuOpen && !prefsOpen) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node | null;
      if (modelMenuOpen && modelMenuRef.current && target && !modelMenuRef.current.contains(target)) {
        setModelMenuOpen(false);
      }
      if (prefsOpen && prefsMenuRef.current && target && !prefsMenuRef.current.contains(target)) {
        setPrefsOpen(false);
      }
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") {
        setModelMenuOpen(false);
        setPrefsOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [modelMenuOpen, prefsOpen]);

  // Close lightbox on Escape
  useEffect(() => {
    if (!lightboxUrl) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") {
        setLightboxUrl(null);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
    };
  }, [lightboxUrl]);

  // Load skills catalog on mount
  useEffect(() => {
    let alive = true;
    void listAgentSkills()
      .then((res) => {
        if (alive) setSkills(res.skills ?? []);
      })
      .catch(() => { /* ignore */ });
    return () => {
      alive = false;
    };
  }, []);

  // Consume dragged item from ModdingWorkspace left pane
  useEffect(() => {
    if (!pendingAttachItem) return;
    setPendingAttachments((prev) => {
      if (prev.some((a) => a.kind === "item" && a.itemId === pendingAttachItem.id)) {
        return prev;
      }
      if (prev.length >= 6) {
        onToast("info", tw("ag.maxAttachments"));
        return prev;
      }
      return [
        ...prev,
        {
          kind: "item",
          itemId: pendingAttachItem.id,
          title: pendingAttachItem.title,
          titleZh: pendingAttachItem.titleZh ?? null,
          coverUrl: pendingAttachItem.coverUrl ?? null,
        },
      ];
    });
    onClearPendingAttachItem?.();
    requestAnimationFrame(() => textareaRef.current?.focus());
  }, [pendingAttachItem, onClearPendingAttachItem, onToast]);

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

  const handleMessagesWheel = useCallback((e: React.WheelEvent<HTMLDivElement>) => {
    if (e.deltaY < 0) {
      // Immediately release sticky lock on upward wheel scroll so it never fights the user
      stickyBottomRef.current = false;
      setShowScrollDown(true);
    }
  }, []);

  useEffect(() => {
    scrollToBottom(false);
  }, [messages.length, optimisticUser, sending, liveThinking, liveContent, liveSteps.length, scrollToBottom]);

  useEffect(() => {
    setConfirmDelete(false);
    setEditingTitle(false);
    setCtxWarnDismissed(false);
  }, [activeThreadId, projectKey]);

  const refreshQuota = useCallback(
    async (tid: number | null, refreshBalance: boolean) => {
      setQuotaLoading(true);
      try {
        const q = await getAgentQuota({ threadId: tid, refreshBalance });
        setQuota(q);
      } catch {
        /* non-blocking */
      } finally {
        setQuotaLoading(false);
      }
    },
    [],
  );

  const loadThreadMessages = useCallback(
    async (threadId: number, gen: number) => {
      setLoadingMessages(true);
      setErrorMsg("");
      try {
        const res = await getAgentMessages(threadId);
        if (loadGenRef.current !== gen) return;
        setMessages(res.messages ?? []);
        if (res.thread) {
          setThreads((prev) => prev.map((t) => (t.id === res.thread.id ? res.thread : t)));
        }
        stickyBottomRef.current = true;
        setShowScrollDown(false);
        scrollToBottom(true);
      } catch (e) {
        if (loadGenRef.current !== gen) return;
        setErrorMsg(tw("ag.loadMsgErr", { err: describeError(e) }));
        setMessages([]);
      } finally {
        if (loadGenRef.current === gen) {
          setLoadingMessages(false);
        }
      }
    },
    [scrollToBottom],
  );

  // Automatically switch thread history whenever projectPath changes
  useEffect(() => {
    streamAbortRef.current?.abort();
    streamAbortRef.current = null;
    setSending(false);
    setOptimisticUser(null);
    setLiveThinking("");
    setLiveContent("");
    setLiveSteps([]);

    const gen = ++loadGenRef.current;
    setLoadingThreads(true);
    setErrorMsg("");
    setMessages([]);
    setActiveThreadId(null);
    setConfirmDelete(false);
    setEditingTitle(false);

    void listAgentThreads(projectPath || undefined, projectName || undefined)
      .then(async (res) => {
        if (loadGenRef.current !== gen) return;
        const list = res.threads ?? [];
        setThreads(list);
        setConfigReady(res.configReady);
        setProviderId(res.provider ?? "");
        setModelName(res.model ?? "");
        setAllowUnityWrite(Boolean(res.allowUnityWrite));
        if (list.length > 0) {
          const latest = list[0]!;
          setActiveThreadId(latest.id);
          await loadThreadMessages(latest.id, gen);
          void refreshQuota(latest.id, true);
        } else {
          setActiveThreadId(null);
          setMessages([]);
          void refreshQuota(null, true);
        }
      })
      .catch((e) => {
        if (loadGenRef.current !== gen) return;
        setThreads([]);
        setErrorMsg(tw("ag.loadThreadsErr", { err: describeError(e) }));
      })
      .finally(() => {
        if (loadGenRef.current === gen) {
          setLoadingThreads(false);
        }
      });
  }, [projectKey, projectPath, projectName, loadThreadMessages, refreshQuota]);

  // Refresh active provider/model/configReady + balance when settings drawer updates
  useEffect(() => {
    if (!configRefreshKey) return;
    let alive = true;
    loadAgentSettings();
    void listAgentThreads(projectPath || undefined, projectName || undefined)
      .then((res) => {
        if (!alive) return;
        setConfigReady(res.configReady);
        setProviderId(res.provider ?? "");
        setModelName(res.model ?? "");
        setAllowUnityWrite(Boolean(res.allowUnityWrite));
        void refreshQuota(activeThreadIdRef.current, true);
      })
      .catch(() => { /* ignore */ });
    return () => {
      alive = false;
    };
  }, [configRefreshKey, projectPath, projectName, refreshQuota, loadAgentSettings]);

  const handleSelectThread = async (threadId: number) => {
    if (sending) return;
    setActiveThreadId(threadId);
    const gen = ++loadGenRef.current;
    await loadThreadMessages(threadId, gen);
    void refreshQuota(threadId, false);
  };

  const handleNewThread = async () => {
    if (creatingThread || sending) return;
    setCreatingThread(true);
    setErrorMsg("");
    try {
      const res = await createAgentThread({
        projectPath: projectPath || undefined,
        projectName: projectName || undefined,
      });
      const created = res.thread;
      setThreads((prev) => [created, ...prev.filter((t) => t.id !== created.id)]);
      setActiveThreadId(created.id);
      setMessages([]);
      setConfirmDelete(false);
      setEditingTitle(false);
      void refreshQuota(created.id, false);
    } catch (e) {
      onToast("bad", tw("ag.newThreadErr", { err: describeError(e) }));
    } finally {
      setCreatingThread(false);
    }
  };

  const beginRenameTitle = () => {
    if (!activeThread || sending) return;
    setTitleDraft(activeThread.title);
    setEditingTitle(true);
  };

  const commitRenameTitle = async () => {
    if (!activeThreadId || savingTitle) return;
    const trimmed = titleDraft.trim();
    if (!trimmed) {
      setEditingTitle(false);
      return;
    }
    setSavingTitle(true);
    try {
      const res = await renameAgentThread(activeThreadId, trimmed);
      setThreads((prev) => prev.map((t) => (t.id === res.thread.id ? res.thread : t)));
      setEditingTitle(false);
      onToast("ok", tw("ag.renamed"));
    } catch (e) {
      onToast("bad", tw("ag.renameErr", { err: describeError(e) }));
    } finally {
      setSavingTitle(false);
    }
  };

  const handleDeleteThread = async () => {
    if (!activeThreadId || deletingThread || sending) return;
    if (!confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    setDeletingThread(true);
    const targetId = activeThreadId;
    try {
      await deleteAgentThread(targetId);
      const nextList = threads.filter((t) => t.id !== targetId);
      setThreads(nextList);
      setConfirmDelete(false);
      onToast("ok", tw("ag.deleted"));
      if (nextList.length > 0) {
        const nextId = nextList[0]!.id;
        setActiveThreadId(nextId);
        const gen = ++loadGenRef.current;
        await loadThreadMessages(nextId, gen);
        void refreshQuota(nextId, false);
      } else {
        setActiveThreadId(null);
        setMessages([]);
        void refreshQuota(null, false);
      }
    } catch (e) {
      onToast("bad", tw("ag.deleteErr", { err: describeError(e) }));
    } finally {
      setDeletingThread(false);
    }
  };

  const handleToggleUnityWrite = async (next: boolean) => {
    if (savingWriteToggle) return;
    setSavingWriteToggle(true);
    try {
      await updateSettings({ agentAllowUnityWrite: next });
      setAllowUnityWrite(next);
      onToast(
        "info",
        next
          ? tw("ag.writeEnabled")
          : tw("ag.writeDisabled"),
      );
    } catch (e) {
      onToast("bad", tw("ag.writeToggleErr", { err: describeError(e) }));
    } finally {
      setSavingWriteToggle(false);
    }
  };

  const togglePinSkill = (id: string) => {
    setPinnedSkillIds((prev) => {
      const next = prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id];
      savePinnedSkills(next);
      return next;
    });
  };

  const handleCreateCustomSkill = async () => {
    if (savingSkill) return;
    if (!newSkillId.trim() || !newSkillName.trim() || !newSkillContent.trim()) {
      onToast("bad", tw("ag.skillFieldsRequired"));
      return;
    }
    setSavingSkill(true);
    try {
      const res = await saveAgentSkill({
        id: newSkillId.trim(),
        name: newSkillName.trim(),
        category: tw("ag.skillCategoryCustom"),
        summary: newSkillSummary.trim(),
        content: newSkillContent.trim(),
      });
      setSkills((prev) => [...prev.filter((s) => s.id !== res.skill.id), res.skill]);
      setAddingSkill(false);
      setNewSkillId("");
      setNewSkillName("");
      setNewSkillSummary("");
      setNewSkillContent("");
      onToast("ok", tw("ag.skillSaved", { name: res.skill.name }));
    } catch (e) {
      onToast("bad", tw("ag.skillSaveErr", { err: describeError(e) }));
    } finally {
      setSavingSkill(false);
    }
  };

  const handleDeleteCustomSkill = async (id: string) => {
    try {
      await deleteAgentSkill(id);
      setSkills((prev) => prev.filter((s) => s.id !== id));
      setPinnedSkillIds((prev) => {
        const next = prev.filter((x) => x !== id);
        savePinnedSkills(next);
        return next;
      });
      if (previewSkillId === id) setPreviewSkillId(null);
      onToast("ok", tw("ag.skillDeleted"));
    } catch (e) {
      onToast("bad", tw("ag.skillDeleteErr", { err: describeError(e) }));
    }
  };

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
      void refreshQuota(activeThreadId, modelCaps.supportsLiveBalance);
    } catch (e) {
      onToast("bad", tw("ag.compactErr", { err: describeError(e) }));
    } finally {
      setCompacting(false);
    }
  };

  const handleQuickSwitchModel = async (pid: string, nextModel: string) => {
    if (sending || switchingModel) return;
    setSwitchingModel(true);
    try {
      await updateSettings({
        agentProvider: pid,
        aiProviderUpdates: { [pid]: { model: nextModel } },
      });
      setProviderId(pid);
      setModelName(nextModel);
      const prevProf = savedProviders[pid];
      const nextApiBase = prevProf?.apiBase ?? getAiProviderPreset(pid).defaultBase;
      const nextApiKeySet = prevProf?.apiKeySet ?? false;
      if (nextApiKeySet || (pid === "ollama" && Boolean(nextApiBase?.trim()))) {
        setConfigReady(true);
      }
      setSavedProviders((prev) => ({
        ...prev,
        [pid]: {
          apiBase: prev[pid]?.apiBase ?? getAiProviderPreset(pid).defaultBase,
          apiKeySet: prev[pid]?.apiKeySet ?? false,
          model: nextModel,
        },
      }));
      setModelMenuOpen(false);
      const nextCaps = getModelCapabilities(pid, nextModel);
      void refreshQuota(activeThreadId, nextCaps.supportsLiveBalance);
      const pName = localizeAiProvider(getAiProviderPreset(pid), locale).name;
      onToast("ok", `${pName} · ${nextModel}`);
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setSwitchingModel(false);
    }
  };

  const handleToggleAutoSnapshot = async (next: boolean) => {
    if (savingAutoSnapshot) return;
    setSavingAutoSnapshot(true);
    try {
      await updateSettings({ agentAutoSnapshot: next });
      setAutoSnapshot(next);
      onToast("ok", t("agent.prefsSaved"));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setSavingAutoSnapshot(false);
    }
  };

  const handleSaveCustomInstructions = async () => {
    if (savingCustomInstructions) return;
    setSavingCustomInstructions(true);
    try {
      await updateSettings({ agentCustomInstructions: customInstructionsDraft });
      setCustomInstructions(customInstructionsDraft);
      onToast("ok", t("agent.prefsSaved"));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setSavingCustomInstructions(false);
    }
  };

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

  const handleCopyCode = (code: string) => {
    void navigator.clipboard
      ?.writeText(code)
      .then(() => onToast("ok", tw("ag.codeCopied")))
      .catch(() => onToast("bad", tw("ag.copyErr")));
  };

  const handleCopyReply = (content: string) => {
    void navigator.clipboard
      ?.writeText(content)
      .then(() => onToast("ok", t("agent.replyCopied")))
      .catch(() => onToast("bad", tw("ag.copyErr")));
  };

  const quickPrompts = useMemo(() => {
    const inspectPrompt = selectedItemTitle
      ? tw("ag.promptInspectItem", { title: selectedItemTitle })
      : tw("ag.promptInspectUnity");
    const searchPrompt = activeAvatarName
      ? tw("ag.promptRecommendAvatar", { name: activeAvatarName })
      : tw("ag.promptRecommendGeneral");
    return [
      {
        label: t("agent.quickDiagnose"),
        prompt: tw("ag.promptDiagnose"),
      },
      {
        label: t("agent.quickMa"),
        prompt: tw("ag.promptMA"),
      },
      {
        label: t("agent.quickViewport"),
        prompt: tw("ag.promptViewport"),
      },
      {
        label: t("agent.quickConsole"),
        prompt: tw("ag.promptConsole"),
      },
      {
        label: selectedItemTitle ? `${t("agent.quickExplain")} · ${selectedItemTitle}` : t("agent.quickExplain"),
        prompt: inspectPrompt,
      },
      {
        label: t("agent.quickFindTools"),
        prompt: searchPrompt,
      },
    ];
  }, [selectedItemTitle, activeAvatarName, t, tw]);

  const stopStreaming = () => {
    streamAbortRef.current?.abort();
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
    onDone: (data: { thread: AgentThread; assistantMessage: AgentMessage }) => {
      state.onFinished?.();
      setOptimisticUser(null);
      setLiveThinking("");
      setLiveContent("");
      setLiveSteps([]);
      setMessages((prev) => (
        prev.some((m) => m.id === data.assistantMessage.id)
          ? prev
          : [...prev, data.assistantMessage]
      ));
      setThreads((prev) => {
        const rest = prev.filter((t) => t.id !== data.thread.id);
        return [data.thread, ...rest];
      });
      void refreshQuota(data.thread.id, modelCaps.supportsLiveBalance);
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

      await streamAgentChat(
        threadId,
        {
          message: text,
          skillIds: pinnedSkillIds,
          attachments: atts,
          locale,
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
      await streamAgentChat(
        activeThreadId,
        {
          regenerate: true,
          skillIds: pinnedSkillIds,
          locale,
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
      setSending(false);
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void sendMessage(input);
    }
  };

  // Split compacted vs active messages
  const compactedBeforeId = activeThread?.compactedBeforeId ?? 0;
  const compactedMsgs = useMemo(
    () => (compactedBeforeId > 0 ? messages.filter((m) => m.id <= compactedBeforeId) : []),
    [messages, compactedBeforeId],
  );
  const activeMsgs = useMemo(
    () => (compactedBeforeId > 0 ? messages.filter((m) => m.id > compactedBeforeId) : messages),
    [messages, compactedBeforeId],
  );

  // Context window occupancy calculation
  const usedCtxTokens = useMemo(() => {
    const tracked = activeThread?.lastPromptTokens ?? quota?.thread?.lastPromptTokens ?? 0;
    if (tracked > 0) return tracked;
    if (activeMsgs.length === 0 && !activeThread?.contextSummary) return 0;
    let est = 500;
    if (activeThread?.contextSummary) est += estimateTokens(activeThread.contextSummary);
    for (const m of activeMsgs) est += estimateTokens(m.content);
    return est;
  }, [activeThread, quota, activeMsgs]);

  const ctxPct = Math.min(100, Math.round((usedCtxTokens / Math.max(1, modelCaps.contextWindow)) * 100));
  const ctxTone = ctxPct >= 85 ? "bad" : ctxPct >= 65 ? "warn" : "ok";

  const hasPendingImages = pendingAttachments.some((a) => a.kind === "image");
  const canCompact = Boolean(activeThreadId) && activeMsgs.length >= 2 && !sending && !compacting;

  const pinnedSkills = useMemo(
    () => skills.filter((s) => pinnedSkillIds.includes(s.id)),
    [skills, pinnedSkillIds],
  );
  const previewSkill = useMemo(
    () => skills.find((s) => s.id === previewSkillId) ?? null,
    [skills, previewSkillId],
  );

  const contextParts: string[] = [];
  if (activeAvatarName) contextParts.push(tw("ag.ctxAvatar", { name: activeAvatarName }));
  if (selectedItemTitle) contextParts.push(tw("ag.ctxItem", { title: selectedItemTitle }));
  const isEmpty = !loadingThreads && !loadingMessages && messages.length === 0 && !optimisticUser;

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
              onClick={() => setLightboxUrl(a.url || a.dataUrl || null)}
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
          <span className="agent-msg-tok-meta" title={tw("ag.tokMeta", { prompt: m.promptTokens ?? 0, completion: m.completionTokens ?? 0 }) + (m.reasoningTokens ? tw("ag.tokReasoning", { tokens: m.reasoningTokens }) : "")}>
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
          (url) => setLightboxUrl(url),
        )
      )}
      <div className="agent-bubble">{renderAgentMarkdown(m.content, handleCopyCode, t("common.copy"))}</div>
      {m.role === "assistant" && (
        <div className="agent-msg-actions">
          <button
            type="button"
            className="agent-msg-action-btn"
            onClick={() => handleCopyReply(m.content)}
          >
            {t("agent.copyReply")}
          </button>
          {m.id === lastAssistantMsgId && m.id > compactedBeforeId && !sending && activeThreadId !== null && (
            <button
              type="button"
              className="agent-msg-action-btn"
              onClick={() => void regenerateLastReply()}
            >
              {t("agent.regenerate")}
            </button>
          )}
        </div>
      )}
    </div>
  );

  // Configured providers for quick switcher
  const configuredProviders = useMemo(() => {
    const entries: Array<[string, AiProviderSavedProfile]> = Object.entries(savedProviders).filter(
      ([id, prof]) => Boolean(prof.apiKeySet) || (id === "ollama" && Boolean(prof.apiBase?.trim())) || id === providerId,
    );
    if (providerId && !entries.some(([id]) => id === providerId)) {
      entries.unshift([providerId, { apiBase: "", model: modelName, apiKeySet: false }]);
    }
    return entries.map(([pid, prof]) => {
      const preset = getAiProviderPreset(pid);
      const localized = localizeAiProvider(preset, locale);
      const models = [...preset.models];
      const savedM = prof.model?.trim();
      if (savedM && !models.includes(savedM)) {
        models.unshift(savedM);
      }
      if (pid === providerId && modelName.trim() && !models.includes(modelName.trim())) {
        models.unshift(modelName.trim());
      }
      return {
        id: pid,
        name: localized.name,
        models,
      };
    });
  }, [savedProviders, providerId, modelName, locale]);

  const providerLabel = providerId
    ? localizeAiProvider(getAiProviderPreset(providerId), locale).name
    : t("agent.noProvider");

  // Quota badge summary
  const balanceText = useMemo(() => {
    const b = quota?.balance;
    if (b?.supported && b.totalBalance) {
      return `💰 ${currencySymbol(b.currency)}${b.totalBalance}`;
    }
    const todayTot = (quota?.today.promptTokens ?? 0) + (quota?.today.completionTokens ?? 0);
    return `📊 ${t("agent.todayBadge")} ${formatTokenCount(todayTot)} tok`;
  }, [quota, t]);

  return (
    <div className="agent-panel">
      {/* 顶部工具栏 */}
      <div className="agent-header">
        <div className="agent-header-row">
          <span
            className={"agent-project-badge" + (unityConnected ? " connected" : "")}
            title={projectPath || t("agent.noProject")}
          >
            📁 {unityConnected ? t("agent.projectTag", { name: displayProject }) : t("agent.noProject")}
          </span>

          {editingTitle ? (
            <div className="agent-title-edit-wrap">
              <input
                className="agent-title-input"
                type="text"
                autoFocus
                maxLength={40}
                value={titleDraft}
                disabled={savingTitle}
                onChange={(e) => setTitleDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    void commitRenameTitle();
                  } else if (e.key === "Escape") {
                    setEditingTitle(false);
                  }
                }}
              />
              <button
                type="button"
                className="btn tiny primary"
                disabled={savingTitle || !titleDraft.trim()}
                onClick={() => void commitRenameTitle()}
                title={tw("ag.saveTitle")}
              >
                ✓
              </button>
              <button
                type="button"
                className="btn tiny ghost"
                disabled={savingTitle}
                onClick={() => setEditingTitle(false)}
                title={tw("ag.cancel")}
              >
                ✕
              </button>
            </div>
          ) : (
            <>
              <select
                className="agent-thread-select"
                aria-label={tw("ag.selectThreadAria")}
                disabled={loadingThreads || sending || threads.length === 0}
                value={activeThreadId ?? ""}
                onChange={(e) => {
                  const id = Number(e.target.value);
                  if (Number.isFinite(id) && id > 0) void handleSelectThread(id);
                }}
              >
                {threads.length === 0 ? (
                  <option value="">{t("agent.noThreads")}</option>
                ) : (
                  threads.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.title}{typeof t.messageCount === "number" ? ` (${t.messageCount})` : ""}
                    </option>
                  ))
                )}
              </select>
              {activeThreadId !== null && (
                <button
                  type="button"
                  className="btn tiny ghost"
                  disabled={sending}
                  onClick={beginRenameTitle}
                  title={t("agent.renameThread")}
                >
                  ✎
                </button>
              )}
            </>
          )}

          <button
            type="button"
            className="btn tiny"
            disabled={creatingThread || sending}
            onClick={() => void handleNewThread()}
            title={t("agent.newThread")}
          >
            {creatingThread ? t("common.loading") : t("agent.newThread")}
          </button>
          {activeThreadId !== null && (
            confirmDelete ? (
              <>
                <button
                  type="button"
                  className="btn tiny danger"
                  disabled={deletingThread || sending}
                  onClick={() => void handleDeleteThread()}
                >
                  {deletingThread ? t("common.loading") : t("common.confirm")}
                </button>
                <button
                  type="button"
                  className="btn tiny ghost"
                  disabled={deletingThread}
                  onClick={() => setConfirmDelete(false)}
                >
                  {t("common.cancel")}
                </button>
              </>
            ) : (
              <button
                type="button"
                className="btn tiny ghost"
                disabled={sending}
                onClick={() => void handleDeleteThread()}
                title={t("agent.deleteThread")}
              >
                {t("agent.deleteThread")}
              </button>
            )
          )}
        </div>

        <div className="agent-header-row">
          <label
            className={"agent-write-toggle" + (allowUnityWrite ? " on" : "")}
            title={
              allowUnityWrite
                ? t("agent.allowWrite")
                : t("agent.readOnly")
            }
          >
            <input
              type="checkbox"
              checked={allowUnityWrite}
              disabled={savingWriteToggle}
              onChange={(e) => void handleToggleUnityWrite(e.target.checked)}
            />
            {allowUnityWrite ? t("agent.allowWrite") : t("agent.readOnly")}
          </label>

          <button
            type="button"
            className={"btn tiny" + (skillsOpen || pinnedSkillIds.length > 0 ? " primary" : " ghost")}
            onClick={() => {
              const next = !skillsOpen;
              setSkillsOpen(next);
              if (next) {
                setPrefsOpen(false);
                setModelMenuOpen(false);
                setQuotaOpen(false);
              }
            }}
            title={t("agent.skills")}
          >
            📚 {t("agent.skills")}{pinnedSkillIds.length > 0 ? ` (${pinnedSkillIds.length})` : ` · ${skills.length}`}
          </button>

          <div className="agent-prefs-wrap" ref={prefsMenuRef}>
            <button
              type="button"
              className={"btn tiny" + (prefsOpen ? " primary" : " ghost")}
              onClick={() => {
                const next = !prefsOpen;
                setPrefsOpen(next);
                if (next) {
                  setSkillsOpen(false);
                  setModelMenuOpen(false);
                  setQuotaOpen(false);
                  setCustomInstructionsDraft(customInstructions);
                }
              }}
              title={t("agent.prefsTitle")}
            >
              ⚙ {t("agent.prefsBtn")}
              {customInstructions.trim().length > 0 && (
                <span className="agent-prefs-dot" aria-hidden="true" />
              )}
            </button>
            {prefsOpen && (
              <div className="agent-prefs-popover" role="dialog">
                <div className="agent-prefs-head">
                  <b>{t("agent.prefsTitle")}</b>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    onClick={() => setPrefsOpen(false)}
                    aria-label={t("common.close")}
                  >
                    ×
                  </button>
                </div>
                <label className="agent-prefs-check">
                  <input
                    type="checkbox"
                    checked={autoSnapshot}
                    disabled={savingAutoSnapshot}
                    onChange={(e) => void handleToggleAutoSnapshot(e.target.checked)}
                  />
                  <span>{t("agent.autoSnapshotLabel")}</span>
                </label>
                <div className="agent-prefs-field">
                  <label htmlFor="agent-custom-instructions-input">
                    {t("settings.aiCustomInstructions")}
                  </label>
                  <textarea
                    id="agent-custom-instructions-input"
                    rows={4}
                    value={customInstructionsDraft}
                    disabled={savingCustomInstructions}
                    placeholder={t("settings.aiCustomInstructionsPlaceholder")}
                    onChange={(e) => setCustomInstructionsDraft(e.target.value)}
                  />
                </div>
                <div className="agent-prefs-actions">
                  <button
                    type="button"
                    className="btn tiny primary"
                    disabled={savingCustomInstructions}
                    onClick={() => void handleSaveCustomInstructions()}
                  >
                    {t("agent.prefsSave")}
                  </button>
                </div>
              </div>
            )}
          </div>

          <span className="spacer" />

          <div className="agent-model-menu-wrap" ref={modelMenuRef}>
            <button
              type="button"
              className={"agent-model-pill agent-model-pill-btn" + (modelMenuOpen ? " open" : "")}
              disabled={switchingModel}
              onClick={() => {
                const next = !modelMenuOpen;
                setModelMenuOpen(next);
                if (next) {
                  setSkillsOpen(false);
                  setPrefsOpen(false);
                  setQuotaOpen(false);
                }
              }}
              title={t("agent.switchModelTip")}
            >
              {modelCaps.supportsVision === true ? "👁 " : ""}
              {providerLabel} · {modelName || "..."} ▾
            </button>
            {modelMenuOpen && (
              <div className="agent-model-menu" role="menu">
                {configuredProviders.length === 0 ? (
                  <div className="agent-model-menu-empty">{t("agent.noOtherProviders")}</div>
                ) : (
                  configuredProviders.map((prov) => (
                    <div key={prov.id} className="agent-model-menu-group">
                      <div className="agent-model-menu-provider">{prov.name}</div>
                      <div className="agent-model-menu-models">
                        {prov.models.map((m) => {
                          const isActive = prov.id === providerId && m === modelName;
                          return (
                            <button
                              key={`${prov.id}:${m}`}
                              type="button"
                              className={"agent-model-option" + (isActive ? " active" : "")}
                              disabled={switchingModel}
                              onClick={() => void handleQuickSwitchModel(prov.id, m)}
                            >
                              {m}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  ))
                )}
                <div className="agent-model-menu-footer">
                  <button
                    type="button"
                    className="btn tiny ghost"
                    onClick={() => {
                      setModelMenuOpen(false);
                      onOpenAiSettings?.();
                    }}
                  >
                    {t("agent.openFullSettings")}
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>

      {/* 改模技能抽屉 */}
      {skillsOpen && (
        <div className="agent-skills-drawer">
          <div className="agent-skills-head">
            <div>
              <b>{t("agent.skillsTitle")}</b>
              <span className="hint" style={{ marginLeft: "6px" }}>
                {t("agent.skillsHint")}
              </span>
            </div>
            <div className="row" style={{ gap: "6px" }}>
              <button
                type="button"
                className="btn tiny"
                onClick={() => setAddingSkill((v) => !v)}
              >
                {addingSkill ? t("agent.cancelNewSkill") : t("agent.addCustomSkill")}
              </button>
              <button type="button" className="btn tiny ghost" onClick={() => setSkillsOpen(false)}>
                {t("modding.collapse")}
              </button>
            </div>
          </div>

          {addingSkill && (
            <div className="agent-skill-form">
              <div className="agent-skill-form-row">
                <input
                  type="text"
                  placeholder={tw("ag.skillIdPlaceholder")}
                  value={newSkillId}
                  onChange={(e) => setNewSkillId(e.target.value)}
                />
                <input
                  type="text"
                  placeholder={tw("ag.skillNamePlaceholder")}
                  value={newSkillName}
                  onChange={(e) => setNewSkillName(e.target.value)}
                />
              </div>
              <input
                type="text"
                placeholder={tw("ag.skillSummaryPlaceholder")}
                value={newSkillSummary}
                onChange={(e) => setNewSkillSummary(e.target.value)}
              />
              <textarea
                rows={4}
                placeholder={tw("ag.skillContentPlaceholder")}
                value={newSkillContent}
                onChange={(e) => setNewSkillContent(e.target.value)}
              />
              <div className="row" style={{ justifyContent: "flex-end", gap: "6px" }}>
                <button
                  type="button"
                  className="btn tiny primary"
                  disabled={savingSkill}
                  onClick={() => void handleCreateCustomSkill()}
                >
                  {savingSkill ? tw("ag.savingSkill") : tw("ag.saveSkill")}
                </button>
              </div>
            </div>
          )}

          <div className="agent-skills-list">
            {skills.map((sk) => {
              const pinned = pinnedSkillIds.includes(sk.id);
              const isPrev = previewSkillId === sk.id;
              return (
                <div key={sk.id} className={"agent-skill-card" + (pinned ? " pinned" : "")}>
                  <label className="agent-skill-check">
                    <input
                      type="checkbox"
                      checked={pinned}
                      onChange={() => togglePinSkill(sk.id)}
                    />
                    <div className="agent-skill-meta">
                      <div className="agent-skill-title-row">
                        <span className="agent-skill-name">{sk.name}</span>
                        <span className="agent-skill-cat">{sk.category}</span>
                      </div>
                      <div className="agent-skill-summary">{sk.summary}</div>
                    </div>
                  </label>
                  <div className="agent-skill-actions">
                    <button
                      type="button"
                      className="btn tiny ghost"
                      onClick={() => setPreviewSkillId(isPrev ? null : sk.id)}
                    >
                      {isPrev ? tw("ag.collapse") : tw("ag.view")}
                    </button>
                    {!sk.builtin && (
                      <button
                        type="button"
                        className="btn tiny ghost"
                        onClick={() => void handleDeleteCustomSkill(sk.id)}
                      >
                        {tw("ag.delete")}
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>

          {previewSkill && (
            <div className="agent-skill-preview">
              <div className="agent-skill-preview-head">
                <b>{previewSkill.name}</b>
                <span className="hint mono">{previewSkill.id}</span>
              </div>
              <pre>{previewSkill.content}</pre>
            </div>
          )}
        </div>
      )}

      {/* 消息列表容器（带悬浮回到底部按钮） */}
      <div className="agent-messages-wrap">
        <div
          ref={messagesBoxRef}
          className="agent-messages"
          onScroll={handleMessagesScroll}
          onWheel={handleMessagesWheel}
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
                  📚 {t("agent.skills")} · {skills.length}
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
                    onClick={() => void sendMessage(q.prompt)}
                  >
                    {q.label}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <>
              {compactedMsgs.length > 0 && (
                <details className="agent-compacted-banner">
                  <summary>
                    🗜️ {tw("ag.compactedSummary", { count: compactedMsgs.length })}
                  </summary>
                  {activeThread?.contextSummary && (
                    <div className="agent-compacted-summary">
                      <div className="agent-compacted-label">{tw("ag.workingMemory")}</div>
                      <div className="agent-compacted-text">{activeThread.contextSummary}</div>
                    </div>
                  )}
                  <details className="agent-compacted-history">
                    <summary>{tw("ag.expandCompacted", { count: compactedMsgs.length })}</summary>
                    <div className="agent-compacted-msgs">
                      {compactedMsgs.map(renderSingleMessage)}
                    </div>
                  </details>
                </details>
              )}

              {activeMsgs.map(renderSingleMessage)}

              {optimisticUser && (
                <div className="agent-msg user">
                  <div className="agent-msg-role">{t("agent.roleUser")}</div>
                  {renderMessageAttachments(optimisticUser.attachments)}
                  <div className="agent-bubble">{renderAgentMarkdown(optimisticUser.text, handleCopyCode, t("common.copy"))}</div>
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
                      (url) => setLightboxUrl(url),
                    )}
                  {liveContent ? (
                    <div className="agent-bubble">{renderAgentMarkdown(liveContent, handleCopyCode, t("common.copy"))}</div>
                  ) : !liveThinking && liveSteps.length === 0 ? (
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
            onClick={jumpToBottom}
            title={t("agent.scrollBottom")}
          >
            {t("agent.scrollBottom")}
          </button>
        )}
      </div>

      {/* 快捷指令条 */}
      {!isEmpty && (
        <div className="agent-chip-row">
          {quickPrompts.map((q) => (
            <button
              key={q.label}
              type="button"
              className="agent-chip-mini"
              disabled={sending}
              onClick={() => void sendMessage(q.prompt)}
            >
              {q.label}
            </button>
          ))}
        </div>
      )}

      {/* 额度 / 上下文状态条 + 压缩按钮 */}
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
          onClick={() => void handleCompactThread(false)}
          title={t("agent.compact")}
        >
          {compacting ? t("agent.compacting") : `🗜️ ${t("agent.compact")}`}
        </button>

        <button
          type="button"
          className={"agent-quota-pill" + (quotaOpen ? " open" : "")}
          onClick={() => {
            const next = !quotaOpen;
            setQuotaOpen(next);
            if (next) {
              setSkillsOpen(false);
              setPrefsOpen(false);
              setModelMenuOpen(false);
              void refreshQuota(activeThreadId, true);
            }
          }}
          title={t("agent.quota")}
        >
          {quotaLoading && !quota ? t("common.loading") : balanceText}
        </button>
      </div>

      {/* 额度与 Token 统计浮层 */}
      {quotaOpen && (
        <div className="agent-quota-card">
          <div className="agent-quota-head">
            <b>{t("agent.quota")}</b>
            <div className="row" style={{ gap: "6px" }}>
              <button
                type="button"
                className="btn tiny ghost"
                disabled={quotaLoading}
                onClick={() => void refreshQuota(activeThreadId, true)}
              >
                {quotaLoading ? t("common.loading") : t("agent.refreshBalance")}
              </button>
              <button type="button" className="btn tiny ghost" onClick={() => setQuotaOpen(false)}>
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

      {/* 上下文 ≥ 80% 温和压缩提醒条 */}
      {!sending && ctxPct >= 80 && !ctxWarnDismissed && activeThreadId !== null && messages.length > 0 && (
        <div className="agent-ctx-warn-bar" role="status">
          <span className="agent-ctx-warn-text">{t("agent.ctxHighWarn", { pct: ctxPct })}</span>
          <div className="agent-ctx-warn-actions">
            <button
              type="button"
              className="btn tiny primary"
              disabled={compacting}
              onClick={() => void handleCompactThread(false)}
            >
              {compacting ? t("agent.compacting") : t("agent.ctxCompactNow")}
            </button>
            <button
              type="button"
              className="agent-ctx-warn-dismiss"
              onClick={() => setCtxWarnDismissed(true)}
              aria-label={t("common.close")}
            >
              ×
            </button>
          </div>
        </div>
      )}

      {/* 输入区 */}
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
                  onClick={() => togglePinSkill(sk.id)}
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
            disabled={sending}
            onClick={() => fileInputRef.current?.click()}
            title={t("agent.attachImage")}
          >
            🖼️
          </button>
          <textarea
            ref={textareaRef}
            className="agent-textarea"
            rows={2}
            placeholder={t("agent.inputPlaceholder")}
            value={input}
            disabled={sending}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
          />
          {sending ? (
            <button
              type="button"
              className="btn danger agent-send-btn agent-stop-btn"
              onClick={stopStreaming}
            >
              {t("agent.stop")}
            </button>
          ) : (
            <button
              type="button"
              className="btn primary agent-send-btn"
              disabled={!input.trim() && pendingAttachments.length === 0}
              onClick={() => void sendMessage(input)}
            >
              {t("agent.send")}
            </button>
          )}
        </div>
      </div>

      {/* 图片大图预览 */}
      {lightboxUrl && (
        <div
          className="agent-lightbox"
          role="dialog"
          aria-modal="true"
          onClick={() => setLightboxUrl(null)}
        >
          <img src={lightboxUrl} alt={tw("ag.lightboxAlt")} onClick={(e) => e.stopPropagation()} />
          <button
            type="button"
            className="btn agent-lightbox-close"
            onClick={() => setLightboxUrl(null)}
          >
            {t("common.close")}
          </button>
        </div>
      )}
    </div>
  );
}
