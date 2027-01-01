import { Badge, Spinner } from "../ui";
import { useI18n } from "../../i18n";
import { useDetailT } from "../../i18n/modules/detail";

export interface InboxTodoItem {
  key: string;
  label: string;
  tab?: "meta" | "media" | "source" | "organize";
}

export function ItemDetailHeader(props: {
  title: string;
  displayTitleZh: string;
  status: string;
  statusBadgeText: string;
  inboxTodos: InboxTodoItem[];
  imported: boolean;
  busy: boolean;
  hasNav: boolean;
  prevItemId?: number | null;
  nextItemId?: number | null;
  itemPosition?: { index: number; total: number } | null;
  onJumpToTab: (tab: "meta" | "media" | "source" | "organize") => void;
  onMarkActive: () => void;
  onOpenItem: (id: number) => void;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const td = useDetailT();
  const {
    title,
    displayTitleZh,
    status,
    statusBadgeText,
    inboxTodos,
    imported,
    busy,
    hasNav,
    prevItemId,
    nextItemId,
    itemPosition,
    onJumpToTab,
    onMarkActive,
    onOpenItem,
    onClose,
  } = props;

  return (
    <div className="drawer-head item-detail-head">
      <div className="item-detail-head-title">
        <h3 id="item-detail-title" title={title}>{title}</h3>
        {displayTitleZh && <div className="detail-title-zh" title={displayTitleZh}>{displayTitleZh}</div>}
      </div>
      {status === "inbox" ? (
        <div className="item-detail-status-wrap">
          <button
            type="button"
            className="item-detail-status-trigger"
            aria-label={td("detail.inboxTipTitle")}
          >
            <Badge tone="warn">
              {statusBadgeText}
              {inboxTodos.length > 0 ? ` · ${inboxTodos.length}` : ""}
            </Badge>
          </button>
          <div className="item-detail-inbox-popover" role="tooltip">
            <div className="item-detail-inbox-card">
              <div className="item-detail-inbox-head">
                <span>{td("detail.inboxTipTitle")}</span>
                {inboxTodos.length > 0 && <span className="hint">{inboxTodos.length}</span>}
              </div>
              {inboxTodos.length > 0 ? (
                <ul className="item-detail-inbox-list">
                  {inboxTodos.map((todo) => (
                    <li key={todo.key}>
                      {todo.tab ? (
                        <button
                          type="button"
                          className="item-detail-inbox-item clickable"
                          onClick={() => onJumpToTab(todo.tab!)}
                        >
                          <span className="item-detail-inbox-dot warn" aria-hidden="true" />
                          <span>{todo.label}</span>
                          <span className="item-detail-inbox-arrow" aria-hidden="true">›</span>
                        </button>
                      ) : (
                        <div className="item-detail-inbox-item">
                          <span className="item-detail-inbox-dot warn" aria-hidden="true" />
                          <span>{todo.label}</span>
                        </div>
                      )}
                    </li>
                  ))}
                </ul>
              ) : (
                <div className="item-detail-inbox-ready">
                  <span className="item-detail-inbox-dot ok" aria-hidden="true" />
                  <span>{td("detail.inboxAllReady")}</span>
                </div>
              )}
              <div className="item-detail-inbox-foot">
                <button
                  type="button"
                  className="btn tiny primary"
                  disabled={busy}
                  onClick={onMarkActive}
                >✓ {td("detail.inboxMarkActiveBtn")}</button>
              </div>
            </div>
          </div>
        </div>
      ) : (
        <Badge tone="muted">{statusBadgeText}</Badge>
      )}
      {imported && <Badge tone="ok">{t("card.imported")}</Badge>}
      {busy && <Spinner />}
      {hasNav && (
        <div className="detail-nav" role="group" aria-label={td("detail.navGroup")}>
          <button
            type="button"
            className="btn tiny"
            disabled={prevItemId == null}
            title={td("detail.prevItemTitle")}
            aria-label={td("detail.prevItem")}
            onClick={() => prevItemId != null && onOpenItem(prevItemId)}
          >‹</button>
          {itemPosition && (
            <span className="detail-nav-pos" title={td("detail.navPosTitle")}>
              {itemPosition.index}/{itemPosition.total}
            </span>
          )}
          <button
            type="button"
            className="btn tiny"
            disabled={nextItemId == null}
            title={td("detail.nextItemTitle")}
            aria-label={td("detail.nextItem")}
            onClick={() => nextItemId != null && onOpenItem(nextItemId)}
          >›</button>
        </div>
      )}
      <button className="btn" data-dialog-close title={t("common.close")} onClick={onClose}>{t("common.close")}</button>
    </div>
  );
}
