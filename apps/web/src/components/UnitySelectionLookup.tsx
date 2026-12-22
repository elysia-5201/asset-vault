import { useEffect, useRef, useState } from "react";
import type { UnitySelectionSource, UnitySelectionSourcesResult } from "@core/contracts";
import { describeError, getUnitySelectionSources } from "../api";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { Badge, Spinner } from "./ui";

const EVIDENCE_LABEL: Record<UnitySelectionSource["evidence"], string> = {
  package_index: "包索引命中",
  project_reference: "工程引用命中",
  imported_package: "导入记录命中",
  archive_file: "压缩包文件命中",
  loose_file: "本地文件命中",
};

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
      setResult(next);
    }).catch((e) => {
      if (!controller.signal.aborted) setError(describeError(e));
    }).finally(() => { if (!controller.signal.aborted) setBusy(false); });
    return () => controller.abort();
  }, [attempt]);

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
        {result?.state === "selected" && (() => {
          const allSelections = result.selections && result.selections.length > 0
            ? result.selections
            : [{ ...result.selection, matches: result.matches, limited: result.limited }];
          const multi = allSelections.length > 1;
          const unmatched = allSelections.filter((entry) => entry.matches.length === 0);
          return <>
            <div className="unity-lookup-target">
              {multi ? (
                <>
                  <div><strong>已选中 {allSelections.length} 个 Unity 资产文件</strong></div>
                  <div className="hint">
                    {result.selection.projectName} · 命中 {result.matches.length} 条素材来源
                    {unmatched.length > 0 && <> · {unmatched.length} 个未命中</>}
                    {(result.skippedCount ?? 0) > 0 && <> · 忽略 {result.skippedCount} 个非资产项</>}
                  </div>
                </>
              ) : (
                <>
                  <div><strong>{result.selection.assetPath}</strong></div>
                  <div className="hint mono">{result.selection.projectName} · GUID {result.selection.guid}</div>
                </>
              )}
            </div>
            {result.limited && <div className="hint">查找范围有限，目前仅显示已核对的结果。</div>}
            {result.matches.length === 0 && (
              <div className="hint">包索引和当前工程记录中未找到匹配。可从素材卡片的「工程使用记录」扫描该工程后再查。</div>
            )}
            {!multi && result.matches.length === 1 && <div className="hint">已命中 1 条素材记录，可直接查看详情或打开素材卡片。</div>}
            {!multi && result.matches.length > 1 && <div className="hint">共 {result.matches.length} 个包匹配同一个 Unity GUID，请选择来源。</div>}
            {result.matches.map((source) => (
              <div className="unity-source-card" key={source.assetId + ":" + (source.packageEntry ?? "")}>
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                    <strong>{source.title}</strong>
                    <Badge tone="ok">{EVIDENCE_LABEL[source.evidence] ?? source.evidence}</Badge>
                    {source.status === "missing" && <Badge tone="warn">本地文件缺失</Badge>}
                  </div>
                  <div className="hint mono" style={{ marginTop: "4px", wordBreak: "break-all" }}>{source.packagePath}</div>
                  {source.packageEntry && <div className="hint mono" style={{ wordBreak: "break-all" }}>包内条目：{source.packageEntry}</div>}
                  {source.matchedSelectionPaths && source.matchedSelectionPaths.length > 0 ? (
                    <div className="hint mono" style={{ marginTop: "4px", wordBreak: "break-all" }}>
                      对应选中文件（{source.matchedSelectionPaths.length}）：
                      {source.matchedSelectionPaths.slice(0, 4).join(" ｜ ")}
                      {source.matchedSelectionPaths.length > 4 && ` 等 ${source.matchedSelectionPaths.length} 个`}
                    </div>
                  ) : source.packageAssetPath ? (
                    <div className="hint mono" style={{ wordBreak: "break-all" }}>包内路径：{source.packageAssetPath}</div>
                  ) : null}
                </div>
                <div className="row" style={{ gap: "6px", flex: "none" }}>
                  {source.boothUrl && <a className="btn tiny" href={source.boothUrl} target="_blank" rel="noreferrer">BOOTH</a>}
                  <button className="btn tiny primary" onClick={() => onChoose(source)}>打开卡片</button>
                </div>
              </div>
            ))}
            {multi && unmatched.length > 0 && (
              <details className="detail-disclosure" style={{ marginTop: "6px" }}>
                <summary>
                  <span>未命中素材库的选中项</span>
                  <span className="detail-disclosure-meta">{unmatched.length}</span>
                </summary>
                <div className="detail-disclosure-body">
                  {unmatched.map((u) => (
                    <div key={u.guid} className="hint mono" style={{ wordBreak: "break-all", padding: "2px 0" }}>
                      {u.assetPath}
                    </div>
                  ))}
                </div>
              </details>
            )}
          </>;
        })()}
        {!busy && <div><button className="btn tiny" onClick={() => setAttempt((n) => n + 1)}>读取最新选中项</button></div>}
      </div>
    </div>
  </div>;
}
