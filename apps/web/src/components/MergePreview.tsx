import { useEffect, useState } from "react";
import { describeError, getItem } from "../api";
import { tTools, useToolsT } from "../i18n/modules/tools";
import { Spinner } from "./ui";

export interface PreviewImage { id: number; position?: number }
export interface PreviewItem { id: number; title: string; coverImageId: number | null; images: PreviewImage[]; assets: { id: number }[] }

export function validateIds(sourceId: number, targetId: number): string {
  if (!Number.isInteger(sourceId) || !Number.isInteger(targetId) || sourceId <= 0 || targetId <= 0) return tTools("merge.invalidIds");
  if (sourceId === targetId) return tTools("merge.invalidIds");
  return "";
}

export function validateWrapper(raw: any, expectedId: number): { ok: true; item: PreviewItem } | { ok: false; error: string } {
  if (!raw || typeof raw !== "object") return { ok: false, error: tTools("merge.emptyDetail") };
  const it = raw.item;
  if (!it || typeof it !== "object") return { ok: false, error: tTools("merge.missingItem") };
  if (!Number.isInteger(Number(it.id)) || Number(it.id) <= 0) return { ok: false, error: tTools("merge.invalidItemId") };
  if (Number(it.id) !== expectedId) return { ok: false, error: tTools("merge.mismatchedItemId") };
  if (typeof it.title !== "string" || !it.title) return { ok: false, error: tTools("merge.missingTitle") };
  if (!Array.isArray(raw.assets)) return { ok: false, error: tTools("merge.missingAssets") };
  if (!Array.isArray(raw.images)) return { ok: false, error: tTools("merge.missingImages") };
  return { ok: true, item: { id: Number(it.id), title: it.title, coverImageId: raw.coverImageId ?? null, images: raw.images, assets: raw.assets } };
}

/** 与 repo.mergeItems 一致：target 有 cover 保留；否则取 target 第一张（position,id）。 */
export function pickTargetCover(item: PreviewItem): number | null {
  if (item.coverImageId != null) return item.coverImageId;
  const sorted = [...item.images].sort((a, b) => (a.position ?? 0) - (b.position ?? 0) || a.id - b.id);
  return sorted.length ? sorted[0]!.id : null;
}

export function buildMergePreview(target: PreviewItem, source: PreviewItem) {
  return {
    targetId: target.id, sourceId: source.id, targetTitle: target.title, sourceTitle: source.title,
    targetImages: target.images, targetCover: pickTargetCover(target),
    sourceAssets: source.assets.length, sourceImagesStay: source.images.length,
  };
}

export function MergePreview(props: { sourceId: number; targetId: number; onClose: () => void; onConfirm: (sourceId: number, targetId: number) => void }) {
  const tt = useToolsT();
  const [state, setState] = useState<{ loading: boolean; error: string; model: ReturnType<typeof buildMergePreview> | null }>({ loading: true, error: "", model: null });
  useEffect(() => {
    let alive = true;
    setState({ loading: true, error: "", model: null });
    const idErr = validateIds(props.sourceId, props.targetId);
    if (idErr) { setState({ loading: false, error: idErr, model: null }); return; }
    Promise.all([getItem(props.targetId), getItem(props.sourceId)])
      .then(([t, s]) => {
        if (!alive) return;
        const tv = validateWrapper(t, props.targetId);
        if (!tv.ok) { setState({ loading: false, error: tTools("merge.targetPrefix", { err: tv.error }), model: null }); return; }
        const sv = validateWrapper(s, props.sourceId);
        if (!sv.ok) { setState({ loading: false, error: tTools("merge.sourcePrefix", { err: sv.error }), model: null }); return; }
        setState({ loading: false, error: "", model: buildMergePreview(tv.item, sv.item) });
      })
      .catch((e) => { if (alive) setState({ loading: false, error: describeError(e), model: null }); });
    return () => { alive = false; };
  }, [props.sourceId, props.targetId]);
  const canConfirm = !state.loading && !state.error && !!state.model;
  return (
    <div className="backdrop" onClick={props.onClose}>
      <div
        className="drawer"
        role="dialog"
        aria-modal="true"
        aria-label={tt("merge.title")}
        data-testid="merge-preview"
        data-source-id={props.sourceId}
        data-target-id={props.targetId}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="drawer-head"><h3>{tt("merge.title")}</h3><button className="btn" data-dialog-close onClick={props.onClose}>{tt("common.cancel")}</button></div>
        <div className="drawer-body" style={{ display: "block", padding: "12px" }}>
          {state.loading && <div className="hint"><Spinner /> {tt("merge.loading")}</div>}
          {state.error && <div className="err">{state.error}</div>}
          {state.model && (
            <div>
              <div className="hint">{tt("merge.targetLine", { id: state.model.targetId, title: state.model.targetTitle })}</div>
              <div className="hint">{tt("merge.sourceLine", { id: state.model.sourceId, title: state.model.sourceTitle })}</div>
              <div className="notice">{tt("merge.imagesNotice", { count: state.model.targetImages.length, cover: state.model.targetCover ?? tt("merge.noCover") })}</div>
              <div className="notice">{tt("merge.assetsNotice", { count: state.model.sourceAssets })}</div>
            </div>
          )}
          <div className="row" style={{ marginTop: "10px" }}>
            <button className="btn" disabled={!canConfirm} onClick={() => { if (canConfirm) props.onConfirm(props.sourceId, props.targetId); }}>{tt("merge.confirm")}</button>
            <button className="btn" onClick={props.onClose}>{tt("common.cancel")}</button>
          </div>
        </div>
      </div>
    </div>
  );
}
