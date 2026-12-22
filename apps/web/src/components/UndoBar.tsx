import { useCallback, useEffect, useState } from "react";
import { describeError, listUndoOperations, undoOperation, type UndoOperation } from "../api";

export function UndoBar(props: { onToast?: (kind: "ok" | "bad" | "info", text: string) => void; onUndone?: () => void; showEmpty?: boolean; refreshKey?: number }) {
  const [rows, setRows] = useState<UndoOperation[]>([]);
  const [busy, setBusy] = useState(0);
  const [confirmId, setConfirmId] = useState<number | null>(null);
  const [error, setError] = useState("");
  const reload = useCallback(() => listUndoOperations().then((r) => { setRows(r.operations); setError(""); }).catch((e) => setError(describeError(e))), []);
  useEffect(() => { void reload(); }, [reload, props.refreshKey]);
  const run = async (row: UndoOperation) => {
    if (busy) return;
    if (confirmId !== row.id) {
      setConfirmId(row.id);
      return;
    }
    setConfirmId(null);
    setBusy(row.id);
    try {
      const result = await undoOperation(row.id);
      props.onToast?.("ok", `已撤销“${row.label}”，恢复 ${result.restored} 条记录。`);
      props.onUndone?.();
      await reload();
    } catch (e) { props.onToast?.("bad", "撤销失败：" + describeError(e)); }
    finally { setBusy(0); }
  };
  if (!rows.length && !error && !props.showEmpty) return null;
  if (props.showEmpty) return <div className="undo-history-list">
    <div className="row wrap">
      <span className="hint">仅回退库内记录。扫描应用中新建的卡片保留，发生内容变化的文件会标记为待解析。</span>
      <span className="spacer" />
      <button type="button" className="btn tiny" disabled={busy > 0} onClick={() => void reload()}>刷新</button>
    </div>
    {error && <div className="notice bad" role="alert">无法读取撤销记录：{error}</div>}
    {!rows.length && !error && <p className="hint">暂无可撤销记录。</p>}
    {rows.map((row) => <div className="library-health-entry row wrap" key={row.id}>
      <strong>{row.label}</strong>
      <span className="hint">{new Date(row.created_at).toLocaleString()}</span>
      <span className="spacer" />
      {confirmId === row.id ? (
        <>
          <span className="hint">确认撤销？</span>
          <button className="btn tiny danger" type="button" aria-label={`确认撤销 ${row.label}`} disabled={busy > 0} onClick={() => void run(row)}>
            确认撤销
          </button>
          <button className="btn tiny ghost" type="button" disabled={busy > 0} onClick={() => setConfirmId(null)}>取消</button>
        </>
      ) : (
        <button className="btn tiny" type="button" aria-label={`撤销 ${row.label}`} disabled={busy > 0} onClick={() => void run(row)}>
          {busy === row.id ? "正在撤销…" : "撤销"}
        </button>
      )}
    </div>)}
  </div>;
  return <div className="row wrap" style={{ gap: 5, marginTop: 6 }} aria-label="撤销最近更改">
    <span className="hint">最近更改</span>
    {!rows.length && !error && <span className="hint">暂无可撤销记录</span>}
    {rows.slice(0, 3).map((r) => (
      confirmId === r.id ? (
        <span className="row" style={{ gap: 4 }} key={r.id}>
          <button className="btn tiny danger" type="button" disabled={busy > 0} onClick={() => void run(r)}>
            确认撤销：{r.label}
          </button>
          <button className="btn tiny ghost" type="button" disabled={busy > 0} onClick={() => setConfirmId(null)}>取消</button>
        </span>
      ) : (
        <button className="btn tiny" type="button" key={r.id} disabled={busy > 0} onClick={() => void run(r)} title={r.created_at}>
          {busy === r.id ? "正在撤销…" : `撤销：${r.label}`}
        </button>
      )
    ))}
    {error && <span className="hint">无法读取撤销记录：{error}</span>}
    <span className="hint">扫描应用中新建的卡片会保留。</span>
  </div>;
}
