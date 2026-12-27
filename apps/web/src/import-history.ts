/**
 * 只读执行历史的纯展示逻辑（不碰 React / 网络，可单测）：
 * 分页窗口与边界文案、limit/offset 回落、长错误有界预览、迟到响应判定。
 *
 * 纪律：总数未知时绝不写 0；「还有下一页」只在有证据时成立（要么 total 明示，要么本页满页）。
 */
import { tHelper } from "./i18n/modules/helpers";

export const HISTORY_LIMIT = 20;
export const HISTORY_MAX_LIMIT = 100;
/** 单条控制台消息在列表/详情里的预览上限（字符）；超出可展开看全文。 */
export const PREVIEW_MAX = 300;

function intOf(n: unknown, dflt: number): number {
  if (n === null || n === undefined || n === "") return dflt;
  const v = typeof n === "number" ? n : Number(n);
  return Number.isFinite(v) ? Math.floor(v) : dflt;
}

/** limit：默认 20，clamp 1..100（与后端契约一致）。 */
export function clampLimit(n: unknown): number {
  const v = intOf(n, HISTORY_LIMIT);
  return Math.min(HISTORY_MAX_LIMIT, Math.max(1, v));
}

/** offset：非负安全整数；非法/负数/非安全整数一律回落 0。 */
export function clampOffset(n: unknown): number {
  const v = intOf(n, 0);
  if (!Number.isSafeInteger(v) || v < 0) return 0;
  return v;
}

export interface HistoryPage {
  /** 本页第一条的序号（1 基）；空页时是「从第几条起」。 */
  from: number;
  /** 本页最后一条的序号；空页时 = offset（小于 from）。 */
  to: number;
  totalText: string;
  text: string;
  hasPrev: boolean;
  hasNext: boolean;
}

/** 当前页窗口与文案。total 未知时不猜总数，也不假装没有下一页。 */
export function historyPage(p: { offset: number; limit: number; returned: number; total: number | null }): HistoryPage {
  const offset = clampOffset(p.offset);
  const limit = clampLimit(p.limit);
  const returned = Math.max(0, intOf(p.returned, 0));
  const from = offset + 1;
  const to = offset + returned;
  const totalText = p.total === null || p.total === undefined
    ? tHelper("history.totalUnknown")
    : tHelper("history.totalCount", { total: p.total });
  const text = returned > 0
    ? tHelper("history.rangeWithRows", { from, to, totalText })
    : tHelper("history.rangeEmpty", { from, totalText });
  const hasPrev = offset > 0;
  const hasNext = p.total === null || p.total === undefined
    ? returned === limit
    : offset + returned < p.total;
  return { from, to, totalText, text, hasPrev, hasNext };
}

/** 载入中的范围提示：换页时旧行已清空，不能用旧行数算范围，也不写「没有记录」。 */
export function loadingText(offset: number): string {
  return tHelper("history.loading", { from: clampOffset(offset) + 1 });
}

export interface EmptyState {
  /** none = 真的没有历史；out_of_range = 总数收缩/越界导致的空页（不是「没有记录」）。 */
  kind: "none" | "out_of_range";
  title: string;
  hint: string;
}

/**
 * 空态文案：区分「空表（total=0）」与「越界空页（total>0 但本页没行）」，
 * 避免同屏出现「还没有执行记录」+「共 18 条」这种自相矛盾。
 */
export function emptyStateText(p: { offset: number; total: number | null }): EmptyState {
  const offset = clampOffset(p.offset);
  const total = p.total === null || p.total === undefined ? null : Math.max(0, intOf(p.total, 0));
  if (offset === 0 && total === 0) {
    return {
      kind: "none",
      title: tHelper("history.emptyNoneTitle"),
      hint: tHelper("history.emptyNoneHint"),
    };
  }
  const totalText = total === null ? tHelper("history.totalUnknown") : tHelper("history.totalCount", { total });
  return {
    kind: "out_of_range",
    title: tHelper("history.emptyOutTitle"),
    hint: tHelper("history.emptyOutHint", { from: offset + 1, totalText }),
  };
}

/** 长文本有界预览：超长时截断并标出丢了多少字符（全文由 <details> 展开）。 */
export function previewText(text: string, max = PREVIEW_MAX): string {
  const s = String(text ?? "");
  const cap = Math.max(1, intOf(max, PREVIEW_MAX));
  if (s.length <= cap) return s;
  return tHelper("history.truncated", { slice: s.slice(0, cap), count: s.length - cap });
}

/** 迟到响应判定：携带的序号不是最新序号 → 丢弃（先选 A 后选 B，A 迟到不得覆盖 B）。 */
export function isStale(seq: number, latest: number): boolean {
  return seq !== latest;
}
