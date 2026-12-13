/** 只读执行历史：分页/回落/预览/迟到判定的纯函数（Red → Green）。 */
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  HISTORY_MAX_LIMIT, PREVIEW_MAX, clampLimit, clampOffset, emptyStateText, historyPage, isStale, loadingText, previewText,
} from "../../apps/web/src/import-history";

describe("clampLimit / clampOffset（与后端契约同口径）", () => {
  test("limit 默认 20，clamp 1..100", () => {
    assert.equal(clampLimit(undefined), 20);
    assert.equal(clampLimit(null), 20);
    assert.equal(clampLimit(Number.NaN), 20);
    assert.equal(clampLimit(0), 1);
    assert.equal(clampLimit(-9), 1);
    assert.equal(clampLimit(15), 15);
    assert.equal(clampLimit(HISTORY_MAX_LIMIT + 1), 100);
  });
  test("offset 非负安全整数，非法回落 0", () => {
    assert.equal(clampOffset(undefined), 0);
    assert.equal(clampOffset(-1), 0);
    assert.equal(clampOffset(Number.NaN), 0);
    assert.equal(clampOffset(1.9), 1);
    assert.equal(clampOffset(1e21), 0);
    assert.equal(clampOffset(40), 40);
  });
});

describe("historyPage：当前范围 / 总数 / 边界", () => {
  test("首页 20 条共 26：可下一页、不可上一页", () => {
    const p = historyPage({ offset: 0, limit: 20, returned: 20, total: 26 });
    assert.equal(p.text, "第 1–20 条 · 共 26 条");
    assert.equal(p.hasPrev, false);
    assert.equal(p.hasNext, true);
  });
  test("末页 6 条：不可下一页、可上一页", () => {
    const p = historyPage({ offset: 20, limit: 20, returned: 6, total: 26 });
    assert.equal(p.text, "第 21–26 条 · 共 26 条");
    assert.equal(p.hasPrev, true);
    assert.equal(p.hasNext, false);
  });
  test("空页：说清从第几条起没有记录，不冒充总数 0", () => {
    const p = historyPage({ offset: 40, limit: 20, returned: 0, total: 26 });
    assert.equal(p.text, "第 41 条起没有记录 · 共 26 条");
    assert.equal(p.hasNext, false);
  });
  test("总数未知：不猜总数；满页才允许下一页", () => {
    const full = historyPage({ offset: 0, limit: 20, returned: 20, total: null });
    assert.equal(full.totalText, "总数未提供");
    assert.equal(full.hasNext, true);
    const part = historyPage({ offset: 0, limit: 20, returned: 7, total: null });
    assert.equal(part.hasNext, false);
  });
});

describe("previewText / isStale", () => {
  test("短文本原样；长文本有界且标出截断", () => {
    assert.equal(previewText("ok", 300), "ok");
    const long = "x".repeat(PREVIEW_MAX + 25);
    const out = previewText(long);
    assert.ok(out.length < long.length, "必须变短");
    assert.ok(out.startsWith("x".repeat(PREVIEW_MAX)), "保留前 " + PREVIEW_MAX + " 字符");
    assert.ok(out.includes("已截断 25 字符"));
  });
  test("迟到响应：序号落后即丢弃", () => {
    assert.equal(isStale(2, 3), true);
    assert.equal(isStale(3, 3), false);
  });
});

/**
 * 修复轮 1（I2/S5/M2）：换页载入态与空态文案。
 * 反例（FIX_BASE）：换页时用旧 runs.length 算范围 →「第 21–40 条 · 共 26 条」；
 * 记录收缩后同屏出现「还没有执行记录」+「共 18 条」。这两个函数把文案从「旧行数」里解耦。
 */
describe("loadingText / emptyStateText：载入中与空页要分清", () => {
  test("载入中只报起始条号，不写范围、不写「没有记录」", () => {
    assert.equal(loadingText(20), "第 21 条起 · 载入中…");
    assert.equal(loadingText(0), "第 1 条起 · 载入中…");
    assert.equal(loadingText(-5), "第 1 条起 · 载入中…", "非法 offset 按 0 处理");
    assert.ok(!loadingText(20).includes("没有记录"));
  });
  test("真空表（total=0）才说「还没有执行记录」", () => {
    const e = emptyStateText({ offset: 0, total: 0 });
    assert.equal(e.kind, "none");
    assert.equal(e.title, "还没有执行记录");
  });
  test("越界空页（total>0）不得说「还没有执行记录」，且带上真实总数", () => {
    const e = emptyStateText({ offset: 20, total: 18 });
    assert.equal(e.kind, "out_of_range");
    assert.notEqual(e.title, "还没有执行记录");
    assert.ok(!e.title.includes("还没有"));
    assert.ok(e.hint.includes("第 21 条起"), e.hint);
    assert.ok(e.hint.includes("共 18 条"), e.hint);
  });
  test("总数未知且本页无行：不冒充空表，也不冒充 0", () => {
    const e = emptyStateText({ offset: 0, total: null });
    assert.equal(e.kind, "out_of_range");
    assert.ok(e.hint.includes("总数未提供"));
  });
});
