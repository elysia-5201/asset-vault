/**
 * 详情页「分类」编辑区（docs/categories.md §7）：
 * 主分类下拉 → 子分类联动下拉（切主分类即清空不再属于它的子分类）→ 保存 → 立即刷新；
 * 显示来源标签（手动设置/采纳建议/自动推断/历史迁移）；自动来源显示依据 + 置信度（证据可折叠）；
 * 建议卡片带「采纳」「忽略」。分类接口 404/不支持时**显式提示**，不静默。
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import type { CategoryEvidenceHit, CategoryNode, CategoryRefSource } from "@core/contracts";
import {
  acceptCategorySuggestion, aiClassifyItem, categoryApiMessage, describeError, dismissCategorySuggestion, getCategories,
  isCategoryApiMissing, reclassifyCategories, setItemCategory, undoOperation,
} from "../api";
import type { ToastAction } from "./ui";
import type { CategoryConfig, ItemDetailWeb } from "../types";
import { useI18n } from "../i18n";
import { tCore, useCoreT } from "../i18n/modules/categories_core";
import { Badge, Collapsible, Section, Spinner } from "./ui";

const CAT_SRC_KEYS: Record<CategoryRefSource, Parameters<typeof tCore>[0]> = {
  manual: "ui.catSource.manual",
  confirmed: "ui.catSource.confirmed",
  auto: "ui.catSource.auto",
  migrated: "ui.catSource.migrated",
};

const FIELD_KEYS: Record<string, Parameters<typeof tCore>[0]> = {
  title: "catEdit.field.title",
  tag: "catEdit.field.tag",
  description: "catEdit.field.description",
  filename: "catEdit.field.filename",
  archive_path: "catEdit.field.archive_path",
  unitypackage_path: "catEdit.field.unitypackage_path",
  booth_category: "catEdit.field.booth_category",
  shop: "catEdit.field.shop",
  notes: "catEdit.field.notes",
};

function localizedFieldLabel(field: string, fallback?: string): string {
  const key = FIELD_KEYS[field];
  if (key) return tCore(key);
  return fallback || field;
}

type RawEvidence = Partial<CategoryEvidenceHit> & {
  field?: string; matched?: string; gain?: number; keyword?: string; cat?: string; sub?: string | null;
};

/** 证据条目兼容两种形状：库里的紧凑 JSON（field/matched/gain/cat/sub）与推荐结果（带 fieldLabel/keyword）。 */
function evidenceRows(
  evidence: unknown[] | null,
  tc: (id: string | null | undefined, fallback: string) => string,
): { label: string; text: string; gain: number | null; matched: string }[] {
  if (!Array.isArray(evidence)) return [];
  return evidence.map((raw) => {
    const e = (raw ?? {}) as RawEvidence;
    const field = String(e.field ?? "?");
    const label = localizedFieldLabel(field, e.fieldLabel);
    const matched = String(e.matched ?? "");
    const kw = e.keyword && e.keyword !== matched ? tCore("catEdit.keyword", { kw: e.keyword }) : "";
    const cat = e.cat ?? e.categoryId ?? null;
    const catText = cat ? tc(cat, cat) : "";
    return {
      label,
      matched: e.keyword || matched,
      text: (matched ? matched + kw : "—") + (catText ? "  → " + catText : ""),
      gain: typeof e.gain === "number" ? e.gain : null,
    };
  });
}

function formatLocalizedReason(
  rawReason: string | null | undefined,
  rows: { label: string; matched: string; gain: number | null }[],
  targetLabel: string,
  confidence: number | null | undefined,
  locale: string,
): string {
  const raw = (rawReason ?? "").trim();
  if (locale === "zh-CN") return raw;
  if (rows.length > 0 && targetLabel) {
    const parts = rows.slice(0, 4).map((r) =>
      tCore("catEdit.reasonPart", {
        field: r.label,
        kw: r.matched || "—",
        gain: r.gain !== null ? r.gain.toFixed(2) : "0.00",
      }),
    );
    const scoreMatch = raw.match(/得分\s*([0-9.]+)/);
    const totalScore = scoreMatch
      ? scoreMatch[1]
      : rows.reduce((sum, r) => sum + (r.gain ?? 0), 0).toFixed(2);
    const confStr = typeof confidence === "number" ? confidence.toFixed(2) : "—";
    return tCore("catEdit.reasonSummary", {
      parts: parts.join("; "),
      target: targetLabel,
      score: totalScore,
      conf: confStr,
    });
  }
  return raw;
}

export function CategoryEditor(props: {
  detail: ItemDetailWeb;
  onToast: (kind: "ok" | "bad" | "info", text: string, action?: ToastAction) => void;
  /** 保存 / 采纳 / 忽略 / 重新推断成功：重拉详情 + 通知列表刷新 */
  onSaved: () => void;
  onBusy?: (b: boolean) => void;
}) {
  const { locale, t, tc } = useI18n();
  const tc2 = useCoreT();
  const itemId = props.detail.id;
  const [tree, setTree] = useState<CategoryNode[] | null>(null);
  const [catErr, setCatErr] = useState("");
  /** 后端根本没提供分类接口（404/405/501）——文案要明确区分「不可用」和「未分类」 */
  const [catMissing, setCatMissing] = useState(false);
  const [config, setConfig] = useState<CategoryConfig | null>(null);
  const [pickCat, setPickCat] = useState("");
  const [pickSub, setPickSub] = useState("");
  const [busy, setBusy] = useState(false);

  const loadTree = useCallback(() => {
    setCatErr(""); setCatMissing(false);
    getCategories()
      .then((r) => { setTree(r.categories); setConfig(r.config); })
      .catch((e) => { setTree([]); setCatMissing(isCategoryApiMissing(e)); setCatErr(categoryApiMessage(e, tc2("catEdit.loadTree"))); });
  }, []);
  useEffect(() => { loadTree(); }, [loadTree]);

  const it = props.detail.item;
  const cat = props.detail.category ?? null;
  const curCat = cat?.categoryId ?? it.cat_id ?? "";
  const curSub = cat?.subCategoryId ?? it.cat_sub_id ?? "";

  // 每次详情刷新（或换条目）把下拉重置为服务端当前归属
  useEffect(() => {
    setPickCat(curCat);
    setPickSub(curSub);
  }, [itemId, curCat, curSub]);

  const tops = useMemo(() => {
    const list = tree ?? [];
    // 停用的分类不进下拉，但**当前已归属**的那个仍要显示（否则用户看到的是"没分类"）
    return list.filter((t) => t.enabled || t.id === curCat).sort((a, b) => a.sort - b.sort);
  }, [tree, curCat]);

  const subs = useMemo(() => {
    const t = tops.find((x) => x.id === pickCat);
    if (!t) return [];
    return (t.children ?? []).filter((c) => c.enabled || c.id === curSub).sort((a, b) => a.sort - b.sort);
  }, [tops, pickCat, curSub]);

  const dirty = pickCat !== curCat || pickSub !== curSub;
  const catLabel = (id: string): string => {
    if (!id) return "";
    for (const node of tree ?? []) {
      if (node.id === id) return tc(node.id, node.name);
      const c = (node.children ?? []).find((x) => x.id === id);
      if (c) return tc(node.id, node.name) + " › " + tc(c.id, c.name);
    }
    // 分类树里找不到（被删/改名）：退回条目上带的 name，绝不显示成"未分类"
    if (id === cat?.categoryId) return tc(cat?.categoryId, cat?.categoryName ?? id);
    if (id === cat?.subCategoryId) return tc(cat?.subCategoryId, cat?.subCategoryName ?? id);
    return tc(id, id);
  };
  /** 只取节点自己的名字（不带「主 › 」前缀），用于 toast 文案 */
  const nameOf = (id: string): string => {
    for (const node of tree ?? []) {
      if (node.id === id) return tc(node.id, node.name);
      const c = (node.children ?? []).find((x) => x.id === id);
      if (c) return tc(c.id, c.name);
    }
    return catLabel(id).split(" › ").pop() ?? id;
  };

  const run = (p: Promise<unknown>, okText: string, failAction: string) => {
    setBusy(true); props.onBusy?.(true);
    p.then(() => { props.onToast("ok", okText); props.onSaved(); })
      .catch((e) => props.onToast("bad", categoryApiMessage(e, failAction)))
      .finally(() => { setBusy(false); props.onBusy?.(false); });
  };

  const save = () => run(
    setItemCategory(itemId, { categoryId: pickCat || null, subCategoryId: pickSub || null }),
    pickCat ? tc2("catEdit.saved", { name: nameOf(pickCat) + (pickSub ? " › " + nameOf(pickSub) : "") }) : tc2("catEdit.cleared"),
    tc2("catEdit.saveAction"),
  );
  const accept = () => run(acceptCategorySuggestion(itemId), tc2("catEdit.accepted"), tc2("catEdit.acceptAction"));
  const dismiss = () => run(dismissCategorySuggestion(itemId), tc2("catEdit.dismissed"), tc2("catEdit.dismissAction"));
  const resuggest = () => {
    setBusy(true); props.onBusy?.(true);
    reclassifyCategories({ itemIds: [itemId], apply: true })
      .then((res) => {
        const undoAction: ToastAction | undefined = res.undoId
          ? {
              label: tc2("batch.undo"),
              onClick: async () => {
                try {
                  await undoOperation(res.undoId!);
                  props.onSaved();
                  props.onToast("ok", tc2("app.undone", { label: tc2("catEdit.resuggestAction") }));
                } catch (e) {
                  props.onToast("bad", describeError(e));
                }
              },
            }
          : undefined;
        props.onToast("ok", tc2("catEdit.resuggested"), undoAction);
        props.onSaved();
      })
      .catch((e) => props.onToast("bad", categoryApiMessage(e, tc2("catEdit.resuggestAction"))))
      .finally(() => { setBusy(false); props.onBusy?.(false); });
  };
  const aiClassify = () => {
    if (busy) return;
    setBusy(true); props.onBusy?.(true);
    aiClassifyItem(itemId, { apply: false })
      .then((res) => {
        const undoAction: ToastAction | undefined = res.undoId
          ? {
              label: tc2("batch.undo"),
              onClick: async () => {
                try {
                  await undoOperation(res.undoId!);
                  props.onSaved();
                  props.onToast("ok", tc2("app.undone", { label: tc2("catEdit.aiClassifyBtn") }));
                } catch (e) {
                  props.onToast("bad", describeError(e));
                }
              },
            }
          : undefined;
        if (res.suggested || res.applied || res.avatarsLinked > 0 || res.candidatesAdded > 0) {
          props.onToast(
            "ok",
            tc2("catEdit.aiClassifyDone", {
              avatars: res.avatarsLinked + res.candidatesAdded,
              reason: res.reason || "-",
            }),
            undoAction,
          );
        } else {
          props.onToast("info", tc2("catEdit.aiClassifyNoChange"));
        }
        props.onSaved();
      })
      .catch((e) => props.onToast("bad", tc2("catEdit.aiClassifyFailed", { err: describeError(e) })))
      .finally(() => { setBusy(false); props.onBusy?.(false); });
  };

  const src = cat?.source ?? null;
  const evRows = evidenceRows(cat?.evidence ?? null, tc);
  const sug = props.detail.suggestion ?? null;
  const sugEv = evidenceRows(sug?.evidence ?? null, tc);
  const catTargetLabel = cat && cat.categoryId
    ? (cat.subCategoryName ? tc(cat.categoryId, cat.categoryName ?? "") + " › " + tc(cat.subCategoryId, cat.subCategoryName) : tc(cat.categoryId, cat.categoryName ?? ""))
    : "";
  const sugTargetLabel = sug
    ? (sug.subCategoryName ? tc(sug.categoryId, sug.categoryName) + " › " + tc(sug.subCategoryId, sug.subCategoryName) : tc(sug.categoryId, sug.categoryName))
    : "";
  const catReasonText = formatLocalizedReason(cat?.reason, evRows, catTargetLabel, cat?.confidence, locale);
  const sugReasonText = formatLocalizedReason(sug?.reason, sugEv, sugTargetLabel, sug?.confidence, locale);
  const pct = (c: number | null | undefined): string => (typeof c === "number" ? Math.round(c * 100) + "%" : "—");

  return (
    <Section title={t("detail.mainCategory")}>
      {catErr && (
        <div className="notice bad" style={{ marginBottom: "6px" }}>
          {catErr}
          <div className="row" style={{ marginTop: "4px" }}>
            <span className="hint">
              {catMissing
                ? tc2("catEdit.apiMissingHint")
                : tc2("catEdit.apiTempFailHint")}
            </span>
            <span className="spacer" />
            <button className="btn tiny" onClick={loadTree}>{catMissing ? tc2("catEdit.recheck") : tc2("catEdit.retry")}</button>
          </div>
        </div>
      )}

      {tree === null ? (
        <div className="hint"><Spinner /> {tc2("catEdit.loadingTree")}</div>
      ) : (
        <>
          <div className="row wrap" style={{ gap: "6px", alignItems: "flex-end" }}>
            <label className="cat-field">{t("detail.mainCategory")}
              <select
                value={pickCat}
                disabled={!!catErr}
                onChange={(e) => {
                  setPickCat(e.target.value);
                  setPickSub(""); // 切主分类必须清空不再属于它的子分类
                }}
              >
                <option value="">({t("common.uncategorized")})</option>
                {tops.map((node) => <option key={node.id} value={node.id}>{tc(node.id, node.name)}{node.enabled ? "" : tc2("catEdit.disabledTag")}</option>)}
              </select>
            </label>
            <label className="cat-field">{t("detail.subCategory")}
              <select value={pickSub} disabled={!pickCat || !!catErr} onChange={(e) => setPickSub(e.target.value)}>
                <option value="">({t("common.none")})</option>
                {subs.map((c) => <option key={c.id} value={c.id}>{tc(c.id, c.name)}{c.enabled ? "" : tc2("catEdit.disabledTag")}</option>)}
              </select>
            </label>
            <button className="btn tiny" disabled={!dirty || busy || !!catErr} onClick={save}>{busy ? t("common.saving") : t("common.save")}</button>
            <button className="btn tiny" disabled={busy || !!catErr} title="/api/categories/reclassify" onClick={resuggest}>{t("detail.resuggest")}</button>
            <button className="btn tiny ghost" disabled={busy || !!catErr} onClick={aiClassify}>{busy ? tc2("catEdit.aiClassifying") : tc2("catEdit.aiClassifyBtn")}</button>
          </div>

          <div className="row wrap" style={{ gap: "6px", marginTop: "6px", alignItems: "center" }}>
            {src
              ? <Badge tone={src === "manual" ? "muted" : src === "confirmed" ? "ok" : src === "auto" ? "busy" : "violet"}>{tc2(CAT_SRC_KEYS[src as CategoryRefSource] ?? "ui.catSource.manual")}</Badge>
              : <Badge tone="muted">{t("common.uncategorized")}</Badge>}
            <span className="hint">{cat && cat.categoryId ? (cat.subCategoryName ? tc(cat.categoryId, cat.categoryName ?? "") + " › " + tc(cat.subCategoryId, cat.subCategoryName) : tc(cat.categoryId, cat.categoryName ?? "")) : t("common.uncategorized")}</span>
            {typeof cat?.confidence === "number" && <span className="hint">{tc2("catEdit.confidenceNote", { pct: pct(cat.confidence) })}</span>}
            {cat?.assignedAt && <span className="hint">· {cat.assignedAt.slice(0, 19).replace("T", " ")}</span>}
          </div>

          {(src === "auto" || cat?.reason) && (
            <div style={{ marginTop: "5px" }}>
              {catReasonText && <div className="hint">{catReasonText}</div>}
              {evRows.length > 0 && (
                <Collapsible label={tc2("catEdit.evidenceHits", { count: evRows.length, kind: src === "auto" ? tc2("catEdit.evidenceAuto") : tc2("catEdit.evidenceNormal") })} count={evRows.length}>
                  <div className="cat-evidence">
                    {evRows.map((e, i) => (
                      <div className="cat-ev" key={i}>
                        <span className="k">{e.label}</span>
                        <span className="v" title={e.text}>{e.text}</span>
                        {e.gain !== null && <span className="g">+{e.gain}</span>}
                      </div>
                    ))}
                  </div>
                </Collapsible>
              )}
              {!cat?.evidence && <div className="hint">{tc2("catEdit.noStoredEvidence")}</div>}
            </div>
          )}

          {config && (
            <div className="hint" style={{ marginTop: "5px" }}>
              {tc2("catEdit.thresholds", { auto: (config.autoThreshold * 100).toFixed(0), suggest: (config.suggestThreshold * 100).toFixed(0) })}
            </div>
          )}

          {sug && (
            <div className="notice cat-suggest" style={{ marginTop: "7px" }}>
              <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                <Badge tone="warn">{tc2("catEdit.pendingSuggestion")}</Badge>
                <b>{sugTargetLabel}</b>
                <span className="hint">{tc2("ui.confidenceLabel", { value: pct(sug.confidence) })}</span>
                <span className="spacer" />
                <button className="btn tiny" disabled={busy} onClick={accept} title="POST /items/:id/category/accept（source=confirmed）">{tc2("catEdit.accept")}</button>
                <button className="btn tiny" disabled={busy} onClick={dismiss} title="POST /items/:id/category/dismiss">{tc2("catEdit.dismiss")}</button>
              </div>
              {sugReasonText && <div className="hint" style={{ marginTop: "3px" }}>{sugReasonText}</div>}
              {sugEv.length > 0 && (
                <Collapsible label={tc2("catEdit.suggestionEvidence")} count={sugEv.length} defaultOpen>
                  <div className="cat-evidence">
                    {sugEv.map((e, i) => (
                      <div className="cat-ev" key={i}>
                        <span className="k">{e.label}</span>
                        <span className="v" title={e.text}>{e.text}</span>
                        {e.gain !== null && <span className="g">+{e.gain}</span>}
                      </div>
                    ))}
                  </div>
                </Collapsible>
              )}
            </div>
          )}
          {!sug && <div className="hint" style={{ marginTop: "5px" }}>{tc2("catEdit.noSuggestion")}</div>}
        </>
      )}
    </Section>
  );
}
