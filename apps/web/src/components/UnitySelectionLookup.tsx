import { safeExternalUrl } from "../shared/safe-url";
import { useEffect, useRef, useState } from "react";
import type { UnitySelectionSource, UnitySelectionSourcesResult } from "@core/contracts";
import { describeError, getUnitySelectionSources } from "../api";
import { useI18n, type TranslationKey } from "../i18n";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { Badge, Spinner } from "./ui";

const EVIDENCE_KEY: Record<UnitySelectionSource["evidence"], TranslationKey> = {
  package_index: "lookup.evPackageIndex",
  project_reference: "lookup.evProjectRef",
  imported_package: "lookup.evImportedPkg",
  archive_file: "lookup.evArchiveFile",
  loose_file: "lookup.evLooseFile",
};

export function UnitySelectionLookup({ onClose, onChoose }: {
  onClose: () => void;
  onChoose: (source: UnitySelectionSource) => void;
}) {
  const { t } = useI18n();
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
    <div className="drawer unity-lookup-dialog" role="dialog" aria-modal="true" aria-label={t("lookup.title")} onClick={(e) => e.stopPropagation()}>
      <div className="drawer-head">
        <h3>{t("lookup.title")}</h3>
        <button className="btn" data-dialog-close ref={closeButton} onClick={onClose}>{t("common.close")}</button>
      </div>
      <div className="unity-lookup-content">
        {busy && <div className="hint" role="status"><Spinner /> {t("lookup.reading")}</div>}
        {error && <div className="err" role="alert">{error}</div>}
        {result?.state === "empty" && <div className="hint">{t("lookup.empty")}</div>}
        {result?.state === "unsupported" && <div className="hint">{t("lookup.unsupported")}</div>}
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
                  <div><strong>{t("lookup.multiSelected", { count: allSelections.length })}</strong></div>
                  <div className="hint">
                    {result.selection.projectName} · {t("lookup.hitsSummary", { count: result.matches.length })}
                    {unmatched.length > 0 && <> · {unmatched.length} unmatched</>}
                  </div>
                </>
              ) : (
                <>
                  <div><strong>{result.selection.assetPath}</strong></div>
                  <div className="hint mono">{result.selection.projectName} · GUID {result.selection.guid}</div>
                </>
              )}
            </div>
            {result.limited && <div className="hint">{t("lookup.limited")}</div>}
            {result.matches.length === 0 && (
              <div className="hint">{t("lookup.noMatch")}</div>
            )}
            {!multi && result.matches.length === 1 && <div className="hint">{t("lookup.singleMatch")}</div>}
            {!multi && result.matches.length > 1 && <div className="hint">{t("lookup.multiMatch", { count: result.matches.length })}</div>}
            {result.matches.map((source) => (
              <div className="unity-source-card" key={source.assetId + ":" + (source.packageEntry ?? "")}>
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                    <strong>{source.title}</strong>
                    <Badge tone="ok">{EVIDENCE_KEY[source.evidence] ? t(EVIDENCE_KEY[source.evidence]) : source.evidence}</Badge>
                    {source.status === "missing" && <Badge tone="warn">{t("lookup.fileMissing")}</Badge>}
                  </div>
                  <div className="hint mono" style={{ marginTop: "4px", wordBreak: "break-all" }}>{source.packagePath}</div>
                  {source.packageEntry && <div className="hint mono" style={{ wordBreak: "break-all" }}>{t("lookup.pkgEntry")}{source.packageEntry}</div>}
                  {source.matchedSelectionPaths && source.matchedSelectionPaths.length > 0 ? (
                    <div className="hint mono" style={{ marginTop: "4px", wordBreak: "break-all" }}>
                      {t("lookup.matchedFiles", { count: source.matchedSelectionPaths.length })}
                      {source.matchedSelectionPaths.slice(0, 4).join(" | ")}
                      {source.matchedSelectionPaths.length > 4 && ` (+${source.matchedSelectionPaths.length - 4})`}
                    </div>
                  ) : source.packageAssetPath ? (
                    <div className="hint mono" style={{ wordBreak: "break-all" }}>{t("lookup.pkgPath")}{source.packageAssetPath}</div>
                  ) : null}
                </div>
                <div className="row" style={{ gap: "6px", flex: "none" }}>
                  {safeExternalUrl(source.boothUrl) && <a className="btn tiny" href={safeExternalUrl(source.boothUrl)!} target="_blank" rel="noreferrer">BOOTH</a>}
                  <button className="btn tiny primary" onClick={() => onChoose(source)}>{t("lookup.openCard")}</button>
                </div>
              </div>
            ))}
            {multi && unmatched.length > 0 && (
              <details className="detail-disclosure" style={{ marginTop: "6px" }}>
                <summary>
                  <span>{t("lookup.unmatchedSummary")}</span>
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
        {!busy && <div><button className="btn tiny" onClick={() => setAttempt((n) => n + 1)}>{t("lookup.reloadBtn")}</button></div>}
      </div>
    </div>
  </div>;
}
