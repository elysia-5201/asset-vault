import type { MutableRefObject } from "react";
import { createCollection, deleteCollection, listItems, removeFromCollection, type CollectionMember } from "../../api";
import type { DuplicateMatch, ItemDetailWeb, RelatedMatch } from "../../types";
import { shortenPath } from "../../util";
import { Badge, Section } from "../ui";
import { useI18n } from "../../i18n";
import { useDetailT } from "../../i18n/modules/detail";
import { DiffGroup, DUP_LEVEL_KEY, DUP_LEVEL_TONE } from "./ItemDetailHelpers";

export function ItemDetailOrganizeTab(props: {
  itemId: number;
  collections: NonNullable<ItemDetailWeb["collections"]>;
  collMembers: Record<number, CollectionMember[]>;
  collName: string;
  busy: boolean;
  related: RelatedMatch[] | null;
  relatedBusy: boolean;
  relatedLoose: boolean;
  mergeQ: string;
  mergeHits: Array<{ id: number; title: string }>;
  mergeSearchSeq: MutableRefObject<number>;
  dups: DuplicateMatch[];
  dupBusy: boolean;
  dupOpen: Set<number>;
  onSetCollName: (v: string) => void;
  onSetRelatedLoose: (v: boolean) => void;
  onFindRelated: (loose: boolean) => void;
  onRelateCollect: (m: RelatedMatch) => void;
  onRelateMerge: (m: RelatedMatch) => void;
  onSetMergeQ: (v: string) => void;
  onSetMergeHits: (hits: Array<{ id: number; title: string }>) => void;
  onSetMergePreview: (preview: { sourceId: number; targetId: number }) => void;
  onLoadDups: () => void;
  onToggleDup: (assetId: number) => void;
  onMergeDuplicate: (m: DuplicateMatch) => void;
  onOpenItem: (id: number) => void;
  onGuard: (p: Promise<unknown>, toastMsg: string) => void;
}) {
  const { t } = useI18n();
  const td = useDetailT();
  const {
    itemId,
    collections,
    collMembers,
    collName,
    busy,
    related,
    relatedBusy,
    relatedLoose,
    mergeQ,
    mergeHits,
    mergeSearchSeq,
    dups,
    dupBusy,
    dupOpen,
    onSetCollName,
    onSetRelatedLoose,
    onFindRelated,
    onRelateCollect,
    onRelateMerge,
    onSetMergeQ,
    onSetMergeHits,
    onSetMergePreview,
    onLoadDups,
    onToggleDup,
    onMergeDuplicate,
    onOpenItem,
    onGuard,
  } = props;

  return (
    <div className="item-detail-tab-stack">
      <Section title={t("detail.collectionsMerge")}>
        <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
          {collections.length === 0 && <span className="hint">{td("detail.noCollections")}</span>}
          {collections.map((c) => (
            <span key={c.id} className="row" style={{ gap: "2px", alignItems: "center" }}>
              <Badge tone="violet">{c.name}</Badge>
              <button className="btn tiny" disabled={busy} title={td("detail.removeFromCollTitle")} onClick={() => onGuard(removeFromCollection(c.id, itemId), td("detail.removedFromCollToast"))}>×</button>
              <button className="btn tiny danger" disabled={busy} title={td("detail.deleteCollTitle")} onClick={() => { if (window.confirm(td("detail.confirmDeleteColl", { name: c.name }))) onGuard(deleteCollection(c.id), td("detail.deletedCollToast", { name: c.name })); }}>🗑</button>
            </span>
          ))}
        </div>
        <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginTop: "4px" }}>
          <button
            className="btn tiny"
            disabled={relatedBusy}
            title={td("detail.findRelatedTitle")}
            onClick={() => onFindRelated(relatedLoose)}
          >{relatedBusy ? td("detail.findingRelated") : related === null ? td("detail.findRelated") : td("detail.refindRelated")}</button>
          <label className="row" style={{ gap: "4px", alignItems: "center", cursor: "pointer" }} title={td("detail.relatedLooseTitle")}>
            <input
              type="checkbox"
              checked={relatedLoose}
              onChange={(e) => { const v = e.target.checked; onSetRelatedLoose(v); if (related !== null) onFindRelated(v); }}
            />
            <span className="hint">{td("detail.relatedLooseLabel")}</span>
          </label>
          {related !== null && !relatedBusy && (
            <span className="hint">{related.length ? td("detail.relatedFound", { count: related.length }) : td("detail.relatedNone")}</span>
          )}
        </div>
        {related !== null && related.length > 0 && (
          <div style={{ marginTop: "4px" }}>
            {related.map((m) => (
              <div key={m.itemId} className="row wrap" style={{ gap: "6px", alignItems: "center", marginTop: "2px" }}>
                {m.score < 0.75 && <span className="badge warn" title={td("detail.similarityTitle", { pct: (m.score * 100).toFixed(0) })}>{td("detail.weakBadge")}</span>}
                <span className="hint">{td("detail.relatedRow", { id: m.itemId, title: m.title, shared: m.shared[0] ?? m.reason })}</span>
                <button className="btn tiny" disabled={busy} title={td("detail.addToCollTitle", { id: m.itemId })} onClick={() => onRelateCollect(m)}>{td("detail.addToCollBtn")}</button>
                <button className="btn tiny" disabled={busy} title={td("dup.mergeIntoThisTitle", { id: m.itemId })} onClick={() => onRelateMerge(m)}>{td("detail.mergeIntoBtn")}</button>
              </div>
            ))}
          </div>
        )}
        {collections.map((c) => {
          const others = (collMembers[c.id] ?? []).filter((m) => m.id !== itemId && m.status !== "trashed");
          if (!others.length) return null;
          return (
            <div key={"m" + c.id} className="row wrap" style={{ gap: "4px", alignItems: "center", marginTop: "4px" }}>
              <span className="hint">{td("detail.collOthers", { name: c.name })}</span>
              {others.map((m) => (
                <button
                  key={m.id}
                  className="btn tiny"
                  disabled={busy}
                  title={td("detail.collMergeTitle", { id: m.id, title: m.title })}
                  onClick={() => onSetMergePreview({ sourceId: m.id, targetId: itemId })}
                >{td("detail.collMergeBtn", { id: m.id, title: m.title.slice(0, 20) })}</button>
              ))}
            </div>
          );
        })}
        <div className="row" style={{ marginTop: "6px" }}>
          <input placeholder={td("detail.collNamePlaceholder")} value={collName} onChange={(e) => onSetCollName(e.target.value)} style={{ flex: 1 }} />
          <button className="btn tiny" disabled={!collName.trim() || busy} onClick={() => onGuard(createCollection(collName.trim(), [itemId]), td("detail.addedToCollToast", { name: collName.trim() }))}>{td("detail.addToCollBtn")}</button>
        </div>
        <div className="hint">{td("detail.collExplanation")}</div>
        <div className="hr" />
        <label className="hint">
          {td("detail.mergeExplainLead")}<b>{td("detail.mergeExplainDir")}</b>{td("detail.mergeExplainTail")}
        </label>
        <div className="row">
          <input placeholder={td("detail.mergeSearchPlaceholder")} value={mergeQ} onChange={(e) => {
            const raw = e.target.value;
            onSetMergeQ(raw);
            const q = raw.trim();
            const seq = ++mergeSearchSeq.current;
            if (q.length >= 2) {
              listItems({ q, limit: 6 })
                .then((r) => {
                  if (mergeSearchSeq.current !== seq) return;
                  onSetMergeHits(r.items.filter((x) => x.id !== itemId).map((x) => ({ id: x.id, title: x.title })));
                })
                .catch(() => { if (mergeSearchSeq.current === seq) onSetMergeHits([]); });
            } else {
              onSetMergeHits([]);
            }
          }} style={{ flex: 1 }} />
        </div>
        {mergeQ.trim().length >= 2 && mergeHits.length === 0 && (
          <div className="hint">{td("detail.mergeNoHits")}</div>
        )}
        {mergeHits.length > 0 && (
          <div className="row wrap" style={{ gap: "4px", marginTop: "4px" }}>
            {mergeHits.map((h) => (
              <button key={h.id} className="btn tiny" onClick={() => onSetMergePreview({ sourceId: itemId, targetId: h.id })}>#{h.id} {h.title.slice(0, 24)}</button>
            ))}
          </div>
        )}
      </Section>

      {dups.length > 0 && (
        <Section
          title={td("dup.suspectedTitle", { count: dups.length })}
          right={<button className="btn tiny" disabled={dupBusy} onClick={onLoadDups}>{dupBusy ? td("dup.checking") : td("dup.recheck")}</button>}
        >
          {dups.map((m) => {
            const open = dupOpen.has(m.otherAssetId);
            return (
              <div className="dup-card" key={m.otherAssetId}>
                <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                  <span>{td("dup.overlapWith", { title: m.otherTitle })}<b>{(m.similarity * 100).toFixed(1)}%</b></span>
                  <Badge tone={DUP_LEVEL_TONE[m.level]}>{td(DUP_LEVEL_KEY[m.level])}</Badge>
                  <span className="spacer" />
                  <button className="btn tiny" onClick={() => onToggleDup(m.otherAssetId)}>{open ? td("dup.hideDiff") : td("dup.showDiff")}</button>
                  <button className="btn tiny" disabled={busy} title={td("dup.mergeIntoThisTitle", { id: m.otherItemId })} onClick={() => onMergeDuplicate(m)}>{td("dup.mergeIntoThis")}</button>
                  <button className="btn tiny" title={td("dup.openOtherTitle", { id: m.otherItemId })} onClick={() => onOpenItem(m.otherItemId)}>{td("dup.openOther", { id: m.otherItemId })}</button>
                </div>
                <div className="hint">{m.reason}{m.otherVersionKey ? td("dup.versionSuffix", { key: m.otherVersionKey }) : ""}</div>
                <div className="hint mono dup-path" title={m.otherPath}>{shortenPath(m.otherPath)}</div>
                {open && (
                  <div className="dup-diff">
                    <DiffGroup label={td("dup.diffAdded")} items={m.diff.added} />
                    <DiffGroup label={td("dup.diffRemoved")} items={m.diff.removed} />
                    <DiffGroup label={td("dup.diffChanged")} items={m.diff.changed} />
                    {!m.diff.added.length && !m.diff.removed.length && !m.diff.changed.length && (
                      <div className="hint">{td("dup.noFileDiff")}</div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </Section>
      )}
    </div>
  );
}
