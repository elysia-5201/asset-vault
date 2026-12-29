import { useEffect, useRef, useState } from "react";
import type { LibraryRootRow } from "@core/contracts";
import { describeError, request } from "../api";
import { useToolsT } from "../i18n/modules/tools";
import { formatBytes } from "../util";

type View = "duplicates" | "unused" | "orphans";

interface Candidate {
  assetId: number;
  itemId: number;
  title: string;
  path: string;
  size: number;
  canTrash: boolean;
  reasons: string[];
  blockers: string[];
  keeperAssetId?: number;
  keeperPath?: string;
}

interface CleanupPreview {
  token: string;
  coverage: { totalAssets: number; examined: number; skipped: number; complete: boolean; candidatesTruncated: boolean };
  candidates: Candidate[];
}

interface OrphanSurvey {
  files: { path: string; size: number }[];
  scanned: number;
  complete: boolean;
}

interface CleanupResult {
  results: { assetId: number; ok: boolean; reason?: string }[];
  undoIds: number[];
}

const VIEW_KEYS = [
  { id: "duplicates" as const, key: "safeCleanup.view.duplicates" as const },
  { id: "unused" as const, key: "safeCleanup.view.unused" as const },
  { id: "orphans" as const, key: "safeCleanup.view.orphans" as const },
];

const BLOCKER_KEYS: Record<string, Parameters<ReturnType<typeof useToolsT>>[0]> = {
  project_guid_reference: "safeCleanup.blocker.project_guid_reference",
  project_import_record: "safeCleanup.blocker.project_import_record",
  active_index_task: "safeCleanup.blocker.active_index_task",
  saved_loadout_reference: "safeCleanup.blocker.saved_loadout_reference",
  indexed_structure_dependency: "safeCleanup.blocker.indexed_structure_dependency",
  confirmed_version_link: "safeCleanup.blocker.confirmed_version_link",
  active_import_plan: "safeCleanup.blocker.active_import_plan",
  file_verification_limit: "safeCleanup.blocker.file_verification_limit",
  usage_coverage_unknown: "safeCleanup.blocker.usage_coverage_unknown",
};

export function SafeCleanupPanel({ roots, onClose, onChanged, onOpenItem }: {
  roots: LibraryRootRow[];
  onClose: () => void;
  onChanged: () => void;
  onOpenItem: (id: number) => void;
}) {
  const tt = useToolsT();
  const [view, setView] = useState<View>("duplicates");
  const [rootId, setRootId] = useState("");
  const [preview, setPreview] = useState<CleanupPreview>();
  const [orphans, setOrphans] = useState<OrphanSurvey>();
  const [selected, setSelected] = useState<number[]>([]);
  const [busy, setBusy] = useState(false);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState("");
  const [result, setResult] = useState<CleanupResult>();
  const pending = useRef<AbortController | null>(null);
  const enabledRoots = roots.filter((root) => root.enabled);
  const soleEnabledRootId = enabledRoots.length === 1 ? String(enabledRoots[0].id) : "";
  useEffect(() => () => pending.current?.abort(), []);
  useEffect(() => {
    if (view === "orphans" && !rootId && soleEnabledRootId) {
      setRootId(soleEnabledRootId);
    }
  }, [view, rootId, soleEnabledRootId]);

  function resetScan() {
    pending.current?.abort();
    setPreview(undefined);
    setOrphans(undefined);
    setSelected([]);
    setBusy(false);
    setError("");
  }

  async function scan() {
    resetScan();
    setResult(undefined);
    const operation = new AbortController();
    pending.current = operation;
    setBusy(true);
    const options = { signal: operation.signal, timeoutMs: 45000 };
    try {
      if (view === "orphans") {
        const report = await request<OrphanSurvey>("POST", "/safe-cleanup/orphans", { rootId: Number(rootId) }, options);
        if (!operation.signal.aborted) setOrphans(report);
      } else {
        const report = await request<CleanupPreview>("POST", "/safe-cleanup/preview", { view }, options);
        if (!operation.signal.aborted) setPreview(report);
      }
    } catch (err) {
      if (!operation.signal.aborted) setError(describeError(err));
    } finally {
      if (!operation.signal.aborted) setBusy(false);
    }
  }

  async function recycle() {
    if (!preview || !selected.length || applying) return;
    if (!window.confirm(tt("safeCleanup.confirmTrash", { count: selected.length }))) return;
    setApplying(true);
    setError("");
    try {
      const response = await request<CleanupResult>("POST", "/safe-cleanup/execute", {
        token: preview.token, assetIds: selected,
      }, { timeoutMs: 120000 });
      setResult(response);
      setPreview(undefined);
      setSelected([]);
      if (response.results.some((row) => row.ok)) onChanged();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setApplying(false);
    }
  }

  return <div className="backdrop" onClick={() => { if (!applying) onClose(); }}>
    <div className="drawer project-inventory-dialog" role="dialog" aria-labelledby="safe-cleanup-title" onClick={(event) => event.stopPropagation()}>
      <div className="drawer-head">
        <h3 id="safe-cleanup-title">{tt("safeCleanup.title")}</h3>
        <button type="button" className="btn" data-dialog-close disabled={applying} onClick={onClose}>{tt("common.close")}</button>
      </div>
      <div className="library-health-body">
        <div className="row wrap library-health-toolbar">
          {VIEW_KEYS.map(({ id, key }) => <button className="btn" type="button" key={id} aria-pressed={view === id}
            disabled={applying} onClick={() => { if (view !== id) { resetScan(); setResult(undefined); setView(id); } }}>{tt(key)}</button>)}
        </div>
        <div className="row wrap library-health-toolbar">
          {view === "orphans" && <select aria-label={tt("safeCleanup.rootAria")} value={rootId} onChange={(event) => {
            resetScan();
            setRootId(event.target.value);
          }}>
            <option value="">{tt("safeCleanup.selectRoot")}</option>
            {roots.filter((root) => root.enabled).map((root) => <option key={root.id} value={root.id}>{root.path}</option>)}
          </select>}
          <button type="button" className="btn primary" disabled={busy || applying || (view === "orphans" && !rootId)}
            onClick={() => void scan()}>{busy ? tt("safeCleanup.scanning") : tt("safeCleanup.scan")}</button>
          {preview && selected.length > 0 && <button type="button" className="btn danger" disabled={applying}
            onClick={() => void recycle()}>{applying ? tt("safeCleanup.applying") : tt("safeCleanup.trashSelected", { count: selected.length })}</button>}
        </div>
        <p className="hint">{view === "duplicates" ? tt("safeCleanup.hint.duplicates")
          : view === "unused" ? tt("safeCleanup.hint.unused")
            : tt("safeCleanup.hint.orphans")}</p>
        {error && <p className="err" role="alert">{error}</p>}
        {result && <div className="notice" role="status">
          {tt("safeCleanup.resultTrashed", { count: result.results.filter((row) => row.ok).length })}
          {result.undoIds.length > 0 && tt("safeCleanup.resultUndoHint")}
          {result.results.filter((row) => !row.ok).map((row) => <div key={row.assetId}>{tt("safeCleanup.resultFailedRow", { id: row.assetId, reason: row.reason ?? tt("safeCleanup.checkFailed") })}</div>)}
        </div>}
        {preview && <>
          <p className="hint" role="status">{tt("safeCleanup.previewSummary", { examined: preview.coverage.examined, total: preview.coverage.totalAssets, count: preview.candidates.length })}
            {(!preview.coverage.complete || preview.coverage.candidatesTruncated) && tt("safeCleanup.limitedCoverage")}</p>
          {preview.candidates.length === 0 && <p className="hint">{tt("safeCleanup.noCandidates")}</p>}
          <ul className="library-health-results">
            {preview.candidates.map((row) => <li key={row.assetId} className="library-health-entry">
              <div className="row wrap">
                {row.canTrash && <input type="checkbox" aria-label={tt("safeCleanup.selectAria", { path: row.path })} checked={selected.includes(row.assetId)}
                  disabled={applying || (selected.length >= 100 && !selected.includes(row.assetId))}
                  onChange={(event) => setSelected((ids) => event.target.checked ? [...ids, row.assetId] : ids.filter((id) => id !== row.assetId))} />}
                <button type="button" className="btn tiny" disabled={applying} onClick={() => onOpenItem(row.itemId)}>{row.title || tt("safeCleanup.itemFallback", { id: row.itemId })}</button>
                <span className="hint">{formatBytes(row.size)}</span>
              </div>
              <div className="library-health-path">{row.path}</div>
              {row.keeperPath && <p className="hint library-health-path">{tt("safeCleanup.keep", { path: row.keeperPath })}</p>}
              {row.blockers.length > 0 && <p className="hint">{row.blockers.map((blocker) => BLOCKER_KEYS[blocker] ? tt(BLOCKER_KEYS[blocker]) : blocker).join(" · ")}</p>}
            </li>)}
          </ul>
        </>}
        {orphans && <>
          <p className="hint" role="status">{tt("safeCleanup.orphanSummary", { scanned: orphans.scanned, count: orphans.files.length })}{!orphans.complete && tt("safeCleanup.limitedCoverage")}</p>
          <ul className="library-health-results">
            {orphans.files.map((row) => <li key={row.path} className="library-health-entry">
              <div className="library-health-path">{row.path}</div>
              <span className="hint">{formatBytes(row.size)}</span>
            </li>)}
          </ul>
        </>}
      </div>
    </div>
  </div>;
}
