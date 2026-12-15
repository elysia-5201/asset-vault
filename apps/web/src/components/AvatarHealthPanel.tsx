import { useEffect, useMemo, useRef, useState } from "react";
import {
  AVATAR_BUNDLE_LIMITS_MB, AVATAR_EXPRESSION_LIMITS, evaluateAvatarMetric, summarizeAvatarHealth,
  type AvatarHealthFinding, type AvatarHealthMetric, type AvatarHealthPreset,
  type AvatarHealthReport, type AvatarMetric, type AvatarPlatform, type AvatarRank,
} from "@core/avatar-health";
import { describeError } from "../api";
import { checkAvatarHealth, getAvatarLocalBuild, locateAvatarHealthFinding, startAvatarLocalBuild } from "../avatar-health-api";
import { formatBytes } from "../util";
import { Badge, Spinner } from "./ui";
import "./avatar-health.css";

const PRESET_KEY = "av.avatarHealthPreset";
function readPreset(): AvatarHealthPreset {
  try { return localStorage.getItem(PRESET_KEY) === "official" ? "official" : "practical"; } catch { return "practical"; }
}

const labels: Record<AvatarMetric, string> = {
  triangles: "模型三角面", materialSlots: "材质槽", materials: "独立材质", textureBytes: "纹理内存估算",
  textures: "纹理", physBones: "PhysBone 组件", bones: "蒙皮使用的骨骼", skinnedMeshes: "蒙皮渲染器",
  basicMeshes: "普通网格渲染器", animators: "Animator 组件", particles: "粒子系统", physBoneColliders: "PhysBone 碰撞器",
  objects: "层级对象",
};
const primary: AvatarMetric[] = ["triangles", "materialSlots", "materials", "textureBytes", "physBones", "bones"];
const ranks: Record<AvatarRank, string> = {
  excellent: "优秀", good: "良好", medium: "中等", poor: "较差", veryPoor: "很差",
};
const severityLabels = { error: "错误", warning: "提醒", info: "建议" } as const;
const areas = { assets: "素材", rig: "骨架", animation: "动画", expressions: "表达式", modular: "Modular Avatar" } as const;
type Filter = "all" | keyof typeof severityLabels;

function rankTone(rank?: AvatarRank): "ok" | "warn" | "bad" | "muted" {
  if (!rank) return "muted";
  if (rank === "veryPoor") return "bad";
  if (rank === "medium" || rank === "poor") return "warn";
  return "ok";
}

function Metric({ metric, platform, preset }: { metric: AvatarHealthMetric; platform: AvatarPlatform; preset: AvatarHealthPreset }) {
  const value = metric.key === "textureBytes" ? formatBytes(metric.value) : metric.value.toLocaleString();
  const ev = evaluateAvatarMetric(metric, platform, preset);
  const badgeTone = ev.tone === "info" ? "violet" : ev.tone;
  return <div className="ah-metric">
    <div className="ah-metric-top">
      <span>{labels[metric.key]}</span>
      {ev.label && <Badge tone={badgeTone}>{ev.label}</Badge>}
    </div>
    <strong>{value}</strong>
    <div className="ah-metric-badges">
      {ev.hint && <span className="hint">{ev.hint}</span>}
      {metric.runtimeLimit !== undefined && <Badge tone={metric.value > metric.runtimeLimit ? "warn" : "muted"}
        title="超限时，VRChat 移除移动端受限组件">
        运行上限 {metric.runtimeLimit}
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
  const exceeded = value !== undefined && value > limit;
  const atLimit = value === limit;
  return <div>
    <dt>{name}</dt>
    <dd>
      <strong>{value === undefined ? "" : format(value) + " / "}{format(limit)} {unit}</strong>
      {value === undefined && <Badge tone="muted">{pending}</Badge>}
      {(exceeded || atLimit) && <Badge tone={exceeded ? "bad" : "warn"}>{exceeded ? "超出上限" : "已达上限"}</Badge>}
    </dd>
  </div>;
}

const bytesPerMB = 1024 ** 2;
const formatMB = (bytes: number) => (bytes / bytesPerMB).toLocaleString(undefined, { maximumFractionDigits: 2 });

function UploadLimits({ report, disabled, onBuild }: { report: AvatarHealthReport; disabled: boolean; onBuild: () => void }) {
  const bundle = AVATAR_BUNDLE_LIMITS_MB[report.platform];
  const usage = report.expressionUsage;
  const build = report.localBuild;
  const result = build?.status === "succeeded" ? build : undefined;
  const pending = build?.status === "running" ? "构建中" : "待 SDK 构建";
  return <section className="ah-upload-limits" aria-labelledby="avatar-upload-limits">
    <div className="ah-upload-head row wrap">
      <h4 id="avatar-upload-limits">VRChat 官方上传上限</h4>
      <button className="btn" disabled={disabled || !report.canBuildLocally || build?.status === "running"} onClick={onBuild}>
        {build?.status === "running" ? <><Spinner /> SDK 构建中</> : "本地构建并测大小"}
      </button>
    </div>
    <dl>
      <UploadLimit name={report.platform === "pc" ? "PC 下载包" : "Quest / Android 下载包"}
        limit={bundle.download * bytesPerMB} unit="MB" value={result?.downloadBytes} pending={pending} format={formatMB} />
      <UploadLimit name={report.platform === "pc" ? "PC 解压包" : "Quest / Android 解压包"}
        limit={bundle.uncompressed * bytesPerMB} unit="MB" value={result?.uncompressedBytes}
        pending={result ? "SDK 未提供大小" : pending} format={formatMB} />
      <UploadLimit name="同步表达式参数位数"
        limit={AVATAR_EXPRESSION_LIMITS.syncedExpressionBits} unit="bit" value={usage?.syncedExpressionBits} pending="未读取" />
      <UploadLimit name="自定义表达式参数总数"
        limit={AVATAR_EXPRESSION_LIMITS.expressionParameterCount} unit="个" value={usage?.expressionParameterCount} pending="未读取" />
    </dl>
    <p>表达式参数取自构建前，构建插件可能调整最终用量。</p>
    {report.canBuildLocally ? <p>在 Unity 本地构建并读取包体积，不会发布到 VRChat。</p>
      : <p>请在 Unity 打开 Avatar 所在场景，将构建目标切换到所选平台，然后重新检查。</p>}
    {result && <p role="status">本地构建完成于 {new Date(result.builtAt).toLocaleString()}。</p>}
    {build?.status === "failed" && <p className="err ah-feedback" role="alert">{build.message}</p>}
  </section>;
}

export function AvatarHealthPanel({ onClose }: { onClose: () => void }) {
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
          const localBuild = { status: "failed" as const, message: "暂时无法读取构建状态。请重新检查 Avatar，或在 Unity Console 查看构建结果。" };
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
      if (!controller.signal.aborted) setNotice("已在 Unity 中选中。");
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
  const summary = useMemo(
    () => (report ? summarizeAvatarHealth(report, effectivePreset) : null),
    [report, effectivePreset],
  );

  return <div className="backdrop" onClick={onClose}>
    <section className="drawer avatar-health" role="dialog" aria-labelledby="avatar-health-title" onClick={(event) => event.stopPropagation()}>
      <header className="drawer-head">
        <h3 id="avatar-health-title">Avatar 健康与性能诊断</h3>
        <button className="btn" data-dialog-close onClick={onClose}>关闭</button>
      </header>
      <div className="ah-content">
        <section className="ah-toolbar">
          <div>
            <strong>检查 Unity 中的 Avatar</strong>
            <p>可选中 Avatar 或 Prefab。未选择时自动检查当前场景中唯一的 Avatar。</p>
          </div>
          <div className="row wrap">
            <label className="ah-platform">平台
              <select aria-label="对照平台" disabled={busy || !!locating || startingBuild || buildRunning} value={platform}
                onChange={(event) => {
                  setPlatform(event.target.value === "mobile" ? "mobile" : "pc");
                  setReport(null); setError(""); setNotice("");
                }}>
                <option value="pc">PC</option>
                <option value="mobile">Quest / 移动端</option>
              </select>
            </label>
            {platform === "pc" && (
              <div className="seg" role="group" aria-label="评估标准" title="PC 实战按真实 BOOTH 改模/穿搭区间评估，VRChat 官方按 SDK 严苛等级评估">
                <button type="button" className={preset === "practical" ? "on" : ""} onClick={() => setPreset("practical")}>PC 实战</button>
                <button type="button" className={preset === "official" ? "on" : ""} onClick={() => setPreset("official")}>VRChat 官方</button>
              </div>
            )}
            <button className="btn primary" disabled={busy || !!locating || startingBuild || buildRunning} onClick={() => void run()}>
              {busy ? <><Spinner /> 检查中</> : report ? "重新检查" : "开始检查"}
            </button>
          </div>
        </section>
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
              {report.sdkRank && <div className="ah-rank" title="VRChat 官方展示等级（PC 端超过 7 万面即显示为很差，不影响上传）">
                <span className="hint">官方等级</span>
                <Badge tone={effectivePreset === "practical" ? "muted" : rankTone(report.sdkRank)}>
                  {ranks[report.sdkRank]}{effectivePreset === "practical" && (report.sdkRank === "poor" || report.sdkRank === "veryPoor") ? "（PC 常见）" : ""}
                </Badge>
              </div>}
            </div>
          </section>

          <section className="ah-metrics" aria-label="性能指标">
            {primary.map((key) => {
              const metric = report.metrics.find((item) => item.key === key);
              return metric ? <Metric key={key} metric={metric} platform={report.platform} preset={effectivePreset} /> : null;
            })}
          </section>
          <details className="ah-extra">
            <summary>更多性能指标（网格、骨骼、碰撞器、Animator、粒子）</summary>
            <div className="ah-metrics">
              {report.metrics.filter((metric) => !primary.includes(metric.key)).map((metric) => (
                <Metric key={metric.key} metric={metric} platform={report.platform} preset={effectivePreset} />
              ))}
            </div>
          </details>

          <section className="ah-tips" aria-label="优先优化建议">
            <h4>优先优化建议</h4>
            <div className="ah-tips-list">
              {summary.tips.map((tip) => (
                <div className={`ah-tip ah-tip-${tip.tone}`} key={tip.id}>
                  <div className="row wrap" style={{ gap: "6px" }}>
                    <Badge tone={tip.tone}>{tip.tone === "bad" ? "优先处理" : tip.tone === "warn" ? "建议优化" : "状态良好"}</Badge>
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
              ? "当前使用「PC 实战」参考线（12万/25万/45万面、80/180/350 MB 显存），随时可在顶部切换「VRChat 官方」查看官方严格门槛。"
              : "当前使用 VRChat 官方性能等级门槛。"}
            {" "}纹理内存按编辑器当前导入设置估算。
            {report.editorPlatform !== report.platform && " 编辑器的构建目标与对照平台不同。"}
          </p>
          {report.limited && <p className="ah-feedback">部分复杂引用已达到检查上限，报告保留已核对的结果。</p>}
          <section className="ah-findings">
            <div className="row wrap">
              <h4>详细检查项</h4>
              <span className="spacer" />
              <div className="ah-filters" aria-label="结果筛选">
                {(["all", "error", "warning", "info"] as const).map((item) => <button type="button" key={item}
                  className={"btn tiny " + (filter === item ? "primary" : "")} aria-pressed={filter === item} onClick={() => setFilter(item)}>
                  {item === "all" ? "全部" : severityLabels[item] + " " + counts[item]}
                </button>)}
              </div>
            </div>
            {!visible.length && <p className="hint">{filter === "all" ? "已检查的项目未发现问题。" : "此筛选下没有结果。"}</p>}
            {visible.map((finding) => <Finding key={finding.key} finding={finding} locating={locating} onLocate={(key) => void locate(key)} />)}
          </section>
        </>}
      </div>
    </section>
  </div>;
}

function Finding({ finding, locating, onLocate }: { finding: AvatarHealthFinding; locating: string; onLocate: (id: string) => void }) {
  const tone = finding.severity === "error" ? "bad" : finding.severity === "warning" ? "warn" : "muted";
  const label = finding.sdkLimit === "upload" ? "上传阻断" : finding.sdkLimit === "menu" ? "菜单上限" : severityLabels[finding.severity];
  return <details className="ah-finding" open={finding.severity === "error" || undefined}>
    <summary>
      <Badge tone={tone}>{label}</Badge>
      <strong>{finding.title}</strong>
      <span className="hint">{areas[finding.area]} · {finding.count} 处</span>
    </summary>
    <p>{finding.advice}</p>
    {finding.examples.map((sample, index) => <div className="ah-example row wrap" key={sample.locator ?? index}>
      <div>
        {sample.path && <code>{sample.path}</code>}
        {sample.detail && <div className="hint">{sample.detail}</div>}
      </div>
      {sample.locator !== undefined && <button className="btn tiny" disabled={!!locating} onClick={() => onLocate(sample.locator!)}>
        {locating === sample.locator ? "定位中" : "在 Unity 中定位"}
      </button>}
    </div>)}
    {finding.count > finding.examples.length && <p>已显示前 {finding.examples.length} 个位置。</p>}
  </details>;
}
