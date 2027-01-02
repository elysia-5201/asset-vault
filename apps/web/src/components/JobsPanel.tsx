import { useState } from "react";
import { IN_FLIGHT_STATES, MAX_ATTEMPTS, TERMINAL_STATES, resolveTransition } from "@core/contracts";
import type { JobRow, JobState } from "@core/contracts";
import { describeError, jobEvents } from "../api";
import { formatDate, stateTone } from "../util";
import { Badge, Spinner } from "./ui";
import { PipelinePanel } from "./PipelinePanel";
import { ScanProgress } from "./ScanProgress";
import { useI18n, type TranslationKey } from "../i18n";

type Action = "pause" | "resume" | "cancel" | "retry" | "abandon";

/** 用冻结转移表决定按钮可用性：UI 与状态机绝不脱节。 */
export function canDo(state: JobState, action: Action, attempts: number): boolean {
  const ctx = { attempts };
  switch (action) {
    case "pause": return resolveTransition(state, "stop", ctx) !== null || resolveTransition(state, "hold", ctx) !== null;
    case "resume": return resolveTransition(state, "resume", ctx) !== null;
    case "cancel": return resolveTransition(state, "stop", ctx) !== null || resolveTransition(state, "cancel_apply", ctx) !== null;
    case "retry": return resolveTransition(state, "retry", ctx) !== null;
    case "abandon": return resolveTransition(state, "abandon", ctx) !== null || resolveTransition(state, "give_up", ctx) !== null;
  }
}

const KIND_KEY: Record<string, TranslationKey> = {
  import_url: "jobs.kindImportUrl",
  import_file: "jobs.kindImportFile",
  scan: "jobs.kindScan",
  reindex: "jobs.kindReindex",
  check_update: "jobs.kindCheckUpdate",
  download: "jobs.kindDownload",
  match_avatars: "jobs.kindMatchAvatars",
  translate_library: "jobs.kindTranslateLibrary",
  ai_classify: "jobs.kindAiClassify",
  ai_find_booth: "jobs.kindAiFindBooth",
};

export function isOwnershipGalleryJob(job: JobRow): boolean {
  return job.kind === "import_url" && !!job.payload?.includes('"ownershipGallery"');
}

export function JobsPanel(props: {
  jobs: JobRow[];
  loading: boolean;
  auto: boolean;
  onAuto: (v: boolean) => void;
  onRefresh: () => void;
  onAction: (id: number, action: Action) => Promise<string>;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}) {
  const { t } = useI18n();
  const [openEvents, setOpenEvents] = useState<number | null>(null);
  const [events, setEvents] = useState<Record<number, { at: string; from_state: JobState | null; to_state: JobState; event: string; detail: string | null }[]>>({});
  const [busy, setBusy] = useState<number[]>([]);
  /** 子页切换：「作业」= 条目级任务（原有行为不动），「流水线」= 资产级分阶段队列（v0.6.0 §13）。 */
  const [tab, setTab] = useState<"jobs" | "pipeline">("jobs");

  const stateLabel = (state: JobState): string => {
    switch (state) {
      case "queued":
        return t("jobs.stateQueued");
      case "resolving":
      case "fetching":
      case "materializing":
      case "indexing":
      case "matching":
      case "releasing":
      case "releasing_done":
        return t("jobs.stateRunning");
      case "done":
        return t("jobs.stateDone");
      case "failed":
        return t("jobs.stateFailed");
      case "cancelled":
      case "abandoned":
        return t("jobs.stateCancelled");
      default:
        return state;
    }
  };

  const toggleEvents = (id: number) => {
    if (openEvents === id) { setOpenEvents(null); return; }
    setOpenEvents(id);
    jobEvents(id).then((rows) => setEvents((m) => ({ ...m, [id]: rows }))).catch((e) => props.onToast("bad", describeError(e)));
  };

  const act = (id: number, action: Action) => {
    setBusy((b) => [...b, id]);
    props.onAction(id, action)
      .then((msg) => { props.onToast("ok", msg); if (openEvents === id) jobEvents(id).then((rows) => setEvents((m) => ({ ...m, [id]: rows }))).catch(() => { /* 事件可稍后刷新 */ }); })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setBusy((b) => b.filter((x) => x !== id)));
  };

  const inFlight = props.jobs.filter((j) => !TERMINAL_STATES.includes(j.state)).length;

  return (
    <>
      <div className="pane-head" aria-label={t("jobs.title")}>
        <div className="seg">
          <button className={tab === "jobs" ? "on" : ""} title={t("jobs.title")} onClick={() => setTab("jobs")}>{t("import.tabJobs")}</button>
          <button className={tab === "pipeline" ? "on" : ""} onClick={() => setTab("pipeline")}>{t("jobs.tabPipeline")}</button>
        </div>
        <span className="spacer" />
        {tab === "jobs" ? (
          <>
            <span className="hint">{t("jobs.runningSummary", { running: inFlight, total: props.jobs.length })}</span>
            <label className="chk" title="GET /jobs">
              <input type="checkbox" checked={props.auto} onChange={(e) => props.onAuto(e.target.checked)} />{t("jobs.autoRefresh")}
            </label>
            <button className="btn tiny" onClick={props.onRefresh}>{t("common.refresh")}</button>
          </>
        ) : (
          <span className="hint">{t("jobs.pipelineHint")}</span>
        )}
      </div>
      {tab === "pipeline" && <PipelinePanel onToast={props.onToast} />}
      {tab === "jobs" && (
      <div className="col-scroll">
        <div className="pane-body" style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
          {props.loading && !props.jobs.length && <div className="hint"><Spinner /> {t("common.loading")}</div>}
          {!props.loading && !props.jobs.length && <div className="empty">{t("jobs.empty")}</div>}
          {props.jobs.map((j) => (
            <div className="job" key={j.id}>
              <div className="top">
                <span className="id">#{j.id}</span>
                <Badge tone={stateTone(j.state)}>{stateLabel(j.state)}</Badge>
                <span className="hint">{isOwnershipGalleryJob(j) ? t("jobs.kindOwnershipGallery") : KIND_KEY[j.kind] ? t(KIND_KEY[j.kind]) : j.kind}</span>
                <span className="spacer" />
                <span className="hint" title={"attempts / MAX_ATTEMPTS=" + MAX_ATTEMPTS}>{t("jobs.attempts", { attempts: j.attempts, max: MAX_ATTEMPTS })}</span>
              </div>
              <div className="hint mono" style={{ wordBreak: "break-all" }}>{j.payload ?? "—"}</div>
              {j.item_id !== null && <div className="hint">item #{j.item_id}</div>}
              {j.error && <div className="err-text">{j.error}</div>}
              <div className="ops">
                <button className="btn tiny" disabled={busy.includes(j.id) || !canDo(j.state, "pause", j.attempts)} onClick={() => act(j.id, "pause")} title="stop → releasing (hold)">{t("jobs.pauseItem")}</button>
                <button className="btn tiny" disabled={busy.includes(j.id) || !canDo(j.state, "resume", j.attempts)} onClick={() => act(j.id, "resume")} title="resume → queued">{t("jobs.resumeItem")}</button>
                <button className="btn tiny danger" disabled={busy.includes(j.id) || !canDo(j.state, "cancel", j.attempts)} onClick={() => act(j.id, "cancel")} title="stop / cancel_apply → cancelled">{t("common.cancel")}</button>
                <button className="btn tiny" disabled={busy.includes(j.id) || !canDo(j.state, "retry", j.attempts)} onClick={() => act(j.id, "retry")} title="retry → queued">{t("common.retry")}</button>
                <button className="btn tiny" disabled={busy.includes(j.id) || !canDo(j.state, "abandon", j.attempts)} onClick={() => act(j.id, "abandon")} title="abandon / give_up → abandoned">{t("jobs.abandon")}</button>
                <span className="spacer" />
                <button className="btn tiny ghost" onClick={() => toggleEvents(j.id)}>{openEvents === j.id ? t("modding.collapse") : t("jobs.events")}</button>
                {busy.includes(j.id) && <Spinner />}
              </div>
              {j.progress && <ScanProgress value={j.progress} />}
              <div className="hint">{formatDate(j.created_at)}{j.finished_at ? " → " + formatDate(j.finished_at) : ""}</div>
              {openEvents === j.id && (
                <div className="events">
                  {(events[j.id] ?? []).map((e, i) => (
                    <div key={i}>{formatDate(e.at)} {e.from_state ?? "∅"} → ({e.event}) → {e.to_state}{e.detail ? " :: " + e.detail : ""}</div>
                  ))}
                  {!(events[j.id] ?? []).length && <div>{t("jobs.noEvents")}</div>}
                </div>
              )}
            </div>
          ))}
          <div className="hint">{t("jobs.statesHint")}{IN_FLIGHT_STATES.join(" / ")} / {TERMINAL_STATES.join(" / ")} / paused / failed</div>
        </div>
      </div>
      )}
    </>
  );
}
