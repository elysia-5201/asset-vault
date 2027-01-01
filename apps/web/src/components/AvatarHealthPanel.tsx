import { useEffect, useMemo, useRef, useState } from "react";
import {
  AVATAR_BUNDLE_LIMITS_MB, AVATAR_EXPRESSION_LIMITS, AVATAR_OFFICIAL_TEXTURE_LIMITS, AVATAR_PRACTICAL_PC_LIMITS,
  evaluateAvatarMetric, summarizeAvatarHealth,
  type AvatarHealthFinding, type AvatarHealthMetric, type AvatarHealthPreset,
  type AvatarHealthReport, type AvatarHealthSummary, type AvatarHealthTip,
  type AvatarMetric, type AvatarPlatform, type AvatarRank,
} from "@core/avatar-health";
import { describeError } from "../api";
import { checkAvatarHealth, getAvatarLocalBuild, locateAvatarHealthFinding, startAvatarLocalBuild } from "../avatar-health-api";
import { useI18n } from "../i18n";
import { tWorkbench, useWorkbenchT, workbenchMessages } from "../i18n/modules/workbench";
import { formatBytes } from "../util";
import type { UnityLiveStatus } from "../use-unity-live-status";
import { Badge, Spinner } from "./ui";
import {
  buildFindingFixPrompt,
  buildReportFixPrompt,
  recommendSkillsForFinding,
} from "./modding/avatarHealthHandoff";
import "./avatar-health.css";

const PRESET_KEY = "av.avatarHealthPreset";
function readPreset(): AvatarHealthPreset {
  try { return localStorage.getItem(PRESET_KEY) === "official" ? "official" : "practical"; } catch { return "practical"; }
}

const labelKeys = {
  triangles: "ah.metric.triangles", materialSlots: "ah.metric.materialSlots", materials: "ah.metric.materials", textureBytes: "ah.metric.textureBytes",
  textures: "ah.metric.textures", physBones: "ah.metric.physBones", bones: "ah.metric.bones", skinnedMeshes: "ah.metric.skinnedMeshes",
  basicMeshes: "ah.metric.basicMeshes", animators: "ah.metric.animators", particles: "ah.metric.particles", physBoneColliders: "ah.metric.physBoneColliders",
  objects: "ah.metric.objects",
} as const satisfies Record<AvatarMetric, string>;
const primary: AvatarMetric[] = ["triangles", "materialSlots", "materials", "textureBytes", "physBones", "bones"];
const rankKeys = {
  excellent: "ah.rank.excellent", good: "ah.rank.good", medium: "ah.rank.medium", poor: "ah.rank.poor", veryPoor: "ah.rank.veryPoor",
} as const satisfies Record<AvatarRank, string>;
const areaKeys = { assets: "ah.area.assets", rig: "ah.area.rig", animation: "ah.area.animation", expressions: "ah.area.expressions", modular: "ah.area.modular" } as const;
const practicalLabelKeys = {
  light: "ah.eval.light", normal: "ah.eval.normal", heavy: "ah.eval.heavy", extreme: "ah.eval.extreme",
} as const;
const officialGrades: AvatarRank[] = ["excellent", "good", "medium", "poor", "veryPoor"];
const bytesPerMB = 1024 ** 2;
type Filter = "all" | "error" | "warning" | "info";
type WorkbenchKey = keyof typeof workbenchMessages;

function formatLimitVal(key: AvatarMetric, val: number, locale: string, tw: ReturnType<typeof useWorkbenchT>): string {
  if (key === "textureBytes") return `${Math.round(val / bytesPerMB)} MB`;
  if (val >= 10000 && val % 1000 === 0) {
    if (locale === "en-US") return `${Math.round(val / 1000)}k`;
    return `${(val / 10000).toFixed(val % 10000 === 0 ? 0 : 1)}${tw("ah.eval.tenThousand")}`;
  }
  return val.toLocaleString();
}

function localizedMetricEval(
  metric: AvatarHealthMetric,
  platform: AvatarPlatform,
  preset: AvatarHealthPreset,
  locale: string,
  tw: ReturnType<typeof useWorkbenchT>,
) {
  const ev = evaluateAvatarMetric(metric, platform, preset);
  if (locale === "zh-CN") return ev;
  const usePractical = platform === "pc" && preset === "practical";
  if (usePractical) {
    const thresholds = AVATAR_PRACTICAL_PC_LIMITS[metric.key];
    if (!thresholds || !ev.practicalLevel) {
      return { ...ev, label: tw("ah.eval.ref"), hint: "" };
    }
    const [, normal, heavy] = thresholds;
    return {
      ...ev,
      label: tw(practicalLabelKeys[ev.practicalLevel]),
      hint: tw("ah.eval.practicalHint", {
        normal: formatLimitVal(metric.key, normal, locale, tw),
        heavy: formatLimitVal(metric.key, heavy, locale, tw),
      }),
    };
  }
  let rank = metric.rank;
  let refLimit = metric.referenceLimit;
  if (!rank && metric.key === "textureBytes") {
    const t = AVATAR_OFFICIAL_TEXTURE_LIMITS[platform];
    const idx = t.findIndex((lim) => metric.value <= lim);
    rank = idx >= 0 ? officialGrades[idx]! : "veryPoor";
    refLimit = t[3];
  }
  if (!rank) return { ...ev, label: "", hint: "" };
  return {
    ...ev,
    label: tw(rankKeys[rank]),
    hint: refLimit ? tw("ah.eval.officialHint", { limit: formatLimitVal(metric.key, refLimit, locale, tw) }) : "",
  };
}

function localizeTip(
  tip: AvatarHealthTip,
  report: AvatarHealthReport,
  effectivePreset: AvatarHealthPreset,
  blockers: number,
  tw: ReturnType<typeof useWorkbenchT>,
): AvatarHealthTip {
  const metricMap = new Map(report.metrics.map((m) => [m.key, m.value]));
  switch (tip.id) {
    case "blockers":
      return { ...tip, title: tw("ah.sum.tipBlockersTitle", { count: blockers }), detail: tw("ah.sum.tipBlockersDetail") };
    case "vram": {
      const mb = Math.round((metricMap.get("textureBytes") ?? 0) / bytesPerMB);
      return {
        ...tip,
        title: tw(tip.tone === "bad" ? "ah.sum.tipVramTitleBad" : "ah.sum.tipVramTitleWarn", { mb }),
        detail: tw("ah.sum.tipVramDetail"),
      };
    }
    case "tris": {
      const count = (metricMap.get("triangles") ?? 0).toLocaleString();
      return {
        ...tip,
        title: tw(tip.tone === "bad" ? "ah.sum.tipTrisTitleBad" : "ah.sum.tipTrisTitleWarn", { count }),
        detail: tw("ah.sum.tipTrisDetail"),
      };
    }
    case "slots": {
      const count = metricMap.get("materialSlots") ?? 0;
      return {
        ...tip,
        title: tw(tip.tone === "bad" ? "ah.sum.tipSlotsTitleBad" : "ah.sum.tipSlotsTitleWarn", { count }),
        detail: tw("ah.sum.tipSlotsDetail"),
      };
    }
    case "physbones": {
      const count = metricMap.get("physBones") ?? 0;
      return {
        ...tip,
        title: tw(tip.tone === "bad" ? "ah.sum.tipPhysbonesTitleBad" : "ah.sum.tipPhysbonesTitleWarn", { count }),
        detail: tw("ah.sum.tipPhysbonesDetail"),
      };
    }
    case "healthy":
      return {
        ...tip,
        title: tw(effectivePreset === "practical" ? "ah.sum.tipHealthyTitlePractical" : "ah.sum.tipHealthyTitleOfficial"),
        detail: tw(effectivePreset === "practical" ? "ah.sum.tipHealthyDetailPractical" : "ah.sum.tipHealthyDetailOfficial"),
      };
    default:
      return tip;
  }
}

function localizeSummary(
  summary: AvatarHealthSummary,
  report: AvatarHealthReport,
  effectivePreset: AvatarHealthPreset,
  locale: string,
  tw: ReturnType<typeof useWorkbenchT>,
): AvatarHealthSummary {
  if (locale === "zh-CN") return summary;
  const tips = summary.tips.map((tip) => localizeTip(tip, report, effectivePreset, summary.blockers, tw));
  if (summary.blockers > 0) {
    return {
      ...summary,
      headline: tw("ah.sum.headBlockers", { count: summary.blockers }),
      subtext: tw("ah.sum.subBlockers"),
      tips,
    };
  }
  if (summary.extremeCount > 0) {
    return {
      ...summary,
      headline: tw(effectivePreset === "practical" ? "ah.sum.headExtremePractical" : "ah.sum.headExtremeOfficial", { count: summary.extremeCount }),
      subtext: tw(effectivePreset === "practical" ? "ah.sum.subExtremePractical" : "ah.sum.subExtremeOfficial"),
      tips,
    };
  }
  if (summary.heavyCount > 0) {
    return {
      ...summary,
      headline: tw(effectivePreset === "practical" ? "ah.sum.headHeavyPractical" : "ah.sum.headHeavyOfficial", { count: summary.heavyCount }),
      subtext: tw(effectivePreset === "practical" ? "ah.sum.subHeavyPractical" : "ah.sum.subHeavyOfficial"),
      tips,
    };
  }
  return {
    ...summary,
    headline: tw(effectivePreset === "practical" ? "ah.sum.headOkPractical" : "ah.sum.headOkOfficial"),
    subtext: tw("ah.sum.subOk"),
    tips,
  };
}

function findingText(finding: AvatarHealthFinding, field: "title" | "advice", locale: string, tw: ReturnType<typeof useWorkbenchT>): string {
  if (locale === "zh-CN") return finding[field];
  const key = `ah.find.${finding.key}.${field}`;
  if (key in workbenchMessages) return tw(key as WorkbenchKey);
  return finding[field];
}

function rankTone(rank?: AvatarRank): "ok" | "warn" | "bad" | "muted" {
  if (!rank) return "muted";
  if (rank === "veryPoor") return "bad";
  if (rank === "medium" || rank === "poor") return "warn";
  return "ok";
}

function Metric({ metric, platform, preset }: { metric: AvatarHealthMetric; platform: AvatarPlatform; preset: AvatarHealthPreset }) {
  const { locale } = useI18n();
  const tw = useWorkbenchT();
  const value = metric.key === "textureBytes" ? formatBytes(metric.value) : metric.value.toLocaleString();
  const ev = localizedMetricEval(metric, platform, preset, locale, tw);
  const badgeTone = ev.tone === "info" ? "violet" : ev.tone;
  return <div className="ah-metric">
    <div className="ah-metric-top">
      <span>{tw(labelKeys[metric.key])}</span>
      {ev.label && <Badge tone={badgeTone}>{ev.label}</Badge>}
    </div>
    <strong>{value}</strong>
    <div className="ah-metric-badges">
      {ev.hint && <span className="hint">{ev.hint}</span>}
      {metric.runtimeLimit !== undefined && <Badge tone={metric.value > metric.runtimeLimit ? "warn" : "muted"}
        title={tw("ah.runtimeLimitTitle")}>
        {tw("ah.runtimeLimit", { limit: metric.runtimeLimit })}
      </Badge>}
    </div>
    {ev.ratio > 0 && <div className={"ah-meter " + ev.tone} aria-hidden="true">
      <span style={{ width: Math.min(100, Math.max(3, ev.ratio * 100)) + "%" }} />
    </div>}
  </div>;
}

function UploadLimit({ name, limit, unit, value, pending, format = (number) => number.toLocaleString() }: {
  name: string; limit: number; unit: string; value?: number; pending: string; format?: (number: number) => string;
}) {
  const tw = useWorkbenchT();
  const exceeded = value !== undefined && value > limit;
  const atLimit = value === limit;
  return <div>
    <dt>{name}</dt>
    <dd>
      <strong>{value === undefined ? "" : format(value) + " / "}{format(limit)} {unit}</strong>
      {value === undefined && <Badge tone="muted">{pending}</Badge>}
      {(exceeded || atLimit) && <Badge tone={exceeded ? "bad" : "warn"}>{exceeded ? tw("ah.exceeded") : tw("ah.atLimit")}</Badge>}
    </dd>
  </div>;
}

const formatMB = (bytes: number) => (bytes / bytesPerMB).toLocaleString(undefined, { maximumFractionDigits: 2 });

function UploadLimits({ report, disabled, onBuild }: { report: AvatarHealthReport; disabled: boolean; onBuild: () => void }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const bundle = AVATAR_BUNDLE_LIMITS_MB[report.platform];
  const usage = report.expressionUsage;
  const build = report.localBuild;
  const result = build?.status === "succeeded" ? build : undefined;
  const pending = build?.status === "running" ? tw("ah.buildingShort") : tw("ah.pendingBuild");
  return <section className="ah-upload-limits" aria-labelledby="avatar-upload-limits">
    <div className="ah-upload-head row wrap">
      <h4 id="avatar-upload-limits">{t("ah.uploadLimits")}</h4>
      <button className="btn" disabled={disabled || !report.canBuildLocally || build?.status === "running"} onClick={onBuild}>
        {build?.status === "running" ? <><Spinner /> {t("ah.building")}</> : t("ah.localBuildBtn")}
      </button>
    </div>
    <dl>
      <UploadLimit name={report.platform === "pc" ? tw("ah.pcDownload") : tw("ah.questDownload")}
        limit={bundle.download * bytesPerMB} unit="MB" value={result?.downloadBytes} pending={pending} format={formatMB} />
      <UploadLimit name={report.platform === "pc" ? tw("ah.pcUncompressed") : tw("ah.questUncompressed")}
        limit={bundle.uncompressed * bytesPerMB} unit="MB" value={result?.uncompressedBytes}
        pending={result ? tw("ah.sdkNoSize") : pending} format={formatMB} />
      <UploadLimit name={tw("ah.syncedBits")}
        limit={AVATAR_EXPRESSION_LIMITS.syncedExpressionBits} unit="bit" value={usage?.syncedExpressionBits} pending={tw("ah.notRead")} />
      <UploadLimit name={tw("ah.paramCount")}
        limit={AVATAR_EXPRESSION_LIMITS.expressionParameterCount} unit={tw("ah.unitCount")} value={usage?.expressionParameterCount} pending={tw("ah.notRead")} />
    </dl>
    <p>{tw("ah.exprHint")}</p>
    {report.canBuildLocally ? <p>{tw("ah.localBuildHint")}</p>
      : <p>{tw("ah.switchPlatformHint")}</p>}
    {result && <p role="status">{tw("ah.builtAt", { time: new Date(result.builtAt).toLocaleString() })}</p>}
    {build?.status === "failed" && <p className="err ah-feedback" role="alert">{describeError(new Error(build.message))}</p>}
  </section>;
}

export function AvatarHealthPanel({ onClose, unity, embedded, onAskAgent }: { onClose: () => void; unity?: UnityLiveStatus; embedded?: boolean; onAskAgent?: (payload: { prompt: string; skillIds: string[] }) => void }) {
  const { t, locale } = useI18n();
  const tw = useWorkbenchT();
  const unityDisconnected = !!unity && !(unity.status?.ok && unity.status.editor);
  const [platform, setPlatform] = useState<AvatarPlatform>("pc");
  const [preset, setPreset] = useState<AvatarHealthPreset>(readPreset);
  const [report, setReport] = useState<AvatarHealthReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [locating, setLocating] = useState("");
  const [notice, setNotice] = useState("");
  const [startingBuild, setStartingBuild] = useState(false);
  const buildRunning = report?.localBuild?.status === "running";
  const reportId = report?.id;
  const operation = useRef<AbortController | null>(null);
  useEffect(() => () => operation.current?.abort(), []);
  useEffect(() => {
    try { localStorage.setItem(PRESET_KEY, preset); } catch { /* ignore */ }
  }, [preset]);

  useEffect(() => {
    if (!reportId || !buildRunning) return;
    const controller = new AbortController();
    let timer: number | undefined;
    let misses = 0;
    async function poll(id: string) {
      try {
        const latest = await getAvatarLocalBuild(id, controller.signal);
        if (controller.signal.aborted) return;
        misses = 0;
        if (latest.status !== "running") {
          setReport((current) => current?.id === id ? { ...current, localBuild: latest } : current);
          return;
        }
      } catch {
        if (controller.signal.aborted) return;
        if (++misses >= 3) {
          const localBuild = { status: "failed" as const, message: tWorkbench("ah.pollFailed") };
          setReport((current) => current?.id === id ? { ...current, localBuild } : current);
          return;
        }
      }
      timer = window.setTimeout(() => void poll(id), 1200);
    }
    timer = window.setTimeout(() => void poll(reportId), 1200);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [reportId, buildRunning]);

  async function buildLocally() {
    if (!report?.canBuildLocally || operation.current || buildRunning) return;
    const id = report.id;
    const controller = new AbortController();
    operation.current = controller;
    setStartingBuild(true);
    setError("");
    setNotice("");
    try {
      const localBuild = await startAvatarLocalBuild(id, controller.signal);
      if (!controller.signal.aborted) {
        setReport((current) => current?.id === id ? { ...current, localBuild } : current);
      }
    } catch (reason) {
      if (!controller.signal.aborted) setError(describeError(reason));
    } finally {
      operation.current = null;
      if (!controller.signal.aborted) setStartingBuild(false);
    }
  }

  async function run() {
    if (operation.current || buildRunning) return;
    const controller = new AbortController();
    operation.current = controller;
    setBusy(true);
    setError("");
    setNotice("");
    setReport(null);
    setFilter("all");
    try {
      const next = await checkAvatarHealth(platform, controller.signal);
      if (!controller.signal.aborted) setReport(next);
    } catch (reason) {
      if (!controller.signal.aborted) setError(describeError(reason));
    } finally {
      operation.current = null;
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  async function locate(id: string) {
    if (!report || operation.current || buildRunning) return;
    const controller = new AbortController();
    operation.current = controller;
    setLocating(id);
    setNotice("");
    setError("");
    try {
      await locateAvatarHealthFinding(report.id, id, controller.signal);
      if (!controller.signal.aborted) setNotice(tWorkbench("ah.selectedInUnity"));
    } catch (reason) {
      if (!controller.signal.aborted) setError(describeError(reason));
    } finally {
      operation.current = null;
      if (!controller.signal.aborted) setLocating("");
    }
  }

  const counts = { error: 0, warning: 0, info: 0 };
  for (const finding of report?.findings ?? []) counts[finding.severity] += finding.count;
  const visible = report?.findings.filter((finding) => filter === "all" || filter === finding.severity) ?? [];
  const effectivePreset: AvatarHealthPreset = (report?.platform ?? platform) === "pc" ? preset : "official";
  const rawSummary = useMemo(
    () => (report ? summarizeAvatarHealth(report, effectivePreset) : null),
    [report, effectivePreset],
  );
  const summary = rawSummary && report ? localizeSummary(rawSummary, report, effectivePreset, locale, tw) : null;

  const content = (
    <div className="ah-content">
        <section className="ah-toolbar">
          <div>
            <strong>{t("ah.toolbarTitle")}</strong>
            <p>{t("ah.toolbarHint")}</p>
          </div>
          <div className="row wrap">
            <label className="ah-platform">{t("ah.platformLabel")}
              <select aria-label={tw("ah.platformAria")} disabled={busy || !!locating || startingBuild || buildRunning} value={platform}
                onChange={(event) => {
                  setPlatform(event.target.value === "mobile" ? "mobile" : "pc");
                  setReport(null); setError(""); setNotice("");
                }}>
                <option value="pc">PC</option>
                <option value="mobile">{t("ah.platformMobile")}</option>
              </select>
            </label>
            {platform === "pc" && (
              <div className="seg" role="group" aria-label={tw("ah.presetAria")} title={tw("ah.presetTitle")}>
                <button type="button" className={preset === "practical" ? "on" : ""} onClick={() => setPreset("practical")}>{t("ah.presetPractical")}</button>
                <button type="button" className={preset === "official" ? "on" : ""} onClick={() => setPreset("official")}>{t("ah.presetOfficial")}</button>
              </div>
            )}
            <button className="btn primary" disabled={busy || !!locating || startingBuild || buildRunning || unityDisconnected} onClick={() => void run()}>
              {busy ? <><Spinner /> {t("ah.checking")}</> : report ? t("ah.recheck") : t("ah.startCheck")}
            </button>
          </div>
        </section>
        {unityDisconnected && <div className="hint ah-feedback" role="status">{tw("inv.notConnected")}</div>}
        {error && <div className="err ah-feedback" role="alert">{error}</div>}
        {notice && <div className="hint" role="status">{notice}</div>}
        {report && summary && <>
          <section className={`ah-overview ah-overview-${summary.tone}`}>
            <div>
              <div className="row wrap" style={{ gap: "8px" }}>
                <h4>{report.avatarName}</h4>
                <Badge tone={summary.tone}>{summary.headline}</Badge>
              </div>
              <p>{summary.subtext}</p>
              <p className="hint">{report.projectName} · {report.location}</p>
            </div>
            <div className="ah-rank-col">
              {report.sdkRank && <div className="ah-rank" title={tw("ah.officialRankTitle")}>
                <span className="hint">{t("ah.officialRank")}</span>
                <Badge tone={effectivePreset === "practical" ? "muted" : rankTone(report.sdkRank)}>
                  {tw(rankKeys[report.sdkRank])}{effectivePreset === "practical" && (report.sdkRank === "poor" || report.sdkRank === "veryPoor") ? tw("ah.commonPc") : ""}
                </Badge>
              </div>}
              {onAskAgent && report.findings.length > 0 && (
                <button
                  type="button"
                  className="btn tiny primary"
                  style={{ marginTop: "6px" }}
                  onClick={() => {
                    const localized = report.findings.map((finding) => ({
                      finding,
                      title: findingText(finding, "title", locale, tw),
                      advice: findingText(finding, "advice", locale, tw),
                    }));
                    onAskAgent(buildReportFixPrompt(report, localized, locale));
                  }}
                >
                  ✨ {tw("ah.fixReportWithAgent")}
                </button>
              )}
            </div>
          </section>

          <section className="ah-metrics" aria-label={tw("ah.metricsAria")}>
            {primary.map((key) => {
              const metric = report.metrics.find((item) => item.key === key);
              return metric ? <Metric key={key} metric={metric} platform={report.platform} preset={effectivePreset} /> : null;
            })}
          </section>
          <details className="ah-extra">
            <summary>{t("ah.moreMetrics")}</summary>
            <div className="ah-metrics">
              {report.metrics.filter((metric) => !primary.includes(metric.key)).map((metric) => (
                <Metric key={metric.key} metric={metric} platform={report.platform} preset={effectivePreset} />
              ))}
            </div>
          </details>

          <section className="ah-tips" aria-label={t("ah.priorityTips")}>
            <h4>{t("ah.priorityTips")}</h4>
            <div className="ah-tips-list">
              {summary.tips.map((tip) => (
                <div className={`ah-tip ah-tip-${tip.tone}`} key={tip.id}>
                  <div className="row wrap" style={{ gap: "6px" }}>
                    <Badge tone={tip.tone}>{tip.tone === "bad" ? t("ah.tipBad") : tip.tone === "warn" ? t("ah.tipWarn") : t("ah.tipOk")}</Badge>
                    <b>{tip.title}</b>
                  </div>
                  <p>{tip.detail}</p>
                </div>
              ))}
            </div>
          </section>

          <UploadLimits report={report} disabled={busy || startingBuild || !!locating} onBuild={() => void buildLocally()} />

          <p className="ah-scope">
            {effectivePreset === "practical"
              ? tw("ah.scopePractical")
              : tw("ah.scopeOfficial")}
            {" "}{tw("ah.scopeTexture")}
            {report.editorPlatform !== report.platform && " " + tw("ah.scopeMismatch")}
          </p>
          {report.limited && <p className="ah-feedback">{tw("ah.limited")}</p>}
          <section className="ah-findings">
            <div className="row wrap">
              <h4>{t("ah.detailedFindings")}</h4>
              <span className="spacer" />
              <div className="ah-filters" aria-label={tw("ah.filterAria")}>
                {(["all", "error", "warning", "info"] as const).map((item) => <button type="button" key={item}
                  className={"btn tiny " + (filter === item ? "primary" : "")} aria-pressed={filter === item} onClick={() => setFilter(item)}>
                  {item === "all" ? t("common.all") : (item === "error" ? t("ah.sevError") : item === "warning" ? t("ah.sevWarning") : t("ah.sevInfo")) + " " + counts[item]}
                </button>)}
              </div>
            </div>
            {!visible.length && <p className="hint">{filter === "all" ? t("ah.noFindings") : t("ah.noFilterFindings")}</p>}
            {visible.map((finding) => (
              <Finding
                key={finding.key}
                finding={finding}
                locating={locating}
                onLocate={(key) => void locate(key)}
                onAskAgent={onAskAgent && report ? () => {
                  const title = findingText(finding, "title", locale, tw);
                  const advice = findingText(finding, "advice", locale, tw);
                  const prompt = buildFindingFixPrompt(report, { finding, title, advice }, locale);
                  onAskAgent({ prompt, skillIds: recommendSkillsForFinding(finding) });
                } : undefined}
              />
            ))}
          </section>
        </>}
    </div>
  );

  if (embedded) {
    return <section className="embedded-panel avatar-health" aria-label={t("ah.title")}>{content}</section>;
  }

  return <div className="backdrop" onClick={onClose}>
    <section className="drawer avatar-health" role="dialog" aria-labelledby="avatar-health-title" onClick={(event) => event.stopPropagation()}>
      <header className="drawer-head">
        <h3 id="avatar-health-title">{t("ah.title")}</h3>
        <button className="btn" data-dialog-close onClick={onClose}>{t("common.close")}</button>
      </header>
      {content}
    </section>
  </div>;
}

function Finding({ finding, locating, onLocate, onAskAgent }: { finding: AvatarHealthFinding; locating: string; onLocate: (id: string) => void; onAskAgent?: () => void }) {
  const { t, locale } = useI18n();
  const tw = useWorkbenchT();
  const tone = finding.severity === "error" ? "bad" : finding.severity === "warning" ? "warn" : "muted";
  const sevLabel = finding.severity === "error" ? t("ah.sevError") : finding.severity === "warning" ? t("ah.sevWarning") : t("ah.sevInfo");
  const label = finding.sdkLimit === "upload" ? tw("ah.uploadBlock") : finding.sdkLimit === "menu" ? tw("ah.menuLimit") : sevLabel;
  return <details className="ah-finding" open={finding.severity === "error" || undefined}>
    <summary>
      <Badge tone={tone}>{label}</Badge>
      <strong>{findingText(finding, "title", locale, tw)}</strong>
      <span className="hint">{tw("ah.findingCount", { area: tw(areaKeys[finding.area]), count: finding.count })}</span>
    </summary>
    <div className="row wrap" style={{ justifyContent: "space-between", alignItems: "center", gap: "8px" }}>
      <p style={{ margin: 0 }}>{findingText(finding, "advice", locale, tw)}</p>
      {onAskAgent && (
        <button type="button" className="btn tiny" onClick={onAskAgent}>
          ✨ {tw("ah.fixFindingWithAgent")}
        </button>
      )}
    </div>
    {finding.examples.map((sample, index) => <div className="ah-example row wrap" key={sample.locator ?? index}>
      <div>
        {sample.path && <code>{sample.path}</code>}
        {sample.detail && <div className="hint">{sample.detail}</div>}
      </div>
      {sample.locator !== undefined && <button className="btn tiny" disabled={!!locating} onClick={() => onLocate(sample.locator!)}>
        {locating === sample.locator ? t("ah.locating") : t("ah.locateUnity")}
      </button>}
    </div>)}
    {finding.count > finding.examples.length && <p>{tw("ah.showingFirst", { count: finding.examples.length })}</p>}
  </details>;
}
