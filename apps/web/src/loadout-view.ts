/**
 * 搭配清单展示层纯函数（P3-T4；avatar-loadouts spec §7.2/§7.3、§6.2）。
 *
 * 只做文案与形状换算：不发请求、不读 DOM、不改入参。
 * 文案纪律（spec §7.3）：清单状态必须带「手动」限定；证据列叫「工程登记/实际引用/导入校验」，
 * 两者不得互相冒充；证据只读，冲突只提示不自动改写。
 */
import type { LoadoutItem, LoadoutState } from "./types";
import { tHelper } from "./i18n/modules/helpers";

export interface LoadoutStateCounts {
  planned: number;
  imported: number;
  verified: number;
}

const STATE_LABEL: Record<LoadoutState, string> = {
  get planned() { return tHelper("loadout.state.planned"); },
  get imported() { return tHelper("loadout.state.imported"); },
  get verified() { return tHelper("loadout.state.verified"); },
};

/** 清单状态 chip 文案（手动声明，不是证据）。 */
export function stateLabel(s: LoadoutState): string {
  return STATE_LABEL[s];
}

/**
 * 整份清单口径的计数文案：stateCounts 含「item 在回收站」的行（spec §6.2），
 * 与 trashedCount、当前列表 total 是三个不同口径，必须分开写。
 */
export function countsCaption(c: { stateCounts: LoadoutStateCounts; trashedCount: number }): string {
  const s = c.stateCounts;
  return [
    stateLabel("planned") + " " + s.planned,
    stateLabel("imported") + " " + s.imported,
    stateLabel("verified") + " " + s.verified,
    tHelper("loadout.trashCount", { count: c.trashedCount }),
  ].join(" · ") + tHelper("loadout.countsSuffix");
}

/** 当前列表 total 口径：受 state / includeTrashedItems 影响，不能拿 stateCounts 冒充。 */
export function listTotalCaption(total: number, opts: { state?: LoadoutState | null; includeTrashed: boolean }): string {
  const scope = opts.state ? stateLabel(opts.state) : tHelper("loadout.allStates");
  const trashed = opts.includeTrashed ? tHelper("loadout.includeTrashed") : "";
  return tHelper("loadout.listTotalCaption", { total, scope, trashed });
}

/**
 * reorder 提交形状：可见行在前、隐藏行在后（spec §6.2 形状 1 的通用形式）。
 * 面板只提交可见行时传 hiddenIds=[]，不先加载隐藏行；不改入参。
 */
export function reorderPayload(visibleIds: number[], hiddenIds: number[]): number[] {
  return [...visibleIds, ...hiddenIds];
}

/** 当前可见行的 itemId 顺序（拖拽只在这个集合内换位）。 */
export function visibleReorderIds(items: { itemId: number }[]): number[] {
  return items.map((it) => it.itemId);
}

const EVIDENCE_LABEL = {
  get registered() { return tHelper("loadout.evidence.registered"); },
  get referenced() { return tHelper("loadout.evidence.referenced"); },
  get verified() { return tHelper("loadout.evidence.verified"); },
} as const;

/** 证据列文案（只读派生，不是清单状态）。 */
export function evidenceLabel(kind: keyof typeof EVIDENCE_LABEL): string {
  return EVIDENCE_LABEL[kind];
}

/** 证据有无的展示符号；缺失显示「—」，不显示「否/未验证」以免被读成清单状态。 */
export function evidenceMark(present: boolean): string {
  return present ? "✓" : "—";
}

/**
 * 清单声明与工程证据不一致时的提示（spec §7.2）。
 * 只在「声明超出证据」时出现：imported 需要 registered、verified 需要 verified；
 * planned 只是准备使用，没有声明，不构成冲突。提示不改写 state（证据只读）。
 */
export function conflictHint(state: LoadoutState, evidence: LoadoutItem["evidence"]): string {
  const supported = state === "imported" ? evidence.registered : state === "verified" ? evidence.verified : true;
  return supported ? "" : tHelper("loadout.conflictHint");
}

function splitPackageSegments(label: string): string[] {
  return label
    .split(/\s*›\s*|[:/\\]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/** 从冗长的 "外层.zip › 文件夹/内层.zip:子目录/目标.unitypackage" 中提取可读短名。 */
export function shortPackageLabel(label: string): string {
  const segs = splitPackageSegments(label);
  return segs.at(-1) ?? label;
}

export interface FormattedPackageOption {
  unitId: number;
  name: string;
  subpath: string;
  fullLabel: string;
}

/**
 * 为同一素材下的多个候选素材包生成清晰展示项：
 * - name：叶子包名（如真正的 .unitypackage 文件名）
 * - subpath：剥离全部候选项的公共冗余前缀后，仅保留真正区分不同包的路径段
 */
export function formatPackageOptions<T extends { unitId: number; label: string }>(
  options: readonly T[],
): Array<T & FormattedPackageOption> {
  const parsed = options.map((opt) => {
    const segs = splitPackageSegments(opt.label);
    const name = segs.at(-1) ?? opt.label;
    const dirs = segs.slice(0, -1);
    return { opt, name, dirs };
  });
  let common = 0;
  if (parsed.length >= 2) {
    const minLen = Math.min(...parsed.map((p) => p.dirs.length));
    while (common < minLen && parsed.every((p) => p.dirs[common] === parsed[0]!.dirs[common])) {
      common++;
    }
  }
  return parsed.map(({ opt, name, dirs }) => {
    const uniqueDirs = parsed.length >= 2 ? dirs.slice(common) : dirs.slice(-2);
    return {
      ...opt,
      name,
      subpath: uniqueDirs.join(" / "),
      fullLabel: opt.label,
    };
  });
}
