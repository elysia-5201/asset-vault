import { useEffect, useState } from "react";
import { describeError, getSearchIndex, maintainSearchIndex, type SearchIndexState } from "../api";
import { Badge, Section, Spinner } from "./ui";
import { useImportScanT } from "../i18n/modules/import_scan";

export function SearchIndexPanel(props: { onRefresh: () => void }) {
  const ti = useImportScanT();
  const [index, setIndex] = useState<SearchIndexState | null>(null);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    const load = () => getSearchIndex()
      .then((data) => { if (active) setIndex(data); })
      .catch((error) => { if (active) setMessage(describeError(error)); });
    void load();
    const timer = setInterval(() => { if (document.visibilityState === "visible") void load(); }, 4000);
    return () => { active = false; clearInterval(timer); };
  }, []);

  const act = async (action: Parameters<typeof maintainSearchIndex>[0]) => {
    setBusy(true);
    setMessage("");
    try {
      const result = await maintainSearchIndex(action);
      if ("jobId" in result) setMessage(ti("searchIdx.jobQueued", { jobId: result.jobId }));
      else setIndex(result);
    } catch (error) {
      setMessage(describeError(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="hub-raw-scroll">
      <Section
        title={ti("searchIdx.title")}
        right={index ? <Badge tone={index.paused ? "warn" : index.failed > 0 ? "bad" : index.pending > 0 ? "busy" : "ok"}>{index.paused ? ti("searchIdx.paused") : index.failed > 0 ? ti("searchIdx.hasFailed") : index.pending > 0 ? ti("searchIdx.indexing") : ti("searchIdx.ready")}</Badge> : <Spinner />}
      >
        {!index ? (
          <div className="hint"><Spinner /> {ti("searchIdx.loading")}</div>
        ) : (
          <div style={{ display: "grid", gap: "10px" }}>
            <div className="pipe-stats">
              <div className="pipe-stat ok"><b>{index.indexed}/{index.total}</b><span>{ti("searchIdx.indexed")}</span></div>
              <div className={"pipe-stat" + (index.pending > 0 ? " busy" : "")}><b>{index.pending}</b><span>{ti("searchIdx.pending")}</span></div>
              <div className={"pipe-stat" + (index.failed > 0 ? " bad" : "")}><b>{index.failed}</b><span>{ti("searchIdx.failed")}</span></div>
              <div className={"pipe-stat" + (index.contentPending > 0 ? " warn" : "")}><b>{index.contentPending}</b><span>{ti("searchIdx.contentPending")}</span></div>
            </div>
            {(index.contentFailed > 0 || index.contentLimited > 0 || index.pathLimitedItems > 0) && (
              <div className="notice">
                {index.contentFailed > 0 && <span>{ti("searchIdx.contentFailed", { count: index.contentFailed })}</span>}
                {(index.contentLimited > 0 || index.pathLimitedItems > 0) && <span>{ti("searchIdx.contentLimited")}</span>}
              </div>
            )}
            <div className="row wrap">
              <button type="button" className="btn" disabled={busy} onClick={() => void act(index.paused ? "resume" : "pause")}>{index.paused ? ti("searchIdx.resume") : ti("searchIdx.pause")}</button>
              <button type="button" className="btn" disabled={busy} onClick={() => void act("repair")}>{ti("searchIdx.repair")}</button>
              <button type="button" className="btn" disabled={busy} onClick={() => void act("rebuild")}>{ti("searchIdx.rebuild")}</button>
              <button type="button" className="btn danger" disabled={busy} onClick={() => void act("cancel-rebuild")}>{ti("searchIdx.cancelRebuild")}</button>
              <button type="button" className="btn ghost" disabled={busy} onClick={props.onRefresh}>{ti("searchIdx.refreshList")}</button>
            </div>
            {message && <div className="hint" role="status">{message}</div>}
          </div>
        )}
      </Section>
    </div>
  );
}
