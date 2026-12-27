import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { describeError, getItem, mediaUrl } from "../api";
import { useToolsT } from "../i18n/modules/tools";
import type { ItemCardWeb, ItemDetailWeb } from "../types";
import { Badge, Spinner } from "./ui";

export function LoadoutMaterialPreview({ item, inLoadout, selected, disabled, onToggle, onClose }: {
  item: ItemCardWeb;
  inLoadout: boolean;
  selected: boolean;
  disabled: boolean;
  onToggle: () => void;
  onClose: () => void;
}) {
  const tt = useToolsT();
  const [detail, setDetail] = useState<ItemDetailWeb | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [error, setError] = useState("");
  const [index, setIndex] = useState(0);
  const [failedImage, setFailedImage] = useState<string | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    getItem(item.id, controller.signal).then((result) => {
      if (!controller.signal.aborted) setDetail(result);
    }).catch((reason) => {
      if (!controller.signal.aborted) setError(describeError(reason));
    });
    return () => controller.abort();
  }, [item.id, attempt]);

  const card = detail ?? item;
  const images = [...(detail?.images ?? [])];
  const coverIndex = images.findIndex((image) => image.id === card.coverImageId);
  if (coverIndex > 0) images.unshift(images.splice(coverIndex, 1)[0]);
  const gallery = images.map((image) => ({ url: mediaUrl(image.id, 1280), thumbnail: image.thumbUrl ?? mediaUrl(image.id, 96) }));
  if (!gallery.length) {
    const url = card.coverImageId ? mediaUrl(card.coverImageId, 1280) : card.coverUrl;
    if (url) gallery.push({ url, thumbnail: url });
  }
  const image = gallery[index];
  const move = (offset: number) => setIndex((current) => (current + offset + gallery.length) % gallery.length);
  const avatars = card.avatars.filter((avatar) => avatar.match !== "exclude").map((avatar) => avatar.name);

  return createPortal(
    <div className="backdrop loadout-preview-backdrop" onClick={onClose}>
      <div className="drawer loadout-preview" role="dialog" aria-labelledby="loadout-preview-title" onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          if (gallery.length < 2 || event.altKey || event.ctrlKey || event.metaKey) return;
          if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
          event.preventDefault();
          move(event.key === "ArrowLeft" ? -1 : 1);
        }}>
        <div className="drawer-head">
          <h3 id="loadout-preview-title">{card.title}</h3>
          <button type="button" className="btn" data-dialog-close onClick={onClose}>{tt("preview.close")}</button>
        </div>
        <div className="loadout-preview-content">
          <div className="loadout-preview-image">
            {image && failedImage !== image.url ? (
              <img key={image.url} src={image.url} alt={`${card.title} · ${index + 1} / ${gallery.length}`} onError={() => setFailedImage(image.url)} />
            ) : <span className="hint" role="status">{image ? tt("preview.imageError") : detail ? tt("preview.noImage") : error ? tt("preview.loadError") : <><Spinner /> {tt("preview.loading")}</>}</span>}
          </div>
          {gallery.length > 1 && <>
            <div className="row loadout-preview-nav">
              <button type="button" className="btn tiny" onClick={() => move(-1)}>{tt("preview.prevImage")}</button>
              <span className="hint" role="status">{index + 1} / {gallery.length}</span>
              <button type="button" className="btn tiny" onClick={() => move(1)}>{tt("preview.nextImage")}</button>
            </div>
            <div className="loadout-preview-thumbnails" aria-label={tt("preview.galleryAria")}>
              {gallery.map((entry, position) => <button type="button" key={entry.url} className="btn" aria-label={tt("preview.viewImageAria", { num: position + 1 })}
                aria-pressed={position === index} onClick={() => setIndex(position)}>
                <img src={entry.thumbnail} alt="" loading="lazy" />
              </button>)}
            </div>
          </>}
          {error && <div className="row wrap" role="alert">
            <span>{error}</span>
            <button type="button" className="btn tiny" onClick={() => { setError(""); setAttempt((value) => value + 1); }}>{tt("common.retry")}</button>
          </div>}
          <div className="row wrap loadout-preview-meta">
            {card.category?.categoryName && <Badge tone="muted">{card.category.categoryName}</Badge>}
            <span>{tt("preview.assetCount", { count: card.assetCount })}</span>
            <span>{avatars.length ? tt("preview.compatibleWith", { avatars: avatars.join(tt("picker.includesSep")) }) : tt("preview.noAvatarTag")}</span>
          </div>
        </div>
        <div className="row wrap loadout-preview-footer">
          <span className="spacer" />
          <button type="button" className="btn primary" disabled={disabled || inLoadout} onClick={onToggle}>
            {inLoadout ? tt("preview.inLoadout") : selected ? tt("preview.deselect") : tt("preview.select")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
