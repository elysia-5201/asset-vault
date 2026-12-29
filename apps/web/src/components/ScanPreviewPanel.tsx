import { useCallback, useEffect, useRef, useState } from "react";
import {
  applyScanPreview, cancelScanPreview, createScanPreview, decideScanOwnership, decideScanPreviewItems, deleteScanPreview, partitionScanPreview,
  describeError, getScanPreview, listScanPreviewItems, listScanPreviews, retryScanPreview, scan,
} from "../api";
import type { LibraryRootRow, ScanPreview, ScanPreviewItem } from "../types";
import { formatBytes, shortenPath } from "../util";
import { Badge, Spinner } from "./ui";
import { UndoBar } from "./UndoBar";
import { ScanProgress } from "./ScanProgress";
import { ScanOwnershipReview, scanItemOwnership, scanTargetLabel } from "./ScanOwnershipReview";
import { useImportScanT } from "../i18n/modules/import_scan";

const APPLICABLE = ["new", "changed", "duplicate_suspected", "missing"] as const;

const CHANGE_LABEL_KEYS: Record<string, "scan.change.new" | "scan.change.unchanged" | "scan.change.changed" | "scan.change.missing" | "scan.change.duplicate_suspected" | "scan.change.unreadable" | "scan.change.error"> = {
  new: "scan.change.new",
  unchanged: "scan.change.unchanged",
  changed: "scan.change.changed",
  missing: "scan.change.missing",
  duplicate_suspected: "scan.change.duplicate_suspected",
  unreadable: "scan.change.unreadable",
  error: "scan.change.error",
};
const CHANGE_TONE: Record<string, "ok" | "warn" | "bad" | "busy" | "muted"> = {
  new: "ok", unchanged: "muted", changed: "warn", missing: "bad",
  duplicate_suspected: "busy", unreadable: "muted", error: "bad",
};
const STATE_LABEL_KEYS: Record<string, "scan.state.scanning" | "scan.state.ready" | "scan.state.partial" | "scan.state.failed" | "scan.state.applying" | "scan.state.applied" | "scan.state.partially_applied" | "scan.state.cancelled" | "scan.state.expired"> = {
  scanning: "scan.state.scanning",
  ready: "scan.state.ready",
  partial: "scan.state.partial",
  failed: "scan.state.failed",
  applying: "scan.state.applying",
  applied: "scan.state.applied",
  partially_applied: "scan.state.partially_applied",
  cancelled: "scan.state.cancelled",
  expired: "scan.state.expired",
};
const STATE_TONE: Record<string, "ok" | "warn" | "bad" | "busy" | "muted"> = {
  scanning: "busy", ready: "ok", partial: "warn", failed: "bad", applying: "busy",
  applied: "ok", partially_applied: "warn", cancelled: "muted", expired: "muted",
};
const fmtDate = (s: string | null) => (s ? new Date(s).toLocaleString() : "—");
const changeLabel = (key: string, ti: ReturnType<typeof useImportScanT>) => (CHANGE_LABEL_KEYS[key] ? ti(CHANGE_LABEL_KEYS[key]) : key);
const stateLabel = (key: string, ti: ReturnType<typeof useImportScanT>) => (STATE_LABEL_KEYS[key] ? ti(STATE_LABEL_KEYS[key]) : key);

/**
 * 「扫描变更中心」：先把一轮扫描的**变化清单**落库，逐条确认后再应用。
 * 只做 登记新文件 / 重新索引变化文件 / 把确认缺失的资产标 missing；
 * 不移动、不删除源文件，也不自动合并重复项（疑似重复只是提示）。
 * 后端端点不可用（旧后端 / mock）时显示明确提示，不假装成功。
 */
export function ScanPreviewPanel(props: {
  roots: LibraryRootRow[];
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
  onChanged: () => void;
  initialRootId?: number;
  onJobsChanged?: () => void;
}) {
  const ti = useImportScanT();
  const [list, setList] = useState<ScanPreview[]>([]);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState("");
  const [sel, setSel] = useState<ScanPreview | null>(null);
  const [items, setItems] = useState<ScanPreviewItem[]>([]);
  const [openingId, setOpeningId] = useState<number | null>(null);
  const [cursor, setCursor] = useState<number | null>(null);
  const [filter, setFilter] = useState<string>("changes");
  const [busy, setBusy] = useState("");
  const [rootId, setRootId] = useState<number | "">(props.initialRootId ?? props.roots[0]?.id ?? "");
  const [path, setPath] = useState(props.roots.find((r) => r.id === (props.initialRootId ?? props.roots[0]?.id))?.path ?? "");
  const [mode, setMode] = useState<"preview" | "direct">("preview");
  const [strategy, setStrategy] = useState<"quick" | "full">("quick");
  const [deep, setDeep] = useState(true);
  const [includeDuplicates, setIncludeDuplicates] = useState(false);
  const [includeMissing, setIncludeMissing] = useState(false);
  const previewRequest = useRef(0);
  const openSeq = useRef(0);
  const listRequest = useRef(0);
  const filterRef = useRef(filter);
  filterRef.current = filter;

  const openPreview = useCallback((id: number) => {
    const requestId = ++previewRequest.current;
    openSeq.current++;
    setOpeningId(id);
    setErr("");
    return Promise.all([getScanPreview(id), listScanPreviewItems(id, { limit: 100, change: filterRef.current || undefined })])
      .then(([d, page]) => {
        if (requestId !== previewRequest.current) return;
        setSel(d.preview); setItems(page.items); setCursor(page.nextCursor);
      })
      .catch((e) => { if (requestId === previewRequest.current) setErr(describeError(e)); })
      .finally(() => { if (requestId === previewRequest.current) setOpeningId(null); });
  }, []);

  const loadList = useCallback((selectId?: number) => {
    const requestId = ++listRequest.current;
    const selectedRequest = previewRequest.current;
    setLoading(true); setErr("");
    return listScanPreviews(200)
      .then(async (r) => {
        if (requestId !== listRequest.current) return;
        setList(r.previews);
        const want = selectId ?? sel?.id ?? r.previews[0]?.id;
        const p = r.previews.find((x) => x.id === want) ?? r.previews[0] ?? null;
        if (p && previewRequest.current === selectedRequest) await openPreview(p.id);
      })
      .catch((e) => { if (requestId === listRequest.current) { setErr(describeError(e)); setList([]); } })
      .finally(() => { if (requestId === listRequest.current) setLoading(false); });
  }, [openPreview, sel?.id]);

  useEffect(() => { void loadList(); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, []);

  /** 扫描中 / 应用中：轮询详情；状态落定后刷新条目与列表。 */
  const selectedId = sel?.id;
  const selectedState = sel?.state;
  const { onChanged } = props;
  useEffect(() => {
    if (selectedId === undefined || (selectedState !== "scanning" && selectedState !== "applying") || openingId !== null) return;
    const selectedOpenSeq = openSeq.current;
    let active = true;
    let pending = false;
    const t = setInterval(() => {
      if (pending) return;
      pending = true;
      getScanPreview(selectedId).then((d) => {
        if (!active || openSeq.current !== selectedOpenSeq || d.preview.id !== selectedId) return;
        setSel(d.preview);
        if (!["scanning", "applying"].includes(d.preview.state)) {
          void loadList(d.preview.id);
          if (selectedState === "applying") onChanged();
        }
      }).catch(() => { /* 下次轮询重试 */ }).finally(() => { pending = false; });
    }, 1500);
    return () => { active = false; clearInterval(t); };
  }, [selectedId, selectedState, openingId, loadList, onChanged]);

  const run = (label: string, fn: () => Promise<void>) => {
    if (busy || openingId !== null) return;
    setBusy(label);
    fn().catch((e) => props.onToast("bad", ti("scan.actionFailed", { label, error: describeError(e) }))).finally(() => setBusy(""));
  };

  const doCreate = () => run(mode === "direct" ? ti("scan.op.scan") : ti("scan.op.createPreview"), async () => {
    if (!path.trim()) { props.onToast("bad", ti("scan.selectPathFirst")); return; }
    if (mode === "direct") {
      if (!window.confirm(ti("scan.confirmDirect", { path }))) return;
      const job = await scan({ ...(rootId === "" ? {} : { rootId: Number(rootId) }), path: path.trim(), deep });
      props.onToast("ok", ti("scan.directQueued", { jobId: job.jobId }));
      props.onJobsChanged?.();
      return;
    }
    const r = await createScanPreview({ ...(rootId === "" ? {} : { rootId: Number(rootId) }), path: path.trim(), deep, strategy });
    props.onJobsChanged?.();
    props.onToast("ok", r.existing ? ti("scan.existingPreviewOpened") : ti("scan.previewStarted"));
    await loadList(r.previewId);
  });

  const doDecide = (item: ScanPreviewItem, accept: boolean) => run(ti("scan.op.toggle"), async () => {
    const r = await decideScanPreviewItems(sel!.id, { keys: [item.item_key], decision: accept ? "accept" : "skip" });
    setSel((s) => s ? { ...s, itemCounts: r.itemCounts } : s);
    setItems((xs) => xs.map((x) => (x.id === item.id ? { ...x, decision: accept ? "accept" : "skip" } : x)));
  });

  const doAcceptAll = () => run(ti("scan.op.acceptChanges"), async () => {
    const selectedTypes = ["new", "changed", ...(includeDuplicates ? ["duplicate_suspected"] : []), ...(includeMissing ? ["missing"] : [])];
    const r = await decideScanPreviewItems(sel!.id, { change: selectedTypes.join(","), decision: "accept" });
    props.onToast(r.itemCounts.accepted ? "ok" : "info", ti("scan.pendingApplyCount", { count: r.itemCounts.accepted }));
    await openPreview(sel!.id);
  });

  const doApply = () => run(ti("scan.op.apply"), async () => {
    const p = sel!;
    const breakdown = APPLICABLE.map((change) => [changeLabel(change, ti), p.itemCounts.byChange?.[change] ?? 0] as const)
      .filter(([, count]) => count > 0).map(([label, count]) => label + " " + count).join(" · ");
    if (!window.confirm(ti("scan.confirmApply", { count: p.itemCounts.accepted, breakdown }))) return;
    const r = await applyScanPreview(p.id, { planHash: p.plan_hash ?? undefined, selectionToken: p.itemCounts.selectionToken });
    props.onJobsChanged?.();
    props.onToast("ok", ti("scan.applySubmitted", { files: r.files, missing: r.missing, stale: r.stale }));
    await loadList(p.id);
  });

  const doCancel = () => run(ti("scan.op.cancel"), async () => {
    await cancelScanPreview(sel!.id);
    props.onToast("info", ti("scan.previewCancelled"));
    await loadList(sel!.id);
  });

  const doRetry = () => run(ti("scan.op.retry"), async () => {
    const r = await retryScanPreview(sel!.id);
    props.onJobsChanged?.();
    props.onToast("ok", ti("scan.retriedToast", { retried: r.retried, files: r.files, missing: r.missing, stale: r.stale }));
    await loadList(sel!.id);
  });

  const doPartition = () => run(ti("scan.op.partition"), async () => {
    const result = await partitionScanPreview(sel!.id);
    props.onJobsChanged?.();
    props.onToast("ok", ti("scan.partitionDone", { count: result.segments.length }));
    await loadList(result.segments[0]?.previewId);
  });

  const doDelete = () => run(ti("scan.op.delete"), async () => {
    if (!window.confirm(ti("scan.confirmDelete", { id: sel!.id }))) return;
    await deleteScanPreview(sel!.id);
    props.onToast("info", ti("scan.previewDeleted"));
    setSel(null); setItems([]);
    await loadList();
  });

  const changeFilter = (c: string) => run(ti("scan.op.filter"), async () => {
    if (!sel) return;
    const requestId = ++previewRequest.current;
    const page = await listScanPreviewItems(sel.id, { limit: 100, change: c || undefined });
    if (requestId !== previewRequest.current) return;
    filterRef.current = c;
    setFilter(c);
    setItems(page.items); setCursor(page.nextCursor);
  });

  const loadMore = () => run(ti("scan.op.loadMore"), async () => {
    if (!sel || cursor === null) return;
    const requestId = previewRequest.current;
    const page = await listScanPreviewItems(sel.id, { limit: 100, cursor, change: filterRef.current || undefined });
    if (requestId !== previewRequest.current) return;
    setItems((xs) => {
      const seen = new Set(xs.map((x) => x.id));
      return [...xs, ...page.items.filter((x) => !seen.has(x.id))];
    });
    setCursor(page.nextCursor);
  });

  const counts = sel?.counts ?? null;
  const mayEdit = !busy && openingId === null && !!sel && (["ready", "partial"].includes(sel.state)
    || (["applied", "partially_applied"].includes(sel.state) && !!sel.itemCounts.ownershipTotal));
  const ownershipView = filter === "ownership" || filter === "ownership_review";

  return (
    <div className="backdrop" onClick={() => { if (!busy) props.onClose(); }}>
        <div className="drawer" role="dialog" aria-label={ti("scan.title")} onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>{ti("scan.title")}</h3>
          <span className="spacer" />
          {(busy || loading || openingId !== null) && <Spinner />}
          <button className="btn" data-dialog-close onClick={props.onClose}>{ti("common.close")}</button>
        </div>

        <div className="preview-body">
          <div className="left">
            <div className="section">
              <div className="seg" style={{ marginBottom: "6px" }}>
                <button className={mode === "preview" ? "on" : ""} onClick={() => setMode("preview")}>{ti("scan.modePreview")}</button>
                <button className={mode === "direct" ? "on" : ""} onClick={() => setMode("direct")}>{ti("scan.modeDirect")}</button>
              </div>
              <select value={rootId} onChange={(e) => { const id = e.target.value === "" ? "" : Number(e.target.value); setRootId(id); const row = props.roots.find((r) => r.id === id); if (row) setPath(row.path); }} style={{ width: "100%" }}>
                <option value="">{ti("scan.selectRootPlaceholder")}</option>
                {props.roots.map((r) => <option key={r.id} value={r.id}>#{r.id} {shortenPath(r.path, 34)}</option>)}
              </select>
              <input type="text" aria-label={ti("scan.pathLabel")} value={path} onChange={(e) => { const value = e.target.value; setPath(value); if (!props.roots.some((r) => r.id === rootId && r.path === value)) setRootId(""); }} placeholder={ti("scan.pathLabel")} style={{ marginTop: "6px" }} />
              {mode === "preview" && <div className="seg" role="group" aria-label={ti("scan.scopeLabel")} style={{ marginTop: "6px" }}>
                <button className={strategy === "quick" ? "on" : ""} aria-pressed={strategy === "quick"} onClick={() => setStrategy("quick")}>{ti("scan.strategyQuick")}</button>
                <button className={strategy === "full" ? "on" : ""} aria-pressed={strategy === "full"} onClick={() => setStrategy("full")}>{ti("scan.strategyFull")}</button>
              </div>}
              <label className="row" style={{ marginTop: "6px", gap: "5px", cursor: "pointer" }}>
                <input type="checkbox" checked={deep} onChange={(e) => setDeep(e.target.checked)} /> {ti("scan.deepLabel")}
              </label>
              <button className="btn primary" style={{ marginTop: "8px", width: "100%" }} disabled={!!busy || openingId !== null || !path.trim()} onClick={doCreate}>{mode === "preview" ? ti("scan.op.createPreview") : ti("scan.startScanBtn")}</button>
              <div className="hint" style={{ marginTop: "6px" }}>{mode === "direct"
                ? ti("scan.hintDirect")
                : strategy === "quick" ? ti("scan.hintQuick")
                  : ti("scan.hintFull")}</div>
            </div>

            <div className="row" style={{ gap: "6px" }}>
              <span className="hint">{ti("scan.recentPreviews")}</span>
              <span className="spacer" />
              <button className="btn tiny" onClick={() => void loadList()} disabled={!!busy || !!loading || openingId !== null}>{ti("common.refresh")}</button>
            </div>
            {list.map((p) => (
              <button key={p.id} className={"preview-row" + (sel?.id === p.id ? " on" : "")} onClick={() => void openPreview(p.id)} disabled={!!busy || openingId !== null} title={p.path}>
                <span className="row" style={{ gap: "6px" }}>
                  <Badge tone={STATE_TONE[p.state] ?? "muted"}>{stateLabel(p.state, ti)}</Badge>
                  <span className="hint mono">#{p.id}</span>
                  <span className="spacer" />
                  <span className="hint">{fmtDate(p.created_at)}</span>
                </span>
                <span className="hint" style={{ wordBreak: "break-all" }}>{shortenPath(p.path, 44)}</span>
                <span className="hint">
                  {ti("scan.previewCounts", {
                    newCount: p.counts?.new ?? 0,
                    changed: p.counts?.changed ?? 0,
                    missing: p.counts?.missing ?? 0,
                    dup: p.counts?.duplicate_suspected ? ti("scan.dupSuffix", { count: p.counts.duplicate_suspected }) : "",
                  })}
                </span>
              </button>
            ))}
            {!loading && !list.length && <div className="empty">{ti("scan.noPreviews")}<br /><span className="hint">{ti("scan.noPreviewsHint")}</span></div>}
          </div>

          <div className="right">
            {err && <div className="notice bad">{ti("scan.loadError", { err })}</div>}
            {!sel && !err && <div className="empty">{ti("scan.selectPreviewPrompt")}</div>}
            {sel && (
              <>
                <div className="row wrap" style={{ gap: "6px" }}>
                  <b>{ti("scan.previewTitle")} #{sel.id}</b>
                  <Badge tone={STATE_TONE[sel.state] ?? "muted"}>{stateLabel(sel.state, ti)}</Badge>
                  {sel.scan?.strategy && <Badge tone="muted">{sel.scan.strategy === "quick" ? ti("scan.strategyQuick") : ti("scan.strategyFull")}</Badge>}
                  {!!sel.truncated && <Badge tone="warn">{ti("scan.truncatedBadge")}</Badge>}
                  {!sel.complete && sel.state === "partial" && <Badge tone="warn">{ti("scan.incompleteBadge")}</Badge>}
                  <span className="spacer" />
                  <span className="hint">{ti("scan.statsLine", { files: sel.files, dirs: sel.dirs, bytes: formatBytes(sel.bytes), errors: sel.error_count })}</span>
                </div>
                <div className="hint mono" style={{ wordBreak: "break-all" }}>{sel.path}{ti("scan.depthBadge", { depth: sel.deep ? 10 : 6 })}</div>
                {sel.progress && (sel.state === "scanning" || sel.state === "applying") && <ScanProgress value={sel.progress} />}
                <UndoBar onToast={props.onToast} onUndone={props.onChanged} />
                {sel.scan?.partition && <div className="notice">{ti("scan.partitionNotice", { index: sel.scan.partition.index, total: sel.scan.partition.total, sourceId: sel.scan.partition.sourcePreviewId })}</div>}
                {sel.scan?.partition && <div className="hint">{ti("scan.partitionDepth", { depth: sel.scan.partition.maxDepth })}</div>}
                {sel.scan?.partition?.rootFilesOnly && sel.truncated === 1 && <div className="notice">{ti("scan.rootFilesLimitNotice")}</div>}
                {sel.scan?.fallback && <div className="hint">{ti("scan.fallbackHint")}</div>}
                {sel.scan?.fallbackReason === "no_current_process_baseline" && <div className="notice">{ti("scan.fallbackNoBaseline")}</div>}
                {sel.scan?.strategy === "quick" && counts?.total === 0 && <div className="notice">{ti("scan.quickNoChanges")}</div>}
                {sel.error && <div className="notice bad">{sel.error}</div>}
                {sel.scan && sel.scan.missingProposed === false && (
                  <div className="notice">{ti("scan.incompleteMissingNotice", { reasons: sel.scan.reasons?.join(" / ") || ti("scan.readErrorFallback") })}</div>
                )}

                <div className="row wrap" style={{ gap: "6px" }}>
                  <button className={"cat-chip" + (filter === "changes" ? " on" : "")} onClick={() => void changeFilter("changes")}>{ti("scan.filterChanges")} {(counts?.new ?? 0) + (counts?.changed ?? 0)}</button>
                  <button className={"cat-chip" + (filter === "" ? " on" : "")} onClick={() => void changeFilter("")}>{ti("common.all")} {counts?.total ?? 0}</button>
                  {!!sel.itemCounts.ownershipTotal && <button className={"cat-chip" + (filter === "ownership" ? " on" : "")} onClick={() => void changeFilter("ownership")}>{ti("scan.filterOwnership")} {sel.itemCounts.ownershipTotal}</button>}
                  {!!sel.itemCounts.ownershipReview && <button className={"cat-chip" + (filter === "ownership_review" ? " on" : "")} onClick={() => void changeFilter("ownership_review")}>{ti("scan.filterOwnershipReview")} {sel.itemCounts.ownershipReview}</button>}
                  {(Object.keys(CHANGE_LABEL_KEYS) as string[]).map((c) => {
                    const n = counts ? (counts as any)[c] ?? 0 : 0;
                    if (n === 0 && filter !== c) return null;
                    return (
                      <button key={c} className={"cat-chip" + (filter === c ? " on" : "")} onClick={() => void changeFilter(c)}>{changeLabel(c, ti)} {n}</button>
                    );
                  })}
                </div>

                <div className="row wrap" style={{ gap: "6px" }}>
                  <span className="hint">{ti("scan.countsBar", { accepted: sel.itemCounts.accepted, applied: sel.itemCounts.applied, failed: sel.itemCounts.failed ?? 0 })}</span>
                  <span className="spacer" />
                  <label className="chk"><input type="checkbox" checked={includeDuplicates} disabled={!mayEdit} onChange={(e) => setIncludeDuplicates(e.target.checked)} /> {ti("scan.includeDuplicates", { count: counts?.duplicate_suspected ?? 0 })}</label>
                  <label className="chk"><input type="checkbox" checked={includeMissing} disabled={!mayEdit} onChange={(e) => setIncludeMissing(e.target.checked)} /> {ti("scan.includeMissing", { count: counts?.missing ?? 0 })}</label>
                  <button className="btn tiny" disabled={!mayEdit} onClick={doAcceptAll}>{ti("scan.op.acceptChanges")}</button>
                  <button className="btn tiny primary" disabled={!mayEdit || sel.itemCounts.accepted === 0} onClick={doApply}>{ti("scan.applySelectedBtn", { count: sel.itemCounts.accepted })}</button>
                  {sel.state === "partial" && sel.truncated === 1 && <button className="btn tiny" disabled={!!busy || openingId !== null || sel.scan?.partition?.rootFilesOnly === true} onClick={doPartition}>{ti("scan.partitionBtn")}</button>}
                  <button className="btn tiny" disabled={!!busy || openingId !== null || !["ready", "partial", "partially_applied", "failed"].includes(sel.state) || !sel.itemCounts.failed} onClick={doRetry}>{ti("scan.retryFailedBtn")}</button>
                  <button className="btn tiny" disabled={!!busy || openingId !== null || !["ready", "partial", "scanning"].includes(sel.state)} onClick={doCancel}>{ti("scan.cancelPreviewBtn")}</button>
                  <button className="btn tiny" disabled={!!busy || openingId !== null || sel.state === "applying"} onClick={doDelete}>{ti("scan.deletePreviewBtn")}</button>
                </div>

                {ownershipView ? <ScanOwnershipReview key={sel.id + ":" + filter} previewId={sel.id} items={items} editable={mayEdit}
                  onSave={(keys, decision) => run(ti("scan.op.saveOwnership"), async () => {
                    const result = await decideScanOwnership(sel.id, keys, decision);
                    props.onToast("ok", ti("scan.ownershipSavedToast", { count: result.updated }));
                    await openPreview(sel.id);
                  })} /> : <div className="preview-list">
                  {items.map((it) => {
                    const ownership = scanItemOwnership(it);
                    const review = ownership?.review && !ownership.confirmed;
                    return (
                    <div className="preview-item" key={it.id}>
                      <input type="checkbox" aria-label={changeLabel(it.change, ti) + " " + it.path} disabled={!mayEdit || it.applied === 1 || review || !APPLICABLE.includes(it.change as any)
                        || (it.decision !== "accept" && ((it.change === "duplicate_suspected" && !includeDuplicates) || (it.change === "missing" && !includeMissing)))}
                        checked={it.decision === "accept"} onChange={(e) => void doDecide(it, e.target.checked)} />
                      <Badge tone={CHANGE_TONE[it.change] ?? "muted"}>{changeLabel(it.change, ti)}</Badge>
                      <span className="p mono" title={it.path}>{shortenPath(it.path, 80)}
                        {ownership && <span className="scan-ownership-summary hint">{review ? ti("scan.ownershipPendingPrefix") : ti("scan.ownershipPrefix")}{scanTargetLabel(ownership.confirmed ?? ownership.proposed)}</span>}
                      </span>
                      <span className="hint">
                        {it.applied === 1 ? ti("scan.state.applied") : it.error ? it.error : it.size != null ? formatBytes(it.size) : ""}
                      </span>
                    </div>
                    );
                  })}
                  {!items.length && <div className="empty">{ti("scan.noItemsInFilter")}</div>}
                </div>}
                {cursor && <button className="btn tiny" onClick={loadMore} disabled={!!busy}>{ti("common.loadMore")}</button>}

                {sel.state === "applied" && <div className="notice">{ti("scan.appliedNotice")}{!!sel.itemCounts.ownershipTotal && ti("scan.appliedMoreNotice")}</div>}
                {sel.state === "partially_applied" && <div className="notice">{ti("scan.partiallyAppliedNotice")}</div>}
                {sel.state === "expired" && <div className="notice">{sel.scan?.superseded ? ti("scan.supersededNotice") : ti("scan.expiredNotice")}</div>}
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
