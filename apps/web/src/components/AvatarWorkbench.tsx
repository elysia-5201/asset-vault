import { useEffect, useId, useMemo, useRef, useState } from "react";
import { normalizePath } from "@core/pathnorm";
import {
  analyzeWorkbenchItem, confirmImportPlan, createImportPlans, describeError, downloadImportRunReport, executeImportPlan, getImportPlan, getImportRun, getInventoryItems,
  checkImportRunLocations, getJob, instantiateUnityPrefab, listImportPlans, locateImportRunAsset, mediaUrl, pingUnityAsset, retryImportRunFolderRename, scanAllWorkbench, workbenchAvatars, workbenchItems, type ImportLocationStatus,
} from "../api";
import { getProjectTimelineJob, listProjectSnapshots, registerTimelineProject, startProjectTimelineJob } from "../project-timeline-api";
import type { ImportPlan, PlanLatestRun, ImportRun, ImportRunUnit, WorkbenchAvatar, WorkbenchItem } from "../types";
import { mapFocusToUnits, sameSlot, type WorkbenchFocus } from "../workbench-focus";
import { defaultLoadoutPackage, loadLoadoutPackages, type LoadoutPackages, type LoadoutWorkbenchScope } from "../loadout-workbench";
import {
  GUID_SCOPE_NOTE, PLAN_STATE_LABEL, RUN_STATE_TONE, VERIFICATION_SCOPE_LABEL, consoleErrorCauseText, planToneOf,
  runCountsText, runVerdictOf, verificationText,
} from "../run-display";
import { formatDate, shortenPath } from "../util";
import { useI18n } from "../i18n";
import { tWorkbench, useWorkbenchT } from "../i18n/modules/workbench";
import type { UnityLiveStatus } from "../use-unity-live-status";
import { Badge, Spinner, useDebounced } from "./ui";

// 计划/校验的文案与 tone 规则放在纯函数模块（run-display）里，这里原样再导出，保持既有调用方/smoke 不变。
export { PLAN_STATE_LABEL, VERIFICATION_SCOPE_LABEL, verificationText };

/** 互斥槽位规则在 workbench-focus（纯函数，可单测）里；这里原样再导出，保持既有调用方/smoke 不变。 */
export { sameSlot } from "../workbench-focus";

/**
 * Avatar 素材工作台（task-39）。
 *
 * 定位：面向「这个 Avatar 我要导入哪些素材」的一次性工作台 —— 选 Avatar → 看证据/策略 →
 * 勾选进「导入清单」→ 选 Unity 工程 → 生成**导入计划**（只读预检）→ 确认 → 轮询每单元执行状态。
 *
 * 纪律：
 * - **不自造第二套状态**：计划/执行状态全部来自后端（planned / importing / import_command_completed /
 *   verifying / verified / partial_success / failed / unknown），这里只做标签与配色映射、原样展示。
 * - **suggested 不默认入计划**：建议项一律未勾选，必须用户显式勾选才会进入 confirm 的 unitIds。
 * - **mixed 必须显式警告**：混合整包会把其它 Avatar 的资源一起导入，卡片与计划两处都要提示。
 * - 选择冲突仅涉及互斥变体或重复包路径，一个归档里的独立包可以一起导入。
 */

type Tone = "ok" | "warn" | "bad" | "busy" | "muted" | "violet" | "";

/** 混合整包风险文案（前后端可能各自给；前端兜底文案就在这里，smoke 断言它）。 */
export const MIXED_WARNING = "混合整包：将完整导入，其他 Avatar 的资源也可能被一并导入";

/** policy 字面量与后端 asset_units.policy 一致（旧值保留映射，读到就原样显示）。 */
export const POLICY_LABEL: Record<string, string> = {
  single_unitypackage: "独立包",
  mixed_unitypackage: "混合整包",
  unknown_structure: "结构未知",
  standalone: "独立包", multi_package: "多包容器", mixed: "混合整包", unknown: "策略未知",
};
export const LEVEL_LABEL: Record<string, string> = {
  confirmed: "已确认", probable: "可能", unknown: "未知",
  strong: "强证据", weak: "弱证据", none: "无证据",
};
export const LEVEL_TONE: Record<string, Tone> = {
  confirmed: "ok", probable: "busy", unknown: "muted",
  strong: "busy", weak: "warn", none: "muted",
};
/** 执行单元状态 → 中文。键集合与后端契约一致，不增不减。 */
export const UNIT_STATE_LABEL: Record<string, string> = {
  planned: "待执行",
  importing: "导入中",
  import_command_completed: "导入命令已完成",
  verifying: "校验中",
  verified: "已校验",
  partial_success: "部分成功",
  failed: "失败",
  unknown: "未知",
  cancelled: "已取消",
  // 计划项（import_plan_items.status）也用同一张表；不新增状态，只是给后端已有值配文案
  pending: "待导入",
  suggested: "建议（待确认）",
};
export const UNIT_STATE_TONE: Record<string, Tone> = {
  planned: "muted", importing: "busy", import_command_completed: "busy",
  verifying: "busy", verified: "ok", partial_success: "warn", failed: "bad", unknown: "warn", cancelled: "muted",
};

// PLAN_STATE_LABEL 由 run-display 提供（executed = 「已执行」，不等于验证通过）；这里只保留终态常量。
/** 计划的终态（**只用于决定停止轮询**；值来自后端，不新增状态）。 */
const PLAN_TERMINAL_STATES = ["executed", "failed", "blocked"];

// ---------------- 风险/校验（v0.7.1 导入可靠性） ----------------
/** 风险状态文案（后端 risk_state：clear/warning/blocked/unknown）。 */
export const RISK_LABEL: Record<string, string> = {
  clear: "风险扫描通过", warning: "有风险提示（需确认）", blocked: "禁止执行", unknown: "风险未知（需确认）",
};
export const RISK_TONE: Record<string, Tone> = {
  clear: "ok", warning: "warn", blocked: "bad", unknown: "warn",
};
/** 最多展示多少条命中（更多只给"还有 N 条"）。 */
export const RISK_HIT_LIMIT = 20;
/** unknown 执行状态必须给出的警告文案（不自动重试）。 */
export const UNKNOWN_STATE_HINT = "结果未知：可能已产生副作用，请先在 Unity 工程中核对，不要直接重试";
// verificationText / VERIFICATION_SCOPE_LABEL 由 run-display 提供（计数未知 = 「未提供」，不是 0）。
/** 只有 failed 的计划才允许重建（unknown 必须先人工核对）。 */
export function canRebuildPlan(state: string): boolean { return state === "failed"; }

/** 仍在推进的单元状态（**只用来决定要不要继续轮询**，不是状态机、不推断转移）。 */
const IN_FLIGHT_UNIT_STATES = ["planned", "importing", "import_command_completed", "verifying"];
export function isRunBusy(run: ImportRun | null): boolean {
  return !!run && run.units.some((u) => IN_FLIGHT_UNIT_STATES.includes(u.state));
}

/** 勾选/取消勾选（互斥在「勾选新项」时生效：同槽位的旧项会被替换掉；不可导入的单元一律拒绝）。 */
export function togglePick(plan: WorkbenchItem[], unit: WorkbenchItem): WorkbenchItem[] {
  if (plan.some((u) => u.unitId === unit.unitId)) return plan.filter((u) => u.unitId !== unit.unitId);
  if (!unit.importable) return plan;
  const rest = plan.filter((u) => !sameSlot(u, unit));
  return [...rest, unit];
}

/** 清单里任意一项是 mixed → 需要显示整包风险。 */
export function anyMixed(units: { mixed: boolean }[]): boolean {
  return units.some((u) => u.mixed);
}

/** 空态按钮文案（smoke 断言用）。 */
export const SCAN_ALL_LABEL = "扫描全部结构";

/**
 * Avatar 列表为空时的兜底：用 Unity 工程里认出的 projectAvatar 造一条伪 Avatar。
 * 起因：/workbench/avatars 只返回「有条目单元证据」的头像；工程里已识别的头像可能还没扫过结构，
 * 于是左侧空空、用户以为探测失败。
 */
export function fallbackAvatarOf(pa: { id: number; name: string }): WorkbenchAvatar {
  return {
    id: pa.id, name: pa.name, kind: null, owned: 0, coverPath: null,
    counts: { total: 0, confirmed: 0, probable: 0, unknown: 0, mixed: 0 },
  };
}

/** 选中规则：列表非空用列表第一条；列表为空但有 Unity 兜底头像就用它。 */
export function pickAvatarId(list: { id: number }[], fallback: { id: number } | null | undefined): number | null {
  if (list.length) return list[0].id;
  return fallback ? fallback.id : null;
}

/** units=0 的空态：解释 + 「扫描全部结构」按钮（导出以便 SSR/单测断言）。 */
const POLICY_KEY = {
  single_unitypackage: "aw.policy.single_unitypackage",
  mixed_unitypackage: "aw.policy.mixed_unitypackage",
  unknown_structure: "aw.policy.unknown_structure",
  standalone: "aw.policy.standalone",
  multi_package: "aw.policy.multi_package",
  mixed: "aw.policy.mixed",
  unknown: "aw.policy.unknown",
} as const;
const LEVEL_KEY = {
  confirmed: "aw.level.confirmed", probable: "aw.level.probable", unknown: "aw.level.unknown",
  strong: "aw.level.strong", weak: "aw.level.weak", none: "aw.level.none",
} as const;
const UNIT_STATE_KEY = {
  planned: "aw.unitState.planned", importing: "aw.unitState.importing",
  import_command_completed: "aw.unitState.import_command_completed", verifying: "aw.unitState.verifying",
  verified: "aw.unitState.verified", partial_success: "aw.unitState.partial_success",
  failed: "aw.unitState.failed", unknown: "aw.unitState.unknown", cancelled: "aw.unitState.cancelled",
  pending: "aw.unitState.pending", suggested: "aw.unitState.suggested",
} as const;
const RISK_KEY = {
  clear: "aw.risk.clear", warning: "aw.risk.warning", blocked: "aw.risk.blocked", unknown: "aw.risk.unknown",
} as const;
const PROJECT_CHANGE_KEY = {
  new: "aw.change.new", existing: "aw.change.existing", moved: "aw.change.moved",
  occupied: "aw.change.occupied", parent_file: "aw.change.parent_file",
} as const;

export function UnitsEmptyState(props: {
  scanning: boolean;
  onScanAll: () => void;
  avatarName?: string | null;
  fallbackFromUnity?: boolean;
}) {
  const tw = useWorkbenchT();
  return (
    <div className="empty" style={{ display: "flex", flexDirection: "column", gap: "6px", alignItems: "center" }}>
      <div>{props.avatarName ? tw("aw.emptyUnitsFor", { name: props.avatarName }) : tw("aw.emptyUnits")}</div>
      <div className="hint">
        {props.fallbackFromUnity
          ? tw("aw.emptyFromUnity")
          : tw("aw.emptyAnalyzeHint")}
      </div>
      <button className="btn primary" onClick={props.onScanAll} disabled={props.scanning}>
        {props.scanning ? tw("aw.scanning") : tw("aw.scanAllLabel")}
      </button>
      <div className="hint">{tw("aw.onlyMissingHint")}</div>
    </div>
  );
}

/**
 * 计划面板（纯展示，导出供 smoke 直接渲染）。
 * suggested 单元默认不勾选；checks 由父组件持有（confirm 时只发勾选的 unitId）。
 */
export function PlanPanel(props: {
  plan: ImportPlan;
  checks: Record<string, boolean>;
  onToggle: (unitId: string) => void;
  onConfirm: () => void;
  busy: boolean;
  /** 提交执行后拿到的 job 号（202 {jobId, planId}），仅展示。 */
  jobId?: number | null;
  /** 风险提示（warning / unknown）是否已被用户显式确认 */
  riskAck?: boolean;
  onRiskAck?: (v: boolean) => void;
  /** 只有 failed 的计划才允许重建（由父组件判定/传入） */
  onRebuild?: () => void;
}) {
  const tw = useWorkbenchT();
  const { plan } = props;
  const units = plan.units;
  const checkedCount = units.filter((u) => props.checks[u.unitId]).length;
  const suggestedCount = units.filter((u) => u.suggested).length;
  const mixedWarning = plan.mixedWarning ?? (anyMixed(units) ? tw("aw.mixedWarning") : "");
  // 风险扫描：blocked 禁止执行（不提供强制按钮）；warning / unknown 必须显式确认
  const risk = plan.risk;
  const riskState = risk?.state ?? "";
  const riskBlocked = riskState === "blocked" || plan.state === "blocked";
  const needsRiskAck = riskState === "warning" || riskState === "unknown";
  const ackMissing = needsRiskAck && !props.riskAck;
  const canConfirm = !riskBlocked && !ackMissing && checkedCount > 0;
  const hits = (risk?.hits ?? []).slice(0, RISK_HIT_LIMIT);
  const restHits = (risk?.hits?.length ?? 0) - hits.length;
  const ver = plan.verification;
  const riskLabel = riskState in RISK_KEY ? tw(RISK_KEY[riskState as keyof typeof RISK_KEY]) : riskState;

  return (
    <div className="section" style={{ display: "flex", flexDirection: "column", gap: "6px" }}>
      <div className="row" style={{ gap: "6px" }}>
        <b>{tw("aw.planHeading", { id: plan.id })}</b>
        {plan.itemId !== null && plan.itemId !== undefined ? <span className="hint mono">{tw("aw.itemLabel", { id: plan.itemId })}</span> : null}
        {plan.state ? <Badge tone={planToneOf(plan)} title={plan.state}>{PLAN_STATE_LABEL[plan.state] ?? plan.state}</Badge> : null}
        {riskState ? <Badge tone={RISK_TONE[riskState] ?? "muted"} title={"risk_state=" + riskState}>{riskLabel}</Badge> : null}
        <Badge tone={plan.precheck.ok ? "ok" : "warn"}>{plan.precheck.ok ? tw("aw.precheckOk") : tw("aw.precheckWarn")}</Badge>
        {props.jobId !== null && props.jobId !== undefined ? <span className="hint mono">job #{props.jobId}</span> : null}
        <span className="spacer" />
        <span className="hint">{tw("aw.checkedCount", { checked: checkedCount, total: units.length })}</span>
      </div>
      {/* 「已执行」只表示导入命令已发/验证收尾；结论必须来自同一 plan 的最近 run，没有就保守未知 */}
      {plan.state === "executed" || plan.latestRun ? <PlanLatestRunBlock plan={plan} /> : null}
      {plan.precheck.errors.map((e, i) => (
        <div className="err" key={"pe" + i}>{e.code}：{e.message}</div>
      ))}
      {plan.precheck.warnings.map((w, i) => (
        <div className="notice" key={"pw" + i}>{w}</div>
      ))}

      {/* 风险扫描：状态 + 命中文件 + 扫描范围/截断 + 显式确认 */}
      {riskState ? (
        <div className={riskBlocked ? "err" : "notice"} data-risk={riskState}>
          <div className="row" style={{ gap: "6px" }}>
            <b>{riskLabel}</b>
            <span className="hint">
              {tw("aw.scanScope", { scope: risk.scan.scope ?? tw("aw.notProvided") })}
              {risk.scan.truncated ? tw("aw.truncated") : ""}
              {risk.scan.files !== null ? tw("aw.filesCount", { count: risk.scan.files }) : ""}
              {risk.scan.dirs !== null ? tw("aw.dirsCount", { count: risk.scan.dirs }) : ""}
            </span>
          </div>
          {hits.length > 0 && (
            <div className="preview-list" style={{ maxHeight: "16vh", marginTop: "4px" }}>
              {hits.map((h, i) => (
                <div key={i} className="row" style={{ gap: "6px", padding: "2px 6px", fontSize: "11px" }}>
                  <span className="mono" style={{ minWidth: 0, flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={h.path}>{shortenPath(h.path, 64)}</span>
                  <span className="hint">{h.type}</span>
                  <span className="hint">{h.reason}</span>
                </div>
              ))}
            </div>
          )}
          {restHits > 0 && <div className="hint">{tw("aw.moreHits", { count: restHits, limit: RISK_HIT_LIMIT })}</div>}
          {riskBlocked && <div className="hint">{tw("aw.blockedNoForce")}</div>}
          {needsRiskAck && (
            <label className="chk" style={{ marginTop: "4px" }}>
              <input type="checkbox" checked={!!props.riskAck} onChange={(e) => props.onRiskAck?.(e.target.checked)} />
              {tw("aw.riskAckLong")}
            </label>
          )}
        </div>
      ) : (
        <div className="hint">{tw("aw.noRiskScan")}</div>
      )}

      {mixedWarning ? (
        <div className="err" data-warning="mixed">
          {mixedWarning}
        </div>
      ) : null}
      <div className="preview-list" style={{ maxHeight: "24vh" }}>
        {units.map((u) => (
          <label className="row" key={u.unitId} style={{ gap: "6px", padding: "4px 7px", borderBottom: "1px solid var(--line-soft)", fontSize: "12px", cursor: "pointer", alignItems: "center" }}>
            <input
              type="checkbox"
              checked={!!props.checks[u.unitId]}
              onChange={() => props.onToggle(u.unitId)}
            />
            <span style={{ minWidth: 0, flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={u.packagePath ?? u.title}>{u.title}</span>
            {u.suggested && <Badge tone="violet">{tw("aw.badgeSuggested")}</Badge>}
            {u.mixed && <Badge tone="bad">{tw("aw.badgeMixed")}</Badge>}
            <span className="hint">{u.policy in POLICY_KEY ? tw(POLICY_KEY[u.policy as keyof typeof POLICY_KEY]) : u.policy}</span>
            {u.error && <span className="err-text" style={{ fontSize: "11px" }}>{u.error.code}: {u.error.message}</span>}
          </label>
        ))}
        {!units.length && <div className="hint" style={{ padding: "8px" }}>{tw("aw.noUnitsInPlan")}</div>}
      </div>
      {ver ? <div className="hint mono">{tw("aw.verifCoverage", { text: verificationText(ver) })}</div> : null}
      <div className="row" style={{ gap: "6px" }}>
        <button className="btn primary" disabled={props.busy || !canConfirm} onClick={props.onConfirm}
          title={riskBlocked ? tw("aw.blockedNoForce") : ackMissing ? tw("aw.ackFirstHint") : "confirm → execute"}>
          {props.busy ? <Spinner /> : null}{tw("aw.confirmImportN", { count: checkedCount })}
        </button>
        {canRebuildPlan(plan.state) && props.onRebuild ? (
          <button className="btn" disabled={props.busy} onClick={props.onRebuild} title={tw("aw.rebuildTitle")}>{tw("aw.rebuildPlan")}</button>
        ) : null}
        {suggestedCount > 0 && <span className="hint">{tw("aw.suggestedHint")}</span>}
        {ackMissing && <span className="hint">{tw("aw.ackFirstHint")}</span>}
      </div>
    </div>
  );
}

/** 生成计划后的 toast 文案（按条目分组时点明个数；smoke 断言用）。 */
export function plansToastText(count: number, warnCount = 0): string {
  const base = tWorkbench("aw.plansToastBase", { count });
  return warnCount > 0 ? tWorkbench("aw.plansToastWarn", { base, warnCount }) : base;
}

/** 控制台消息最多展示多少条（其余只给条数）。 */
export const CONSOLE_MESSAGE_LIMIT = 20;

/** partial 的中文原因：只说能证的（缺失数 / 控制台条数），不猜根因。 */
export function partialReasonText(lr: PlanLatestRun | null): string {
  if (!lr) return tWorkbench("aw.partialNoRun");
  if (lr.status !== "partial_success") return "";
  const errs = lr.consoleErrors;
  const missing = lr.verification?.missing ?? null;
  if (errs && errs.length > 0 && missing === 0) return tWorkbench("aw.partialErrsNoMissing");
  if (missing !== null && missing > 0) return tWorkbench("aw.partialMissingGuids", { count: missing });
  if (errs === null || missing === null) return tWorkbench("aw.partialCountsUnknown");
  return tWorkbench("aw.partialGeneric");
}

/** 控制台消息（可展开）—— 一律 React 文本，不用 dangerouslySetInnerHTML。 */
function ConsoleMessages(props: { errors: string[] | null | undefined }) {
  const tw = useWorkbenchT();
  const errors = props.errors ?? [];
  if (!errors.length) return null;
  const shown = errors.slice(0, CONSOLE_MESSAGE_LIMIT);
  return (
    <details>
      <summary className="hint" style={{ cursor: "pointer" }}>{tw("aw.consoleErrToggle", { count: errors.length })}</summary>
      <div className="preview-list" style={{ maxHeight: "18vh" }}>
        {shown.map((m, i) => (
          <div key={i} className="hint mono" style={{ padding: "2px 6px", wordBreak: "break-all" }}>{m}</div>
        ))}
      </div>
      {errors.length > shown.length ? <div className="hint">{tw("aw.moreItems", { count: errors.length - shown.length })}</div> : null}
    </details>
  );
}

/** 计划卡上的「最近一次执行」：结论 / 单元计数 / GUID 覆盖 / 控制台原因，与「已执行」分开。 */
export function PlanLatestRunBlock(props: { plan: ImportPlan }) {
  const tw = useWorkbenchT();
  const lr = props.plan.latestRun;
  const verdict = runVerdictOf(lr?.status ?? "");
  if (!lr) {
    return <div className="hint" data-run-verdict="none">{tw("aw.latestRunUnknown")}</div>;
  }
  return (
    <div className="notice" data-run-verdict={verdict.key} style={{ display: "flex", flexDirection: "column", gap: "3px" }}>
      <div className="row" style={{ gap: "6px" }}>
        <span className="hint">{tw("aw.latestRun")}</span>
        <b className="mono">run #{lr.id}</b>
        <Badge tone={verdict.tone} title={"status=" + lr.status}>{verdict.label}</Badge>
        <span className="spacer" />
        <span className="hint">{formatDate(lr.startedAt)}{lr.finishedAt ? " → " + formatDate(lr.finishedAt) : ""}</span>
      </div>
      <div className="hint">{runCountsText(lr.counts)}</div>
      <div className="hint mono">{lr.verification ? tw("aw.guidCoverage", { text: verificationText(lr.verification) }) : tw("aw.guidNotProvided")}</div>
      <div className="hint">{consoleErrorCauseText(lr.consoleErrors, lr.verification?.missing ?? null)}</div>
      {partialReasonText(lr) ? <div className="hint">{partialReasonText(lr)}</div> : null}
      <ConsoleMessages errors={lr.consoleErrors} />
      <div className="hint">{GUID_SCOPE_NOTE}</div>
    </div>
  );
}

/** 执行记录卡：中文结论 + 原始状态原样透传 + 单元/GUID 计数分开 + 控制台消息可查看。 */
export function RunCard(props: { run: ImportRun; onUpdate?: (run: ImportRun) => void }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const run = props.run;
  const verdict = runVerdictOf(run.state);
  const ver = run.verification;
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "4px" }} data-run-verdict={verdict.key}>
      <div className="row" style={{ gap: "6px" }}>
        <b className="mono">run #{run.id}</b>
        <button className="btn tiny" onClick={() => downloadImportRunReport(run.id)}>{t("wb.exportReport")}</button>
        {run.planId > 0 ? <span className="hint mono">{tw("aw.planHeading", { id: run.planId })}</span> : null}
        <Badge tone={verdict.tone} title={"status=" + run.state}>{verdict.label}</Badge>
        <span className="hint mono">{run.state || "—"}</span>
        <span className="spacer" />
        <span className="hint">{formatDate(run.startedAt)}{run.finishedAt ? " → " + formatDate(run.finishedAt) : ""}</span>
      </div>
      {run.error && <div className="err">{run.error.code}：{run.error.message}</div>}
      {run.counts && run.counts.total !== null ? <div className="hint">{runCountsText(run.counts)}</div> : null}
      <div className="hint mono">{ver ? tw("aw.guidCoverage", { text: verificationText(ver) }) : tw("aw.guidNotProvided")}</div>
      <div className="hint">{consoleErrorCauseText(run.consoleErrors, ver?.missing ?? null)}</div>
      {(run.state === "partial_success" || run.state === "unknown") ? (
        <div className="hint">{partialReasonText(run.counts ? { id: run.id, status: run.state, startedAt: run.startedAt, finishedAt: run.finishedAt, verification: ver, consoleErrors: run.consoleErrors, counts: run.counts } : null)}</div>
      ) : null}
      <ConsoleMessages errors={run.consoleErrors} />
      {(run.state === "unknown" || run.units.some((u) => u.state === "unknown")) && (
        <div className="err">{tw("aw.unknownStateHint")}</div>
      )}
      {run.units.map((u) => (
        <div key={u.unitId}>
          <div className="row wrap" style={{ alignItems: "flex-start" }}>
            <Badge tone={UNIT_STATE_TONE[u.state]}>{u.state in UNIT_STATE_KEY ? tw(UNIT_STATE_KEY[u.state as keyof typeof UNIT_STATE_KEY]) : u.state}</Badge>
            <span style={{ minWidth: 0, flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={u.title}>{u.title}</span>
            <span className="hint mono" style={{ flex: "0 0 auto" }}>{u.state}</span>
            {u.verification ? <span className="hint" style={{ flex: "0 0 auto" }} title={verificationText(u.verification)}>{verificationText(u.verification)}</span> : null}
            {u.consoleErrors && u.consoleErrors.length > 0 ? <span className="hint" style={{ flex: "0 0 auto" }}>{tw("aw.consoleErrCount", { count: u.consoleErrors.length })}</span> : null}
            {u.error && <span className="err-text" style={{ flex: "0 0 auto" }}>{u.error.code}: {u.error.message}</span>}
          </div>
          <RunUnitLocations key={run.id} runId={run.id} unit={u} retryFolderName={run.retryFolderName} onUpdate={props.onUpdate} />
        </div>
      ))}
      {!run.units.length && <div className="hint">{tw("aw.noUnitDetails")}</div>}
    </div>
  );
}

function RunUnitLocations(props: { runId: number; unit: ImportRunUnit; retryFolderName?: string; onUpdate?: (run: ImportRun) => void }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const [current, setCurrent] = useState<Record<string, ImportLocationStatus>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [busyGuid, setBusyGuid] = useState("");
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState("");
  const [renaming, setRenaming] = useState(false);
  const [renameError, setRenameError] = useState("");
  const { unit } = props;
  const locations = unit.locations ?? [];
  if (!locations.length && !unit.folderRename) return null;
  async function checkLocations() {
    setChecking(true);
    setCheckError("");
    setErrors({});
    setCurrent({});
    try {
      const result = await checkImportRunLocations(props.runId, unit.unitId);
      setCurrent(Object.fromEntries(result.locations.map((entry) => [entry.guid, entry])));
    } catch (e) { setCheckError(describeError(e)); }
    finally { setChecking(false); }
  }
  async function locate({ guid, path }: typeof locations[number]) {
    setBusyGuid(guid);
    try {
      const result = await locateImportRunAsset(props.runId, guid);
      setCurrent((before) => ({ ...before, [guid]: { guid, state: result.path === path ? "unchanged" : "moved", path: result.path } }));
      setErrors((before) => ({ ...before, [guid]: "" }));
    } catch (e) { setErrors((before) => ({ ...before, [guid]: describeError(e) })); }
    finally { setBusyGuid(""); }
  }
  async function retryRename() {
    setRenaming(true);
    setRenameError("");
    try {
      const updated = await retryImportRunFolderRename(props.runId);
      setCurrent({});
      setCheckError("");
      setErrors({});
      props.onUpdate?.(updated);
    } catch (e) { setRenameError(describeError(e)); }
    finally { setRenaming(false); }
  }
  const busy = !!busyGuid || renaming || checking;
  const renderLocation = (location: typeof locations[number]) => {
    const status = current[location.guid];
    return <div key={location.guid} className="row wrap">
      <span className="mono" title={status?.state === "moved" ? tw("aw.importedAt", { path: location.path }) : undefined} style={{ overflowWrap: "anywhere" }}>
        {status && status.state !== "missing" ? status.path : location.path}
      </span>
      {status?.state === "unchanged" && <Badge tone="ok">{tw("aw.stillInPlace")}</Badge>}
      {status?.state === "moved" && <Badge tone="violet">{tw("aw.moved")}</Badge>}
      {status?.state === "missing" && <Badge tone="warn">{tw("aw.missingInProject")}</Badge>}
      {status?.state !== "missing" && <button className="btn tiny" disabled={busy} onClick={() => void locate(location)}>{busyGuid === location.guid ? t("wb.locating") : t("wb.locateInUnity")}</button>}
      {errors[location.guid] && <span className="err-text" role="alert">{errors[location.guid]}</span>}
    </div>;
  };
  return <div style={{ display: "grid", gap: "5px", marginBlock: "5px" }}>
    {unit.folderRename && <div className="hint">{unit.folderRename.message}{unit.folderRename.status === "renamed" ? " · " + unit.folderRename.to : ""}</div>}
    {props.retryFolderName && props.onUpdate && <div className="row wrap">
      <button className="btn tiny" disabled={busy} onClick={() => void retryRename()}>
        {renaming ? tw("aw.renaming") : tw("aw.retryRename", { name: props.retryFolderName })}
      </button>
      {renameError && <span className="err-text" role="alert">{renameError}</span>}
    </div>}
    {!!locations.length && <div className="row wrap">
      <button className="btn tiny" disabled={busy} onClick={() => void checkLocations()}>
        {checking ? t("wb.checking") : t("wb.checkUnityLoc")}
      </button>
      {checkError && <span className="err-text" role="alert">{checkError}</span>}
    </div>}
    {locations[0] && renderLocation(locations[0])}
    {locations.length > 1 && <details>
      <summary>{tw("aw.otherLocations", { count: locations.length - 1 })}</summary>
      {locations.slice(1).map(renderLocation)}
    </details>}
  </div>;
}

/**
 * 计划列表：**每个计划一个 PlanPanel**，各自勾选 / confirm / execute / 轮询。
 * 跨条目建计划时后端返回 {plans:[...]}（每 item 一个），这里逐条渲染并标注所属条目。
 */
export function PlansSection(props: {
  plans: ImportPlan[];
  checksFor: (p: ImportPlan) => Record<string, boolean>;
  onToggle: (planId: number, unitId: string) => void;
  onConfirm: () => void;
  busy: boolean;
  ackedJobs: Record<number, number>;
  /** planId → 风险提示是否已被显式确认（warning / unknown 必须勾） */
  riskAcks?: Record<number, boolean>;
  onRiskAck?: (planId: number, v: boolean) => void;
  /** failed 计划的重建入口 */
  onRebuild?: (plan: ImportPlan) => void;
}) {
  const tw = useWorkbenchT();
  if (!props.plans.length) return null;
  return (
    <>
      <div className="hint">
        {props.plans.length > 1
          ? tw("aw.plansMulti", { count: props.plans.length })
          : tw("aw.plansSingle")}
      </div>
      {props.plans.map((p) => (
        <PlanPanel
          key={p.id}
          plan={p}
          checks={props.checksFor(p)}
          onToggle={(uid) => props.onToggle(p.id, uid)}
          onConfirm={props.onConfirm}
          busy={props.busy}
          jobId={props.ackedJobs[p.id] ?? p.jobId}
          riskAck={props.riskAcks ? props.riskAcks[p.id] === true : undefined}
          onRiskAck={(v) => props.onRiskAck?.(p.id, v)}
          onRebuild={props.onRebuild ? () => props.onRebuild!(p) : undefined}
        />
      ))}
    </>
  );
}

type WorkbenchPage = "pick" | "review" | "result" | "history";
type AnalysisJob = { id: number; itemId?: number };
type PlanBatch = Awaited<ReturnType<typeof createImportPlans>>;
const PAGE_SIZE = 120;

function packageTitle(unit: WorkbenchItem): string {
  return unit.packageName || unit.relPath || tWorkbench("aw.pkgFallbackNum", { id: unit.unitId });
}

function matchesSavedPackage(row: LoadoutPackages | undefined, unit: WorkbenchItem): boolean {
  const pin = row?.packagePin;
  return !!pin && row?.compatibility !== "incompatible" && unit.assetId === pin.assetId && unit.relPath === pin.relPath;
}

function needsAck(plan: ImportPlan): boolean {
  return plan.risk.state !== "clear" || anyMixed(plan.units)
    || !!plan.projectDiffs?.some((diff) => diff.state === "checked" && diff.existing > 0);
}

function isBlocked(plan: ImportPlan): boolean {
  return !["ready", "needs_confirmation"].includes(plan.state)
    || !["clear", "warning", "unknown"].includes(plan.risk.state)
    || !plan.precheck.ok
    || !plan.units.length
    || plan.units.some((unit) => unit.state === "blocked" || unit.suggested);
}

const PROJECT_CHANGE_LABEL = {
  get new() { return tWorkbench("aw.change.new"); },
  get existing() { return tWorkbench("aw.change.existing"); },
  get moved() { return tWorkbench("aw.change.moved"); },
  get occupied() { return tWorkbench("aw.change.occupied"); },
  get parent_file() { return tWorkbench("aw.change.parent_file"); },
};

export function ImportDiffDetails({ plan, busy, onExclude }: {
  plan: ImportPlan; busy: boolean; onExclude: (unitId: string) => void;
}) {
  const tw = useWorkbenchT();
  if (!plan.projectDiffs?.length) return null;
  return <div className="wb-project-diff">
    {plan.projectDiffs.map((diff) => <div className="wb-package-note" key={diff.unitId}>
      <b>{plan.units.find((unit) => unit.unitId === diff.unitId)?.title ?? tw("aw.assetPkgFallback")}</b>
      {diff.state === "unavailable" ? <div className="notice warn">{tw("aw.diffUnavailable", { reason: diff.reason })}
        <button className="btn tiny" disabled={busy} onClick={() => onExclude(diff.unitId)}>{tw("aw.skipThisTime")}</button>
      </div> : <>
        <div className="row wrap" style={{ marginBottom: "4px" }}>
          {diff.added === 0 && diff.existing > 0 && diff.conflicts === 0
            ? <Badge tone="warn">{tw("aw.diffAllExist")}</Badge>
            : diff.existing > 0
              ? <Badge tone="warn">{tw("aw.diffSomeExist", { count: diff.existing })}</Badge>
              : diff.conflicts === 0 && diff.added > 0
                ? <Badge tone="ok">{tw("aw.diffFresh")}</Badge>
                : null}
        </div>
        <div className="row wrap">
          <Badge tone="ok">{tw("aw.diffAdded", { count: diff.added })}</Badge>
          <Badge tone={diff.existing ? "warn" : "muted"}>{tw("aw.diffExisting", { count: diff.existing })}{diff.existing > 0 ? tw("aw.diffOverwrite") : ""}</Badge>
          <Badge tone={diff.conflicts ? "bad" : "muted"}>{tw("aw.diffConflicts", { count: diff.conflicts })}</Badge>
          <button className="btn tiny" disabled={busy} onClick={() => onExclude(diff.unitId)}>{diff.conflicts > 0 ? tw("aw.excludePkg") : tw("aw.skipThisTime")}</button>
        </div>
        {diff.existing > 0 && <div className="hint">{tw("aw.diffGuidNote")}</div>}
        {diff.examples.length > 0 && <details open={diff.conflicts > 0 || undefined}>
          <summary>{tw("aw.viewPaths")}{diff.examples.length < diff.added + diff.existing + diff.conflicts ? tw("aw.partialLabel") : ""}</summary>
          {diff.examples.map((entry) => <div className="row wrap" key={entry.path}>
            <span className={entry.kind === "new" || entry.kind === "existing" ? "hint" : "err-text"}>{tw(PROJECT_CHANGE_KEY[entry.kind])}</span>
            <span className="mono wb-path">{entry.path}{entry.currentPath ? tw("aw.currentlyAt", { path: entry.currentPath }) : ""}</span>
          </div>)}
        </details>}
      </>}
    </div>)}
  </div>;
}

function recentFolderNames(project: string): string[] {
  try {
    const names: unknown = JSON.parse(localStorage.getItem("av.importFolders." + normalizePath(project)) ?? "[]");
    return Array.isArray(names) ? names.filter((name): name is string => typeof name === "string").slice(0, 5) : [];
  } catch { return []; }
}

export function recommendedPackages(units: WorkbenchItem[], avatarId: number | null): WorkbenchItem[] {
  if (avatarId === null) return [];
  return units.filter((u) => u.importable && !u.mixed && u.policy === "single_unitypackage"
    && (u.avatarMatches?.some((a) => a.id === avatarId && a.level === "confirmed")
      ?? (u.avatarId === avatarId && u.level === "confirmed"))
    && !units.some((other) => other.importable && other.unitId !== u.unitId && sameSlot(u, other)));
}

function RiskDetails({ plan }: { plan: ImportPlan }) {
  const tw = useWorkbenchT();
  const blocked = isBlocked(plan);
  return <div className="wb-review-card">
    {blocked
      ? <Badge tone="bad">{tw("aw.blocked")}</Badge>
      : needsAck(plan) ? <Badge tone="warn">{tw("aw.needsConfirm")}</Badge> : <Badge tone="ok">{tw("aw.checkPassed")}</Badge>}
    {plan.units.map((unit) => (
      <div className="wb-package-note" key={unit.unitId} title={unit.packagePath ?? undefined}>
        <b>{unit.title}</b>
        {unit.relPath && <span className="hint mono">{unit.relPath}</span>}
        {unit.error && <span className="err-text">{unit.error.message}</span>}
      </div>
    ))}
    {anyMixed(plan.units) && <div className="notice">{tw("aw.mixedWarning")}</div>}
    {plan.risk.state === "warning" && <div className="notice">{tw("aw.riskWarningNote")}</div>}
    {plan.risk.state === "unknown" && <div className="notice">{tw("aw.riskUnknownNote")}</div>}
    {!plan.risk.state && <div className="err">{tw("aw.riskMissingNote")}</div>}
    {plan.precheck.errors.map((error, i) => <div className="err" key={i}>{error.message}</div>)}
    {plan.precheck.warnings.map((warning, i) => <div className="notice" key={i}>{warning}</div>)}
    {plan.error && <div className="err">{plan.error.message}</div>}
    {plan.risk.hits.length > 0 && (
      <details open={blocked || undefined}>
        <summary>{tw("aw.riskHitsSummary", { count: plan.risk.hits.length })}</summary>
        {plan.risk.hits.slice(0, RISK_HIT_LIMIT).map((hit, i) => (
          <div className="wb-package-note" key={i}><span className="mono">{hit.path}</span><span className="hint">{hit.reason || hit.type}</span></div>
        ))}
        {plan.risk.hits.length > RISK_HIT_LIMIT && <p className="hint">{tw("aw.showingFirstN", { count: RISK_HIT_LIMIT })}</p>}
      </details>
    )}
    {blocked && <div className="hint">{tw("aw.blockedBackHint")}</div>}
  </div>;
}

export function ImportResult({ plan, onToast }: { plan: ImportPlan; onToast?: (kind: "ok" | "bad" | "info", text: string) => void }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const [run, setRun] = useState<ImportRun | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [error, setError] = useState("");
  const [mountingPath, setMountingPath] = useState<string | null>(null);
  const { runId, latestRun } = plan;
  const lastStatus = latestRun?.status;
  const shouldFetchRun = runId !== null && (expanded || PLAN_TERMINAL_STATES.includes(plan.state));
  useEffect(() => {
    if (!shouldFetchRun || runId === null) return;
    let active = true;
    let pending = false;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      try {
        const result = await getImportRun(runId);
        if (active) { setRun(result); setError(""); }
      } catch (e) { if (active) setError(describeError(e)); }
      finally { pending = false; }
    };
    void refresh();
    const timer = PLAN_TERMINAL_STATES.includes(plan.state) ? null : setInterval(() => void refresh(), 1500);
    return () => { active = false; if (timer) clearInterval(timer); };
  }, [shouldFetchRun, runId, lastStatus, plan.state]);

  const importedPrefabs = useMemo(() => {
    if (!run) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const u of run.units ?? []) {
      for (const loc of u.locations ?? []) {
        if (loc.path && /\.prefab$/i.test(loc.path) && !seen.has(loc.path)) {
          seen.add(loc.path);
          out.push(loc.path);
        }
      }
    }
    return out;
  }, [run]);

  const mountPrefab = async (prefabPath: string) => {
    if (mountingPath) return;
    setMountingPath(prefabPath);
    try {
      const res = await instantiateUnityPrefab(prefabPath, true);
      onToast?.("ok", res.parentName
        ? tw("aw.mountedParent", { name: res.instanceName, parent: res.parentName })
        : tw("aw.mountedScene", { name: res.instanceName }));
    } catch (e) {
      onToast?.("bad", tw("aw.mountFailed", { err: describeError(e) }));
    } finally {
      setMountingPath(null);
    }
  };

  const queued = plan.jobId !== null && !PLAN_TERMINAL_STATES.includes(plan.state) && !latestRun;
  const label = latestRun ? runVerdictOf(latestRun.status).label
    : queued ? tw("aw.queuedUnity") : plan.state === "executed" ? tw("aw.verifUnknown") : PLAN_STATE_LABEL[plan.state] ?? plan.state;
  return (
    <div className="section wb-result">
      <div className="wb-result-head">
        <b>{plan.itemTitle || (plan.units.length === 1 ? plan.units[0].title : tw("aw.pkgCountN", { count: plan.units.length }))}</b>
        <Badge tone={latestRun ? runVerdictOf(latestRun.status).tone : queued ? "busy" : planToneOf(plan)}>{label}</Badge>
      </div>
      <div className="hint wb-path">{plan.projectPath}{plan.createdAt && " · " + formatDate(plan.createdAt)}</div>
      {latestRun && <div className="hint">{runCountsText(latestRun.counts)}</div>}
      {plan.error && <div className="err">{plan.error.message}</div>}
      {latestRun && ["unknown", "interrupted"].includes(latestRun.status) && <div className="notice">{tw("aw.unknownStateHint")}</div>}
      {importedPrefabs.length > 0 && (
        <div className="wb-prefab-quick" style={{ marginTop: "6px", padding: "8px 10px", borderRadius: "8px", background: "var(--surface-inset)", border: "1px solid var(--line-soft)" }}>
          <div className="row" style={{ marginBottom: "4px" }}>
            <b>{tw("aw.prefabQuickTitle", { count: importedPrefabs.length })}</b>
            <span className="hint">{tw("aw.prefabQuickHint")}</span>
          </div>
          {importedPrefabs.slice(0, 8).map((p) => {
            const name = p.split("/").at(-1) ?? p;
            return (
              <div className="row wrap" key={p} style={{ gap: "6px", padding: "3px 0" }}>
                <span className="mono" style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={p}>{name}</span>
                <button type="button" className="btn tiny primary" disabled={mountingPath !== null} onClick={() => void mountPrefab(p)}>
                  {mountingPath === p ? tw("aw.mounting") : tw("aw.mountToAvatar")}
                </button>
                <button
                  type="button"
                  className="btn tiny ghost"
                  onClick={() => void pingUnityAsset({ assetPath: p }).then(() => onToast?.("ok", tw("aw.highlighted"))).catch((e) => onToast?.("bad", describeError(e)))}
                >
                  {t("wb.locateInUnity")}
                </button>
              </div>
            );
          })}
          {importedPrefabs.length > 8 && <div className="hint">{tw("aw.morePrefabs", { count: importedPrefabs.length - 8 })}</div>}
        </div>
      )}
      <details onToggle={(e) => setExpanded(e.currentTarget.open)}>
        <summary>{t("wb.viewDetails")}</summary>
        {plan.units.map((unit) => <div className="wb-package-note" key={unit.unitId}><b>{unit.title}</b>{unit.error && <span className="err-text">{unit.error.message}</span>}</div>)}
        {error && <div className="err">{error}</div>}
        {run?.id === runId && run && <RunCard run={run} onUpdate={setRun} />}
      </details>
    </div>
  );
}

export function AvatarWorkbench(props: {
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
  focus?: WorkbenchFocus | null;
  loadout?: LoadoutWorkbenchScope | null;
  projects?: { id: number; name: string; path: string }[];
  unity: UnityLiveStatus;
  initialAvatarId?: number | null;
  onImported?: () => void;
  embedded?: boolean;
}) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const focus = props.focus ?? null;
  const recovery = focus?.recovery;
  const loadout = props.loadout ?? null;
  const targetProject = loadout?.project;
  const pinnedProjectPath = recovery?.projectPath ?? targetProject?.path;
  const [page, setPage] = useState<WorkbenchPage>("pick");
  const [focusOnly, setFocusOnly] = useState(!!focus);
  const [avatars, setAvatars] = useState<WorkbenchAvatar[]>([]);
  const [avatarId, setAvatarId] = useState<number | null>(props.initialAvatarId ?? null);
  const [query, setQuery] = useState("");
  const q = useDebounced(query, 250);
  const [offset, setOffset] = useState(0);
  const [units, setUnits] = useState<WorkbenchItem[]>([]);
  const [loadoutPackages, setLoadoutPackages] = useState<LoadoutPackages[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [loading, setLoading] = useState(true);
  const [listError, setListError] = useState("");
  const [revision, setRevision] = useState(0);
  const [analysis, setAnalysis] = useState<AnalysisJob | null>(null);
  const [analysisBusy, setAnalysisBusy] = useState(false);
  const [analysisStatus, setAnalysisStatus] = useState("");
  const [picked, setPicked] = useState<WorkbenchItem[]>([]);
  const [renameDraft, setRenameDraft] = useState<{ unitId: string; name: string } | null>(null);
  const folderSuggestionsId = useId();
  const renameUnit = picked.length === 1 ? picked[0] : undefined;
  const rootFolderName = renameDraft?.unitId === renameUnit?.unitId ? renameDraft?.name.trim() : undefined;
  const [conflict, setConflict] = useState<{ next: WorkbenchItem; previous: WorkbenchItem[] } | null>(null);
  const preferenceApplied = useRef(false);
  const loadoutDefaults = useRef(new Set<number>());
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);
  const editor = props.unity.status;
  const editorPath = editor?.ok ? editor.editor?.projectPath : undefined;
  const [refreshingUnity, setRefreshingUnity] = useState(false);
  const probing = props.unity.checking || refreshingUnity;
  const [projectChoice, setProjectChoice] = useState<{ kind: "saved" | "custom"; path: string } | null>(null);
  const [reviewProjectPath, setReviewProjectPath] = useState("");
  const projectPath = pinnedProjectPath ?? (page === "pick" ? projectChoice?.path ?? editorPath ?? "" : reviewProjectPath);
  const [batch, setBatch] = useState<PlanBatch | null>(null);
  const [riskAck, setRiskAck] = useState(false);
  const [partialAck, setPartialAck] = useState(false);
  const [autoSnapshot, setAutoSnapshot] = useState<boolean>(() => {
    try { return localStorage.getItem("av.workbench.autoSnapshot") !== "0"; } catch { return true; }
  });
  const [snapProgress, setSnapProgress] = useState("");
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState("");
  const [submitted, setSubmitted] = useState<ImportPlan[]>([]);
  const [submitErrors, setSubmitErrors] = useState<string[]>([]);
  const [history, setHistory] = useState<ImportPlan[]>([]);
  const [historyError, setHistoryError] = useState("");
  const [projectImported, setProjectImported] = useState<Map<number, { verifiedAt: string | null; partialAt: string | null; scannedAt: string | null; recordedAt: string | null }>>(() => new Map());

  const matchesEditor = !!projectPath.trim() && !!editorPath && normalizePath(editorPath) === normalizePath(projectPath.trim());

  const importedProjectRef = useRef("");
  useEffect(() => {
    const trimmed = projectPath.trim();
    if (importedProjectRef.current !== trimmed) {
      importedProjectRef.current = trimmed;
      setProjectImported(new Map());
    }
    if (!trimmed) return;
    const ctl = new AbortController();
    getInventoryItems(trimmed, ctl.signal)
      .then((res) => {
        if (ctl.signal.aborted) return;
        const next = new Map<number, { verifiedAt: string | null; partialAt: string | null; scannedAt: string | null; recordedAt: string | null }>();
        for (const item of res.items ?? []) {
          next.set(item.itemId, {
            verifiedAt: item.verifiedAt ?? null,
            partialAt: item.partialAt ?? null,
            scannedAt: item.scannedAt ?? null,
            recordedAt: item.recordedAt ?? null,
          });
        }
        setProjectImported(next);
      })
      .catch(() => { if (!ctl.signal.aborted) setProjectImported(new Map()); });
    return () => { ctl.abort(); };
  }, [projectPath, revision]);

  async function refreshUnity() {
    setRefreshingUnity(true);
    try { await props.unity.refresh(); }
    finally { setRefreshingUnity(false); }
  }
  useEffect(() => {
    if (loadout) return;
    let alive = true;
    workbenchAvatars().then((list) => { if (alive) setAvatars(list); }).catch(() => {});
    return () => { alive = false; };
  }, [loadout, revision]);

  useEffect(() => {
    if (loadout) return;
    let alive = true;
    setLoading(true); setListError("");
    workbenchItems({
      itemId: focusOnly ? focus?.itemId : undefined,
      avatarId: focusOnly ? undefined : avatarId ?? undefined,
      q: q.trim() || undefined,
      limit: focusOnly ? 2000 : PAGE_SIZE + 1,
      offset: focusOnly ? 0 : offset,
    }).then(({ items }) => {
      if (!alive) return;
      setHasMore(!focusOnly && items.length > PAGE_SIZE);
      setUnits(recovery ? items.filter((unit) => unit.assetId === recovery.source.assetId && unit.relPath === recovery.source.relPath)
        : focusOnly ? items : items.slice(0, PAGE_SIZE));
    }).catch((e) => {
      if (alive) { setUnits([]); setHasMore(false); setListError(describeError(e)); }
    }).finally(() => { if (alive) setLoading(false); });
    return () => { alive = false; };
  }, [loadout, focus, recovery, focusOnly, avatarId, q, offset, revision]);

  useEffect(() => {
    if (!loadout) return;
    let alive = true;
    setLoading(true);
    void loadLoadoutPackages(loadout, () => alive).then((rows) => {
      if (!alive) return;
      const currentUnits = rows.flatMap((row) => row.units);
      const available = new Map(currentUnits.filter((unit) => unit.importable).map((unit) => [unit.unitId, unit]));
      const defaults = rows.flatMap((row) => {
        if (loadoutDefaults.current.has(row.id)) return [];
        const next = defaultLoadoutPackage(row, loadout.avatarId, currentUnits);
        if (!next || (loadout.expectedVersion != null && !matchesSavedPackage(row, next))) return [];
        loadoutDefaults.current.add(row.id);
        return [next];
      });
      setPicked((before) => {
        const next = before.flatMap((unit) => available.get(unit.unitId) ?? []);
        return [...next, ...defaults.filter((unit) => !next.some((other) => sameSlot(unit, other)))];
      });
      setConflict(null);
      setUnits(currentUnits);
      setLoadoutPackages(rows);
      setLoading(false);
    });
    return () => { alive = false; };
  }, [loadout, revision]);

  useEffect(() => {
    if (!focus || !focusOnly || loading || (!recovery && probing) || q || !units.length || preferenceApplied.current) return;
    const preferred = editor?.projectAvatar?.id ?? props.initialAvatarId ?? null;
    const mapped = new Set(focus.units.length ? mapFocusToUnits(focus, units).preselected : []);
    const candidates = focus.units.length ? units.filter((unit) => mapped.has(unit.unitId))
      : recommendedPackages(units, preferred);
    preferenceApplied.current = true;
    setPicked((existing) => existing.length ? existing : candidates.filter((unit) => unit.importable
      && (recovery || (!unit.mixed && unit.policy === "single_unitypackage"))));
  }, [editor, focus, recovery, focusOnly, loading, probing, props.initialAvatarId, q, units]);

  async function launchAnalysis(itemId?: number) {
    setAnalysisBusy(true); setAnalysisStatus("");
    try {
      const response = itemId ? await analyzeWorkbenchItem(itemId, units.some((u) => u.itemId === itemId)) : await scanAllWorkbench(true);
      if (!response.jobId) throw new Error(tWorkbench("aw.analysisNoJob"));
      setAnalysis({ id: response.jobId, itemId });
      setAnalysisStatus(tWorkbench("aw.analysisWaiting"));
    } catch (e) { setAnalysisStatus(describeError(e)); }
    finally { setAnalysisBusy(false); }
  }

  useEffect(() => {
    if (!analysis) return;
    let alive = true;
    let pending = false;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      try {
        const job = await getJob(analysis.id);
        if (!alive) return;
        if (["done", "failed", "cancelled", "abandoned"].includes(job.state)) {
          setAnalysis(null);
          setAnalysisStatus(job.state === "done" ? tWorkbench("aw.analysisDone") : job.error || tWorkbench("aw.analysisIncomplete"));
          setRevision((n) => n + 1);
        } else {
          setAnalysisStatus(job.state === "queued" ? tWorkbench("aw.analysisWaiting") : tWorkbench("aw.analysisRunning"));
        }
      } catch {
        if (alive) setAnalysisStatus(tWorkbench("aw.analysisReconnect"));
      } finally { pending = false; }
    };
    void refresh();
    const timer = setInterval(() => void refresh(), 1500);
    return () => { alive = false; clearInterval(timer); };
  }, [analysis]);

  useEffect(() => {
    if (page !== "history") return;
    let alive = true;
    let pending = false;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      try {
        const recent = await listImportPlans(focusOnly ? focus?.itemId : undefined);
        if (alive) { setHistory(recent); setHistoryError(""); }
      } catch (e) { if (alive) setHistoryError(describeError(e)); }
      finally { pending = false; }
    };
    void refresh();
    const timer = setInterval(() => void refresh(), 3000);
    return () => { alive = false; clearInterval(timer); };
  }, [page, focus, focusOnly]);

  const pendingIds = submitted.filter((p) => !PLAN_TERMINAL_STATES.includes(p.state)).map((p) => p.id).join(",");
  useEffect(() => {
    if (!pendingIds) return;
    const ids = pendingIds.split(",").map(Number);
    let alive = true;
    let pending = false;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      const rows = await Promise.allSettled(ids.map(getImportPlan));
      pending = false;
      if (!alive) return;
      const next = rows.flatMap((row) => row.status === "fulfilled" ? [row.value] : []);
      setSubmitted((before) => before.map((plan) => {
        const current = next.find((p) => p.id === plan.id);
        return current ? { ...current, jobId: current.jobId ?? plan.jobId } : plan;
      }));
    };
    void refresh();
    const timer = setInterval(() => void refresh(), 1500);
    return () => { alive = false; clearInterval(timer); };
  }, [pendingIds]);

  function changePick(unit: WorkbenchItem) {
    if (busy || !unit.importable) return;
    preferenceApplied.current = true;
    if (picked.some((p) => p.unitId === unit.unitId)) {
      setPicked(picked.filter((p) => p.unitId !== unit.unitId));
      setConflict(null);
      return;
    }
    const previous = picked.filter((p) => sameSlot(p, unit));
    if (previous.length) {
      setConflict({ next: unit, previous });
    } else {
      setPicked([...picked, unit]);
      setConflict(null);
    }
  }

  async function inspect(next = picked) {
    if (!canInspect) return;
    const inspectedPath = projectPath.trim();
    const requestedName = next.length === 1 && next[0]?.unitId === renameDraft?.unitId ? rootFolderName || undefined : undefined;
    if (next !== picked) {
      setPicked(next);
      if (!requestedName) setRenameDraft(null);
    }
    setBusy(true); setActionError(""); setRiskAck(false); setPartialAck(false); setBatch(null);
    try {
      const result = await createImportPlans({
        unitIds: next.map((u) => u.unitId), projectPath: inspectedPath, includeSuggested: false,
        rootFolderName: requestedName, previewProjectDiff: true,
        recoverySource: recovery?.source,
        ...(loadout?.expectedVersion != null ? { outfit: { loadoutId: loadout.id, expectedVersion: loadout.expectedVersion } } : {}),
      });
      const selected = new Map(next.map((u) => [u.unitId, u.itemId]));
      if (result.plans.some((plan) => !plan.projectPath || normalizePath(plan.projectPath) !== normalizePath(inspectedPath)
        || plan.units.some((unit) => selected.get(unit.unitId) !== plan.itemId)
        || plan.rootFolderName !== requestedName)) {
        throw new Error(tWorkbench("aw.mismatchError"));
      }
      const covered = new Set(result.plans.flatMap((p) => p.units.map((u) => u.unitId)));
      const rejected = new Set(result.errors.map((e) => e.itemId));
      for (const itemId of new Set(next.filter((u) => !covered.has(u.unitId)).map((u) => u.itemId))) {
        if (!rejected.has(itemId)) result.errors.push({ itemId, message: tWorkbench("aw.incompleteCheck") });
      }
      setReviewProjectPath(inspectedPath); setBatch(result); setPage("review");
    } catch (e) { setPage("pick"); setActionError(describeError(e)); }
    finally { setBusy(false); }
  }

  function excludePreviewUnit(unitId: string) {
    const remaining = picked.filter((unit) => unit.unitId !== unitId);
    if (remaining.length) void inspect(remaining);
    else { setPicked([]); setRenameDraft(null); backToSelection(); }
  }

  const invalidItems = new Set(batch?.errors.map((e) => e.itemId));
  const readyPlans = batch?.plans.filter((p) => !isBlocked(p) && !invalidItems.has(p.itemId)) ?? [];
  const blockedCount = (batch?.plans.length ?? 0) - readyPlans.length + (batch?.errors.filter((e) => !batch.plans.some((p) => p.itemId === e.itemId)).length ?? 0);
  const pickedItemIds = new Set(picked.map((unit) => unit.itemId));
  const omitted = loadoutPackages.filter((row) => !pickedItemIds.has(row.id));
  const skippedCount = loadout ? loadout.items.length - new Set(readyPlans.map((plan) => plan.itemId)).size : blockedCount;
  const wantsRiskAck = readyPlans.some(needsAck);
  const needsDiffCheck = readyPlans.some((plan) => plan.projectDiffs?.some((diff) => diff.state === "unavailable"));
  const countToImport = readyPlans.reduce((n, plan) => n + plan.units.length, 0);
  const canSubmit = !busy && !probing && matchesEditor && !needsDiffCheck && countToImport > 0 && (!skippedCount || partialAck) && (!wantsRiskAck || riskAck);

  async function importChecked() {
    if (!canSubmit) return;
    setBusy(true); setActionError(""); setSnapProgress(""); setSubmitted([]); setSubmitErrors([]);
    try {
      const current = await props.unity.refresh().catch(() => null);
      if (!mountedRef.current) return;
      const currentPath = current?.ok ? current.editor?.projectPath : undefined;
      if (!currentPath || normalizePath(currentPath) !== normalizePath(projectPath.trim())) {
        setActionError(tWorkbench("aw.unityMismatch"));
        return;
      }
      if (autoSnapshot) {
        try {
          setSnapProgress(tWorkbench("aw.checkingSnap"));
          const savedMatch = savedProjects.find((p) => normalizePath(p.path) === normalizePath(projectPath.trim()));
          const projId = savedMatch ? savedMatch.id : (await registerTimelineProject(projectPath.trim())).id;
          if (!mountedRef.current) return;
          const hist = await listProjectSnapshots(projId);
          if (!mountedRef.current) return;
          const latestTs = hist.snapshots[0]?.createdAt ? Date.parse(hist.snapshots[0].createdAt) : 0;
          const needSnap = !latestTs || (Date.now() - latestTs > 5 * 60 * 1000);
          if (needSnap) {
            const now = new Date();
            const label = tWorkbench("aw.snapLabel", { time: `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}` });
            setSnapProgress(tWorkbench("aw.takingSnap", { label }));
            const sjob = await startProjectTimelineJob(projId, { type: "capture", name: label, note: tWorkbench("aw.snapNote", { count: countToImport }) });
            if (!mountedRef.current) return;
            for (let i = 0; i < 90; i++) {
              await new Promise((r) => setTimeout(r, 1000));
              if (!mountedRef.current) return;
              const st = await getProjectTimelineJob(projId, sjob.id);
              if (!mountedRef.current) return;
              if (st.state === "done") {
                props.onToast("info", tWorkbench("aw.snapSavedToast", { label }));
                break;
              }
              if (st.state === "failed") {
                props.onToast("info", tWorkbench("aw.snapSkipToast"));
                break;
              }
            }
          }
        } catch {
          /* 快照失败不阻断用户导入 */
        } finally {
          if (mountedRef.current) setSnapProgress("");
        }
      }
      if (!mountedRef.current) return;
      setPage("result");
      let anySubmitted = false;
      for (const plan of readyPlans) {
        try {
          await confirmImportPlan(plan.id, riskAck);
          const ack = await executeImportPlan(plan.id);
          if (ack.jobId === null && ack.runId === null) throw new Error(tWorkbench("aw.execNoJob"));
          anySubmitted = true;
          if (mountedRef.current) {
            setSubmitted((before) => [...before, { ...plan, jobId: ack.jobId, runId: ack.runId }]);
          }
          if (plan.rootFolderName && plan.folderRenamePreview?.status === "ready") {
            try {
              const names = recentFolderNames(projectPath).filter((name) => name !== plan.rootFolderName);
              localStorage.setItem("av.importFolders." + normalizePath(projectPath), JSON.stringify([plan.rootFolderName, ...names].slice(0, 5)));
            } catch { /* optional folder suggestions */ }
          }
        } catch (e) {
          if (mountedRef.current) {
            setSubmitErrors((before) => [...before, titleOf(plan.itemId) + "：" + describeError(e)]);
          }
        }
      }
      if (anySubmitted && mountedRef.current) {
        props.onImported?.();
      }
    } finally { if (mountedRef.current) setBusy(false); }
  }

  function backToSelection() {
    if (submitted.length) {
      const sent = new Set(submitted.flatMap((plan) => plan.units.map((unit) => unit.unitId)));
      setPicked((before) => before.filter((unit) => !sent.has(unit.unitId)));
      if (renameDraft && sent.has(renameDraft.unitId)) setRenameDraft(null);
      setSubmitted([]);
      setRevision((n) => n + 1);
    }
    setPage("pick"); setBatch(null); setActionError(""); setPartialAck(false); setRiskAck(false);
  }

  const groups = useMemo(() => {
    const byItem = new Map<number, WorkbenchItem[]>();
    for (const unit of units) {
      const group = byItem.get(unit.itemId);
      if (group) group.push(unit);
      else byItem.set(unit.itemId, [unit]);
    }
    return [...byItem.values()];
  }, [units]);

  const titleOf = (itemId: number | null) => picked.find((u) => u.itemId === itemId)?.title
    ?? loadout?.items.find((item) => item.id === itemId)?.title
    ?? (itemId === focus?.itemId ? focus?.title : null) ?? (itemId ? tw("aw.itemLabel", { id: itemId }) : tw("aw.someAssets"));
  const savedProjects = (props.projects ?? []).filter((p) => p.path);
  const namedProject = savedProjects.find((p) => normalizePath(p.path) === normalizePath(projectPath));
  const projectLabel = targetProject?.name ?? (matchesEditor ? editor?.editor?.projectName : namedProject?.name);
  const selectedIds = new Set(picked.map((p) => p.unitId));
  const filteredLoadoutPackages = useMemo(() => {
    const needle = q.trim().toLowerCase();
    if (!needle) return loadoutPackages;
    return loadoutPackages.flatMap((row) => {
      if (row.title.toLowerCase().includes(needle)) return [row];
      const units = row.units.filter((unit) => [unit.packageName, unit.relPath, unit.containerPath]
        .some((value) => value?.toLowerCase().includes(needle)));
      return units.length ? [{ ...row, units }] : [];
    });
  }, [loadoutPackages, q]);
  const browserRows = loadout ? filteredLoadoutPackages : groups.map((units) => ({
    id: units[0]!.itemId, title: units[0]!.title, units,
  }));
  const canInspect = !busy && picked.length > 0 && !!projectPath.trim() && !conflict
    && (!(loadout || recovery) || (!loading && !analysisBusy && !analysis));

  const content = (
    <>
      {page !== "history" && <div className="wb-project">
          <div className="row wrap">
            <b>{t("wb.targetProject")}</b>
            <Badge tone={matchesEditor ? "ok" : "warn"}>
              {probing ? t("wb.detectingUnity") : matchesEditor ? t("wb.connected")
                : editorPath ? (projectPath ? t("wb.otherProjectOpen") : t("wb.chooseTargetProject")) : t("nav.unityDisconnected")}
            </Badge>
            <span className="spacer" />
            <button className="btn tiny" disabled={probing || busy} onClick={() => void refreshUnity()}>{t("wb.redetect")}</button>
          </div>
          {page === "pick" && !pinnedProjectPath ? (
            <>
              <select aria-label={tw("aw.selectProjectAria")} value={projectChoice?.kind === "custom" ? "_custom" : projectChoice?.path ?? "_current"}
                disabled={busy} onChange={(e) => {
                  const value = e.target.value;
                  if (value === "_current") setProjectChoice(null);
                  else if (value === "_custom") setProjectChoice({ kind: "custom", path: projectPath });
                  else setProjectChoice({ kind: "saved", path: value });
                }}>
                <option value="_current">{editorPath ? t("wb.followCurrent", { name: editor?.editor?.projectName || editorPath }) : t("wb.followCurrentOffline")}</option>
                {savedProjects.map((p) => <option key={p.id} value={p.path}>{p.name}</option>)}
                <option value="_custom">{t("wb.customPath")}</option>
              </select>
              {projectChoice?.kind === "custom" && <input type="text" aria-label={tw("aw.projectPathAria")} placeholder={t("wb.enterProjectPath")}
                value={projectChoice.path} disabled={busy} onChange={(e) => setProjectChoice({ kind: "custom", path: e.target.value })} />}
              {projectPath && <div className="hint wb-path">{projectPath}</div>}
            </>
          ) : <div className="wb-path">{projectLabel && <b>{projectLabel} · </b>}{projectPath}</div>}
          {page === "pick" && targetProject && <div className="hint">{tw("aw.loadoutSwitchHint")}</div>}
          {page === "pick" && recovery && <div className="hint">{tw("aw.recoveryHint")}</div>}
          {page !== "result" && !matchesEditor && !probing && (
            <div className="hint">{editorPath && <>{tw("aw.currentlyOpen", { name: editor?.editor?.projectName || editorPath })} </>}
              {t("wb.connectHint")}</div>
          )}
          {!!editor?.dropped && <div className="notice">{tw("aw.droppedEndpoints", { count: editor.dropped })}</div>}
        </div>}

        {page === "pick" && <>
          <div className="wb-main">
            <div className="wb-browser">
              <div className="row wrap">
                <b>{loadout ? tw("aw.loadoutCount", { count: loadout.items.length }) : focusOnly ? t("wb.selectItemPkgs") : t("wb.selectAssets")}</b>
                <span className="spacer" />
                {focus && !recovery && <button className="btn tiny" disabled={busy} onClick={() => {
                  setFocusOnly(!focusOnly); setQuery(""); setOffset(0);
                }}>{focusOnly ? t("wb.browseAll") : t("wb.backToItem")}</button>}
                {loadout && <button className="btn tiny" disabled={busy || loading || analysisBusy || !!analysis}
                  onClick={() => setRevision((n) => n + 1)}>{tw("aw.refreshCandidates")}</button>}
              </div>
              <div className="row wrap wb-filter">
                {!recovery && <input type="search" aria-label={t("wb.searchPlaceholder")} placeholder={t("wb.searchPlaceholder")} value={query} disabled={busy}
                  onChange={(e) => { setQuery(e.target.value); setOffset(0); }} />}
                {!focusOnly && !loadout && <select aria-label={tw("aw.filterByAvatarAria")} value={avatarId ?? ""} disabled={busy}
                  onChange={(e) => { setAvatarId(e.target.value ? Number(e.target.value) : null); setOffset(0); }}>
                  <option value="">{t("wb.allAvatarsUniversal")}</option>
                  {avatars.map((avatar) => <option key={avatar.id} value={avatar.id}>{avatar.name}</option>)}
                </select>}
              </div>
              {focusOnly && focus && (
                <div className="row wrap">
                  {(units.length === 0 && !q) ? (
                    <button className="btn" onClick={() => void launchAnalysis(focus.itemId)} disabled={busy || loading || analysisBusy || !!analysis}>{t("wb.analyzeItem")}</button>
                  ) : (
                    <details>
                      <summary>{t("wb.structureAnalysis")}</summary>
                      <button className="btn tiny" onClick={() => void launchAnalysis(focus.itemId)} disabled={busy || analysisBusy || !!analysis}>{t("wb.reanalyzeItem")}</button>
                    </details>
                  )}
                  <span className="hint" role="status">{analysisStatus}</span>
                </div>
              )}
              {!focusOnly && !loadout && <details>
                <summary>{t("wb.batchAnalysis")}</summary>
                <div className="row wrap">
                  <button className="btn tiny" onClick={() => void launchAnalysis()} disabled={busy || analysisBusy || !!analysis}>{t("wb.fillMissing")}</button>
                  <span className="hint" role="status">{analysisStatus || t("wb.fillMissingHint")}</span>
                </div>
              </details>}
              {loadout && analysisStatus && <div className="hint" role="status">{analysisStatus}</div>}
              {listError && <div className="err">{listError} <button className="btn tiny" onClick={() => setRevision((n) => n + 1)}>{t("common.retry")}</button></div>}
              {loading && <div className="hint"><Spinner /> {t("common.loading")}</div>}
              {!loading && !listError && !browserRows.length && <div className="hint">
                {q
                  ? t("wb.noMatchingPkgs")
                  : focusOnly
                    ? (analysisStatus === tw("aw.analysisDone")
                      ? tw("aw.noLocalFiles")
                      : tw("aw.analyzeFirstHint"))
                    : t("wb.emptyAnalyzedHint")}
              </div>}
              {!loading && browserRows.map((row: LoadoutPackages) => {
                const group = row.units;
                const first = group[0];
                const candidates = group.filter((unit) => unit.importable).length;
                return <details className="wb-group" key={row.id} open={focusOnly || !!loadout || undefined}>
                  <summary>
                    {first?.coverImageId && <img src={mediaUrl(first.coverImageId, 96)} alt="" loading="lazy" />}
                    <b>{row.title}</b>
                    {projectImported.has(row.id) && (() => {
                      const rec = projectImported.get(row.id)!;
                      const at = rec.verifiedAt ?? rec.partialAt ?? rec.scannedAt ?? rec.recordedAt;
                      const tone: Tone = rec.verifiedAt ? "ok" : rec.partialAt ? "warn" : "muted";
                      const label = rec.verifiedAt ? t("wb.installedBadge") : rec.partialAt ? t("wb.partialBadge") : t("wb.recordedBadge");
                      const desc = rec.verifiedAt
                        ? tw("aw.descVerified")
                        : rec.partialAt
                          ? tw("aw.descPartial")
                          : tw("aw.descRecorded");
                      return <Badge tone={tone} title={desc + (at ? tw("aw.recordedTime", { time: formatDate(at) }) : "")}>{label}</Badge>;
                    })()}
                    {row.notice ? <Badge tone="warn">{row.notice}</Badge> : <span className="hint">
                      {group.some((u) => selectedIds.has(u.unitId)) && `${t("wb.selectedCount", { count: group.filter((u) => selectedIds.has(u.unitId)).length })} · `}
                      {loadout && candidates > 1 ? tw("aw.candidatesCount", { count: candidates }) : t("wb.pkgCount", { count: group.length })}
                    </span>}
                  </summary>
                  {loadout?.expectedVersion != null && !row.packagePin && !row.notice && <div className="hint wb-unit">{tw("aw.pinPkgHint")}</div>}
                  {row.compatibility === "incompatible" && <div className="notice warn">{tw("aw.incompatibleNote")}</div>}
                  {row.packagePin && row.compatibility === "needs_confirmation" && <div className="notice warn">
                    {loadout?.avatarVersion ? tw("aw.compatPendingVer", { ver: loadout.avatarVersion }) : tw("aw.compatPending")}
                  </div>}
                  {row.canAnalyze && <div className="wb-unit">
                    <button className="btn" disabled={busy || analysisBusy || !!analysis} onClick={() => void launchAnalysis(row.id)}>{t("wb.analyzeItem")}</button>
                  </div>}
                  {group.map((unit) => (
                    <div className="wb-unit" key={unit.unitId}>
                      <label className="wb-unit-label">
                        <input type="checkbox" checked={selectedIds.has(unit.unitId)} disabled={busy || !unit.importable || (loadout?.expectedVersion != null && !matchesSavedPackage(row, unit))} onChange={() => changePick(unit)} />
                        <span>
                          <b>{packageTitle(unit)}</b>
                          {unit.relPath && unit.relPath !== packageTitle(unit) && <span className="hint wb-path">{unit.relPath}</span>}
                        </span>
                        {!unit.importable ? <Badge tone="warn">{unit.assetStatus === "missing" ? t("wb.fileMissing") : t("wb.notImportable")}</Badge>
                          : unit.mixed ? <Badge tone="warn">{t("wb.mixedPkg")}</Badge>
                          : <Badge tone={LEVEL_TONE[unit.level]}>{unit.level in LEVEL_KEY ? tw(LEVEL_KEY[unit.level as keyof typeof LEVEL_KEY]) : tw("aw.needsReview")}</Badge>}
                      </label>
                      {!unit.importable && (unit.evidence?.summary || unit.error?.message) && (
                        <div className="hint wb-path" style={{ marginTop: "3px" }}>
                          {unit.error?.message || unit.evidence?.summary}
                        </div>
                      )}
                      {(unit.avatarMatches?.length || unit.evidence || unit.error) ? <details className="wb-unit-evidence">
                        <summary>{t("wb.evidenceSummary")}</summary>
                        {unit.avatarMatches?.map((avatar) => <div className="hint" key={avatar.id}>{avatar.name} · {avatar.level in LEVEL_KEY ? tw(LEVEL_KEY[avatar.level as keyof typeof LEVEL_KEY]) : avatar.level}</div>)}
                        {unit.evidence?.summary && <div className="hint wb-path">{unit.evidence.summary}</div>}
                        {unit.containerPath && <div className="hint wb-path">{shortenPath(unit.containerPath)}</div>}
                        {unit.error && <div className="err-text">{unit.error.message}</div>}
                      </details> : null}
                    </div>
                  ))}
                </details>;
              })}
              {!focusOnly && (offset > 0 || hasMore) && <div className="row">
                <button className="btn tiny" disabled={busy || loading || !offset} onClick={() => setOffset(offset - PAGE_SIZE)}>{t("wb.prevPage")}</button>
                <button className="btn tiny" disabled={busy || loading || !hasMore} onClick={() => setOffset(offset + PAGE_SIZE)}>{t("wb.nextPage")}</button>
              </div>}
            </div>

            <div className="section wb-selection">
              <div className="row">
                <b>{t("wb.importQueue", { count: picked.length })}</b><span className="spacer" />
                {picked.length > 0 && <button className="btn tiny" disabled={busy || (!!loadout && loading)} onClick={() => {
                  setPicked([]); setRenameDraft(null); setConflict(null); preferenceApplied.current = true;
                }}>{t("common.clear")}</button>}
              </div>
              {picked.length === 0 && <div className="hint">{t("wb.queueEmptyHint")}</div>}
              {picked.map((unit) => <div className="row wb-package-note" key={unit.unitId}>
                <span><b>{packageTitle(unit)}</b><span className="hint">{unit.title}</span></span>
                <button className="btn tiny" disabled={busy} onClick={() => changePick(unit)}>{t("common.remove")}</button>
              </div>)}
              {renameUnit && !recovery && <label className="field">
                <span>{t("wb.rootFolderLabel")}</span>
                <input type="text" list={folderSuggestionsId} value={renameDraft?.unitId === renameUnit.unitId ? renameDraft.name : ""} disabled={busy} maxLength={80}
                  onChange={(e) => setRenameDraft({ unitId: renameUnit.unitId, name: e.target.value })} placeholder={tw("aw.folderPlaceholder")} />
                <datalist id={folderSuggestionsId}>{recentFolderNames(projectPath).map((name) => <option key={name} value={name} />)}</datalist>
                <span className="hint">{t("wb.rootFolderHint")}</span>
              </label>}
              {conflict && <div className="notice">
                <b>{tw("aw.conflictTitle", { name: packageTitle(conflict.next) })}</b>
                {conflict.previous.map((p) => <div key={p.unitId}>{packageTitle(p)}</div>)}
                <div className="row wrap">
                  <button className="btn tiny" onClick={() => setConflict(null)}>{tw("aw.keepExisting")}</button>
                  <button className="btn tiny" onClick={() => {
                    const displaced = new Set(conflict.previous.map((u) => u.unitId));
                    setPicked([...picked.filter((u) => !displaced.has(u.unitId)), conflict.next]); setConflict(null);
                  }}>{tw("aw.replaceNew")}</button>
                </div>
              </div>}
            </div>
          </div>
          <div className="wb-footer">
            {actionError && <div className="err" role="alert">{actionError}</div>}
            <button className="btn primary" disabled={!canInspect} onClick={() => void inspect()}>
              {busy ? t("wb.checking") : t("wb.checkImport")}
            </button>
          </div>
        </>}

        {page === "review" && batch && <>
          <div className="wb-scroll">
            <h4>{t("wb.reviewTitle")}</h4>
            {omitted.length > 0 && <div className="notice">
              <b>{tw("aw.omittedTitle")}</b>
              {omitted.map((row) => <div key={row.id}>{row.title} · {row.notice ?? tw("aw.noPkgSelected")}</div>)}
            </div>}
            {batch.errors.map((error, i) => <div className="err" key={i}>{titleOf(error.itemId)}：{error.message}</div>)}
            {batch.plans.map((plan) => (
              <section className="section" key={plan.id}>
                <b>{titleOf(plan.itemId)}</b>
                {plan.folderRenamePreview && <div className={plan.folderRenamePreview.status === "skipped" ? "notice" : "hint"}>
                  <div className="mono wb-path">{plan.folderRenamePreview.from
                    ? plan.folderRenamePreview.from + " → " + plan.folderRenamePreview.to
                    : tw("aw.rootFolderPrefix", { name: plan.rootFolderName ?? "" })}</div>
                  <div>{plan.folderRenamePreview.status === "skipped" ? tw("aw.importOriginalPath") : ""}{plan.folderRenamePreview.message}</div>
                </div>}
                {plan.rootFolderName && !plan.folderRenamePreview && <div className="hint">{tw("aw.rootFolderPrefix", { name: plan.rootFolderName })}</div>}
                <ImportDiffDetails plan={plan} busy={busy} onExclude={excludePreviewUnit} />
                <RiskDetails plan={plan} />
              </section>
            ))}
          </div>
          <div className="wb-footer">
            {actionError && <div className="err" role="alert">{actionError}</div>}
            {snapProgress && <div className="hint"><Spinner /> {snapProgress}</div>}
            <label className="chk" title={tw("aw.autoSnapTitle")}>
              <input
                type="checkbox"
                checked={autoSnapshot}
                disabled={busy}
                onChange={(e) => {
                  const v = e.target.checked;
                  setAutoSnapshot(v);
                  try { localStorage.setItem("av.workbench.autoSnapshot", v ? "1" : "0"); } catch { /* ignore */ }
                }}
              />
              {t("wb.autoSnapLabel")}
            </label>
            {skippedCount > 0 && countToImport > 0 && <label className="chk">
              <input type="checkbox" checked={partialAck} disabled={busy} onChange={(e) => setPartialAck(e.target.checked)} />
              {loadout ? tw("aw.partialAckLoadout", { count: skippedCount }) : tw("aw.partialAckDefault")}
            </label>}
            {wantsRiskAck && <label className="chk">
              <input type="checkbox" checked={riskAck} disabled={busy} onChange={(e) => setRiskAck(e.target.checked)} />
              {t("wb.riskAckLabel")}
            </label>}
            <div className="row wrap">
              <button className="btn" disabled={busy} onClick={backToSelection}>{t("wb.backToAdjust")}</button>
              {needsDiffCheck && <button className="btn" disabled={busy || !matchesEditor} onClick={() => void inspect()}>{t("wb.recheckConflicts")}</button>}
              <button className="btn primary" disabled={!canSubmit} onClick={() => void importChecked()}>
                {busy ? t("wb.submitting") : countToImport ? t("wb.confirmImport", { count: countToImport }) : t("wb.noImportable")}
              </button>
            </div>
          </div>
        </>}

        {(page === "result" || page === "history") && <div className="wb-scroll">
          <h4>{page === "result" ? t("wb.resultTitle") : focusOnly ? tw("aw.itemHistoryTitle") : t("wb.recentHistoryTitle")}</h4>
          {page === "result" && skippedCount > 0 && <div className="notice">{tw("aw.skippedItems", { count: skippedCount })}</div>}
          {page === "result" && busy && <div className="hint"><Spinner /> {t("wb.submitting")}</div>}
          {page === "result" && submitErrors.map((error, i) => <div className="err" key={i}>{error}</div>)}
          {page === "history" && historyError && <div className="err">{historyError}</div>}
          {page === "history" && !history.length && !historyError && <div className="hint">{t("wb.noHistory")}</div>}
          {(page === "result" ? submitted : history).map((plan) => <ImportResult key={plan.id} plan={plan} onToast={props.onToast} />)}
          {page === "result" && <button className="btn" disabled={busy} onClick={backToSelection}>{t("wb.backToPick")}</button>}
        </div>}
    </>
  );

  if (props.embedded) {
    return (
      <section className="embedded-panel wb-drawer" aria-label={t("wb.title")}>
        {content}
      </section>
    );
  }

  return (
    <div className="backdrop" onClick={() => { if (!busy) props.onClose(); }}>
      <div className="drawer wb-drawer" role="dialog" aria-label={t("wb.title")} onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>{recovery ? tw("aw.titleRecovery", { name: focus?.title || recovery.source.relPath })
            : loadout ? tw("aw.titleLoadout", { name: loadout.name })
            : focusOnly && focus ? tw("aw.titleFocus", { name: focus.title || tw("aw.itemLabel", { id: focus.itemId }) }) : t("wb.title")}</h3>
          <button className="btn tiny" disabled={busy} onClick={() => page === "history" ? backToSelection() : setPage("history")}>
            {page === "history" ? t("wb.backToPick") : t("wb.importHistory")}
          </button>
          <button className="btn" data-dialog-close disabled={busy} onClick={props.onClose}>{recovery ? tw("aw.backToReport") : loadout ? tw("aw.backToLoadout") : t("common.close")}</button>
        </div>
        {content}
      </div>
    </div>
  );
}
