import type { AvatarHealthFinding, AvatarHealthReport } from "@core/avatar-health";
import type { ResolvedLocale } from "../../i18n/types";
import { tWorkbench } from "../../i18n/modules/workbench";

export type PendingAgentPrompt = {
  prompt: string;
  skillIds?: string[];
  seq: number;
};

export interface LocalizedFindingInput {
  finding: AvatarHealthFinding;
  title: string;
  advice: string;
}

const MAX_FINDING_EXAMPLES = 6;
const MAX_REPORT_FINDINGS = 8;
const MAX_RECOMMENDED_SKILLS = 3;

function normalizeLocale(locale: string): ResolvedLocale {
  if (locale === "en-US" || locale === "ja-JP" || locale === "zh-CN") {
    return locale;
  }
  if (locale.startsWith("ja")) return "ja-JP";
  if (locale.startsWith("en")) return "en-US";
  return "zh-CN";
}

export function recommendSkillsForFinding(finding: AvatarHealthFinding): string[] {
  const skills: string[] = [];
  const key = finding.key.toLowerCase();

  if (finding.area === "modular" || key.startsWith("ma_")) {
    skills.push("modular-avatar");
  }
  if (finding.area === "expressions" || finding.area === "animation" || key.includes("expression") || key.includes("menu") || key.includes("animator")) {
    skills.push("vrc-expressions-fx");
  }
  if (key.includes("physbone") || key.includes("collider") || key.includes("bone") || finding.area === "rig") {
    skills.push("vrc-physbone-optimize");
  }
  if (key.includes("shader") || key.includes("material") || key.includes("pink") || key.includes("liltoon") || key.includes("texture")) {
    skills.push("liltoon-shader-setup");
  }
  if (finding.sdkLimit === "upload" || skills.length === 0) {
    skills.push("vrc-preupload-audit");
  }

  return Array.from(new Set(skills)).slice(0, MAX_RECOMMENDED_SKILLS);
}

export function recommendSkillsForFindings(findings: AvatarHealthFinding[]): string[] {
  const seen = new Set<string>();
  const ordered: string[] = [];
  const hasUploadBlocker = findings.some((f) => f.sdkLimit === "upload");

  if (hasUploadBlocker || findings.length >= 2) {
    seen.add("vrc-preupload-audit");
    ordered.push("vrc-preupload-audit");
  }

  for (const finding of findings) {
    for (const id of recommendSkillsForFinding(finding)) {
      if (!seen.has(id)) {
        seen.add(id);
        ordered.push(id);
      }
      if (ordered.length >= MAX_RECOMMENDED_SKILLS) return ordered;
    }
  }
  return ordered;
}

function severityRank(finding: AvatarHealthFinding): number {
  if (finding.sdkLimit === "upload") return 0;
  if (finding.severity === "error") return 1;
  if (finding.severity === "warning") return 2;
  return 3;
}

function formatExamplesBlock(finding: AvatarHealthFinding, loc: ResolvedLocale): string {
  const examples = finding.examples
    .slice(0, MAX_FINDING_EXAMPLES)
    .map((sample) => {
      const parts = [sample.path?.trim(), sample.detail?.trim()].filter(Boolean);
      return parts.length > 0 ? `- ${parts.join(" — ")}` : "";
    })
    .filter(Boolean);

  if (examples.length === 0) return "";
  const header = tWorkbench("ah.handoffExamplesHeader", undefined, loc);
  return `\n${header}\n${examples.join("\n")}`;
}

export function buildFindingFixPrompt(
  report: AvatarHealthReport,
  input: LocalizedFindingInput,
  locale: string,
): string {
  const loc = normalizeLocale(locale);
  const { finding, title, advice } = input;
  const platformLabel = report.platform === "mobile" ? "Mobile / Quest" : "PC";
  const examplesBlock = formatExamplesBlock(finding, loc);

  return tWorkbench(
    "ah.handoffFindingPrompt",
    {
      avatar: report.avatarName,
      project: report.projectName,
      platform: platformLabel,
      location: report.location,
      title,
      count: finding.count,
      advice,
      examples: examplesBlock,
    },
    loc,
  ).trim();
}

export function buildReportFixPrompt(
  report: AvatarHealthReport,
  items: LocalizedFindingInput[],
  locale: string,
): { prompt: string; skillIds: string[] } {
  const loc = normalizeLocale(locale);
  const platformLabel = report.platform === "mobile" ? "Mobile / Quest" : "PC";
  const actionable = items.filter((item) => item.finding.severity === "error" || item.finding.severity === "warning");
  const pool = actionable.length > 0 ? actionable : items;
  const sorted = [...pool]
    .sort((a, b) => severityRank(a.finding) - severityRank(b.finding) || b.finding.count - a.finding.count)
    .slice(0, MAX_REPORT_FINDINGS);

  const lines = sorted.map((item, idx) => {
    const samplePaths = item.finding.examples
      .slice(0, 3)
      .map((ex) => ex.path?.trim())
      .filter(Boolean);
    const pathSuffix = samplePaths.length > 0 ? ` (${samplePaths.join(", ")})` : "";
    const tag = item.finding.sdkLimit === "upload"
      ? "[UPLOAD BLOCKER]"
      : `[${item.finding.severity.toUpperCase()}]`;
    return `${idx + 1}. ${tag} ${item.title} ×${item.finding.count}${pathSuffix}`;
  });

  const prompt = tWorkbench(
    "ah.handoffReportPrompt",
    {
      avatar: report.avatarName,
      project: report.projectName,
      platform: platformLabel,
      location: report.location,
      issues: lines.join("\n"),
    },
    loc,
  ).trim();

  return {
    prompt,
    skillIds: recommendSkillsForFindings(sorted.map((s) => s.finding)),
  };
}
