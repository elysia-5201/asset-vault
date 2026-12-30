import { mediaUrl, type UnityAvatarLoadoutExtractResult } from "../../api";
import { useWorkbenchT } from "../../i18n/modules/workbench";

export interface OutfitExtractModalProps {
  extractResult: UnityAvatarLoadoutExtractResult | null;
  extractName: string;
  extractPickedIds: Set<number>;
  extractSaving: boolean;
  onChangeName: (name: string) => void;
  onTogglePick: (itemId: number, checked: boolean) => void;
  onSave: () => void;
  onClose: () => void;
  onInspectItem: (itemId: number) => void;
}

export function OutfitExtractModal({
  extractResult,
  extractName,
  extractPickedIds,
  extractSaving,
  onChangeName,
  onTogglePick,
  onSave,
  onClose,
  onInspectItem,
}: OutfitExtractModalProps) {
  const tw = useWorkbenchT();

  if (!extractResult) return null;

  return (
    <div className="section" style={{ marginBottom: "12px", padding: "12px", border: "1px solid var(--accent)", borderRadius: "var(--radius)", background: "var(--bg-card)" }}>
      <div className="row wrap" style={{ marginBottom: "6px" }}>
        <b>{tw("mw.extractTitle", { root: extractResult.avatarRootName })}</b>
        <span className="hint">{tw("mw.extractStats", { scanned: extractResult.scannedAssetsCount, matched: extractResult.matchedItems.length })}</span>
        <span className="spacer" />
        <button type="button" className="btn tiny ghost" onClick={onClose}>{tw("mw.close")}</button>
      </div>
      {!extractResult.matchedItems.length ? (
        <div className="hint">{tw("mw.extractEmptyHint")}</div>
      ) : (
        <>
          <div className="row wrap" style={{ gap: "6px", marginBottom: "8px" }}>
            <input
              type="text"
              aria-label={tw("mw.loadoutNameAria")}
              value={extractName}
              onChange={(e) => onChangeName(e.target.value)}
              placeholder={tw("mw.loadoutNamePlaceholder")}
              style={{ flex: 1, minWidth: "160px" }}
            />
            <button
              type="button"
              className="btn tiny primary"
              disabled={extractSaving || !extractName.trim() || extractPickedIds.size === 0}
              onClick={onSave}
            >
              {extractSaving ? tw("mw.savingLoadout") : tw("mw.saveAsLoadout", { count: extractPickedIds.size })}
            </button>
          </div>
          <div style={{ display: "grid", gap: "6px", maxHeight: "260px", overflow: "auto" }}>
            {extractResult.matchedItems.map((m) => (
              <label key={m.itemId} className="row" style={{ gap: "8px", padding: "5px 6px", borderRadius: "7px", background: "var(--surface-inset)", cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={extractPickedIds.has(m.itemId)}
                  onChange={(e) => onTogglePick(m.itemId, e.target.checked)}
                />
                {m.coverImageId && <img src={mediaUrl(m.coverImageId, 96)} alt="" style={{ width: "30px", height: "30px", borderRadius: "5px", objectFit: "cover", flex: "none" }} />}
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div style={{ fontWeight: 600, fontSize: "12px", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{m.title}</div>
                  <div className="hint mono" style={{ fontSize: "11px", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={m.matchedPaths.join("\n")}>
                    {tw("mw.matchMeta", { count: m.matchedCount, path: m.matchedPaths[0] ?? "" })}
                  </div>
                </div>
                <button type="button" className="btn tiny ghost" onClick={(e) => { e.preventDefault(); onInspectItem(m.itemId); }}>{tw("mw.view")}</button>
              </label>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
