/**
 * GET /api/import-runs 前端归一化（runOf 复用）：只发 GET、URL 参数、flat/nested 兼容、
 * 未知不写 0、总数缺失不猜、错误路径不落成保存。
 */
import { test, describe, afterEach } from "node:test";
import assert from "node:assert/strict";
import { listImportRuns } from "../../apps/web/src/api";

const realFetch = globalThis.fetch;
const calls: { method: string; url: string }[] = [];

function serve(payload: unknown, status = 200): void {
  globalThis.fetch = (async (input: any, init?: any) => {
    calls.push({ method: String(init?.method ?? "GET"), url: String(input) });
    return new Response(JSON.stringify(payload), {
      status, headers: { "content-type": "application/json" },
    });
  }) as typeof globalThis.fetch;
}
afterEach(() => { globalThis.fetch = realFetch; calls.length = 0; });

const row = (over: Record<string, unknown> = {}) => ({
  id: 6, plan_id: 14, project_id: null, project_path: "/tmp/proj", status: "partial_success",
  started_at: "2026-10-31T04:49:34.000Z", finished_at: "2026-10-31T04:50:02.000Z",
  console_errors: JSON.stringify(["e1", "e2", "e3", "e4", "e5", "e6"]),
  summary_json: JSON.stringify({ total: 1, verified: 0, partial_success: 1, failed: 0, unknown: 0, cancelled: 0, verificationScope: "all", checked: 54, expected: 54, phase: "done" }),
  verification_scope: "all", checked_count: 54, expected_count: 54,
  ...over,
});

describe("listImportRuns：只读列表 GET", () => {
  test("默认参数：GET /api/import-runs，映射 run 行（计数/GUID 分开、found/missing 未提供为 null）", async () => {
    serve({ runs: [row()], total: 1, limit: 20, offset: 0 });
    const page = await listImportRuns();
    assert.equal(calls.length, 1);
    assert.equal(calls[0].method, "GET", "只允许 GET");
    assert.ok(calls[0].url.startsWith("/api/import-runs"), "路径必须是列表端点：" + calls[0].url);
    assert.equal(calls[0].url.includes("POST"), false);

    assert.equal(page.total, 1);
    assert.equal(page.runs.length, 1);
    const r = page.runs[0];
    assert.equal(r.id, 6);
    assert.equal(r.planId, 14);
    assert.equal(r.state, "partial_success");
    assert.deepEqual(r.units, [], "列表不读逐单元详情，空数组是「没拉」不是「0 个单元」");
    assert.deepEqual(r.counts, { total: 1, verified: 0, partialSuccess: 1, failed: 0, unknown: 0, cancelled: 0 });
    assert.deepEqual(r.verification, { scope: "all", checked: 54, expected: 54, found: null, missing: null });
    assert.equal(r.consoleErrors!.length, 6);
    assert.equal(r.startedAt, "2026-10-31T04:49:34.000Z");
  });

  test("limit/offset 传给后端（切页用服务器分页，不截本地已取页）", async () => {
    serve({ runs: [], total: 26, limit: 5, offset: 10 });
    const page = await listImportRuns({ limit: 5, offset: 10 });
    assert.equal(calls.length, 1);
    assert.ok(calls[0].url.includes("limit=5"), calls[0].url);
    assert.ok(calls[0].url.includes("offset=10"), calls[0].url);
    assert.equal(page.total, 26);
    assert.equal(page.limit, 5);
    assert.equal(page.offset, 10);
    assert.deepEqual(page.runs, []);
  });

  test("空表合法；裸数组也吃；唯一一次请求就是 GET", async () => {
    serve([]);
    const page = await listImportRuns();
    assert.deepEqual(page.runs, []);
    assert.equal(page.total, null, "后端没给 total → null（未知），不写 0");
    assert.equal(calls.length, 1);
    assert.equal(calls[0].method, "GET");
  });

  test("summary 缺失（仍在跑）时计数保持 null，不冒充 0；显式 0 保留", async () => {
    serve({ runs: [
      row({ id: 7, status: "running", summary_json: null, console_errors: null, verification_scope: null, checked_count: 0, expected_count: 0, finished_at: null }),
      row({ id: 8, status: "verified", summary_json: JSON.stringify({ total: 1, verified: 1, partial_success: 0, failed: 0, unknown: 0, cancelled: 0, verificationScope: "all", checked: 3, expected: 3 }), console_errors: "[]" }),
    ], total: 2, limit: 20, offset: 0 });
    const page = await listImportRuns();
    assert.deepEqual(page.runs[0].counts, { total: null, verified: null, partialSuccess: null, failed: null, unknown: null, cancelled: null });
    assert.equal(page.runs[0].consoleErrors, null, "缺字段 = 未提供");
    assert.deepEqual(page.runs[1].counts, { total: 1, verified: 1, partialSuccess: 0, failed: 0, unknown: 0, cancelled: 0 });
    assert.deepEqual(page.runs[1].consoleErrors, [], "空数组 = 明确 0 条");
  });

  test("HTTP 错误 → 抛错（不返回伪造空页）", async () => {
    serve({ error: { code: "INTERNAL", message: "boom" } }, 500);
    await assert.rejects(() => listImportRuns(), (e: any) => {
      assert.equal(e.status, 500);
      assert.ok(String(e.message).includes("boom") || String(e.message).includes("500"), e.message);
      return true;
    });
  });
});
