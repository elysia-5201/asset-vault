import { useRef, useState } from "react";
import type { AssetRow } from "@core/contracts";
import {
  describeError, getAssetRelocationCandidates, relocateMissingAsset, removeMissingAsset,
  type AssetRelocationCandidate,
} from "../api";

export function MissingAssetActions(props: {
  asset: AssetRow;
  onChanged: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}) {
  const { asset } = props;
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
      props.onToast("ok", "已重新关联文件");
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
      props.onToast("ok", "缺失文件记录已移除");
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
          {loading ? "正在查找…" : "重新关联"}
        </button>
        <button className="btn tiny danger" disabled={busy || picking} onClick={askToRemove}>
          移除缺失记录
        </button>
        {!hasHash && <span className="hint">此记录没有可用的文件校验值，无法核对新位置。</span>}
      </div>

      {open && (
        <div className="missing-asset-recovery">
          {error && <div className="err" role="alert">{error}</div>}
          {loading && <div className="hint" role="status">正在查找相同文件…</div>}
          {!loading && candidates && candidates.length === 0 && (
            <div className="hint" role="status">{reason || "没有找到可重新定位的文件。可以重试查找，或移除此缺失记录。"}</div>
          )}
          {!loading && candidates && candidates.length > 0 && (
            <>
              <div className="hint">选择一个匹配文件。将把这条缺失记录转到所选路径。</div>
              {candidates.map((candidate) => (
                <label className="missing-asset-candidate" key={candidate.assetId}>
                  <input type="radio" name={"missing-asset-" + asset.id} checked={selectedId === candidate.assetId}
                    disabled={busy || picking} onChange={() => { setSelectedId(candidate.assetId); setNewPath(""); }} />
                  <span><b>{candidate.title}</b> <span className="hint">素材 #{candidate.itemId}</span><br />
                    <span className="mono missing-asset-path">{candidate.path}</span></span>
                </label>
              ))}
            </>
          )}
          {!confirmRemove && !loading && hasHash && <>
            <label htmlFor={"missing-new-path-" + asset.id}>新位置</label>
            <div className="row wrap">
              <input id={"missing-new-path-" + asset.id} value={newPath} placeholder="输入文件的完整路径"
                style={{ flex: 1, minWidth: "160px" }} disabled={busy || picking}
                onChange={(e) => { setNewPath(e.target.value); setSelectedId(null); setError(""); }} />
              {chooseFile && <button className="btn tiny" disabled={busy || picking} onClick={() => void chooseNewLocation()}>选择文件…</button>}
            </div>
            {targetPath && <div className="missing-asset-confirm">
              {selected && (selected.itemId === asset.item_id
                ? <div>两条登记将合并为一条，保留新位置。</div>
                : <div>该文件将从《{selected.title}》转到当前素材。两张卡片和其他文件都会保留。</div>)}
              <div className="hint">新位置：<span className="mono missing-asset-path">{targetPath}</span></div>
              <button className="btn tiny primary" disabled={busy || picking} onClick={() => void doRelocate()}>
                {busy ? "正在核对文件内容…" : "确认重新关联"}
              </button>
            </div>}
          </>}
          {confirmRemove && <div className="missing-asset-confirm">
            <div>确认仅清除这条文件登记？磁盘文件、当前素材卡片和历史记录都会保留。</div>
            <div className="hint">待移除的登记路径：<span className="mono missing-asset-path">{asset.path}</span></div>
            <div className="row wrap">
              <button className="btn tiny danger" disabled={busy} onClick={() => void doRemove()}>{busy ? "正在移除…" : "确认移除缺失记录"}</button>
              <button className="btn tiny" disabled={busy} onClick={closeAction}>取消</button>
            </div>
          </div>}
          {!confirmRemove && <div className="row wrap" style={{ marginTop: "5px" }}>
            {(error || candidates?.length === 0) && <button className="btn tiny" disabled={busy || loading || picking} onClick={() => void findCandidates()}>重试查找</button>}
            <button className="btn tiny" disabled={busy || picking} onClick={closeAction}>关闭</button>
          </div>}
        </div>
      )}
    </div>
  );
}
