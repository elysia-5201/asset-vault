import type { AgentSkill } from "../../types";
import type { ResolvedLocale } from "../../i18n/types";
import { tWorkbench, workbenchMessages } from "../../i18n/modules/workbench";

type WorkbenchKey = keyof typeof workbenchMessages;

export interface ModdingSopWorkflowDef {
  id: string;
  icon: string;
  skillIds: string[];
  labelKey: WorkbenchKey;
  descKey: WorkbenchKey;
  promptKey: WorkbenchKey;
}

export interface ResolvedSopWorkflow {
  id: string;
  icon: string;
  skillIds: string[];
  matchedSkills: AgentSkill[];
  label: string;
  desc: string;
  prompt: string;
}

export const MODDING_SOP_WORKFLOWS: ModdingSopWorkflowDef[] = [
  {
    id: "ma-outfit-align",
    icon: "👗",
    skillIds: ["modular-avatar", "vrc-outfit-fitting-clipping"],
    labelKey: "ag.sop.maOutfit.label",
    descKey: "ag.sop.maOutfit.desc",
    promptKey: "ag.sop.maOutfit.prompt",
  },
  {
    id: "liltoon-batch-fix",
    icon: "🎨",
    skillIds: ["liltoon-shader-setup"],
    labelKey: "ag.sop.liltoonFix.label",
    descKey: "ag.sop.liltoonFix.desc",
    promptKey: "ag.sop.liltoonFix.prompt",
  },
  {
    id: "physbone-perf-downgrade",
    icon: "⚡",
    skillIds: ["vrc-physbone-optimize"],
    labelKey: "ag.sop.physbonePerf.label",
    descKey: "ag.sop.physbonePerf.desc",
    promptKey: "ag.sop.physbonePerf.prompt",
  },
  {
    id: "expression-menu-gen",
    icon: "😊",
    skillIds: ["vrc-expressions-fx"],
    labelKey: "ag.sop.exprMenu.label",
    descKey: "ag.sop.exprMenu.desc",
    promptKey: "ag.sop.exprMenu.prompt",
  },
];

function normalizeSopLocale(locale: string): ResolvedLocale {
  if (locale === "en-US" || locale === "ja-JP" || locale === "zh-CN") {
    return locale;
  }
  if (locale.startsWith("ja")) return "ja-JP";
  if (locale.startsWith("en")) return "en-US";
  return "zh-CN";
}

export function resolveSopWorkflows(skills: AgentSkill[], locale: string): ResolvedSopWorkflow[] {
  const loc = normalizeSopLocale(locale);
  const byId = new Map(skills.map((s) => [s.id, s]));
  return MODDING_SOP_WORKFLOWS.map((def) => {
    const matchedSkills = def.skillIds
      .map((id) => byId.get(id))
      .filter((s): s is AgentSkill => Boolean(s));
    const resolvedIds =
      matchedSkills.length > 0 ? matchedSkills.map((s) => s.id) : def.skillIds;
    return {
      id: def.id,
      icon: def.icon,
      skillIds: resolvedIds,
      matchedSkills,
      label: tWorkbench(def.labelKey, undefined, loc),
      desc: tWorkbench(def.descKey, undefined, loc),
      prompt: tWorkbench(def.promptKey, undefined, loc),
    };
  });
}

const ALL_SOP_PROMPTS = new Set(
  MODDING_SOP_WORKFLOWS.flatMap((w) =>
    Object.values(workbenchMessages[w.promptKey]).map((p) => p.trim()),
  ),
);

export function isSopTemplateText(text: string): boolean {
  return ALL_SOP_PROMPTS.has(text.trim());
}
