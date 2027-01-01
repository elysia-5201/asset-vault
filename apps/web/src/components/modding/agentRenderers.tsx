import type { ReactNode } from "react";
import type { AgentStreamStep } from "../../api";
import { estimateTokens, formatTokenCount } from "../../ai-providers";
import type { AgentAttachment, AgentToolCallRecord } from "../../types";
import { Spinner } from "../ui";
import { tWorkbench } from "../../i18n/modules/workbench";
import type { PendingAgentPrompt } from "./avatarHealthHandoff";

export type { PendingAgentPrompt };

const URL_RE = /(https?:\/\/[^\s<>"'）)\]]+)/gu;
const PINNED_SKILLS_KEY = "av.agent.pinnedSkills";

export type QuickPromptItem = {
  label: string;
  prompt: string;
};

export type OptimisticUserMessage = {
  text: string;
  attachments: AgentAttachment[];
};

export type PendingAttachItem = {
  id: number;
  title: string;
  titleZh?: string | null;
  coverUrl?: string | null;
  seq: number;
};

export type ModdingAgentPanelProps = {
  projectPath: string;
  projectName: string;
  unityConnected: boolean;
  selectedItemId: number | null;
  selectedItemTitle?: string | null;
  activeAvatarName?: string | null;
  pendingAttachItem?: PendingAttachItem | null;
  onClearPendingAttachItem?: () => void;
  pendingPrompt?: PendingAgentPrompt | null;
  onClearPendingPrompt?: () => void;
  onOpenInspectItem?: (itemId: number) => void;
  onOpenAiSettings?: () => void;
  configRefreshKey?: number;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
};

export function normalizePathKey(raw: string): string {
  return raw.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase();
}

export function readPinnedSkills(): string[] {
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

export function savePinnedSkills(ids: string[]): void {
  try {
    localStorage.setItem(PINNED_SKILLS_KEY, JSON.stringify(ids));
  } catch { /* ignore */ }
}

export async function compressImageToDataUrl(file: File): Promise<{ dataUrl: string; mime: string; name: string }> {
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

export function renderInlineFormatting(text: string, keyPrefix: string): ReactNode[] {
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

export function renderMarkdownTextBlock(block: string, keyPrefix: string): ReactNode[] {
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

export function renderAgentMarkdown(
  content: string,
  onCopyCode?: (code: string) => void,
  copyLabel = tWorkbench("ag.copy"),
): ReactNode[] {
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

export function formatDurationMs(ms?: number): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return "";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}

export function formatStepArgs(args: unknown): string {
  if (args === undefined || args === null) return "";
  if (typeof args === "string") return args.trim();
  try {
    const s = JSON.stringify(args, null, 2);
    return s === "{}" || s === "[]" ? "" : s;
  } catch {
    return String(args);
  }
}

export function toolCallsToSteps(toolCalls: AgentToolCallRecord[], keyPrefix: string): AgentStreamStep[] {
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

export function renderThinkingBox(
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

export function renderStepsTimeline(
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

export function currencySymbol(code?: string): string {
  if (!code) return "";
  const c = code.toUpperCase();
  if (c === "CNY" || c === "RMB") return "¥";
  if (c === "USD") return "$";
  return c + " ";
}
