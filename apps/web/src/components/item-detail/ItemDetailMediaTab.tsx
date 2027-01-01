import { addAsset, addImages, deleteImage, mediaUrl, setCover } from "../../api";
import type { ItemDetailWeb } from "../../types";
import { Badge, Section } from "../ui";
import { useI18n } from "../../i18n";
import { useDetailT } from "../../i18n/modules/detail";

export function ItemDetailMediaSections(props: {
  itemId: number;
  coverImageId: number | null;
  images: ItemDetailWeb["images"];
  order: number[] | null;
  busy: boolean;
  imgUrl: string;
  imgPaths: string;
  assetPath: string;
  canPickLocalFiles: boolean;
  canPickLocalFolder: boolean;
  refreshedImageUrl: (url: string) => string;
  onSetLightboxIndex: (idx: number) => void;
  onMoveImage: (imgId: number, delta: -1 | 1) => void;
  onSetImgUrl: (v: string) => void;
  onSetImgPaths: (v: string) => void;
  onSetAssetPath: (v: string) => void;
  onChooseLocalImages: () => void;
  onChooseAssetFile: () => void;
  onChooseAssetFolder: () => void;
  onGuard: (p: Promise<unknown>, toastMsg: string) => void;
}) {
  const { t } = useI18n();
  const td = useDetailT();
  const {
    itemId,
    coverImageId,
    images,
    order,
    busy,
    imgUrl,
    imgPaths,
    assetPath,
    canPickLocalFiles,
    canPickLocalFolder,
    refreshedImageUrl,
    onSetLightboxIndex,
    onMoveImage,
    onSetImgUrl,
    onSetImgPaths,
    onSetAssetPath,
    onChooseLocalImages,
    onChooseAssetFile,
    onChooseAssetFolder,
    onGuard,
  } = props;

  return (
    <>
      <Section
        title={t("detail.images")}
        right={order ? <span className="hint">{td("detail.usingLocalOrder")}</span> : undefined}
      >
        <div className="img-grid">
          {images.map((im, i) => (
            <div className={"img-cell" + (coverImageId === im.id ? " cover" : "")} key={im.id}>
              <img
                src={refreshedImageUrl(im.thumbUrl ?? mediaUrl(im.id, 240))}
                alt={im.role}
                loading="lazy"
                style={{ cursor: "zoom-in" }}
                title={td("detail.clickToZoom")}
                onClick={() => onSetLightboxIndex(i)}
              />
              <div className="tags">
                {coverImageId === im.id && <Badge tone="ok">{td("detail.coverBadge")}</Badge>}
                <Badge tone="muted">{im.role}</Badge>
              </div>
              <div className="ops">
                <button className="btn tiny" disabled={busy || i === 0} onClick={() => onMoveImage(im.id, -1)} title={td("detail.moveUp")}>↑</button>
                <button className="btn tiny" disabled={busy || i === images.length - 1} onClick={() => onMoveImage(im.id, 1)} title={td("detail.moveDown")}>↓</button>
                <button className="btn tiny" disabled={busy} onClick={() => onGuard(setCover(itemId, im.id), td("detail.coverSetToast"))}>{t("detail.setCover")}</button>
                <button className="btn tiny danger" disabled={busy} onClick={() => onGuard(deleteImage(itemId, im.id), td("detail.imageDeletedToast"))}>{td("detail.deleteShort")}</button>
              </div>
            </div>
          ))}
          {!images.length && <div className="hint">{td("detail.noImages")}</div>}
        </div>
        <div className="hr" />
        <label className="hint">{td("detail.addImgUrlLabel")}</label>
        <div className="row">
          <input type="url" placeholder="https://booth.pximg.net/…" value={imgUrl} onChange={(e) => onSetImgUrl(e.target.value)} style={{ flex: 1, minWidth: 0 }} />
          <button className="btn" disabled={busy || !imgUrl.trim()} onClick={() => { onGuard(addImages(itemId, { url: imgUrl.trim(), origin: "user", role: "user" }), td("detail.addImgUrlToast")); onSetImgUrl(""); }}>{td("detail.addImgUrlBtn")}</button>
        </div>
        <label className="hint" style={{ display: "block", marginTop: "6px" }}>{td("detail.addLocalImgLabel")}</label>
        <textarea rows={2} placeholder={td("detail.addLocalImgPlaceholder")} value={imgPaths} onChange={(e) => onSetImgPaths(e.target.value)} />
        <div className="row wrap">
          {canPickLocalFiles && (
            <button type="button" className="btn tiny" onClick={onChooseLocalImages}>{td("detail.chooseImages")}</button>
          )}
          <span className="spacer" />
          <button className="btn" disabled={busy || !imgPaths.trim()} onClick={() => { onGuard(addImages(itemId, { paths: imgPaths.split(/[\r\n]+/).map((s) => s.trim()).filter(Boolean), origin: "user", role: "user" }), td("detail.addLocalImgToast")); onSetImgPaths(""); }}>{td("detail.addBtn")}</button>
        </div>
      </Section>

      <Section title={t("detail.attachFiles")}>
        <div className="col" style={{ gap: "6px" }}>
          <input type="text" aria-label={td("detail.attachPathLabel")} placeholder={td("detail.attachPathPlaceholder")} value={assetPath} onChange={(e) => onSetAssetPath(e.target.value)} style={{ width: "100%" }} />
          <div className="row wrap">
            {canPickLocalFiles && <button type="button" className="btn tiny" onClick={onChooseAssetFile}>{td("detail.chooseFile")}</button>}
            {canPickLocalFolder && <button type="button" className="btn tiny" onClick={onChooseAssetFolder}>{td("detail.chooseFolder")}</button>}
            <span className="spacer" />
            <button className="btn" disabled={busy || !assetPath.trim()} onClick={() => { onGuard(addAsset(itemId, assetPath.trim()), td("detail.attachedToast")); onSetAssetPath(""); }}>{td("detail.attachBtn")}</button>
          </div>
        </div>
      </Section>
    </>
  );
}
