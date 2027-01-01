import { memo, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { COMPOSITION, CONTENTS, splitFacetKey } from "@core/categories/facets";
import { getItem, mediaUrl } from "../api";
import type { ItemCardWeb } from "../types";
import { formatBytes, formatDate } from "../util";
import { Badge, SITE_LABEL, STATUS_LABEL } from "./ui";
import { shouldShowTranslatedSubtitle, useI18n } from "../i18n";
import { tCore, useCoreT } from "../i18n/modules/categories_core";

type Gallery = { key: string; urls: string[] };
const imageCache = new Map<number, Gallery>();
const searchReasonKeys: Record<string, Parameters<typeof tCore>[0]> = {
  "exact-id": "card.reason.exactId", "exact-path": "card.reason.exactPath", "exact-title": "card.reason.exactTitle",
  title: "card.reason.title", tags: "card.reason.tags", author: "card.reason.author", description: "card.reason.description", files: "card.reason.files",
  contents: "card.reason.contents", "avatar:confirmed": "card.reason.avatarConfirmed", "avatar:possible": "card.reason.avatarPossible", "tag:manual": "card.reason.tagManual",
  type: "card.reason.type", component: "card.reason.component", typo: "card.reason.typo", filter: "card.reason.filter", legacy: "card.reason.legacy",
};
const pathKindKeys: Record<string, Parameters<typeof tCore>[0]> = {
  file: "card.pathKind.file", archive: "card.pathKind.archive", unitypackage: "card.pathKind.unitypackage",
  "verified-dependency": "card.pathKind.verifiedDependency", "inferred-dependency": "card.pathKind.inferredDependency",
};

function highlightTitle(title: string, text?: string) {
  const tokens = (text ?? "").split(/\s+/u).filter((v) => v.length >= 2 && !v.includes(":")).slice(0, 8);
  const pattern = tokens.map((v) => v.replace(/[.*+?^$\{\}()|[\]\\]/gu, "\\$&")).join("|");
  if (!pattern) return title;
  const parts = title.split(new RegExp("(" + pattern + ")", "giu"));
  return parts.map((part, i) => i % 2 ? <mark key={i}>{part}</mark> : part);
}
const MAX_CACHED_GALLERIES = 120;

export const ItemCardView = memo(function ItemCardView(props: {
  item: ItemCardWeb;
  searchText?: string;
  onOpen: (id: number) => void;
  onToggleFavorite: (item: ItemCardWeb) => void;
  imported: boolean;
  /** 批量选择模式：整卡点击改为勾选（复选框在缩略图右上角），不会打开详情 */
  selectMode?: boolean;
  selected?: boolean;
  onToggleSelect?: (id: number) => void;
  /** 悬停快捷操作 */
  onPreviewImages?: (item: ItemCardWeb) => void;
  onOpenWorkbench?: (item: ItemCardWeb) => void;
  onAcceptSuggestion?: (item: ItemCardWeb) => void;
  onRevealFile?: (item: ItemCardWeb) => void;
  /** 标签名 → 颜色（GET /api/tags 的 color）；缺省时用中性灰点 */
  tagColors?: Record<string, string>;
}) {
  const { locale, t, tc } = useI18n();
  const tc2 = useCoreT();
  const { item } = props;
  const galleryKey = JSON.stringify([item.id, item.coverImageId, item.coverUrl, item.imageCount, item.updatedAt]);
  const [position, setPosition] = useState<{ gallery: Gallery; index: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const pending = useRef<AbortController | null>(null);
  const titleButton = useRef<HTMLButtonElement>(null);

  useEffect(() => () => pending.current?.abort(), []);

  const active = position?.gallery.key === galleryKey ? position : null;
  const step = (delta: number) => async (event: ReactMouseEvent) => {
    event.stopPropagation();
    if (item.imageCount < 2 || pending.current) return;
    let gallery = active?.gallery ?? imageCache.get(item.id);
    if (gallery?.key !== galleryKey) {
      const controller = new AbortController();
      pending.current = controller;
      setBusy(true);
      try {
        const detail = await getItem(item.id, controller.signal);
        if (controller.signal.aborted) return;
        const images = [...detail.images].sort((a, b) => a.position - b.position);
        const cover = Math.max(0, images.findIndex((image) => image.id === item.coverImageId));
        const ordered = [...images.slice(cover), ...images.slice(0, cover)];
        const urls = ordered.map((image) => image.id === item.coverImageId && item.coverUrl
          ? item.coverUrl : image.thumbUrl ?? mediaUrl(image.id, 240));
        gallery = { key: galleryKey, urls };
        imageCache.delete(item.id);
        imageCache.set(item.id, gallery);
        if (imageCache.size > MAX_CACHED_GALLERIES) imageCache.delete(imageCache.keys().next().value!);
      } catch {
        return;
      } finally {
        pending.current = null;
        if (!controller.signal.aborted) setBusy(false);
      }
    }
    const { length } = gallery.urls;
    if (length < 2) return;
    setPosition((previous) => {
      const index = previous?.gallery === gallery ? previous.index : 0;
      return { gallery, index: (index + delta + length) % length };
    });
  };
  const current = active?.gallery.urls[active.index] ?? item.coverUrl;
  const sel = props.selected === true;
  const pick = () => {
    if (props.selectMode) props.onToggleSelect?.(item.id);
    else { titleButton.current?.focus({ preventScroll: true }); props.onOpen(item.id); }
  };
  // 物品分类徽章：主分类优先，有子分类显示「主 › 子」；未分类显示灰 chip「未分类」
  const cat = item.category ?? null;
  const catLabel = cat && cat.categoryId
    ? (cat.subCategoryId && cat.subCategoryName
      ? tc(cat.categoryId, cat.categoryName ?? cat.categoryId) + " › " + tc(cat.subCategoryId, cat.subCategoryName)
      : tc(cat.categoryId, cat.categoryName ?? cat.categoryId))
    : null;
  const facetKeys = item.tags.map(splitFacetKey);
  const composition = facetKeys.flatMap((tag) => tag?.namespace === COMPOSITION ? [tag.name] : []);
  const tags = item.tags.filter((_, index) => facetKeys[index]?.namespace !== CONTENTS && facetKeys[index]?.namespace !== COMPOSITION);

  return (
    <div
      className={"card" + (sel ? " sel" : "")}
      onClick={pick}
      title={props.selectMode ? tc2("card.selectModeTitle") : item.title}
    >
      <div className="thumb">
        {current ? <img src={current} alt="" loading="lazy" decoding="async" /> : <div className="empty">{t("card.noImage")}</div>}
        {props.selectMode && (
          <label
            className={"pick" + (sel ? " on" : "")}
            title={sel ? tc2("card.unselect") : tc2("card.selectForBatch")}
            onClick={(e) => e.stopPropagation()}
          >
            <input
              type="checkbox"
              checked={sel}
              onChange={() => props.onToggleSelect?.(item.id)}
            />
          </label>
        )}
        <div className="corner">
          {item.status !== "active" && (
            <Badge tone={item.status === "inbox" ? "warn" : item.status === "trashed" ? "bad" : "muted"}>
              {item.status === "inbox" ? t("search.statusInbox") : item.status === "trashed" ? t("card.trashed") : STATUS_LABEL[item.status]}
            </Badge>
          )}
          {props.imported && <Badge tone="ok" title={t("card.imported")}>{t("card.imported")}</Badge>}
          {item.adult === 1 && <Badge tone="bad">R18</Badge>}
        </div>
        {item.imageCount > 1 && (
          <>
            <button className="nav l" onClick={step(-1)} disabled={busy} aria-label={tc2("card.prevImage")}>‹</button>
            <button className="nav r" onClick={step(1)} disabled={busy} aria-label={tc2("card.nextImage")}>›</button>
            {active && <div className="dots" aria-hidden="true">
              {active.gallery.urls.map((_, index) => <i key={index} className={index === active.index ? "on" : ""} />)}
            </div>}
          </>
        )}
        {!props.selectMode && ((props.onPreviewImages && (item.imageCount > 0 || !!current)) || props.onOpenWorkbench || (props.onRevealFile && item.assetCount > 0)) && (
          <div className="card-quick-actions" onClick={(e) => e.stopPropagation()}>
            {props.onPreviewImages && (item.imageCount > 0 || !!current) && (
              <button
                type="button"
                className="btn tiny"
                title={tc2("card.viewGalleryTitle")}
                onClick={(e) => { e.stopPropagation(); props.onPreviewImages?.(item); }}
              >{t("card.viewImages")}</button>
            )}
            {props.onOpenWorkbench && (
              <button
                type="button"
                className="btn tiny"
                title={t("card.workbench")}
                onClick={(e) => { e.stopPropagation(); props.onOpenWorkbench?.(item); }}
              >{t("card.workbench")}</button>
            )}
            {props.onRevealFile && item.assetCount > 0 && (
              <button
                type="button"
                className="btn tiny"
                title={tc2("card.revealFileTitle")}
                onClick={(e) => { e.stopPropagation(); props.onRevealFile?.(item); }}
              >{t("common.openFolder")}</button>
            )}
          </div>
        )}
      </div>
      <div className="card-body">
        {/* 标题截断（.card-title 两行 clamp）+ 完整标题可见（title 属性 / 悬停原生 tooltip） */}
        {props.selectMode
          ? <div className="card-title" title={item.title}>{highlightTitle(item.title, props.searchText)}</div>
          : <button type="button" ref={titleButton} className="card-title" title={item.title}
              onClick={(event) => { event.stopPropagation(); pick(); }}>{highlightTitle(item.title, props.searchText)}</button>}
        {shouldShowTranslatedSubtitle(item.titleZh, item.title, locale) && (
          <div className="card-title-zh" title={item.titleZh ?? undefined}>{item.titleZh}</div>
        )}
        <div className="card-meta">
          <span>{item.sourceSite === "local" ? t("card.sourceLocal") : item.sourceSite === "other" ? t("search.siteOther") : SITE_LABEL[item.sourceSite]}</span>
          <span>· {t("card.metaCounts", { images: item.imageCount, assets: item.assetCount })}</span>
          <span>· {formatBytes(item.totalBytes)}</span>
          {item.shopName && <span>· {item.shopName}</span>}
        </div>
        {item.search && <div className="card-search-reasons" title={item.search.reasons.map((reason) => {
          const base = reason.replace(/:expanded$/u, "");
          const key = searchReasonKeys[base];
          const label = key ? tc2(key) : base;
          return reason.endsWith(":expanded") ? label + t("card.synonymTag") : label;
        }).join(" · ")}>
          {item.search.paths?.[0] ? <span title={item.search.paths[0].path}>
            {pathKindKeys[item.search.paths[0].kind] ? tc2(pathKindKeys[item.search.paths[0].kind]) : item.search.paths[0].kind} · {item.search.paths[0].path.split(/[\\/]/u).at(-1)}
          </span> : item.search.reasons.slice(0, 3).map((reason) => {
            const base = reason.replace(/:expanded$/u, "");
            const key = searchReasonKeys[base];
            const label = key ? tc2(key) : base;
            return reason.endsWith(":expanded") ? label + t("card.synonymTag") : label;
          }).join(" · ")}
        </div>}
        <div className="row wrap" style={{ gap: "4px" }}>
          {catLabel
            ? <Badge tone="busy" title={catLabel}>{catLabel}</Badge>
            : <Badge tone="muted" title={t("common.uncategorized")}>{t("common.uncategorized")}</Badge>}
          {item.suggestion && !props.selectMode && (() => {
            const sugCat = tc(
              item.suggestion.subCategoryId ?? item.suggestion.categoryId,
              item.suggestion.subCategoryName ?? item.suggestion.categoryName,
            );
            return (
              <button
                type="button"
                className="badge warn badge-btn"
                title={t("card.suggestCat", { cat: sugCat })}
                onClick={(e) => {
                  e.stopPropagation();
                  if (props.onAcceptSuggestion) props.onAcceptSuggestion(item);
                  else props.onOpen(item.id);
                }}
              >
                ✓ {t("card.suggestCat", { cat: sugCat })}
              </button>
            );
          })()}
          {composition.includes("合集") && <Badge tone="ok">{composition.includes("套装") ? t("card.bundleMulti") : t("card.bundle")}</Badge>}
          {composition.includes("套装") && !composition.includes("合集") && <Badge tone="ok">{t("card.set")}</Badge>}
          {item.isUniversal && <Badge tone="ok" title={t("card.universalTitle")}>{t("card.universal")}</Badge>}
          {item.avatars.slice(0, 2).map((a) => <Badge key={a.id} tone="violet" title={a.evidence ?? ""}>@{a.name}</Badge>)}
          {item.avatars.length > 2 && (
            <Badge tone="muted" title={item.avatars.slice(2).map((a) => "@" + a.name).join(", ")}>
              +{item.avatars.length - 2}
            </Badge>
          )}
          {item.avatars.length === 0 && item.compatDeclaredCount !== null && <Badge tone="busy">{t("card.compatCount", { count: item.compatDeclaredCount })}</Badge>}
          {tags.slice(0, 2).map((tagName) => (
            <span className="card-tag" key={"tag-" + tagName} title={tagName}>
              <span className="tag-dot" style={{ background: props.tagColors?.[tagName] ?? "var(--fg-mute)" }} />
              {tagName}
            </span>
          ))}
          {tags.length > 2 && (
            <span className="card-tag more" title={tags.slice(2).join(", ")}>
              {"+" + (tags.length - 2)}
            </span>
          )}
        </div>
        <div className="row">
          <span className="hint">{formatDate(item.updatedAt)}</span>
          <span className="spacer" />
          <button
            type="button"
            className={"star" + (item.favorite ? " on" : "")}
            title={item.favorite ? t("card.unfavorite") : t("card.favorite")}
            aria-label={item.favorite ? t("card.unfavorite") : t("card.favorite")}
            aria-pressed={!!item.favorite}
            onClick={(e) => { e.stopPropagation(); props.onToggleFavorite(item); }}
          >★</button>
        </div>
      </div>
    </div>
  );
});
