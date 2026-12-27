import { useRef, useState } from "react";
import type { AssetRow } from "@core/contracts";
import {
  describeError, getAssetRelocationCandidates, relocateMissingAsset, removeMissingAsset,
  type AssetRelocationCandidate,
} from "../api";
import { useDetailT } from "../i18n/modules/detail";

export function MissingAssetActions(props: {
  asset: AssetRow;
  onChanged: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}) {
  const { asset } = props;
  const td = useDetailT();
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [candidates, setCandidates] = useState<AssetRelocationCandidate[] | null>(null);
  const [reason, setReason] = useState("");
  const [error, setError] = useState("");
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [newPath, setNewPath] = useState("");
  const [picking, setPicking] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const lookupVersion = useRef(0);
  const chooseFile = typeof window === "undefined" ? undefined : window.assetVaultDesktop?.chooseMissingAssetFile;
  const hasHash = asset.container !== "dir" && asset.sha256_state === "ok" && !!asset.sha256;

  const closeAction = () => {
    lookupVersion.current++;
    setLoading(false);
    setOpen(false);
    setConfirmRemove(false);
    setNewPath("");
  };

  const askToRemove = () => {
    lookupVersion.current++;
    setLoading(false);
    setOpen(true);
    setConfirmRemove(true);
    setCandidates(null);
    setSelectedId(null);
    setReason("");
    setError("");
  };

  const findCandidates = async () => {
    const version = ++lookupVersion.current;
    setOpen(true);
    setLoading(true);
    setError("");
    setCandidates(null);
    setReason("");
    setSelectedId(null);
    setConfirmRemove(false);
    try {
      const result = await getAssetRelocationCandidates(asset.id);
      if (lookupVersion.current !== version) return;
      setCandidates(result.candidates);
      setReason(result.reason ?? "");
      if (result.candidates.length === 1 && result.candidates[0].itemId === asset.item_id)
        setSelectedId(result.candidates[0].assetId);
    } catch (e) {
      if (lookupVersion.current === version) setError(describeError(e));
    } finally {
      if (lookupVersion.current === version) setLoading(false);
    }
  };

  const chooseNewLocation = async () => {
    if (!chooseFile) return;
    setPicking(true);
    setError("");
    const version = lookupVersion.current;
    try {
      const path = await chooseFile();
      if (path && lookupVersion.current === version) {
        setNewPath(path);
        setSelectedId(null);
      }
    } catch (e) { if (lookupVersion.current === version) setError(describeError(e)); }
    finally { setPicking(false); }
  };

  const doRelocate = async () => {
    const target = selected ? {
      candidateId: selected.assetId,
      expectedCandidatePath: selected.path,
      expectedCandidateItemId: selected.itemId,
    } : { newPath: newPath.trim() };
    if ("newPath" in target && !target.newPath) return;
    setBusy(true);
    setError("");
    try {
      await relocateMissingAsset(asset.id, {
        expectedItemId: asset.item_id,
        expectedPath: asset.path,
        ...target,
      });
      setOpen(false);
      setCandidates(null);
      setSelectedId(null);
      setNewPath("");
      setConfirmRemove(false);
      props.onToast("ok", td("missing.relinkedToast"));
      props.onChanged();
    } catch (e) {
      setError(describeError(e));
      setConfirmRemove(false);
    } finally {
      setBusy(false);
    }
  };

  const doRemove = async () => {
    setBusy(true);
    setError("");
    try {
      await removeMissingAsset(asset.id, { expectedItemId: asset.item_id, expectedPath: asset.path });
      setOpen(false);
      setCandidates(null);
      setSelectedId(null);
      setConfirmRemove(false);
      props.onToast("ok", td("missing.removedToast"));
      props.onChanged();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(false);
    }
  };

  const selected = candidates?.find((candidate) => candidate.assetId === selectedId) ?? null;
  const targetPath = selected?.path ?? newPath.trim();

  return (
    <div className="missing-asset-actions">
      <div className="row wrap" style={{ gap: "5px" }}>
        <button className="btn tiny" disabled={busy || loading || picking || !hasHash} onClick={() => void findCandidates()}>
          {loading ? td("missing.finding") : td("missing.relink")}
        </button>
        <button className="btn tiny danger" disabled={busy || picking} onClick={askToRemove}>
          {td("missing.removeRecord")}
        </button>
        {!hasHash && <span className="hint">{td("missing.noHashHint")}</span>}
      </div>

      {open && (
        <div className="missing-asset-recovery">
          {error && <div className="err" role="alert">{error}</div>}
          {loading && <div className="hint" role="status">{td("missing.searchingSame")}</div>}
          {!loading && candidates && candidates.length === 0 && (
            <div className="hint" role="status">{reason || td("missing.noCandidates")}</div>
          )}
          {!loading && candidates && candidates.length > 0 && (
            <>
              <div className="hint">{td("missing.pickCandidate")}</div>
              {candidates.map((candidate) => (
                <label className="missing-asset-candidate" key={candidate.assetId}>
                  <input type="radio" name={"missing-asset-" + asset.id} checked={selectedId === candidate.assetId}
                    disabled={busy || picking} onChange={() => { setSelectedId(candidate.assetId); setNewPath(""); }} />
                  <span><b>{candidate.title}</b> <span className="hint">{td("missing.itemRef", { id: candidate.itemId })}</span><br />
                    <span className="mono missing-asset-path">{candidate.path}</span></span>
                </label>
              ))}
            </>
          )}
          {!confirmRemove && !loading && hasHash && <>
            <label htmlFor={"missing-new-path-" + asset.id}>{td("missing.newLocation")}</label>
            <div className="row wrap">
              <input id={"missing-new-path-" + asset.id} value={newPath} placeholder={td("missing.newPathPlaceholder")}
                style={{ flex: 1, minWidth: "160px" }} disabled={busy || picking}
                onChange={(e) => { setNewPath(e.target.value); setSelectedId(null); setError(""); }} />
              {chooseFile && <button className="btn tiny" disabled={busy || picking} onClick={() => void chooseNewLocation()}>{td("missing.chooseFile")}</button>}
            </div>
            {targetPath && <div className="missing-asset-confirm">
              {selected && (selected.itemId === asset.item_id
                ? <div>{td("missing.mergeSameItem")}</div>
                : <div>{td("missing.moveFromOther", { title: selected.title })}</div>)}
              <div className="hint">{td("missing.newLocationLabel")}<span className="mono missing-asset-path">{targetPath}</span></div>
              <button className="btn tiny primary" disabled={busy || picking} onClick={() => void doRelocate()}>
                {busy ? td("missing.verifying") : td("missing.confirmRelink")}
              </button>
            </div>}
          </>}
          {confirmRemove && <div className="missing-asset-confirm">
            <div>{td("missing.confirmRemoveText")}</div>
            <div className="hint">{td("missing.pendingRemovePath")}<span className="mono missing-asset-path">{asset.path}</span></div>
            <div className="row wrap">
              <button className="btn tiny danger" disabled={busy} onClick={() => void doRemove()}>{busy ? td("missing.removing") : td("missing.confirmRemoveBtn")}</button>
              <button className="btn tiny" disabled={busy} onClick={closeAction}>{td("missing.cancel")}</button>
            </div>
          </div>}
          {!confirmRemove && <div className="row wrap" style={{ marginTop: "5px" }}>
            {(error || candidates?.length === 0) && <button className="btn tiny" disabled={busy || loading || picking} onClick={() => void findCandidates()}>{td("missing.retry")}</button>}
            <button className="btn tiny" disabled={busy || picking} onClick={closeAction}>{td("missing.close")}</button>
          </div>}
        </div>
      )}
    </div>
  );
}
