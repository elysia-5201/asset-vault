/**
 * 纯函数文本行级 Diff 引擎（用于 Unity 工程时间机器的 Git 风格红绿对比视图）。
 *
 * 策略：
 * 1) 先 O(N) 剥离首尾相同行（大 YAML/代码文件只改几行时毫秒级完成）；
 * 2) 中段使用 Myers O((N+M)D) 最短编辑脚本算法（带安全上限防极端大重写卡顿）；
 * 3) 对紧邻成对的 del/add 行做首尾公共片段切分，突出行内真正改动字符；
 * 4) 支持按上下文折叠生成 Git hunk（@@ -a,b +c,d @@）与左右分栏对齐行。
 */

export interface InlineSpan {
  text: string;
  changed: boolean;
}

export interface DiffLine {
  kind: "ctx" | "add" | "del";
  text: string;
  oldLine: number | null;
  newLine: number | null;
  spans?: InlineSpan[];
}

export interface DiffHunk {
  header: string;
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  lines: DiffLine[];
  skippedBefore: number;
}

export interface SplitRow {
  left: DiffLine | null;
  right: DiffLine | null;
}

export interface TextDiffResult {
  lines: DiffLine[];
  hunks: DiffHunk[];
  added: number;
  removed: number;
  unchanged: number;
  truncatedDiff: boolean;
}

const MAX_MYERS_D = 1200;

function splitLines(text: string | null): string[] {
  if (text === null || text === "") return [];
  const raw = text.replace(/\r\n/g, "\n").split("\n");
  if (raw.length > 1 && raw[raw.length - 1] === "") raw.pop();
  return raw;
}

function myersOps(a: string[], b: string[]): Array<"eq" | "del" | "add"> | null {
  const n = a.length;
  const m = b.length;
  if (n === 0) return Array(m).fill("add");
  if (m === 0) return Array(n).fill("del");
  const maxD = Math.min(n + m, MAX_MYERS_D);
  const offset = maxD;
  const v = new Int32Array(2 * maxD + 1);
  const trace: Int32Array[] = [];

  for (let d = 0; d <= maxD; d++) {
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      let x: number;
      if (k === -d || (k !== d && v[offset + k - 1]! < v[offset + k + 1]!)) {
        x = v[offset + k + 1]!;
      } else {
        x = v[offset + k - 1]! + 1;
      }
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) {
        x++;
        y++;
      }
      v[offset + k] = x;
      if (x >= n && y >= m) {
        // Backtrack
        const ops: Array<"eq" | "del" | "add"> = [];
        let cx = n;
        let cy = m;
        for (let step = d; step > 0; step--) {
          const prev = trace[step]!;
          const ck = cx - cy;
          let prevK: number;
          if (ck === -step || (ck !== step && prev[offset + ck - 1]! < prev[offset + ck + 1]!)) {
            prevK = ck + 1;
          } else {
            prevK = ck - 1;
          }
          const prevX = prev[offset + prevK]!;
          const prevY = prevX - prevK;
          while (cx > prevX && cy > prevY) {
            ops.push("eq");
            cx--;
            cy--;
          }
          if (cx === prevX) {
            ops.push("add");
            cy--;
          } else {
            ops.push("del");
            cx--;
          }
        }
        while (cx > 0 && cy > 0) {
          ops.push("eq");
          cx--;
          cy--;
        }
        ops.reverse();
        return ops;
      }
    }
  }
  return null;
}

function computeInlinePair(oldStr: string, newStr: string): [InlineSpan[], InlineSpan[]] | null {
  if (!oldStr || !newStr || oldStr === newStr) return null;
  if (oldStr.length > 2000 || newStr.length > 2000) return null;
  let prefix = 0;
  const maxPrefix = Math.min(oldStr.length, newStr.length);
  while (prefix < maxPrefix && oldStr.charCodeAt(prefix) === newStr.charCodeAt(prefix)) prefix++;

  let suffix = 0;
  const maxSuffix = Math.min(oldStr.length - prefix, newStr.length - prefix);
  while (
    suffix < maxSuffix
    && oldStr.charCodeAt(oldStr.length - 1 - suffix) === newStr.charCodeAt(newStr.length - 1 - suffix)
  ) {
    suffix++;
  }

  // 如果整行几乎完全不同（共同前缀+后缀太短），不做碎块高亮
  if (prefix + suffix === 0) return null;
  const makeSpans = (s: string): InlineSpan[] => {
    const out: InlineSpan[] = [];
    const midEnd = s.length - suffix;
    if (prefix > 0) out.push({ text: s.slice(0, prefix), changed: false });
    if (midEnd > prefix) out.push({ text: s.slice(prefix, midEnd), changed: true });
    if (suffix > 0) out.push({ text: s.slice(midEnd), changed: false });
    return out;
  };
  return [makeSpans(oldStr), makeSpans(newStr)];
}

export function attachInlineHighlights(lines: DiffLine[]): void {
  let i = 0;
  while (i < lines.length) {
    if (lines[i]!.kind !== "del") { i++; continue; }
    const delStart = i;
    while (i < lines.length && lines[i]!.kind === "del") i++;
    const addStart = i;
    while (i < lines.length && lines[i]!.kind === "add") i++;
    const delCount = addStart - delStart;
    const addCount = i - addStart;
    const pairs = Math.min(delCount, addCount);
    for (let k = 0; k < pairs; k++) {
      const d = lines[delStart + k]!;
      const a = lines[addStart + k]!;
      const res = computeInlinePair(d.text, a.text);
      if (res) {
        d.spans = res[0];
        a.spans = res[1];
      }
    }
  }
}

function buildHunks(lines: DiffLine[], context: number): DiffHunk[] {
  const changeIndices: number[] = [];
  for (let i = 0; i < lines.length; i++) {
    if (lines[i]!.kind !== "ctx") changeIndices.push(i);
  }
  if (!changeIndices.length) return [];

  const ranges: Array<[number, number]> = [];
  for (const idx of changeIndices) {
    const start = Math.max(0, idx - context);
    const end = Math.min(lines.length - 1, idx + context);
    const last = ranges[ranges.length - 1];
    if (last && start <= last[1] + 1) {
      last[1] = Math.max(last[1], end);
    } else {
      ranges.push([start, end]);
    }
  }

  const hunks: DiffHunk[] = [];
  let prevEnd = -1;
  for (const [start, end] of ranges) {
    const slice = lines.slice(start, end + 1);
    const oldLines = slice.filter((l) => l.oldLine !== null);
    const newLines = slice.filter((l) => l.newLine !== null);
    const oldStart = oldLines[0]?.oldLine ?? 0;
    const oldCount = oldLines.length;
    const newStart = newLines[0]?.newLine ?? 0;
    const newCount = newLines.length;
    hunks.push({
      header: `@@ -${oldStart},${oldCount} +${newStart},${newCount} @@`,
      oldStart,
      oldCount,
      newStart,
      newCount,
      lines: slice,
      skippedBefore: start - (prevEnd + 1),
    });
    prevEnd = end;
  }
  return hunks;
}

export function buildSplitRows(lines: DiffLine[]): SplitRow[] {
  const rows: SplitRow[] = [];
  let i = 0;
  while (i < lines.length) {
    const cur = lines[i]!;
    if (cur.kind === "ctx") {
      rows.push({ left: cur, right: cur });
      i++;
      continue;
    }
    const dels: DiffLine[] = [];
    const adds: DiffLine[] = [];
    while (i < lines.length && lines[i]!.kind === "del") { dels.push(lines[i]!); i++; }
    while (i < lines.length && lines[i]!.kind === "add") { adds.push(lines[i]!); i++; }
    const count = Math.max(dels.length, adds.length);
    for (let k = 0; k < count; k++) {
      rows.push({ left: dels[k] ?? null, right: adds[k] ?? null });
    }
  }
  return rows;
}

export function computeTextDiff(before: string | null, after: string | null, context = 3): TextDiffResult {
  const a = splitLines(before);
  const b = splitLines(after);

  // 首尾公共行快速剥离
  let head = 0;
  const maxHead = Math.min(a.length, b.length);
  while (head < maxHead && a[head] === b[head]) head++;

  let tail = 0;
  const maxTail = Math.min(a.length - head, b.length - head);
  while (tail < maxTail && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;

  const midA = a.slice(head, a.length - tail);
  const midB = b.slice(head, b.length - tail);

  const lines: DiffLine[] = [];
  let oldNo = 1;
  let newNo = 1;
  let added = 0;
  let removed = 0;
  let unchanged = 0;

  for (let i = 0; i < head; i++) {
    lines.push({ kind: "ctx", text: a[i]!, oldLine: oldNo++, newLine: newNo++ });
    unchanged++;
  }

  let truncatedDiff = false;
  const ops = myersOps(midA, midB);
  if (ops) {
    let ai = 0;
    let bi = 0;
    for (const op of ops) {
      if (op === "eq") {
        lines.push({ kind: "ctx", text: midA[ai++]!, oldLine: oldNo++, newLine: newNo++ });
        bi++;
        unchanged++;
      } else if (op === "del") {
        lines.push({ kind: "del", text: midA[ai++]!, oldLine: oldNo++, newLine: null });
        removed++;
      } else {
        lines.push({ kind: "add", text: midB[bi++]!, oldLine: null, newLine: newNo++ });
        added++;
      }
    }
  } else {
    truncatedDiff = true;
    for (const text of midA) {
      lines.push({ kind: "del", text, oldLine: oldNo++, newLine: null });
      removed++;
    }
    for (const text of midB) {
      lines.push({ kind: "add", text, oldLine: null, newLine: newNo++ });
      added++;
    }
  }

  for (let i = a.length - tail; i < a.length; i++) {
    lines.push({ kind: "ctx", text: a[i]!, oldLine: oldNo++, newLine: newNo++ });
    unchanged++;
  }

  attachInlineHighlights(lines);
  const hunks = buildHunks(lines, context);
  return { lines, hunks, added, removed, unchanged, truncatedDiff };
}
