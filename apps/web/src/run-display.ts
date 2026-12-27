/**
 * 工作台展示语义（纯函数，可单测）：run 结论 / 计划徽章 tone / GUID 计数文案 / 控制台原因。
 *
 * 三条纪律：
 * 1. 「计划已执行（executed）」只表示导入命令已发、验证阶段已收尾，**不等于验证通过**；
 *    计划徽章的 tone 在 executed 时必须由同一 plan 的最近 run 派生。
 * 2. 单元数（total/verified/partial_success/...）与 GUID 数（checked/expected/found/missing）**分开**展示。
 * 3. 后端没给的数字是未知（null），展示成「未提供」，绝不写成 0；显式 0 保留；sampled 不得声称全量。
 */
import type { PlanLatestRun, RunCounts, VerificationStats } from "./types";
import { tHelper } from "./i18n/modules/helpers";

export type Tone = "ok" | "warn" | "bad" | "busy" | "muted" | "violet" | "";

/** run 状态 → 本地化文案（后端 import_runs.status 原值，不新增状态）。 */
export const RUN_STATE_LABEL: Record<string, string> = {
  get planned() { return tHelper("run.state.planned"); },
  get running() { return tHelper("run.state.running"); },
  get importing() { return tHelper("run.state.importing"); },
  get import_command_completed() { return tHelper("run.state.import_command_completed"); },
  get verifying() { return tHelper("run.state.verifying"); },
  get verified() { return tHelper("run.state.verified"); },
  get partial_success() { return tHelper("run.state.partial_success"); },
  get failed() { return tHelper("run.state.failed"); },
  get unknown() { return tHelper("run.state.unknown"); },
  get cancelled() { return tHelper("run.state.cancelled"); },
  get interrupted() { return tHelper("run.state.interrupted"); },
};
export const RUN_STATE_TONE: Record<string, Tone> = {
  planned: "muted", running: "busy", importing: "busy", import_command_completed: "busy", verifying: "busy",
  verified: "ok", partial_success: "warn", failed: "bad", unknown: "warn", cancelled: "muted", interrupted: "warn",
};

export const VERIFICATION_SCOPE_LABEL: Record<string, string> = {
  get full() { return tHelper("run.scope.full"); },
  get all() { return tHelper("run.scope.all"); },
  get sampled() { return tHelper("run.scope.sampled"); },
};

/** GUID 存在性的边界说明（不得被读成「资产可用」）。 */
export const GUID_SCOPE_NOTE = tHelper("run.guidScopeNote");
export function guidScopeNote(): string { return tHelper("run.guidScopeNote"); }

function numText(n: number | null | undefined): string { return n === null || n === undefined ? tHelper("run.unset") : String(n); }

/**
 * verification_scope + checked/expected/found/missing → 一行可读文案。
 * 计数未知显示「未提供」；sampled 追加「不是全量」的限定。
 */
export function verificationText(v: VerificationStats | null | undefined): string {
  if (!v) return "";
  const hasAny = v.scope !== "" || v.checked !== null || v.expected !== null || v.found !== null || v.missing !== null;
  if (!hasAny) return "";
  const scope = VERIFICATION_SCOPE_LABEL[v.scope] ?? (v.scope || tHelper("run.scope.unknown"));
  let s = tHelper("run.verificationSummary", {
    scope,
    checked: numText(v.checked),
    expected: numText(v.expected),
    found: numText(v.found),
    missing: numText(v.missing),
  });
  if (v.scope === "sampled") s += tHelper("run.verificationSampledSuffix");
  return s;
}

/** 单元计数一行（与 GUID 覆盖分开写）。 */
export function runCountsText(c: RunCounts | null | undefined): string {
  if (!c) return "";
  return tHelper("run.countsSummary", {
    total: numText(c.total),
    verified: numText(c.verified),
    partialSuccess: numText(c.partialSuccess),
    failed: numText(c.failed),
    unknown: numText(c.unknown),
    cancelled: numText(c.cancelled),
  });
}

/** 控制台 error 条数 + GUID 缺失数（都不冒充 0）。 */
export function consoleErrorCauseText(errors: string[] | null | undefined, missing: number | null | undefined): string {
  const head = errors === null || errors === undefined
    ? tHelper("run.consoleUnset")
    : tHelper("run.consoleErrors", { count: errors.length });
  const tail = missing === null || missing === undefined
    ? tHelper("run.guidMissingUnset")
    : tHelper("run.guidMissingCount", { count: missing > 0 ? missing : 0 });
  return tHelper("run.causeJoin", { head, tail });
}

export interface RunVerdict {
  key: "verified" | "partial" | "failed" | "unknown" | "cancelled" | "inflight" | "none" | "other";
  label: string;
  tone: Tone;
}

/** run 结论：verified/partial/failed/unknown 分别清楚；无 run 保守未知，不当通过。 */
export function runVerdictOf(status: string | null | undefined): RunVerdict {
  const s = status ?? "";
  if (s === "verified") return { key: "verified", label: tHelper("run.verdict.verified"), tone: "ok" };
  if (s === "partial_success") return { key: "partial", label: tHelper("run.verdict.partial"), tone: "warn" };
  if (s === "failed") return { key: "failed", label: tHelper("run.verdict.failed"), tone: "bad" };
  if (s === "unknown") return { key: "unknown", label: tHelper("run.verdict.unknown"), tone: "warn" };
  if (s === "cancelled") return { key: "cancelled", label: tHelper("run.verdict.cancelled"), tone: "muted" };
  if (["planned", "running", "importing", "import_command_completed", "verifying"].includes(s)) {
    return { key: "inflight", label: RUN_STATE_LABEL[s] ?? tHelper("run.state.running"), tone: "busy" };
  }
  if (!s) return { key: "none", label: tHelper("run.verdict.none"), tone: "muted" };
  return { key: "other", label: RUN_STATE_LABEL[s] ?? s, tone: "muted" };
}

/** 计划状态 → 本地化文案（executed 只说「已执行」）。 */
export const PLAN_STATE_LABEL: Record<string, string> = {
  get ready() { return tHelper("run.plan.ready"); },
  get running() { return tHelper("run.plan.running"); },
  get executed() { return tHelper("run.plan.executed"); },
  get failed() { return tHelper("run.plan.failed"); },
  get blocked() { return tHelper("run.plan.blocked"); },
  get unknown() { return tHelper("run.plan.unknown"); },
  get cancelled() { return tHelper("run.plan.cancelled"); },
};

/**
 * 计划徽章 tone：executed 必须由同一 plan 的最近 run 派生，不能恒绿；
 * 其它状态沿用后端语义。
 */
export function planToneOf(plan: { state: string; latestRun: PlanLatestRun | null }): Tone {
  switch (plan.state) {
    case "executed": return runVerdictOf(plan.latestRun?.status ?? "").tone;
    case "ready": return "warn";
    case "running": return "busy";
    case "failed": return "bad";
    case "blocked": return "bad";
    case "unknown": return "warn";
    default: return "muted";
  }
}
