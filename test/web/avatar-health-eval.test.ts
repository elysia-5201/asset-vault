import assert from "node:assert/strict";
import { test } from "node:test";
import {
  evaluateAvatarMetric, summarizeAvatarHealth, type AvatarHealthReport,
} from "../../apps/web/src/shared/avatar-health";

const MB = 1024 * 1024;

function makeReport(overrides: Partial<AvatarHealthReport> = {}): AvatarHealthReport {
  return {
    id: "r1",
    checkedAt: "2026-12-15T00:00:00Z",
    avatarName: "Manuka_Outfit",
    projectName: "manuka",
    location: "Assets/Manuka.prefab",
    platform: "pc",
    editorPlatform: "pc",
    hasDescriptor: true,
    sdkRank: "veryPoor",
    limited: false,
    metrics: [
      { key: "triangles", value: 185_000, rank: "veryPoor", referenceLimit: 70_000 },
      { key: "materialSlots", value: 26, rank: "poor", referenceLimit: 32 },
      { key: "materials", value: 20 },
      { key: "textureBytes", value: 145 * MB },
      { key: "physBones", value: 28, rank: "poor", referenceLimit: 32 },
      { key: "bones", value: 280, rank: "poor", referenceLimit: 400 },
    ],
    findings: [],
    ...overrides,
  };
}

test("PC practical preset treats typical BOOTH PC avatar as normal instead of red Very Poor", () => {
  const report = makeReport();
  const trisPractical = evaluateAvatarMetric(report.metrics[0]!, "pc", "practical");
  const trisOfficial = evaluateAvatarMetric(report.metrics[0]!, "pc", "official");
  assert.equal(trisPractical.practicalLevel, "normal");
  assert.equal(trisPractical.tone, "info");
  assert.equal(trisOfficial.tone, "bad");

  const vramPractical = evaluateAvatarMetric(report.metrics[3]!, "pc", "practical");
  assert.equal(vramPractical.practicalLevel, "normal");

  const summary = summarizeAvatarHealth(report, "practical");
  assert.equal(summary.tone, "ok");
  assert.equal(summary.extremeCount, 0);
  assert.equal(summary.tips[0]?.id, "healthy");
});

test("PC practical preset highlights real bottlenecks (high VRAM, high tris, upload blockers)", () => {
  const heavy = makeReport({
    metrics: [
      { key: "triangles", value: 520_000, rank: "veryPoor", referenceLimit: 70_000 },
      { key: "materialSlots", value: 72, rank: "veryPoor", referenceLimit: 32 },
      { key: "textureBytes", value: 420 * MB },
      { key: "physBones", value: 80, rank: "veryPoor", referenceLimit: 32 },
    ],
    findings: [{
      key: "missing_scripts",
      area: "assets",
      severity: "error",
      title: "组件脚本丢失",
      advice: "检查 Missing Script",
      count: 2,
      examples: [],
    }],
  });
  const summary = summarizeAvatarHealth(heavy, "practical");
  assert.equal(summary.tone, "bad");
  assert.equal(summary.blockers, 2);
  assert.equal(summary.extremeCount, 4);
  const tipIds = summary.tips.map((t) => t.id);
  assert.deepEqual(tipIds, ["blockers", "vram", "tris", "slots", "physbones"]);
});

test("Mobile platform always uses official Quest thresholds", () => {
  const mobile = makeReport({
    platform: "mobile",
    editorPlatform: "mobile",
    metrics: [
      { key: "triangles", value: 25_000, rank: "veryPoor", referenceLimit: 20_000 },
      { key: "textureBytes", value: 45 * MB },
    ],
  });
  const summary = summarizeAvatarHealth(mobile, "practical");
  assert.equal(summary.tone, "bad");
  assert.equal(summary.extremeCount, 2);
});
