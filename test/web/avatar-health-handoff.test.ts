import { describe, it } from "node:test";
import assert from "node:assert/strict";
import type { AvatarHealthFinding, AvatarHealthReport } from "@core/avatar-health";
import {
  buildFindingFixPrompt,
  buildReportFixPrompt,
  recommendSkillsForFinding,
} from "../../apps/web/src/components/modding/avatarHealthHandoff";

const baseReport: AvatarHealthReport = {
  id: "rep-1",
  checkedAt: "2027-01-01T00:00:00Z",
  avatarName: "Kikyo",
  projectName: "VRChat_Kikyo",
  location: "Assets/Scenes/Main.unity",
  platform: "pc",
  editorPlatform: "pc",
  hasDescriptor: true,
  sdkRank: "poor",
  limited: false,
  metrics: [],
  findings: [],
};

function makeFinding(overrides: Partial<AvatarHealthFinding>): AvatarHealthFinding {
  return {
    key: "empty_material",
    area: "assets",
    severity: "warning",
    title: "Renderer has empty material slot",
    advice: "Check submesh material.",
    count: 2,
    examples: [
      { path: "Kikyo/Outfit/Dress", detail: "Slot 1 is null" },
      { path: "Kikyo/Outfit/Ribbon", detail: "Slot 0 is null" },
    ],
    ...overrides,
  };
}

describe("recommendSkillsForFinding", () => {
  it("maps modular, expression, physbone, shader, and upload findings to built-in skill IDs", () => {
    assert.deepEqual(
      recommendSkillsForFinding(makeFinding({ key: "ma_armature_missing", area: "modular" })),
      ["modular-avatar"],
    );
    assert.deepEqual(
      recommendSkillsForFinding(makeFinding({ key: "expression_budget", area: "expressions" })),
      ["vrc-expressions-fx"],
    );
    assert.deepEqual(
      recommendSkillsForFinding(makeFinding({ key: "bone_outside", area: "rig" })),
      ["vrc-physbone-optimize"],
    );
    assert.deepEqual(
      recommendSkillsForFinding(makeFinding({ key: "empty_material", area: "assets" })),
      ["liltoon-shader-setup"],
    );
    assert.deepEqual(
      recommendSkillsForFinding(makeFinding({ key: "mesh_upload_read_write", area: "assets", sdkLimit: "upload" })),
      ["vrc-preupload-audit"],
    );
  });
});

describe("buildFindingFixPrompt", () => {
  it("builds localized prompts with concrete example paths across zh-CN, en-US, and ja-JP", () => {
    const finding = makeFinding({
      examples: Array.from({ length: 9 }, (_, i) => ({
        path: `Kikyo/Part_${i}`,
        detail: `Detail ${i}`,
      })),
    });

    const zh = buildFindingFixPrompt(baseReport, { finding, title: "渲染器有空材质槽", advice: "检查材质" }, "zh-CN");
    assert.match(zh, /Kikyo/);
    assert.match(zh, /Kikyo\/Part_0/);
    assert.match(zh, /Kikyo\/Part_5/);
    assert.doesNotMatch(zh, /Kikyo\/Part_6/);

    const en = buildFindingFixPrompt(baseReport, { finding, title: "Empty material slot", advice: "Check material" }, "en-US");
    assert.match(en, /Avatar Health/i);
    assert.match(en, /Kikyo\/Part_0/);

    const ja = buildFindingFixPrompt(baseReport, { finding, title: "空のマテリアルスロット", advice: "マテリアル確認" }, "ja-JP");
    assert.match(ja, /Kikyo/);
    assert.match(ja, /Kikyo\/Part_0/);
  });
});

describe("buildReportFixPrompt", () => {
  it("prioritizes upload blockers over errors and warnings, ignores info when actionable issues exist, and deduplicates skills", () => {
    const infoFinding = makeFinding({ key: "duplicate_material", severity: "info", count: 5 });
    const warnFinding = makeFinding({ key: "ma_menu_missing", area: "modular", severity: "warning", count: 1 });
    const uploadFinding = makeFinding({
      key: "mesh_upload_read_write",
      area: "assets",
      severity: "error",
      sdkLimit: "upload",
      count: 1,
      examples: [{ path: "Assets/Kikyo/Body.fbx", detail: "Read/Write off" }],
    });

    const res = buildReportFixPrompt(
      baseReport,
      [
        { finding: infoFinding, title: "Duplicate materials", advice: "Share" },
        { finding: warnFinding, title: "MA Menu missing", advice: "Fix MA" },
        { finding: uploadFinding, title: "Mesh Read/Write off", advice: "Enable RW" },
      ],
      "en-US",
    );

    const uploadIdx = res.prompt.indexOf("Mesh Read/Write off");
    const warnIdx = res.prompt.indexOf("MA Menu missing");
    assert.ok(uploadIdx >= 0 && warnIdx > uploadIdx, "upload blocker should come before warning");
    assert.equal(res.prompt.includes("Duplicate materials"), false, "info finding skipped when errors/warnings exist");
    assert.ok(res.skillIds.includes("vrc-preupload-audit"));
    assert.ok(res.skillIds.includes("modular-avatar"));
  });
});
