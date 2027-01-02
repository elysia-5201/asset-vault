import { useCallback, useEffect, useRef, useState } from "react";
import {
  ApiError,
  describeError,
  listUndoOperations,
  redoOperation,
  undoOperation,
  type UndoOperation,
} from "../api";
import { useToolsT } from "../i18n/modules/tools";

type PendingConfirm = { id: number; action: "undo" | "redo" };
type StaleOffer = { id: number; action: "undo" | "redo"; label: string; conflictCount: number };

export function UndoBar(props: {
  onToast?: (kind: "ok" | "bad" | "info", text: string) => void;
  onUndone?: () => void;
  showEmpty?: boolean;
  refreshKey?: number;
}) {
  const tt = useToolsT();
  const [rows, setRows] = useState<UndoOperation[]>([]);
  const [busy, setBusy] = useState(0);
  const [confirm, setConfirm] = useState<PendingConfirm | null>(null);
  const [staleOffer, setStaleOffer] = useState<StaleOffer | null>(null);
  const [error, setError] = useState("");

  const includeUndone = Boolean(props.showEmpty);
  const mountedRef = useRef(true);
  const reqIdRef = useRef(0);
  const busyRef = useRef(false);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const reload = useCallback(() => {
    const reqId = ++reqIdRef.current;
    return listUndoOperations({ includeUndone })
      .then((r) => {
        if (!mountedRef.current || reqId !== reqIdRef.current) return;
        setRows(r.operations);
        setError("");
        const matchesPending = (id: number, action: "undo" | "redo") =>
          r.operations.some((op) => op.id === id && (action === "redo" ? op.status === "undone" : op.status === "available"));
        setConfirm((prev) => (prev && matchesPending(prev.id, prev.action) ? prev : null));
        setStaleOffer((prev) => (prev && matchesPending(prev.id, prev.action) ? prev : null));
      })
      .catch((e) => {
        if (!mountedRef.current || reqId !== reqIdRef.current) return;
        setError(describeError(e));
      });
  }, [includeUndone]);
  useEffect(() => {
    void reload();
  }, [reload, props.refreshKey]);

  const execute = async (
    row: UndoOperation,
    action: "undo" | "redo",
    mode: "strict" | "skip_conflicts" = "strict",
  ) => {
    if (busy || busyRef.current) return;
    if (mode === "strict" && (confirm?.id !== row.id || confirm?.action !== action)) {
      setStaleOffer(null);
      setConfirm({ id: row.id, action });
      return;
    }
    busyRef.current = true;
    setConfirm(null);
    setStaleOffer(null);
    setBusy(row.id);
    try {
      if (action === "redo") {
        const result = await redoOperation(row.id, mode);
        const skipped = result.skipped ?? 0;
        props.onToast?.(
          "ok",
          skipped > 0
            ? tt("undo.redoDonePartial", { label: row.label, count: result.restored, skipped })
            : tt("undo.redoDone", { label: row.label, count: result.restored }),
        );
      } else {
        const result = await undoOperation(row.id, mode);
        const skipped = result.skipped ?? 0;
        props.onToast?.(
          "ok",
          skipped > 0
            ? tt("undo.donePartial", { label: row.label, count: result.restored, skipped })
            : tt("undo.done", { label: row.label, count: result.restored }),
        );
      }
      props.onUndone?.();
      await reload();
    } catch (e) {
      const staleCode = action === "redo" ? "REDO_STALE" : "UNDO_STALE";
      const hasApplicable = typeof (e instanceof ApiError ? e.details?.applicable : undefined) !== "number"
        || ((e as ApiError).details!.applicable! > 0);
      if (
        mode === "strict" &&
        e instanceof ApiError &&
        e.status === 409 &&
        e.details?.code === staleCode &&
        row.kind !== "ownership_split" &&
        hasApplicable
      ) {
        const conflictCount = Array.isArray(e.details?.conflicts)
          ? e.details.conflicts.length
          : typeof e.details?.skipped === "number"
            ? e.details.skipped
            : 1;
        if (mountedRef.current) {
          setStaleOffer({ id: row.id, action, label: row.label, conflictCount });
        }
      } else {
        props.onToast?.(
          "bad",
          tt(action === "redo" ? "undo.redoFailed" : "undo.failed", { err: describeError(e) }),
        );
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(0);
    }
  };

  if (!rows.length && !error && !props.showEmpty) return null;
  if (props.showEmpty) {
    return (
      <div className="undo-history-list">
        <div className="row wrap">
          <span className="hint">{tt("undo.hint")}</span>
          <span className="spacer" />
          <button type="button" className="btn tiny" disabled={busy > 0} onClick={() => void reload()}>
            {tt("common.refresh")}
          </button>
        </div>
        {error && (
          <div className="notice bad" role="alert">
            {tt("undo.loadError", { err: error })}
          </div>
        )}
        {!rows.length && !error && <p className="hint">{tt("undo.empty")}</p>}
        {rows.map((row) => {
          const isUndone = row.status === "undone";
          const action: "undo" | "redo" = isUndone ? "redo" : "undo";
          const isConfirming = confirm?.id === row.id && confirm?.action === action;
          const isStale = staleOffer?.id === row.id && staleOffer?.action === action;
          return (
            <div className="library-health-entry row wrap" key={row.id}>
              <strong>{row.label}</strong>
              {isUndone && <span className="badge muted">{tt("undo.undoneBadge")}</span>}
              <span className="hint">{new Date(row.created_at).toLocaleString()}</span>
              <span className="spacer" />
              {isStale ? (
                <>
                  <span className="hint" style={{ color: "var(--warn)" }}>
                    {tt("undo.staleHint", { count: staleOffer.conflictCount })}
                  </span>
                  <button
                    className="btn tiny danger"
                    type="button"
                    disabled={busy > 0}
                    onClick={() => void execute(row, action, "skip_conflicts")}
                  >
                    {tt(action === "redo" ? "undo.skipConflictsRedoBtn" : "undo.skipConflictsBtn")}
                  </button>
                  <button
                    className="btn tiny ghost"
                    type="button"
                    disabled={busy > 0}
                    onClick={() => setStaleOffer(null)}
                  >
                    {tt("common.cancel")}
                  </button>
                </>
              ) : isConfirming ? (
                <>
                  <span className="hint">
                    {tt(action === "redo" ? "undo.redoConfirmPrompt" : "undo.confirmPrompt")}
                  </span>
                  <button
                    className="btn tiny danger"
                    type="button"
                    aria-label={tt(action === "redo" ? "undo.redoConfirmAria" : "undo.confirmAria", { label: row.label })}
                    disabled={busy > 0}
                    onClick={() => void execute(row, action, "strict")}
                  >
                    {tt(action === "redo" ? "undo.redo" : "undo.confirm")}
                  </button>
                  <button
                    className="btn tiny ghost"
                    type="button"
                    disabled={busy > 0}
                    onClick={() => setConfirm(null)}
                  >
                    {tt("common.cancel")}
                  </button>
                </>
              ) : (
                <button
                  className={isUndone ? "btn tiny ghost" : "btn tiny"}
                  type="button"
                  aria-label={tt(action === "redo" ? "undo.redoAria" : "undo.undoAria", { label: row.label })}
                  disabled={busy > 0}
                  onClick={() => void execute(row, action, "strict")}
                >
                  {busy === row.id
                    ? tt(action === "redo" ? "undo.redoing" : "undo.undoing")
                    : tt(action === "redo" ? "undo.redo" : "undo.undo")}
                </button>
              )}
            </div>
          );
        })}
      </div>
    );
  }
  return (
    <div className="row wrap" style={{ gap: 5, marginTop: 6 }} aria-label={tt("undo.barAria")}>
      <span className="hint">{tt("undo.recent")}</span>
      {!rows.length && !error && <span className="hint">{tt("undo.emptyShort")}</span>}
      {rows.slice(0, 3).map((r) =>
        staleOffer?.id === r.id ? (
          <span className="row wrap" style={{ gap: 4, alignItems: "center" }} key={r.id}>
            <span className="hint" style={{ color: "var(--warn)" }}>
              {r.label} · {tt("undo.staleHint", { count: staleOffer.conflictCount })}
            </span>
            <button
              className="btn tiny danger"
              type="button"
              disabled={busy > 0}
              onClick={() => void execute(r, "undo", "skip_conflicts")}
            >
              {tt("undo.skipConflictsBtn")}
            </button>
            <button
              className="btn tiny ghost"
              type="button"
              disabled={busy > 0}
              onClick={() => setStaleOffer(null)}
            >
              {tt("common.cancel")}
            </button>
          </span>
        ) : confirm?.id === r.id ? (
          <span className="row" style={{ gap: 4 }} key={r.id}>
            <button
              className="btn tiny danger"
              type="button"
              disabled={busy > 0}
              onClick={() => void execute(r, "undo", "strict")}
            >
              {tt("undo.confirmLabel", { label: r.label })}
            </button>
            <button
              className="btn tiny ghost"
              type="button"
              disabled={busy > 0}
              onClick={() => setConfirm(null)}
            >
              {tt("common.cancel")}
            </button>
          </span>
        ) : (
          <button
            className="btn tiny"
            type="button"
            key={r.id}
            disabled={busy > 0}
            onClick={() => void execute(r, "undo", "strict")}
            title={r.created_at}
          >
            {busy === r.id ? tt("undo.undoing") : tt("undo.undoLabel", { label: r.label })}
          </button>
        ),
      )}
      {error && <span className="hint">{tt("undo.loadError", { err: error })}</span>}
      <span className="hint">{tt("undo.keptCardsHint")}</span>
    </div>
  );
}
