import assert from "node:assert/strict";
import { test } from "node:test";
import Fastify from "fastify";
import { AVATAR_METRICS, type AvatarHealthReport } from "../../packages/core/src/avatar-health";
import { registerAvatarHealthRoutes } from "../../apps/server/src/http/routes/avatar-health";
import { parseAvatarHealth } from "../../apps/server/src/services/avatar-health";

const encode = (value: string) => Buffer.from(value).toString("base64");
const fixture = [
  "AV_HEALTH_1",
  ...AVATAR_METRICS.map((key) => `M|${key}|${key === "triangles" ? 32000 : 0}`),
  `I|missing_scripts|${encode("2")}|${encode("Avatar/Outfit")}|${encode("")}|-14`,
  `I|texture_large|${encode("4096 × 4096")}|${encode("Assets/Coat.png")}|${encode("Assets/Coat.png")}|0`,
  "C|texture_large|1",
  "C|missing_scripts|8",
  `R|${encode("Avatar")}|${encode("D:/UnityFixture")}|${encode("Avatar")}|-12|1|0|pc|Good`,
].join("\n");

test("Avatar diagnosis applies platform thresholds and validates the Unity report", () => {
  const pc = parseAvatarHealth(fixture, "pc").report;
  const mobile = parseAvatarHealth(fixture, "mobile").report;
  assert.equal(pc.sdkRank, "good");
  assert.equal(mobile.sdkRank, undefined);
  assert.equal(pc.metrics.find((metric) => metric.key === "triangles")?.rank, "excellent");
  assert.equal(mobile.metrics.find((metric) => metric.key === "triangles")?.rank, "veryPoor");
  assert.equal(pc.findings[0]?.key, "missing_scripts");
  assert.equal(pc.findings[0]?.count, 8);
  assert.equal(pc.findings[0]?.examples.length, 1);
  assert.throws(() => parseAvatarHealth(fixture.replace("M|triangles|32000\n", ""), "pc"), /不完整/);
});

test("Avatar diagnosis accepts same-origin requests and locates only reported evidence", async (t) => {
  const app = Fastify();
  t.after(() => app.close());
  let result = fixture;
  const calls: string[] = [];
  registerAvatarHealthRoutes(app, () => ({
    async connect() { return { url: "http://127.0.0.1:8080/mcp", sid: "fixture", name: "Unity", version: "1" }; },
    async csharp(code) {
      calls.push(code);
      return code.includes("AV_HEALTH_1") ? result : "OK";
    },
  }));

  const url = "/api/unity/avatar-health";
  const headers = { host: "127.0.0.1:7317", origin: "http://127.0.0.1:7317" };
  const run = (payload: object, requestHeaders = headers) => app.inject({ method: "POST", url, headers: requestHeaders, payload });
  const locate = (reportId: string, locator: string) => app.inject({ method: "POST", url: url + "/locate", headers, payload: { reportId, locator } });
  assert.equal((await run({ platform: "pc" }, { ...headers, origin: "https://other.test" })).statusCode, 403);
  assert.equal((await run({ platform: "pc" }, { ...headers, host: "[" })).statusCode, 403);
  assert.equal((await run({ platform: "invalid" })).statusCode, 400);
  assert.equal(calls.length, 0);

  const response = await run({ platform: "pc" });
  assert.equal(response.statusCode, 200, response.body);
  const report = response.json<AvatarHealthReport>();
  assert.equal(report.projectName, "UnityFixture");
  assert.equal((await locate(report.id, "arbitrary path")).statusCode, 404);
  assert.equal(calls.length, 1);
  for (const finding of report.findings) {
    const located = await locate(report.id, finding.examples[0]!.locator!);
    assert.equal(located.statusCode, 200, located.body);
  }
  assert.match(calls[1]!, /IsChildOf/);
  assert.match(calls[2]!, /LoadMainAssetAtPath/);

  result = "AV_HEALTH_BUSY";
  assert.equal((await run({ platform: "mobile" })).statusCode, 409);
  result = "AV_HEALTH_CHOOSE";
  assert.equal((await run({ platform: "mobile" })).statusCode, 400);
});

test("Avatar diagnosis keeps SDK upload limits distinct from mobile runtime limits and rank thresholds", () => {
  const withLimits = fixture + "\nM|syncedExpressionBits|257\nM|expressionParameterCount|8192"
    + "\nC|expression_budget|1\nC|mesh_upload_read_write|1\nC|menu_capacity|1";
  const pc = parseAvatarHealth(withLimits, "pc").report;
  const mobile = parseAvatarHealth(withLimits, "mobile").report;

  assert.equal(parseAvatarHealth(fixture, "pc").report.expressionUsage, undefined);
  assert.deepEqual(pc.expressionUsage, { syncedExpressionBits: 257, expressionParameterCount: 8192 });
  assert.equal(pc.metrics.find(({ key }) => key === "physBones")?.runtimeLimit, undefined);
  assert.equal(mobile.metrics.find(({ key }) => key === "physBones")?.runtimeLimit, 8);
  assert.equal(mobile.metrics.find(({ key }) => key === "physBoneColliders")?.runtimeLimit, 16);
  assert.equal(mobile.metrics.find(({ key }) => key === "triangles")?.runtimeLimit, undefined);
  assert.equal(pc.findings.find(({ key }) => key === "expression_budget")?.sdkLimit, "upload");
  assert.equal(pc.findings.find(({ key }) => key === "mesh_upload_read_write")?.sdkLimit, "upload");
  assert.equal(pc.findings.find(({ key }) => key === "menu_capacity")?.sdkLimit, "menu");
  assert.throws(() => parseAvatarHealth(withLimits + "\nM|syncedExpressionBits|1", "pc"));
});

test("Avatar local builds use a diagnostic target, coalesce repeated requests, and keep the SDK sizes", async (t) => {
  const app = Fastify();
  t.after(() => app.close());
  const buildTarget = "\nB|0123456789abcdef0123456789abcdef|GlobalObjectId_V1-2-fedcba9876543210fedcba9876543210-101-0";
  let currentFixture = fixture;
  const commands: string[] = [];
  registerAvatarHealthRoutes(app, () => ({
    async connect() { return { url: "http://127.0.0.1:8080/mcp", sid: "fixture", name: "Unity", version: "1" }; },
    async csharp(code) {
      if (code.includes("AV_HEALTH_1")) return currentFixture;
      commands.push(code);
      return code.includes("builder.Build(avatar)") ? "RUNNING" : "DONE|12345678|23456789";
    },
  }));
  const origin = "http://127.0.0.1:7317";
  const call = (path: string, payload: object, requestOrigin = origin) =>
    app.inject({ method: "POST", url: "/api/unity/avatar-health" + path, headers: { host: new URL(origin).host, origin: requestOrigin }, payload });
  const first = (await call("", { platform: "pc" })).json<AvatarHealthReport>();
  assert.equal((await call("/build", { reportId: first.id })).statusCode, 400);
  currentFixture += buildTarget;
  const report = (await call("", { platform: "pc" })).json<AvatarHealthReport>();
  assert.equal(report.canBuildLocally, true);
  const payload = { reportId: report.id };
  assert.equal((await call("/build", payload, "https://other.test")).statusCode, 403);
  assert.equal((await call("/build", payload)).statusCode, 202);
  assert.equal((await call("/build", payload)).statusCode, 202);
  assert.deepEqual((await call("/build-status", payload)).json(), { status: "running" });
  assert.equal(commands.length, 1);
  assert.match(commands[0]!, /builder\.Build\(avatar\)/);
  assert.doesNotMatch(commands[0]!, /BuildAndUpload|BuildAndTest/);
  assert.match(commands[0]!, /PROJECT_MISMATCH/);
  assert.match(commands[0]!, /GlobalObjectId/);
  await new Promise((resolve) => setTimeout(resolve, 1650));
  const built = (await call("/build-status", payload)).json();
  assert.equal(built.status, "succeeded");
  assert.equal(built.downloadBytes, 12345678);
  assert.equal(built.uncompressedBytes, 23456789);
  assert.deepEqual((await call("", { platform: "pc" })).json<AvatarHealthReport>().localBuild, built);
});
