import { useCallback, useEffect, useRef, useState } from "react";
import { describeError, getImportRun, listImportRuns } from "../api";
import type { ImportRun } from "../types";
import { GUID_SCOPE_NOTE, consoleErrorCauseText, runCountsText, runVerdictOf, verificationText } from "../run-display";
import { HISTORY_LIMIT, emptyStateText, historyPage, isStale, loadingText, previewText } from "../import-history";
import { useI18n } from "../i18n";
import { useWorkbenchT } from "../i18n/modules/workbench";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { formatDate } from "../util";
import { Badge, Spinner } from "./ui";
import { RunCard } from "./AvatarWorkbench";

/** Esc 层级 id：只关自己，不连锁关背景的侧栏/工具菜单/分类弹层。 */
const ESC_LAYER = "import-history";

/** 长文本有界可展开：预览一律 React 文本（绝不作为 HTML 注入），点开看全文。 */
function BoundedText(props: { text: string; className?: string }) {
  const s = String(props.text ?? "");
  if (!s) return null;
  if (s.length <= 300) return <div className={props.className ?? "err"} data-bounded="short">{s}</div>;
  return (
    <details className={props.className ?? "err"} data-bounded="long">
      <summary style={{ cursor: "pointer" }}>{previewText(s)}</summary>
      <div className="pre" style={{ whiteSpace: "pre-wrap", wordBreak: "break-all" }}>{s}</div>
    </details>
  );
}

/**
 * 只读「导入历史」面板（task2）。
 *
 * 定位：不选 Avatar、Unity 工程离线也能看**已有**执行记录；列表按 started_at 降序分页，
 * 选中一条只 GET /api/import-runs/:id 看详情。**没有任何执行/确认/取消/删除/重导入口**。
 *
 * 纪律：
 * - 列表行与详情走同一套 DTO/展示（runOf 到 RunCard / run-display），不自造状态算法。
 * - 未知不写 0：total 缺失保持 null；单元计数与 GUID 覆盖分开；校验范围未知显示「未提供」。
 * - 迟到响应保护：列表与详情各带请求序号，先选 A 后选 B 时 A 的迟到结果直接丢弃。
 * - 非模态右侧浮层：浏览区不被替换；Esc 只关本层，关闭后焦点回入口。
 */
export function ImportHistoryPanel(props: { onClose: () => void; embedded?: boolean }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const [runs, setRuns] = useState<ImportRun[]>([]);
  const [total, setTotal] = useState<number | null>(null);
  const [offset, setOffset] = useState(0);
  const [loading, setLoading] = useState(true);
  const [listErr, setListErr] = useState("");
  const [reloadSeq, setReloadSeq] = useState(0);

  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [detail, setDetail] = useState<ImportRun | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailErr, setDetailErr] = useState("");

  const listSeq = useRef(0);
  const detailSeq = useRef(0);
  const closeRef = useRef<HTMLButtonElement | null>(null);
  /** 回调最新值放 ref：父组件每次 render 都会传新的箭头函数，effect 因此**不能**依赖它。 */
  const onCloseRef = useRef(props.onClose);
  onCloseRef.current = props.onClose;

  /**
   * Esc/初始焦点：**只在挂载时注册一次**。
   *
   * 父组件（App）每 3s 由 jobs 轮询重渲染、每次 render 都新建 onClose 箭头；
   * 若本 effect 依赖 onClose，就会 cleanup → 重跑 → closeRef.focus()，
   * 把用户在分页/刷新等控件上的焦点抢回「关闭」，此时按 Enter/空格会误关面板。
   */
  useEffect(() => {
    if (props.embedded) return;
    pushEscLayer(ESC_LAYER);
    closeRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (!isTopEscLayer(ESC_LAYER)) return;
      e.stopImmediatePropagation();
      onCloseRef.current();
    };
    document.addEventListener("keydown", onKey);
    return () => { document.removeEventListener("keydown", onKey); dropEscLayer(ESC_LAYER); };
  }, [props.embedded]);

  const load = useCallback(() => {
    const seq = ++listSeq.current;
    setLoading(true);
    setListErr("");
    listImportRuns({ limit: HISTORY_LIMIT, offset })
      .then((page) => {
        if (isStale(seq, listSeq.current)) return;
        setRuns(page.runs);
        setTotal(page.total);
      })
      .catch((e) => {
        if (isStale(seq, listSeq.current)) return;
        setRuns([]);
        setTotal(null);
        setListErr(describeError(e));
      })
      .finally(() => { if (!isStale(seq, listSeq.current)) setLoading(false); });
  }, [offset, reloadSeq]);
  useEffect(() => { load(); }, [load]);

  /** 选记录：只 GET 详情；清掉上一条的高亮/详情，避免换页或换选后显示旧记录。 */
  const selectRun = useCallback((id: number) => {
    const seq = ++detailSeq.current;
    setSelectedId(id);
    setDetail(null);
    setDetailErr("");
    setDetailLoading(true);
    getImportRun(id)
      .then((r) => { if (!isStale(seq, detailSeq.current)) setDetail(r); })
      .catch((e) => { if (!isStale(seq, detailSeq.current)) setDetailErr(describeError(e)); })
      .finally(() => { if (!isStale(seq, detailSeq.current)) setDetailLoading(false); });
  }, []);

  /** 换页/刷新：作废在途详情请求，并清掉高亮（旧记录不能继续标成当前）。 */
  const resetSelection = useCallback(() => {
    detailSeq.current++;
    setSelectedId(null);
    setDetail(null);
    setDetailErr("");
    setDetailLoading(false);
  }, []);

  /**
   * 换页：先清掉旧行并进入载入态，再切 offset。
   * 否则新 offset 会配旧 runs.length 算范围（如「21–40 / 共 26」而列表还是 26..7），
   * 窗口内旧行仍可点、迟到详情还会贴到新页。
   */
  const goPage = (nextOffset: number) => {
    resetSelection();
    setRuns([]);
    setLoading(true);
    setOffset(Math.max(0, nextOffset));
  };
  /** 刷新：永远回到第一页（title 的承诺），并作废在途详情、清高亮。 */
  const refresh = () => {
    resetSelection();
    setRuns([]);
    setLoading(true);
    setOffset(0);
    setReloadSeq((n) => n + 1);
  };

  const page = historyPage({ offset, limit: HISTORY_LIMIT, returned: runs.length, total });
  const empty = emptyStateText({ offset, total });
  const rangeText = loading ? loadingText(offset) : page.text;

  return (
    <aside className={"history-panel" + (props.embedded ? " history-panel-embedded" : "")} role="region" aria-label={t("ih.title")} data-testid="import-history">
      <div className="drawer-head">
        <h3>{t("ih.title")}</h3>
        <Badge tone="muted">{total === null ? t("ih.totalUnknown") : t("ih.totalCount", { count: total })}</Badge>
        <span className="spacer" />
        {/* 刷新保持可点（幂等，序号保护）：置 disabled 会让正在键盘聚焦的按钮丢焦点。 */}
        <button className="btn tiny" onClick={refresh} title={tw("ih.refreshTitle")}>{t("common.refresh")}</button>
        {!props.embedded && (
          <button className="btn tiny" ref={closeRef} onClick={props.onClose} title={tw("ih.closeTitle")} aria-label={t("common.close")}>{t("common.close")}</button>
        )}
      </div>

      <div className="history-body">
        <div className="hint" data-testid="history-range">{rangeText} · {t("ih.readOnlyHint")}</div>

        {listErr ? (
          <div className="row" style={{ gap: "8px", alignItems: "flex-start" }}>
            <BoundedText text={tw("ih.listErr", { err: listErr })} />
            <button className="btn tiny" onClick={() => setReloadSeq((n) => n + 1)}>{t("common.retry")}</button>
          </div>
        ) : null}

        {loading && !runs.length ? <div className="hint"><Spinner /> {t("ih.loadingRuns")}</div> : null}
        {!loading && !listErr && !runs.length ? (
          <div className="empty" data-testid="history-empty" data-empty-kind={empty.kind}>
            {empty.title}
            <div className="hint" style={{ marginTop: "6px" }}>{empty.hint}</div>
          </div>
        ) : null}

        {runs.map((r) => {
          const verdict = runVerdictOf(r.state);
          const ver = r.verification;
          const on = selectedId === r.id;
          return (
            <button
              key={r.id}
              type="button"
              className={"history-row" + (on ? " on" : "")}
              data-run-id={r.id}
              data-run-state={r.state}
              data-run-verdict={verdict.key}
              aria-pressed={on}
              onClick={() => selectRun(r.id)}
              disabled={loading}
              title={tw("ih.viewRunTitle", { id: r.id })}
            >
              <div className="row" style={{ gap: "6px", alignItems: "center" }}>
                <b className="mono">run #{r.id}</b>
                {r.planId > 0 ? <span className="hint mono">{t("ih.planLabel", { id: r.planId })}</span> : null}
                <Badge tone={verdict.tone} title={"status=" + r.state}>{verdict.label}</Badge>
                <span className="spacer" />
                <span className="hint">{formatDate(r.startedAt)}{r.finishedAt ? " → " + formatDate(r.finishedAt) : ""}</span>
              </div>
              <div className="hint">{runCountsText(r.counts)}</div>
              <div className="hint mono">{ver && ver.scope !== "unknown" ? `${t("ih.guidCoverage")} — ${verificationText(ver)}` : t("ih.guidUnknown")}</div>
              <div className="hint">{consoleErrorCauseText(r.consoleErrors, ver?.missing ?? null)}</div>
            </button>
          );
        })}

        <div className="row" style={{ gap: "6px", alignItems: "center" }} data-testid="history-pager">
          <button className="btn tiny" disabled={!page.hasPrev || loading} onClick={() => goPage(offset - HISTORY_LIMIT)}>{t("wb.prevPage")}</button>
          <span className="hint mono">{rangeText}</span>
          <button className="btn tiny" disabled={!page.hasNext || loading} onClick={() => goPage(offset + HISTORY_LIMIT)}>{t("wb.nextPage")}</button>
        </div>

        {selectedId !== null ? (
          <div className="history-detail" data-testid="history-detail" data-run-id={selectedId}>
            <div className="hint">{t("ih.detailHeader", { id: selectedId })}</div>
            {detailLoading ? <div className="hint"><Spinner /> {tw("ih.loadingDetail")}</div> : null}
            {detailErr ? (
              <div className="row" style={{ gap: "8px", alignItems: "flex-start" }}>
                <BoundedText text={tw("ih.detailErr", { err: detailErr })} />
                <button className="btn tiny" onClick={() => selectRun(selectedId)}>{t("common.retry")}</button>
              </div>
            ) : null}
            {detail && !detailLoading && !detailErr ? <RunCard run={detail} /> : null}
            <div className="hint">{GUID_SCOPE_NOTE}</div>
          </div>
        ) : (
          <div className="hint">{t("ih.selectHint")}</div>
        )}
      </div>
    </aside>
  );
}

