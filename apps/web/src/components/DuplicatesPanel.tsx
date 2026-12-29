import { useCallback, useEffect, useRef, useState } from "react";
import { describeError, getDuplicateGroups, getSimilarImageGroups, recomputeSignatures } from "../api";
import { useToolsT } from "../i18n/modules/tools";
import type { DuplicateGroup } from "../types";
import { formatBytes, shortenPath } from "../util";
import { Badge, Spinner } from "./ui";

/** 库级查重阈值（按契约 min 是 0..1）。 */
const MIN_OPTIONS = [0.9, 0.95, 0.98] as const;

const pct = (v: number): string => (v * 100).toFixed(1) + "%";

/**
 * 「查重」面板：库级疑似重复组。
 * 打开时按当前阈值拉一次 /duplicates，阈值变化重拉；「重算签名」触发 POST /duplicates/recompute。
 * 后端端点还没上线时（404 / mock 模式）只显示空态 + 一行提示，不抛未捕获异常。
 */
export function DuplicatesPanel(props: {
  onClose: () => void;
  onOpenItem: (itemId: number) => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}) {
  const tt = useToolsT();
  const [min, setMin] = useState<number>(0.9);
  const [groups, setGroups] = useState<DuplicateGroup[]>([]);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState("");
  const [recomputing, setRecomputing] = useState(false);
  /** 重算完成后自增，强制按当前阈值重拉一次。 */
  const [reloadSeq, setReloadSeq] = useState(0);
  const [mode, setMode] = useState<"content" | "images">("content");
  const [imageGroups, setImageGroups] = useState<DuplicateGroup[]>([]);
  const [imageCandidates, setImageCandidates] = useState<number | null>(null);
  const [imageScanned, setImageScanned] = useState(0);
  const [imageLoading, setImageLoading] = useState(false);
  const [imageErr, setImageErr] = useState("");
  const mountedRef = useRef(true);
  useEffect(() => () => { mountedRef.current = false; }, []);

  const load = useCallback(() => {
    let alive = true;
    setLoading(true); setErr("");
    getDuplicateGroups(min, 100, true)
      .then((r) => { if (alive) setGroups(r.groups); })
      .catch((e) => { if (alive) { setGroups([]); setErr(describeError(e)); } })
      .finally(() => { if (alive) setLoading(false); });
    return () => { alive = false; };
  }, [min, reloadSeq]);

  useEffect(() => load(), [load]);

  const doRecompute = () => {
    if (recomputing) return;
    setRecomputing(true);
    recomputeSignatures()
      .then((r) => {
        props.onToast("ok", tt("dup.recomputeDone", { scanned: r.scanned, updated: r.updated }));
        setReloadSeq((n) => n + 1);
      })
      .catch((e) => props.onToast("bad", tt("dup.recomputeFailed", { err: describeError(e) })))
      .finally(() => setRecomputing(false));
  };

  const totalItems = groups.reduce((n, g) => n + g.items.length, 0);

  function changeThreshold(value: number) {
    setMin(value);
    setImageGroups([]);
    setImageScanned(0);
    setImageCandidates(null);
    setImageErr("");
  }

  const scanImages = () => {
    if (imageLoading) return;
    setImageLoading(true); setImageErr("");
    getSimilarImageGroups({ min, limit: 400, offset: 0 })
      .then((r) => {
        if (!mountedRef.current) return;
        setImageGroups(r.groups);
        setImageCandidates(r.candidates); setImageScanned(r.scanned);
      })
      .catch((e) => { if (mountedRef.current) setImageErr(describeError(e)); })
      .finally(() => { if (mountedRef.current) setImageLoading(false); });
  };

  return (
    <div className="backdrop" onClick={props.onClose}>
      <div className="drawer dup-panel" role="dialog" aria-label={tt("dup.dialogAria")} onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>{tt("dup.title")}</h3>
          <Badge tone="muted">{min === 0.9 ? "≥ 90%" : min === 0.95 ? "≥ 95%" : "≥ 98%"}</Badge>
          <span className="spacer" />
          <button className="btn" data-dialog-close onClick={props.onClose}>{tt("common.close")}</button>
        </div>
        <div className="dup-body">
          <div className="seg" role="group" aria-label={tt("dup.modeAria")}>
            <button className={mode === "content" ? "on" : ""} aria-pressed={mode === "content"} onClick={() => setMode("content")}>{tt("dup.modeContent")}</button>
            <button className={mode === "images" ? "on" : ""} aria-pressed={mode === "images"} onClick={() => setMode("images")}>{tt("dup.modeImages")}</button>
          </div>
          {mode === "content" && <>
          <div className="row wrap" style={{ alignItems: "center", gap: "6px" }}>
            <span className="hint">{tt("dup.minSimilarity")}</span>
            <div className="seg">
              {MIN_OPTIONS.map((v) => (
                <button key={v} className={min === v ? "on" : ""} disabled={loading || recomputing} onClick={() => changeThreshold(v)}>{Math.round(v * 100)}%</button>
              ))}
            </div>
            <span className="spacer" />
            {loading && <Spinner />}
            <button className="btn tiny" disabled={recomputing} title={tt("dup.recomputeTitle")} onClick={doRecompute}>
              {recomputing ? tt("dup.recomputing") : tt("dup.recompute")}
            </button>
          </div>
          <div className="hint">
            {tt("dup.contentHint")}
          </div>

          {err && <div className="notice">{tt("dup.unavailable", { err })}</div>}

          {!loading && !groups.length && (
            <div className="empty">
              {tt("dup.empty", { pct: Math.round(min * 100) })}
              <div className="hint" style={{ marginTop: "6px" }}>
                {tt("dup.emptyHint")}
              </div>
            </div>
          )}

          {groups.map((g) => (
            <div className="dup-group" key={g.key}>
              <div className="dup-group-head">
                <b>{g.kind === "booth-version" ? tt("dup.kind.boothVersion") : (g.kind === "exact-file" ? tt("dup.kind.exactFile") : tt("dup.kind.similar")) + " · " + pct(g.similarity)}</b>
                <span className="hint">{tt("dup.groupCount", { count: g.items.length })}</span>
                <span className="spacer" />
                <span className="hint mono" title={g.key}>{shortenPath(g.key, 48)}</span>
              </div>
              {g.items.map((it) => (
                <button
                  className="dup-item"
                  key={g.key + ":" + it.itemId + ":" + it.assetId}
                  title={it.path}
                  onClick={() => props.onOpenItem(it.itemId)}
                >
                  <span className="mono">#{it.itemId}</span>
                  <span className="t">{it.title || tt("common.untitled")}<br /><span className="hint">{shortenPath(it.path, 64)}</span></span>
                  <span className="hint">{it.versionKey ? tt("dup.version", { v: it.versionKey }) : tt("dup.noVersion")} · {formatBytes(it.size)}</span>
                </button>
              ))}
            </div>
          ))}

          {groups.length > 0 && (
            <div className="hint">{tt("dup.footerSummary", { groups: groups.length, items: totalItems, pct: Math.round(min * 100) })}</div>
          )}
          </>}
          {mode === "images" && <>
            <div className="hint">{tt("dup.imagesHint")}</div>
            <div className="row wrap" style={{ alignItems: "center", gap: "6px", marginTop: "8px" }}>
              <span className="hint">{tt("dup.imageThreshold")}</span>
              <div className="seg">{MIN_OPTIONS.map((v) => <button key={v} className={min === v ? "on" : ""} disabled={imageLoading} onClick={() => changeThreshold(v)}>{Math.round(v * 100)}%</button>)}</div>
              <button className="btn tiny" disabled={imageLoading} onClick={scanImages}>{imageLoading ? tt("dup.scanningImages") : tt("dup.scanImages")}</button>
              {imageLoading && <Spinner />}
            </div>
            {imageErr && <div className="notice">{tt("dup.imageScanError", { err: imageErr })}</div>}
            {imageCandidates !== null && <div className="hint">{tt("dup.imageScanProgress", { scanned: imageScanned, candidates: imageCandidates })}</div>}
            {!imageLoading && imageCandidates !== null && imageGroups.length === 0 && <div className="empty">{tt("dup.imageEmpty")}</div>}
            {imageGroups.map((g) => <div className="dup-group" key={g.key}>
              <div className="dup-group-head"><b>{tt("dup.modeImages")} · {pct(g.similarity)}</b><span className="hint">{tt("dup.imageGroupCount", { count: g.items.length })}</span><span className="spacer" /></div>
              {g.items.map((it) => <button className="dup-item" key={g.key + ":" + it.assetId} title={it.path} onClick={() => props.onOpenItem(it.itemId)}>
                <span className="mono">#{it.itemId}</span><span className="t">{it.title || tt("common.untitled")}</span><span className="hint">{formatBytes(it.size)}</span>
              </button>)}
            </div>)}
          </>}
        </div>
      </div>
    </div>
  );
}
