import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  isSopTemplateText,
  MODDING_SOP_WORKFLOWS,
  resolveSopWorkflows,
} from "../../apps/web/src/components/modding/sopWorkflows";
import type { AgentSkill } from "../../apps/web/src/types";

function makeSkill(id: string, name: string): AgentSkill {
  return {
    id,
    name,
    category: "VRChat",
    summary: `${name} summary`,
    content: `# ${name}`,
    triggers: [],
    builtin: true,
  };
}

describe("MODDING_SOP_WORKFLOWS & resolveSopWorkflows", () => {
  test("covers the 4 core VRChat modding SOPs backed by verified builtin skill IDs", () => {
    const ids = MODDING_SOP_WORKFLOWS.map((w) => w.id);
    assert.deepEqual(ids, [
      "ma-outfit-align",
      "liltoon-batch-fix",
      "physbone-perf-downgrade",
      "expression-menu-gen",
    ]);

    const skillMap = new Map(MODDING_SOP_WORKFLOWS.map((w) => [w.id, w.skillIds]));
    assert.deepEqual(skillMap.get("ma-outfit-align"), ["modular-avatar", "vrc-outfit-fitting-clipping"]);
    assert.deepEqual(skillMap.get("liltoon-batch-fix"), ["liltoon-shader-setup"]);
    assert.deepEqual(skillMap.get("physbone-perf-downgrade"), ["vrc-physbone-optimize"]);
    assert.deepEqual(skillMap.get("expression-menu-gen"), ["vrc-expressions-fx"]);
  });

  test("resolves localized labels, descriptions, prompts, and locale fallbacks", () => {
    const skills: AgentSkill[] = [
      makeSkill("modular-avatar", "Modular Avatar"),
      makeSkill("vrc-outfit-fitting-clipping", "Outfit Fitting"),
      makeSkill("liltoon-shader-setup", "lilToon Setup"),
      makeSkill("vrc-physbone-optimize", "PhysBone Optimize"),
      makeSkill("vrc-expressions-fx", "Expressions FX"),
    ];

    const zh = resolveSopWorkflows(skills, "zh-CN");
    const en = resolveSopWorkflows(skills, "en-GB");
    const ja = resolveSopWorkflows(skills, "ja");
    const fallback = resolveSopWorkflows(skills, "fr-FR");

    assert.equal(zh.length, 4);
    assert.equal(zh[0]!.matchedSkills.length, 2);
    assert.deepEqual(
      zh[0]!.matchedSkills.map((s) => s.id),
      ["modular-avatar", "vrc-outfit-fitting-clipping"],
    );

    // Distinct localized copy across zh-CN / en-US / ja-JP
    assert.notEqual(zh[0]!.label, en[0]!.label);
    assert.notEqual(zh[0]!.label, ja[0]!.label);
    assert.notEqual(en[0]!.prompt, ja[0]!.prompt);
    assert.equal(fallback[0]!.label, zh[0]!.label);
  });

  test("falls back to default skillIds when skill catalog is not yet loaded", () => {
    const resolved = resolveSopWorkflows([], "zh-CN");
    assert.equal(resolved[0]!.matchedSkills.length, 0);
    assert.deepEqual(resolved[0]!.skillIds, ["modular-avatar", "vrc-outfit-fitting-clipping"]);
  });

  test("matches only available skills when catalog partially overlaps", () => {
    const resolved = resolveSopWorkflows([makeSkill("modular-avatar", "Modular Avatar")], "en-US");
    assert.deepEqual(resolved[0]!.skillIds, ["modular-avatar"]);
    assert.equal(resolved[0]!.matchedSkills.length, 1);
  });
});

describe("isSopTemplateText", () => {
  test("recognizes all localized SOP prompts with whitespace trimming and rejects custom text", () => {
    for (const locale of ["zh-CN", "en-US", "ja-JP"]) {
      for (const wf of resolveSopWorkflows([], locale)) {
        assert.equal(isSopTemplateText(wf.prompt), true);
        assert.equal(isSopTemplateText(`  \n${wf.prompt}\n  `), true);
        assert.equal(isSopTemplateText(`${wf.prompt}\n\nAdditional notes: hair clips`), false);
      }
    }
    assert.equal(isSopTemplateText(""), false);
    assert.equal(isSopTemplateText("帮我看看头发穿模"), false);
  });
});
