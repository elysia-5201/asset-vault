/**
 * 只读执行历史的纯展示逻辑（不碰 React / 网络，可单测）：
 * 分页窗口与边界文案、limit/offset 回落、长错误有界预览、迟到响应判定。
 *
 * 纪律：总数未知时绝不写 0；「还有下一页」只在有证据时成立（要么 total 明示，要么本页满页）。
 */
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
  const totalText = p.total === null || p.total === undefined ? "总数未提供" : "共 " + p.total + " 条";
  const text = returned > 0
    ? "第 " + from + "–" + to + " 条 · " + totalText
    : "第 " + from + " 条起没有记录 · " + totalText;
  const hasPrev = offset > 0;
  const hasNext = p.total === null || p.total === undefined
    ? returned === limit
    : offset + returned < p.total;
  return { from, to, totalText, text, hasPrev, hasNext };
}

/** 载入中的范围提示：换页时旧行已清空，不能用旧行数算范围，也不写「没有记录」。 */
export function loadingText(offset: number): string {
  return "第 " + (clampOffset(offset) + 1) + " 条起 · 载入中…";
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
      title: "还没有执行记录",
      hint: "这里只展示已经发生过的导入执行；生成/执行计划仍走工作台。",
    };
  }
  return {
    kind: "out_of_range",
    title: "本页没有记录",
    hint: "第 " + (offset + 1) + " 条起没有记录 · " + (total === null ? "总数未提供" : "共 " + total + " 条") +
      "；可能记录已被删除或总数变小，点「刷新」回到第一页。",
  };
}

/** 长文本有界预览：超长时截断并标出丢了多少字符（全文由 <details> 展开）。 */
export function previewText(text: string, max = PREVIEW_MAX): string {
  const s = String(text ?? "");
  const cap = Math.max(1, intOf(max, PREVIEW_MAX));
  if (s.length <= cap) return s;
  return s.slice(0, cap) + "…（已截断 " + (s.length - cap) + " 字符）";
}

/** 迟到响应判定：携带的序号不是最新序号 → 丢弃（先选 A 后选 B，A 迟到不得覆盖 B）。 */
export function isStale(seq: number, latest: number): boolean {
  return seq !== latest;
}
