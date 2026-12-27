import { useEffect, useState } from "react";
import { describeError, listBoothUpdates, type BoothUpdateRow } from "../api";
import { useToolsT } from "../i18n/modules/tools";
import { formatDate } from "../util";
import { Spinner } from "./ui";

const KIND_KEY: Record<string, "booth.kind.new_file" | "booth.kind.file_changed" | "booth.kind.price_changed"> = {
  new_file: "booth.kind.new_file",
  file_changed: "booth.kind.file_changed",
  price_changed: "booth.kind.price_changed",
};

export function BoothUpdateCenter(props: { onClose: () => void; onOpenItem: (id: number) => void }) {
  const tt = useToolsT();
  const [rows, setRows] = useState<BoothUpdateRow[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const refresh = () => {
    setLoading(true); setError("");
    void listBoothUpdates(100).then((result) => setRows(result.updates))
      .catch((cause) => setError(describeError(cause)))
      .finally(() => setLoading(false));
  };
  useEffect(refresh, []);

  return (
    <div className="backdrop" onClick={props.onClose}>
      <div className="drawer" role="dialog" aria-modal="true" aria-label={tt("booth.title")} onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>{tt("booth.title")}</h3>
          {loading && <Spinner />}
          <span className="spacer" />
          <button className="btn tiny" onClick={refresh} disabled={loading}>{tt("common.refresh")}</button>
          <button className="btn" data-dialog-close onClick={props.onClose}>{tt("common.close")}</button>
        </div>
        <div className="settings-body">
          <div className="hint">{tt("booth.hint")}</div>
          {error && <div className="notice bad">{tt("booth.loadError", { err: error })}</div>}
          {!loading && !error && rows.length === 0 && <div className="hint">{tt("booth.empty")}</div>}
          {rows.map((row) => (
            <div className="section" key={row.id}>
              <div className="row" style={{ gap: "8px", alignItems: "center" }}>
                <strong>{KIND_KEY[row.kind] ? tt(KIND_KEY[row.kind]) : row.kind}</strong>
                <span className="spacer" />
                <span className="hint">{formatDate(row.detectedAt)}</span>
              </div>
              <div>{row.title}</div>
              {row.detailJson && <details>
                <summary className="hint">{tt("booth.viewDetails")}</summary>
                <pre className="hint" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{row.detailJson}</pre>
              </details>}
              <button className="btn tiny" onClick={() => { props.onClose(); props.onOpenItem(row.itemId); }}>{tt("booth.openItem")}</button>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
