import { useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import type { ItemCardWeb } from "../../types";
import { formatBytes } from "../../util";
import { shouldShowTranslatedSubtitle, useI18n } from "../../i18n";
import { Badge } from "../ui";
import { VIRTUAL_MOD_GRID_THRESHOLD } from "./moddingWorkspaceUtils";

const MOD_GRID_MIN_COL = 230;
const MOD_GRID_GAP = 10;
const MOD_GRID_ROW_HEIGHT = 124;
const MOD_GRID_OVERSCAN_ROWS = 3;

export function VirtualModGrid({ items, render }: {
  items: ItemCardWeb[];
  render: (item: ItemCardWeb) => ReactNode;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const [win, setWin] = useState({
    columns: 1,
    start: 0,
    end: 12,
  });

  useLayoutEffect(() => {
    const root = rootRef.current;
    const scroller = root?.closest(".mod-left-body");
    if (!root || !scroller) return;

    const stride = MOD_GRID_ROW_HEIGHT + MOD_GRID_GAP;
    let frame = 0;
    const update = () => {
      frame = 0;
      const width = Math.max(0, root.clientWidth);
      const columns = Math.max(1, Math.floor((width + MOD_GRID_GAP) / (MOD_GRID_MIN_COL + MOD_GRID_GAP)));
      const rows = Math.max(1, Math.ceil(items.length / columns));
      const above = Math.max(0, scroller.getBoundingClientRect().top - root.getBoundingClientRect().top);
      const firstVisibleRow = Math.floor(above / stride);
      const visibleRowCount = Math.max(1, Math.ceil(scroller.clientHeight / stride));
      const start = Math.max(0, firstVisibleRow - MOD_GRID_OVERSCAN_ROWS);
      const end = Math.min(rows, firstVisibleRow + visibleRowCount + MOD_GRID_OVERSCAN_ROWS);

      setWin((prev) => {
        if (prev.columns === columns && prev.start === start && prev.end === end) {
          return prev;
        }
        return { columns, start, end };
      });
    };

    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(update);
    };

    // Only observe the scroll container (never rootRef, whose height depends on items.length)
    // and never re-measure variable child heights so scroll/resize cannot enter a feedback loop.
    const observer = new ResizeObserver(schedule);
    observer.observe(scroller);
    scroller.addEventListener("scroll", schedule, { passive: true });
    update();

    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      scroller.removeEventListener("scroll", schedule);
    };
  }, [items]);

  const stride = MOD_GRID_ROW_HEIGHT + MOD_GRID_GAP;
  const rows = Math.max(1, Math.ceil(items.length / win.columns));
  const start = Math.min(win.start, Math.max(0, rows - 1));
  const end = Math.max(start + 1, Math.min(rows, win.end));
  const slice = items.slice(start * win.columns, end * win.columns);
  const totalHeight = items.length ? rows * stride - MOD_GRID_GAP : 0;

  return (
    <div ref={rootRef} style={{ position: "relative", width: "100%", height: totalHeight }}>
      <div
        className="mod-grid mod-grid-virtual"
        style={{
          position: "absolute",
          left: 0,
          right: 0,
          top: start * stride,
          gridTemplateColumns: `repeat(${win.columns}, minmax(0, 1fr))`,
          gridAutoRows: `${MOD_GRID_ROW_HEIGHT}px`,
        }}
      >
        {slice.map(render)}
      </div>
    </div>
  );
}

export interface ModAssetGridProps {
  items: ItemCardWeb[];
  selectedItemId: number | null;
  draggingItemId: number | null;
  installedIds: Set<number>;
  unityConnected: boolean;
  pingingId: number | null;
  onPointerDownCard: (e: ReactPointerEvent<HTMLDivElement>, item: ItemCardWeb) => void;
  onClickCard: (itemId: number) => void;
  onImportItem: (item: { id: number; title: string }) => void;
  onPingItem: (itemId: number) => void;
  onOpenItemDetail: (itemId: number) => void;
}

export function ModAssetGrid(props: ModAssetGridProps) {
  const { locale, t, tc } = useI18n();

  const renderModCard = (it: ItemCardWeb) => {
    const isSel = props.selectedItemId === it.id;
    const isDragging = props.draggingItemId === it.id;
    const isInstalled = props.installedIds.has(it.id);
    const catId = it.category?.subCategoryId || it.category?.categoryId || null;
    const rawCatLabel = it.category?.subCategoryName || it.category?.categoryName || null;
    const catLabel = rawCatLabel ? tc(catId, rawCatLabel) : null;
    return (
      <div
        key={it.id}
        className={"mod-card" + (isSel ? " on" : "") + (isDragging ? " dragging" : "")}
        onPointerDown={(e) => props.onPointerDownCard(e, it)}
        onClick={() => props.onClickCard(it.id)}
        title={it.title}
      >
        <div className="mod-card-thumb">
          {it.coverUrl ? <img src={it.coverUrl} alt="" loading="lazy" decoding="async" draggable={false} /> : <div className="empty">{t("card.noImage")}</div>}
          {isInstalled && <span className="mod-installed-pill">{t("modding.inProjectBadge")}</span>}
        </div>
        <div className="mod-card-info">
          <div className="mod-card-title">{it.title}</div>
          {shouldShowTranslatedSubtitle(it.titleZh, it.title, locale) && (
            <div className="mod-card-title-zh" title={it.titleZh ?? undefined}>{it.titleZh}</div>
          )}
          <div className="mod-card-meta">
            {catLabel && <Badge tone="busy">{catLabel}</Badge>}
            <span className="hint">{t("modding.filesCount", { count: it.assetCount })} · {formatBytes(it.totalBytes)}</span>
          </div>
          <div className="mod-card-actions" onClick={(e) => e.stopPropagation()}>
            <button
              type="button"
              className="btn tiny primary"
              onClick={() => props.onImportItem({ id: it.id, title: it.title })}
              title={t("card.importUnity")}
            >
              {t("modding.cardImport")}
            </button>
            {isInstalled && props.unityConnected && (
              <button
                type="button"
                className="btn tiny ghost"
                disabled={props.pingingId === it.id}
                onClick={() => props.onPingItem(it.id)}
                title={t("inv.locateInUnity")}
              >
                {props.pingingId === it.id ? t("modding.cardLocating") : t("modding.cardLocate")}
              </button>
            )}
            <button
              type="button"
              className="btn tiny ghost"
              onClick={() => props.onOpenItemDetail(it.id)}
              title={t("modding.openFullDetail")}
            >
              {t("modding.cardDetail")}
            </button>
          </div>
        </div>
      </div>
    );
  };

  if (props.items.length > VIRTUAL_MOD_GRID_THRESHOLD) {
    return <VirtualModGrid items={props.items} render={renderModCard} />;
  }
  return <div className="mod-grid">{props.items.map(renderModCard)}</div>;
}
