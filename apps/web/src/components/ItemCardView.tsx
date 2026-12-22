import { memo, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { COMPOSITION, CONTENTS, splitFacetKey } from "@core/categories/facets";
import { getItem, mediaUrl } from "../api";
import type { ItemCardWeb } from "../types";
import { formatBytes, formatDate } from "../util";
import { Badge, CATEGORY_SOURCE_LABEL, SITE_LABEL, STATUS_LABEL } from "./ui";

type Gallery = { key: string; urls: string[] };
const imageCache = new Map<number, Gallery>();
const searchReasons: Record<string, string> = {
  "exact-id": "BOOTH 商品号", "exact-path": "完整文件路径", "exact-title": "完整商品名",
  title: "商品名称", tags: "标签", author: "作者／店铺", description: "商品说明", files: "本地文件名",
  contents: "包内文件", "avatar:confirmed": "已确认适配", "avatar:possible": "可能适配", "tag:manual": "用户标签",
  type: "主体分类", component: "包含部件", typo: "近似拼写", filter: "符合筛选", legacy: "文字匹配",
};
const pathKinds: Record<string, string> = {
  file: "本地文件", archive: "压缩包内", unitypackage: "UnityPackage 内",
  "verified-dependency": "已验证依赖", "inferred-dependency": "推断依赖",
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
    ? (cat.subCategoryId && cat.subCategoryName ? cat.categoryName + " › " + cat.subCategoryName : (cat.categoryName ?? cat.categoryId))
    : null;
  const facetKeys = item.tags.map(splitFacetKey);
  const composition = facetKeys.flatMap((tag) => tag?.namespace === COMPOSITION ? [tag.name] : []);
  const tags = item.tags.filter((_, index) => facetKeys[index]?.namespace !== CONTENTS && facetKeys[index]?.namespace !== COMPOSITION);

  return (
    <div
      className={"card" + (sel ? " sel" : "")}
      onClick={pick}
      title={props.selectMode ? "选择模式：点击卡片切换勾选（不打开详情）" : item.title}
    >
      <div className="thumb">
        {current ? <img src={current} alt="" loading="lazy" decoding="async" /> : <div className="empty">无图</div>}
        {props.selectMode && (
          <label
            className={"pick" + (sel ? " on" : "")}
            title={sel ? "取消选择" : "选择这条（批量分类）"}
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
            <Badge tone={item.status === "inbox" ? "warn" : item.status === "trashed" ? "bad" : "muted"}>{STATUS_LABEL[item.status]}</Badge>
          )}
          {props.imported && <Badge tone="ok" title="本地登记：已导入 Unity 工程">已导入</Badge>}
          {item.adult === 1 && <Badge tone="bad">R18</Badge>}
        </div>
        {item.imageCount > 1 && (
          <>
            <button className="nav l" onClick={step(-1)} disabled={busy} aria-label="上一张">‹</button>
            <button className="nav r" onClick={step(1)} disabled={busy} aria-label="下一张">›</button>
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
                title="查看大图画廊"
                onClick={(e) => { e.stopPropagation(); props.onPreviewImages?.(item); }}
              >看图</button>
            )}
            {props.onOpenWorkbench && (
              <button
                type="button"
                className="btn tiny"
                title="在素材工作台打开此条目的导入清单"
                onClick={(e) => { e.stopPropagation(); props.onOpenWorkbench?.(item); }}
              >工作台</button>
            )}
            {props.onRevealFile && item.assetCount > 0 && (
              <button
                type="button"
                className="btn tiny"
                title="在系统资源管理器中定位源文件"
                onClick={(e) => { e.stopPropagation(); props.onRevealFile?.(item); }}
              >打开目录</button>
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
        {item.titleZh && item.titleZh.trim() && item.titleZh.trim() !== item.title.trim() && (
          <div className="card-title-zh" title={item.titleZh}>{item.titleZh}</div>
        )}
        <div className="card-meta">
          <span>{SITE_LABEL[item.sourceSite]}</span>
          <span>· {item.imageCount} 图 / {item.assetCount} 资产</span>
          <span>· {formatBytes(item.totalBytes)}</span>
          {item.shopName && <span>· {item.shopName}</span>}
        </div>
        {item.search && <div className="card-search-reasons" title={item.search.reasons.map((reason) => {
          const label = searchReasons[reason.replace(/:expanded$/u, "")] ?? reason;
          return reason.endsWith(":expanded") ? label + "（同义词）" : label;
        }).join(" · ")}>
          {item.search.paths?.[0] ? <span title={item.search.paths[0].path}>
            {pathKinds[item.search.paths[0].kind]} · {item.search.paths[0].path.split(/[\\/]/u).at(-1)}
          </span> : item.search.reasons.slice(0, 3).map((reason) => {
            const label = searchReasons[reason.replace(/:expanded$/u, "")] ?? reason;
            return reason.endsWith(":expanded") ? label + "（同义词）" : label;
          }).join(" · ")}
        </div>}
        <div className="row wrap" style={{ gap: "4px" }}>
          {catLabel
            ? <Badge tone="busy" title={"物品分类：" + catLabel + (cat?.source ? "（" + CATEGORY_SOURCE_LABEL[cat.source] + "）" : "")}>{catLabel}</Badge>
            : <Badge tone="muted" title="尚未归属任何物品分类（与 BOOTH 来源分类无关）">未分类</Badge>}
          {item.suggestion && !props.selectMode && (
            <button
              type="button"
              className="badge warn badge-btn"
              title={props.onAcceptSuggestion
                ? "点击一键采纳自动分类建议：" + (item.suggestion.subCategoryName ?? item.suggestion.categoryName)
                : "有待确认的自动分类建议：" + (item.suggestion.subCategoryName ?? item.suggestion.categoryName) + "（点开详情可采纳/忽略）"}
              onClick={(e) => {
                e.stopPropagation();
                if (props.onAcceptSuggestion) props.onAcceptSuggestion(item);
                else props.onOpen(item.id);
              }}
            >
              ✓ 建议 {item.suggestion.subCategoryName ?? item.suggestion.categoryName}
            </button>
          )}
          {composition.includes("合集") && <Badge tone="ok">{composition.includes("套装") ? "多套合集" : "合集"}</Badge>}
          {composition.includes("套装") && !composition.includes("合集") && <Badge tone="ok">套装</Badge>}
          {item.avatars.slice(0, 2).map((a) => <Badge key={a.id} tone="violet" title={a.evidence ?? "无证据字段"}>@{a.name}</Badge>)}
          {item.avatars.length > 2 && (
            <Badge tone="muted" title={"还有 " + (item.avatars.length - 2) + " 个模型：" + item.avatars.slice(2).map((a) => "@" + a.name).join("、")}>
              +{item.avatars.length - 2}
            </Badge>
          )}
          {item.avatars.length === 0 && item.compatDeclaredCount !== null && <Badge tone="busy" title="商品声明适配数">{item.compatDeclaredCount} 体対応</Badge>}
          {tags.slice(0, 2).map((t) => (
            <span className="card-tag" key={"tag-" + t} title={"标签：" + t}>
              <span className="tag-dot" style={{ background: props.tagColors?.[t] ?? "var(--fg-mute)" }} />
              {t}
            </span>
          ))}
          {tags.length > 2 && (
            <span className="card-tag more" title={"还有 " + (tags.length - 2) + " 个标签：" + tags.slice(2).join("、")}>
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
            title={item.favorite ? "取消收藏" : "收藏"}
            aria-label={item.favorite ? "取消收藏" : "收藏"}
            aria-pressed={!!item.favorite}
            onClick={(e) => { e.stopPropagation(); props.onToggleFavorite(item); }}
          >★</button>
        </div>
      </div>
    </div>
  );
});
