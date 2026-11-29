import { useEffect, useRef, useState } from "react";
import type { UnitySelectionSource, UnitySelectionSourcesResult } from "@core/contracts";
import { describeError, getUnitySelectionSources } from "../api";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { Spinner } from "./ui";

export function UnitySelectionLookup({ onClose, onChoose }: {
  onClose: () => void;
  onChoose: (source: UnitySelectionSource) => void;
}) {
  const [result, setResult] = useState<UnitySelectionSourcesResult | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(true);
  const [attempt, setAttempt] = useState(0);
  const closeButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    closeButton.current?.focus();
    pushEscLayer("unity-selection");
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !isTopEscLayer("unity-selection")) return;
      onClose();
      event.stopImmediatePropagation();
    };
    document.addEventListener("keydown", onKey);
    return () => { dropEscLayer("unity-selection"); document.removeEventListener("keydown", onKey); };
  }, [onClose]);
  useEffect(() => {
    const controller = new AbortController();
    setBusy(true);
    setError("");
    setResult(null);
    void getUnitySelectionSources(controller.signal).then((next) => {
      if (controller.signal.aborted) return;
      if (next.state === "selected" && !next.limited && next.matches.length === 1) {
        onChoose(next.matches[0]);
      } else {
        setResult(next);
      }
    }).catch((e) => {
      if (!controller.signal.aborted) setError(describeError(e));
    }).finally(() => { if (!controller.signal.aborted) setBusy(false); });
    return () => controller.abort();
  }, [attempt, onChoose]);

  return <div className="backdrop unity-lookup-backdrop" onClick={onClose}>
    <div className="drawer unity-lookup-dialog" role="dialog" aria-modal="true" aria-label="查 Unity 选中项" onClick={(e) => e.stopPropagation()}>
      <div className="drawer-head">
        <h3>查 Unity 选中项</h3>
        <button className="btn" data-dialog-close ref={closeButton} onClick={onClose}>关闭</button>
      </div>
      <div className="unity-lookup-content">
        {busy && <div className="hint" role="status"><Spinner /> 正在读取 Unity 当前选中项…</div>}
        {error && <div className="err" role="alert">{error}</div>}
        {result?.state === "empty" && <div className="hint">Unity 当前没有选中项。请在 Project 窗口选中 Assets 下的文件。</div>}
        {result?.state === "unsupported" && <div className="hint">请选择 Unity Project 窗口里 Assets 下的素材文件，例如材质、Prefab 或贴图。</div>}
        {result?.state === "selected" && <>
          <div><strong>{result.selection.assetPath}</strong><div className="hint">{result.selection.projectName}</div></div>
          {result.limited && <div className="hint">查找范围有限，目前仅显示已核对的结果。</div>}
          {result.matches.length === 0 && (
            <div className="hint">包索引和当前工程记录中未找到匹配。可从素材卡片的「工程使用记录」扫描该工程后再查。</div>
          )}
          {result.matches.length > 1 && <div className="hint">{result.matches.length} 个包匹配同一个 Unity GUID，请选择来源。</div>}
          {result.matches.map((source) => (
            <div className="unity-source-card" key={source.assetId + ":" + (source.packageEntry ?? "")}>
              <div>
                <strong>{source.title}</strong>
                <div className="hint mono">{source.packagePath}</div>
                {source.packageEntry && <div className="hint mono">{source.packageEntry}</div>}
                {source.status === "missing" && <div className="hint">本地文件缺失</div>}
              </div>
              <div className="row">
                {source.boothUrl && <a className="btn tiny" href={source.boothUrl} target="_blank" rel="noreferrer">BOOTH</a>}
                <button className="btn tiny" onClick={() => onChoose(source)}>打开卡片</button>
              </div>
            </div>
          ))}
        </>}
        {!busy && <div><button className="btn tiny" onClick={() => setAttempt((n) => n + 1)}>读取最新选中项</button></div>}
      </div>
    </div>
  </div>;
}
