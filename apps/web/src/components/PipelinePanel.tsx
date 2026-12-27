import { useCallback, useEffect, useRef, useState } from "react";
import type { PipelineEvent, PipelineOverview, PipelineStage, PipelineTask } from "../types";
import {
  boostPipelineAsset, cancelPipelineTask, describeError, gcPipeline, getPipeline,
  listPipelineEvents, listPipelineTasks, pausePipeline, reindexPipelineAsset, resumePipeline, retryPipelineTask,
} from "../api";
import { formatBytes, formatDate, shortenPath } from "../util";
import { Badge, Collapsible, Section, Spinner } from "./ui";
import { tImportScan, useImportScanT } from "../i18n/modules/import_scan";

/**
 * 索引流水线监控（v0.6.0 §13）。
 * 与「作业」面板并列：作业是**条目级**的一次性任务，流水线是**资产级**的分阶段队列。
 * 数据全部走 api.ts（组件不直接 fetch）；轮询 2s，页面不可见时跳过（后台标签页不烧 IO）。
 */

export const PIPELINE_STAGE_ORDER: PipelineStage[] = ["hash", "archive", "unitypackage", "thumbs", "meta", "categorize", "fts"];
export const PIPELINE_STAGE_LABEL: Record<string, string> = {
  get hash() { return tImportScan("pipe.stage.hash"); },
  get archive() { return tImportScan("pipe.stage.archive"); },
  get unitypackage() { return tImportScan("pipe.stage.unitypackage"); },
  get thumbs() { return tImportScan("pipe.stage.thumbs"); },
  get meta() { return tImportScan("pipe.stage.meta"); },
  get categorize() { return tImportScan("pipe.stage.categorize"); },
  get fts() { return tImportScan("pipe.stage.fts"); },
};
export const PIPELINE_STATE_LABEL: Record<string, string> = {
  get queued() { return tImportScan("pipe.state.queued"); },
  get running() { return tImportScan("pipe.state.running"); },
  get waiting_retry() { return tImportScan("pipe.state.waiting_retry"); },
  get failed() { return tImportScan("pipe.state.failed"); },
  get done() { return tImportScan("pipe.state.done"); },
  get cancelled() { return tImportScan("pipe.state.cancelled"); },
  get skipped() { return tImportScan("pipe.state.skipped"); },
};

type Tone = "ok" | "warn" | "bad" | "busy" | "muted" | "violet" | "";
export function pipelineStateTone(state: string): Tone {
  if (state === "done") return "ok";
  if (state === "failed") return "bad";
  if (state === "waiting_retry") return "warn";
  if (state === "running") return "busy";
  if (state === "cancelled" || state === "skipped") return "muted";
  return "";
}

export function fmtMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) return Math.round(ms) + "ms";
  if (ms < 60000) return (ms / 1000).toFixed(1) + "s";
  const m = Math.floor(ms / 60000);
  return m + "m" + Math.round((ms % 60000) / 1000) + "s";
}
/** 距今多久（用于「已运行」与任务年龄）。 */
export function fmtAge(iso: string | null | undefined): string {
  if (!iso) return "—";
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return "—";
  const ms = Date.now() - t;
  if (ms <= 0) return "0s";
  if (ms < 60000) return Math.floor(ms / 1000) + "s";
  if (ms < 3600000) return Math.floor(ms / 60000) + "m";
  return Math.floor(ms / 3600000) + "h" + Math.floor((ms % 3600000) / 60000) + "m";
}
/** 进度条：优先字节（下载/哈希/解包），否则条目数（元数据/分类）。 */
export function progressOf(t: PipelineTask): { pct: number; text: string } {
  if (t.bytes_total && t.bytes_total > 0) {
    return { pct: Math.max(0, Math.min(100, (t.bytes_done / t.bytes_total) * 100)), text: formatBytes(t.bytes_done) + " / " + formatBytes(t.bytes_total) };
  }
  if (t.items_total && t.items_total > 0) {
    return { pct: Math.max(0, Math.min(100, (t.items_done / t.items_total) * 100)), text: tImportScan("pipe.progressItems", { done: t.items_done, total: t.items_total }) };
  }
  if (t.bytes_done > 0) return { pct: 0, text: formatBytes(t.bytes_done) };
  if (t.items_done > 0) return { pct: 0, text: tImportScan("pipe.progressDoneItems", { done: t.items_done }) };
  return { pct: 0, text: "" };
}

interface TaskRowProps {
  t: PipelineTask;
  events: PipelineEvent[];
  open: boolean;
  busy: boolean;
  onToggle: () => void;
  onRetry: () => void;
  onCancel: () => void;
  onReindex: () => void;
  onBoost: () => void;
}

function TaskRow(props: TaskRowProps) {
  const ti = useImportScanT();
  const t = props.t;
  const pr = progressOf(t);
  const terminal = t.state === "done" || t.state === "cancelled" || t.state === "skipped";
  return (
    <div className="pipe-task">
      <div className="top">
        <span className="mono hint">#{t.id}</span>
        <span className="hint">{PIPELINE_STAGE_LABEL[t.stage] ?? t.stage}</span>
        <Badge tone={pipelineStateTone(t.state)} title={t.state}>{PIPELINE_STATE_LABEL[t.state] ?? t.state}</Badge>
        {t.attempts > 0 && <span className="hint">{ti("pipe.attempts", { attempts: t.attempts, max: t.max_attempts || "?" })}</span>}
        <span className="spacer" />
        <span className="mono hint">{ti("pipe.assetId", { id: t.asset_id })}</span>
      </div>
      {t.path && <div className="hint mono" style={{ wordBreak: "break-all" }}>{shortenPath(t.path, 96)}</div>}
      {pr.text && <div className="pipe-bar"><i style={{ width: pr.pct + "%" }} /></div>}
      {pr.text && <div className="hint mono">{pr.text}</div>}
      {t.error && (
        <div className="err-text" title={t.error}>
          {t.error_code ? "[" + t.error_code + "] " : ""}{t.error}
        </div>
      )}
      <div className="row wrap" style={{ gap: "5px" }}>
        <button className="btn tiny" disabled={props.busy || terminal} onClick={props.onRetry} title="POST /pipeline/tasks/:id/retry">{ti("common.retry")}</button>
        <button className="btn tiny danger" disabled={props.busy || terminal} onClick={props.onCancel} title="POST /pipeline/tasks/:id/cancel">{ti("common.cancel")}</button>
        <button className="btn tiny ghost" disabled={props.busy} onClick={props.onReindex} title={ti("pipe.reindexTitle")}>{ti("pipe.reindexBtn")}</button>
        <button className="btn tiny ghost" disabled={props.busy} onClick={props.onBoost} title={ti("pipe.boostTitle")}>{ti("pipe.boostBtn")}</button>
        <button className="btn tiny ghost" onClick={props.onToggle}>{props.open ? ti("common.collapse") : ti("common.details")}</button>
        {props.busy && <Spinner />}
      </div>
      {props.open && (
        <div style={{ marginTop: "3px", display: "flex", flexDirection: "column", gap: "3px" }}>
          <div className="hint mono">{ti("pipe.timestamps", { created: formatDate(t.created_at), started: t.started_at ? formatDate(t.started_at) : "—", finished: t.finished_at ? formatDate(t.finished_at) : "—" })}</div>
          <div className="hint mono">
            {ti("pipe.taskMeta", { priority: t.priority, item: t.item_id === null ? "—" : "#" + t.item_id })}
            {t.size !== null && t.size !== undefined ? ti("pipe.taskSize", { size: formatBytes(t.size) }) : ""}
            {t.next_retry_at ? ti("pipe.taskNextRetry", { time: formatDate(t.next_retry_at) }) : ""}
          </div>
          <div className="hint">{ti("pipe.eventsTitle", { suffix: props.events.length ? ti("pipe.eventsCount", { count: props.events.length }) : "" })}</div>
          <div className="pipe-ev">
            {props.events.length
              ? props.events.map((e) => (
                  <div key={e.id}>
                    {formatDate(e.at)} {e.event}
                    {e.stage ? " · " + (PIPELINE_STAGE_LABEL[e.stage] ?? e.stage) : ""}
                    {e.detail ? " :: " + e.detail : ""}
                  </div>
                ))
              : <div>{ti("pipe.noEvents")}</div>}
          </div>
        </div>
      )}
    </div>
  );
}

const STATE_FILTER_KEYS = [
  { value: "", key: "common.all" },
  { value: "running", key: "pipe.state.running" },
  { value: "queued", key: "pipe.state.queued" },
  { value: "waiting_retry", key: "pipe.colRetry" },
  { value: "failed", key: "pipe.state.failed" },
] as const;

export function PipelinePanel(props: { onToast: (kind: "ok" | "bad" | "info", text: string) => void }) {
  const ti = useImportScanT();
  const [ov, setOv] = useState<PipelineOverview | null>(null);
  const [tasks, setTasks] = useState<PipelineTask[]>([]);
  const [events, setEvents] = useState<PipelineEvent[]>([]);
  const [err, setErr] = useState("");
  const [loading, setLoading] = useState(true);
  const [auto, setAuto] = useState(true);
  const [stateFilter, setStateFilter] = useState("");
  const [stageFilter, setStageFilter] = useState("");
  const [openTask, setOpenTask] = useState<number | null>(null);
  const [busy, setBusy] = useState<string[]>([]);
  const [updatedAt, setUpdatedAt] = useState("");
  const running = useRef(false);

  const refresh = useCallback(async () => {
    if (running.current) return;
    running.current = true;
    try {
      // 三个请求互不拖累：总览挂了也要能看任务列表（反之亦然）。
      const [o, ts, es] = await Promise.allSettled([
        getPipeline(),
        listPipelineTasks({ state: stateFilter || undefined, stage: stageFilter || undefined, limit: 50 }),
        listPipelineEvents(0, 200),
      ]);
      if (o.status === "fulfilled") setOv(o.value);
      if (ts.status === "fulfilled") setTasks(ts.value);
      if (es.status === "fulfilled") setEvents(es.value);
      if (o.status === "fulfilled") setErr("");
      else setErr(describeError(o.reason));
      setUpdatedAt(new Date().toISOString());
    } finally {
      running.current = false;
      setLoading(false);
    }
  }, [stateFilter, stageFilter]);

  useEffect(() => {
    void refresh();
    if (!auto) return;
    const tick = (): void => {
      // 后台标签页不轮询：面板可能一直挂在侧栏
      const hidden = typeof document !== "undefined" && document.hidden;
      if (!hidden) void refresh();
    };
    const timer = setInterval(tick, 2000);
    const onVisible = (): void => { if (typeof document === "undefined" || !document.hidden) void refresh(); };
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisible);
    if (typeof window !== "undefined") window.addEventListener("focus", onVisible);
    return () => {
      clearInterval(timer);
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisible);
      if (typeof window !== "undefined") window.removeEventListener("focus", onVisible);
    };
  }, [auto, refresh]);

  const isBusy = (key: string): boolean => busy.includes(key);
  /** 统一动作壳：加锁 → 调 API → toast → 刷新（失败只弹错，不清空已有数据）。 */
  const run = <T,>(key: string, start: () => Promise<T>, done: (r: T) => string): void => {
    setBusy((b) => (b.includes(key) ? b : [...b, key]));
    start()
      .then((r) => { props.onToast("ok", done(r)); void refresh(); })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setBusy((b) => b.filter((x) => x !== key)));
  };

  const stageRows = ov && ov.stages.length
    ? ov.stages
    : PIPELINE_STAGE_ORDER.map((s) => ({ stage: s, queued: 0, running: 0, waitingRetry: 0, failed: 0, done: 0, skipped: 0, avgMs: null as number | null }));
  const hitPct = ov ? (ov.cache.hitRate <= 1 ? ov.cache.hitRate * 100 : ov.cache.hitRate) : 0;
  const cachePct = ov && ov.cache.maxBytes > 0 ? Math.min(100, (ov.cache.bytes / ov.cache.maxBytes) * 100) : 0;
  const failedTasks = tasks.filter((t) => t.state === "failed").slice(0, 5);
  const eventsOf = (id: number): PipelineEvent[] => events.filter((e) => e.task_id === id).slice(-12);
  const nonDefault = ov ? Object.entries(ov.nonDefaultLimits) : [];

  return (
    <div className="col-scroll">
      <div className="pane-body" style={{ display: "flex", flexDirection: "column", gap: "9px" }}>
        {/* 控制条 */}
        <div className="row wrap" style={{ gap: "6px" }}>
          <Badge tone={!ov ? "" : !ov.started ? "muted" : ov.paused ? "warn" : "ok"}>
            {!ov ? ti("common.unknown") : !ov.started ? ti("pipe.statusNotStarted") : ov.paused ? ti("pipe.statusPaused") : ti("pipe.statusRunning")}
          </Badge>
          <span className="hint" title={updatedAt ? ti("pipe.lastRefreshTitle", { time: formatDate(updatedAt) }) : ""}>
            {ti("pipe.processedSummary", { processed: ov?.processed ?? 0, failures: ov?.failures ?? 0 })}
          </span>
          <span className="spacer" />
          <button
            className="btn tiny"
            disabled={!ov || isBusy("pipe")}
            onClick={() => run("pipe", () => (ov?.paused ? resumePipeline() : pausePipeline()), (r) => (r.paused ? ti("pipe.pausedToast") : ti("pipe.resumedToast")))}
          >
            {ov?.paused ? ti("pipe.resumeBtn") : ti("pipe.pauseBtn")}
          </button>
          <button
            className="btn tiny"
            disabled={isBusy("gc")}
            onClick={() => run("gc", gcPipeline, (r) => ti("pipe.gcToast", { removed: r.removed, bytes: formatBytes(r.bytes) }))}
            title="POST /pipeline/gc"
          >
            {ti("pipe.gcBtn")}
          </button>
          <button className="btn tiny ghost" onClick={() => void refresh()}>{ti("common.refresh")}</button>
          <label className="chk" title={ti("pipe.autoTitle")}>
            <input type="checkbox" checked={auto} onChange={(e) => setAuto(e.target.checked)} />{ti("pipe.autoLabel")}
          </label>
        </div>

        {err && <div className="err">{ti("pipe.unavailable", { err })}</div>}
        {loading && !ov && <div className="hint"><Spinner /> {ti("pipe.loading")}</div>}

        {/* 总览计数 */}
        <div className="pipe-stats">
          <div className="pipe-stat busy"><b>{ov?.running ?? 0}</b><span>{ti("pipe.statRunning")}</span></div>
          <div className="pipe-stat"><b>{ov?.queued ?? 0}</b><span>{ti("pipe.state.queued")}</span></div>
          <div className={"pipe-stat" + ((ov?.waitingRetry ?? 0) > 0 ? " warn" : "")}><b>{ov?.waitingRetry ?? 0}</b><span>{ti("pipe.state.waiting_retry")}</span></div>
          <div className={"pipe-stat" + ((ov?.failed ?? 0) > 0 ? " bad" : "")}><b>{ov?.failed ?? 0}</b><span>{ti("pipe.state.failed")}</span></div>
          <div className="pipe-stat ok"><b>{ov?.done ?? 0}</b><span>{ti("pipe.state.done")}</span></div>
          <div className="pipe-stat"><b>{ov?.cancelled ?? 0}</b><span>{ti("pipe.state.cancelled")}</span></div>
          <div className="pipe-stat"><b>{ov?.skipped ?? 0}</b><span>{ti("pipe.state.skipped")}</span></div>
          <div className="pipe-stat"><b>{ov ? fmtAge(ov.startedAt) : "—"}</b><span>{ti("pipe.statUptime")}</span></div>
        </div>

        {/* 阶段 */}
        <Section title={ti("pipe.stagesTitle")} right={<span className="hint">{ti("pipe.avgTimeHint")}</span>}>
          <table className="pipe-table">
            <thead>
              <tr><th>{ti("pipe.colStage")}</th><th>{ti("pipe.state.running")}</th><th>{ti("pipe.state.queued")}</th><th>{ti("pipe.colRetry")}</th><th>{ti("pipe.state.failed")}</th><th>{ti("pipe.state.done")}</th><th>{ti("pipe.state.skipped")}</th><th>{ti("pipe.colAvgMs")}</th></tr>
            </thead>
            <tbody>
              {stageRows.map((s) => (
                <tr key={s.stage} className={s.failed > 0 ? "hot" : ""}>
                  <td>{PIPELINE_STAGE_LABEL[s.stage] ?? s.stage}</td>
                  <td>{s.running}</td>
                  <td>{s.queued}</td>
                  <td>{s.waitingRetry}</td>
                  <td>{s.failed}</td>
                  <td>{s.done}</td>
                  <td>{s.skipped}</td>
                  <td>{fmtMs(s.avgMs)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </Section>

        {/* 缓存 / 内存 */}
        <Section title={ti("pipe.cacheMemoryTitle")}>
          <div className="pipe-kv"><span className="hint">{ti("pipe.hitRate")}</span><b>{ov ? hitPct.toFixed(1) + "%" : "—"}</b></div>
          <div className="pipe-kv"><span className="hint">{ti("pipe.hitsEntries")}</span><span className="mono">{ov ? ov.cache.hits + " / " + ov.cache.entries : "—"}</span></div>
          <div className="pipe-bar" title={ov ? formatBytes(ov.cache.bytes) + " / " + formatBytes(ov.cache.maxBytes) : ""}>
            <i style={{ width: cachePct + "%" }} />
          </div>
          <div className="pipe-kv"><span className="hint">{ti("pipe.cacheUsage")}</span><span className="mono">{ov ? formatBytes(ov.cache.bytes) + " / " + formatBytes(ov.cache.maxBytes) : "—"}</span></div>
          <div className="pipe-kv"><span className="hint">{ti("pipe.memoryRss")}</span><span className="mono">{ov ? formatBytes(ov.memory.rss) : "—"}</span></div>
          <div className="pipe-kv"><span className="hint">{ti("pipe.heap")}</span><span className="mono">{ov ? formatBytes(ov.memory.heapUsed) + " / " + formatBytes(ov.memory.heapTotal) : "—"}</span></div>
          <div className="pipe-kv"><span className="hint">external</span><span className="mono">{ov ? formatBytes(ov.memory.external) : "—"}</span></div>
        </Section>

        {/* 最近失败 */}
        <Section title={ti("pipe.recentFailures")} right={<span className="hint">{failedTasks.length ? ti("pipe.countItems", { count: failedTasks.length }) : ti("pipe.none")}</span>}>
          {ov?.lastError && (
            <div className="pipe-fail">
              <div>
                {formatDate(ov.lastError.at)} · {PIPELINE_STAGE_LABEL[ov.lastError.stage] ?? ov.lastError.stage} · {ti("pipe.assetId", { id: ov.lastError.assetId })}
              </div>
              <div className="mono" style={{ wordBreak: "break-all" }}>{ov.lastError.message}</div>
            </div>
          )}
          {failedTasks.map((t) => (
            <div key={t.id} style={{ marginTop: ov?.lastError ? "6px" : 0 }}>
              <TaskRow
                t={t}
                events={eventsOf(t.id)}
                open={openTask === t.id}
                busy={isBusy("task:" + t.id)}
                onToggle={() => setOpenTask((v) => (v === t.id ? null : t.id))}
                onRetry={() => run("task:" + t.id, () => retryPipelineTask(t.id), (r) => ti("pipe.taskRetried", { id: r.id, state: r.state }))}
                onCancel={() => run("task:" + t.id, () => cancelPipelineTask(t.id), (r) => ti("pipe.taskStateChanged", { id: r.id, state: r.state }))}
                onReindex={() => run("asset:" + t.asset_id, () => reindexPipelineAsset(t.asset_id), (r) => ti("pipe.assetReindexed", { id: t.asset_id, count: r.queued }))}
                onBoost={() => run("asset:" + t.asset_id, () => boostPipelineAsset(t.asset_id), (r) => ti("pipe.assetBoosted", { id: t.asset_id, count: r.boosted }))}
              />
            </div>
          ))}
          {!ov?.lastError && !failedTasks.length && <div className="hint">{ti("pipe.noFailures")}</div>}
        </Section>

        {/* 队列 / 任务列表 */}
        <Section
          title={ti("pipe.tasksTitle")}
          right={
            <span className="hint">{ti("pipe.countItems", { count: tasks.length + (tasks.length >= 50 ? "+ (limit 50)" : "") })}</span>
          }
        >
          <div className="row wrap" style={{ gap: "5px", marginBottom: "6px" }}>
            <div className="seg">
              {STATE_FILTER_KEYS.map((f) => (
                <button key={f.value} className={stateFilter === f.value ? "on" : ""} onClick={() => setStateFilter(f.value)}>{ti(f.key)}</button>
              ))}
            </div>
            <select value={stageFilter} onChange={(e) => setStageFilter(e.target.value)} style={{ maxWidth: "120px" }} title={ti("pipe.filterStageTitle")}>
              <option value="">{ti("pipe.allStages")}</option>
              {PIPELINE_STAGE_ORDER.map((s) => <option key={s} value={s}>{PIPELINE_STAGE_LABEL[s]}</option>)}
            </select>
          </div>
          <div style={{ display: "flex", flexDirection: "column", gap: "6px" }}>
            {loading && !tasks.length && <div className="hint"><Spinner /> {ti("pipe.loadingTasks")}</div>}
            {!loading && !tasks.length && <div className="empty">{ti("pipe.noMatchingTasks")}</div>}
            {tasks.map((t) => (
              <TaskRow
                key={t.id}
                t={t}
                events={eventsOf(t.id)}
                open={openTask === t.id}
                busy={isBusy("task:" + t.id)}
                onToggle={() => setOpenTask((v) => (v === t.id ? null : t.id))}
                onRetry={() => run("task:" + t.id, () => retryPipelineTask(t.id), (r) => ti("pipe.taskRetried", { id: r.id, state: r.state }))}
                onCancel={() => run("task:" + t.id, () => cancelPipelineTask(t.id), (r) => ti("pipe.taskStateChanged", { id: r.id, state: r.state }))}
                onReindex={() => run("asset:" + t.asset_id, () => reindexPipelineAsset(t.asset_id), (r) => ti("pipe.assetReindexed", { id: t.asset_id, count: r.queued }))}
                onBoost={() => run("asset:" + t.asset_id, () => boostPipelineAsset(t.asset_id), (r) => ti("pipe.assetBoosted", { id: t.asset_id, count: r.boosted }))}
              />
            ))}
          </div>
        </Section>

        {/* 非默认限制（只在被改过时出现） */}
        {nonDefault.length > 0 && (
          <Collapsible label={ti("pipe.nonDefaultLimits", { count: nonDefault.length })} count={nonDefault.length}>
            <div className="mono hint" style={{ display: "flex", flexDirection: "column", gap: "2px" }}>
              {nonDefault.map(([k, v]) => <span key={k}>{k} = {String(v)}</span>)}
            </div>
          </Collapsible>
        )}

        <div className="hint">{ti("pipe.stageOrder", { order: PIPELINE_STAGE_ORDER.map((s) => PIPELINE_STAGE_LABEL[s]).join(" → ") })}</div>
      </div>
    </div>
  );
}
