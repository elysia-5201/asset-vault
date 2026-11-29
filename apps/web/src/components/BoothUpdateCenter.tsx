import { useEffect, useState } from "react";
import { describeError, listBoothUpdates, type BoothUpdateRow } from "../api";
import { formatDate } from "../util";
import { Spinner } from "./ui";

const kindLabel: Record<string, string> = {
  new_file: "有新文件",
  file_changed: "商品文件已更新",
  price_changed: "价格已变更",
};

export function BoothUpdateCenter(props: { onClose: () => void; onOpenItem: (id: number) => void }) {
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
      <div className="drawer" role="dialog" aria-modal="true" aria-label="BOOTH 更新中心" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>BOOTH 更新中心</h3>
          {loading && <Spinner />}
          <span className="spacer" />
          <button className="btn tiny" onClick={refresh} disabled={loading}>刷新</button>
          <button className="btn" data-dialog-close onClick={props.onClose}>关闭</button>
        </div>
        <div className="settings-body">
          <div className="hint">AssetVault 在 BOOTH 商品更新检查中发现的变更。刷新只读取本地更新记录。</div>
          {error && <div className="notice bad">无法读取更新：{error}</div>}
          {!loading && !error && rows.length === 0 && <div className="hint">暂无 BOOTH 商品更新记录。可在商品详情中检查更新。</div>}
          {rows.map((row) => (
            <div className="section" key={row.id}>
              <div className="row" style={{ gap: "8px", alignItems: "center" }}>
                <strong>{kindLabel[row.kind] ?? row.kind}</strong>
                <span className="spacer" />
                <span className="hint">{formatDate(row.detectedAt)}</span>
              </div>
              <div>{row.title}</div>
              {row.detailJson && <details>
                <summary className="hint">查看变更详情</summary>
                <pre className="hint" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{row.detailJson}</pre>
              </details>}
              <button className="btn tiny" onClick={() => { props.onClose(); props.onOpenItem(row.itemId); }}>打开商品</button>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
