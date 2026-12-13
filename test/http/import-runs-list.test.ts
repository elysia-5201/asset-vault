/**
 * Task2 只读执行历史：GET /api/import-runs（列表）契约。
 *
 * 钉死的形状（与 getRunView().run 同形状，前端 runOf 直接复用）：
 *   { runs: <import_runs 原始行>[], total, limit, offset }
 * 排序 started_at DESC, id DESC；limit 默认 20、clamp 1..100；offset 非负安全整数，非法回落 0。
 * 只读：任何 GET 都不得改变数据/schema；同一路径的写方法不被新增。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import Fastify from "fastify";
import { createHash } from "node:crypto";
import { openTempDb, addItem } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";
import { registerRoutes } from "../../apps/server/src/http/routes";
import { resolveLimits } from "../../apps/server/src/services/pipeline/limits";

function makeApp(t: ReturnType<typeof openTempDb>) {
  const repo = new Repo(t.db);
  const app = Fastify({ logger: false });
  registerRoutes(app as any, {
    repo, media: {} as any, booth: {} as any, runner: {} as any, watcher: undefined,
    log: () => {}, version: "0.0.0-test", dbPath: t.file, dataDir: t.dir,
    pipeline: null, limits: resolveLimits({}),
  } as any);
  return app;
}

/** 内容快照：schema + 每张表全部行（按 rowid 稳定序）。用于证明 GET 窗口内零写入。 */
function snapshot(db: any): string {
  const schema = db.prepare("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name").all();
  const tables = db.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").all().map((r: any) => r.name);
  const data: Record<string, unknown[]> = {};
  // 有的表是 WITHOUT ROWID（没有 rowid 列）：按行内容的稳定字符串排序，避免依赖物理行序。
  for (const tb of tables) {
    const rows: unknown[] = db.prepare('SELECT * FROM "' + tb + '"').all();
    data[tb] = rows.map((r: unknown) => JSON.stringify(r)).sort();
  }
  return createHash("sha256").update(JSON.stringify({ schema, data })).digest("hex");
}

function ensurePlan(db: any): number {
  const itemId = addItem(db, { title: "history" });
  return Number(db.prepare(
    "INSERT INTO import_plans(item_id,project_path,status,user_confirmed,created_at,version) VALUES (?,?,?,?,?,1)"
  ).run(itemId, "/tmp/proj", "executed", 1, "2026-10-01T00:00:00.000Z").lastInsertRowid);
}

/** 造一条 run（fixture 初始化写；与 GET 测试窗口分开记录）。 */
function addRun(db: any, planId: number, o: {
  startedAt: string; status?: string; finishedAt?: string | null;
  summary?: unknown; consoleErrors?: unknown; verificationScope?: string | null;
  checked?: number; expected?: number;
}): number {
  return Number(db.prepare(
    "INSERT INTO import_runs(plan_id,project_id,project_path,status,started_at,finished_at,console_errors,summary_json,verification_scope,checked_count,expected_count) " +
    "VALUES (?,?,?,?,?,?,?,?,?,?,?)"
  ).run(
    planId, null, "/tmp/proj", o.status ?? "verified", o.startedAt, o.finishedAt ?? null,
    o.consoleErrors === undefined ? null : JSON.stringify(o.consoleErrors),
    o.summary === undefined ? null : JSON.stringify(o.summary),
    o.verificationScope ?? null, o.checked ?? 0, o.expected ?? 0,
  ).lastInsertRowid);
}

const body = (r: any) => JSON.parse(r.body);

test("GET /api/import-runs：默认 20 条、started_at DESC + id DESC、返回 total/limit/offset", async () => {
  const t = openTempDb();
  try {
    const planId = ensurePlan(t.db);
    // 26 条：前 25 条时间递增；第 26 条与第 25 条同一时刻（用 id DESC 兜底）
    for (let i = 1; i <= 25; i++) {
      addRun(t.db, planId, { startedAt: "2026-10-01T00:" + String(i).padStart(2, "0") + ":00.000Z", status: "verified" });
    }
    const tieId = addRun(t.db, planId, { startedAt: "2026-10-01T00:25:00.000Z", status: "partial_success" });
    const app = makeApp(t);
    const res = await app.inject({ method: "GET", url: "/api/import-runs" });
    assert.equal(res.statusCode, 200);
    const b = body(res);
    assert.deepEqual(Object.keys(b).sort(), ["limit", "offset", "runs", "total"]);
    assert.equal(b.total, 26);
    assert.equal(b.limit, 20);
    assert.equal(b.offset, 0);
    assert.equal(b.runs.length, 20);
    assert.equal(b.runs[0].id, tieId, "同一 started_at 时 id 大的在前");
    assert.equal(b.runs[1].id, tieId - 1);
    assert.deepEqual(b.runs.map((r2: any) => r2.id), Array.from({ length: 20 }, (_, i) => tieId - i));
    // 列表行与详情 run 同形状（前端 runOf 可原样复用），且不带 items/units
    const detail = body(await app.inject({ method: "GET", url: "/api/import-runs/" + tieId }));
    assert.deepEqual(Object.keys(b.runs[0]).sort(), Object.keys(detail.run).sort());
    assert.equal(b.runs[0].items, undefined);
    assert.equal(b.runs[0].units, undefined);
    await app.close();
  } finally { t.close(); }
});

test("GET /api/import-runs：limit/offset 切页不重不漏，越界与非法参数安全回落", async () => {
  const t = openTempDb();
  try {
    const planId = ensurePlan(t.db);
    const ids: number[] = [];
    for (let i = 1; i <= 26; i++) ids.push(addRun(t.db, planId, { startedAt: "2026-10-02T00:" + String(i).padStart(2, "0") + ":00.000Z" }));
    const app = makeApp(t);
    const get = async (qs: string) => body(await app.inject({ method: "GET", url: "/api/import-runs" + qs }));

    const p1 = await get("?limit=5&offset=0");
    const p2 = await get("?limit=5&offset=5");
    assert.deepEqual(p1.runs.map((r: any) => r.id), [ids[25], ids[24], ids[23], ids[22], ids[21]]);
    assert.deepEqual(p2.runs.map((r: any) => r.id), [ids[20], ids[19], ids[18], ids[17], ids[16]]);
    assert.equal(p1.total, 26); assert.equal(p2.total, 26);
    const overlap = p1.runs.filter((r: any) => p2.runs.some((x: any) => x.id === r.id));
    assert.deepEqual(overlap, [], "相邻页不得重复");

    assert.equal((await get("?limit=0")).limit, 1, "limit=0 clamp 到 1");
    assert.equal((await get("?limit=-7")).limit, 1, "负数 clamp 到 1");
    assert.equal((await get("?limit=999")).limit, 100, "超过 100 clamp 到 100");
    assert.equal((await get("?limit=999")).runs.length, 26);
    assert.equal((await get("?limit=abc")).limit, 20, "非数字回落默认 20");
    assert.equal((await get("?offset=abc")).offset, 0, "非法 offset 回落 0");
    assert.equal((await get("?offset=-3")).offset, 0, "负 offset 回落 0");
    assert.equal((await get("?offset=999999999999999999999")).offset, 0, "非安全整数 offset 回落 0");
    const beyond = await get("?offset=100");
    assert.deepEqual(beyond.runs, [], "越过总数返回空数组而不是猜");
    assert.equal(beyond.total, 26);
    await app.close();
  } finally { t.close(); }
});

test("GET /api/import-runs：空表合法；GET 窗口内数据与 schema 快照零漂移；不接受写方法", async () => {
  const t = openTempDb();
  try {
    const app = makeApp(t);
    const empty = body(await app.inject({ method: "GET", url: "/api/import-runs" }));
    assert.deepEqual(empty.runs, []);
    assert.equal(empty.total, 0);
    assert.equal(empty.limit, 20);
    assert.equal(empty.offset, 0);

    // fixture 初始化写（窗口之前）
    const planId = ensurePlan(t.db);
    const runId = addRun(t.db, planId, {
      startedAt: "2026-10-31T04:49:34.000Z", status: "partial_success",
      summary: { total: 1, verified: 0, partial_success: 1, failed: 0, unknown: 0, cancelled: 0, verificationScope: "all", checked: 54, expected: 54, phase: "done" },
      consoleErrors: ["e1", "e2", "e3", "e4", "e5", "e6"], verificationScope: "all", checked: 54, expected: 54,
    });

    const before = snapshot(t.db);
    const list = await app.inject({ method: "GET", url: "/api/import-runs?limit=100" });
    const detail = await app.inject({ method: "GET", url: "/api/import-runs/" + runId });
    const missing = await app.inject({ method: "GET", url: "/api/import-runs/999999" });
    const post = await app.inject({ method: "POST", url: "/api/import-runs", payload: {} });
    const after = snapshot(t.db);

    assert.equal(list.statusCode, 200);
    assert.equal(detail.statusCode, 200);
    assert.equal(missing.statusCode, 404);
    assert.ok(post.statusCode >= 400 && post.statusCode !== 200, "列表路径不得接受写方法");
    assert.equal(before, after, "GET 窗口内数据与 schema 必须零漂移");
    assert.equal(body(detail).run.status, "partial_success");
    assert.equal(body(detail).items.length, 0, "该 fixture 未造 run items，空数组是事实");
    await app.close();
  } finally { t.close(); }
});

/**
 * 修复轮 1（I3）：真实 Fastify 路由对**同路径写方法**的实际行为。
 *
 * 首轮浏览器「POST → 405」来自 fixture harness 自己的实现（history-fixture-server.mjs 对非 GET 返回 405），
 * 不是真实路由行为；真实 app 没有注册 POST /api/import-runs，落到 Fastify 的 notFound，状态码是 **404**。
 * 本用例只钉真实路由，不改变上面既有断言（status >= 400 且 != 200 的那条保留）。
 */
test("真实路由：POST /api/import-runs 落到 notFound（404），GET 仍 200", async () => {
  const t = openTempDb();
  try {
    const app = makeApp(t);
    const get1 = await app.inject({ method: "GET", url: "/api/import-runs" });
    const post = await app.inject({ method: "POST", url: "/api/import-runs", payload: {} });
    const put = await app.inject({ method: "PUT", url: "/api/import-runs", payload: {} });
    const get2 = await app.inject({ method: "GET", url: "/api/import-runs" });

    assert.equal(get1.statusCode, 200);
    assert.equal(get2.statusCode, 200);
    assert.equal(post.statusCode, 404, "真实路由未注册 POST：Fastify notFound 404（fixture 的 405 不能当真实行为）");
    assert.equal(put.statusCode, 404);
    assert.notEqual(post.statusCode, 405, "405 只属于 fixture harness 的控制实现");
    await app.close();
  } finally { t.close(); }
});
