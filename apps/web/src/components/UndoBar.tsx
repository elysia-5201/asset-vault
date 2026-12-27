import { useCallback, useEffect, useState } from "react";
import { describeError, listUndoOperations, undoOperation, type UndoOperation } from "../api";
import { useToolsT } from "../i18n/modules/tools";

export function UndoBar(props: { onToast?: (kind: "ok" | "bad" | "info", text: string) => void; onUndone?: () => void; showEmpty?: boolean; refreshKey?: number }) {
  const tt = useToolsT();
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
      props.onToast?.("ok", tt("undo.done", { label: row.label, count: result.restored }));
      props.onUndone?.();
      await reload();
    } catch (e) { props.onToast?.("bad", tt("undo.failed", { err: describeError(e) })); }
    finally { setBusy(0); }
  };
  if (!rows.length && !error && !props.showEmpty) return null;
  if (props.showEmpty) return <div className="undo-history-list">
    <div className="row wrap">
      <span className="hint">{tt("undo.hint")}</span>
      <span className="spacer" />
      <button type="button" className="btn tiny" disabled={busy > 0} onClick={() => void reload()}>{tt("common.refresh")}</button>
    </div>
    {error && <div className="notice bad" role="alert">{tt("undo.loadError", { err: error })}</div>}
    {!rows.length && !error && <p className="hint">{tt("undo.empty")}</p>}
    {rows.map((row) => <div className="library-health-entry row wrap" key={row.id}>
      <strong>{row.label}</strong>
      <span className="hint">{new Date(row.created_at).toLocaleString()}</span>
      <span className="spacer" />
      {confirmId === row.id ? (
        <>
          <span className="hint">{tt("undo.confirmPrompt")}</span>
          <button className="btn tiny danger" type="button" aria-label={tt("undo.confirmAria", { label: row.label })} disabled={busy > 0} onClick={() => void run(row)}>
            {tt("undo.confirm")}
          </button>
          <button className="btn tiny ghost" type="button" disabled={busy > 0} onClick={() => setConfirmId(null)}>{tt("common.cancel")}</button>
        </>
      ) : (
        <button className="btn tiny" type="button" aria-label={tt("undo.undoAria", { label: row.label })} disabled={busy > 0} onClick={() => void run(row)}>
          {busy === row.id ? tt("undo.undoing") : tt("undo.undo")}
        </button>
      )}
    </div>)}
  </div>;
  return <div className="row wrap" style={{ gap: 5, marginTop: 6 }} aria-label={tt("undo.barAria")}>
    <span className="hint">{tt("undo.recent")}</span>
    {!rows.length && !error && <span className="hint">{tt("undo.emptyShort")}</span>}
    {rows.slice(0, 3).map((r) => (
      confirmId === r.id ? (
        <span className="row" style={{ gap: 4 }} key={r.id}>
          <button className="btn tiny danger" type="button" disabled={busy > 0} onClick={() => void run(r)}>
            {tt("undo.confirmLabel", { label: r.label })}
          </button>
          <button className="btn tiny ghost" type="button" disabled={busy > 0} onClick={() => setConfirmId(null)}>{tt("common.cancel")}</button>
        </span>
      ) : (
        <button className="btn tiny" type="button" key={r.id} disabled={busy > 0} onClick={() => void run(r)} title={r.created_at}>
          {busy === r.id ? tt("undo.undoing") : tt("undo.undoLabel", { label: r.label })}
        </button>
      )
    ))}
    {error && <span className="hint">{tt("undo.loadError", { err: error })}</span>}
    <span className="hint">{tt("undo.keptCardsHint")}</span>
  </div>;
}
