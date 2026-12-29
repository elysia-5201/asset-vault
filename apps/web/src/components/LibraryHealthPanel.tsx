import { useEffect, useRef, useState } from "react";
import type { LibraryHealthReport, LibraryHealthView, LibraryRecoveryPreview, LibraryRecoverySelection, LibraryRecoveryTarget } from "@core/contracts";
import { applyLibraryRecovery, describeError, getLibraryHealth, previewLibraryRecovery } from "../api";
import { tTools, useToolsT } from "../i18n/modules/tools";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { formatBytes } from "../util";
import { AssetOwnershipPanel } from "./AssetOwnershipPanel";
import { useToolHubContext } from "./ToolHub";

const VIEW_KEYS: { id: LibraryHealthView; key: "health.view.missing" | "health.view.duplicates" | "health.view.unlinked" }[] = [
  { id: "missing", key: "health.view.missing" },
  { id: "duplicates", key: "health.view.duplicates" },
  { id: "unlinked", key: "health.view.unlinked" },
];

export function LibraryHealthPanel({ onClose, onChanged, onOpenItem, onOpenScan, onJumpMaintenance, embedded, hidden }: {
  onClose: () => void;
  onChanged: () => void;
  onOpenItem: (id: number) => void;
  onOpenScan?: () => void;
  onJumpMaintenance?: (tab: "safe-cleanup" | "duplicates" | "migration") => void;
  embedded?: boolean;
  hidden?: boolean;
}) {
  const tt = useToolsT();
  const toolHub = useToolHubContext();
  const skipEsc = Boolean(embedded || hidden || toolHub?.embedded);
  const [view, setView] = useState<LibraryHealthView | "ownership">("missing");
  const [offset, setOffset] = useState(0);
  const [reload, setReload] = useState(0);
  const [report, setReport] = useState<LibraryHealthReport>();
  const [reportView, setReportView] = useState<LibraryHealthView | null>(null);
  const [loadingReport, setLoadingReport] = useState(false);
  const [reportError, setReportError] = useState("");
  const [recovering, setRecovering] = useState(false);
  const [applying, setApplying] = useState(false);
  const close = useRef<HTMLButtonElement>(null);
  const busy = useRef(false);
  const pageSize = Math.max(1, (report as (LibraryHealthReport & { limit?: number }) | undefined)?.limit ?? 24);

  useEffect(() => {
    if (skipEsc) return;
    close.current?.focus();
    pushEscLayer("library-health");
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !isTopEscLayer("library-health")) return;
      e.stopImmediatePropagation();
      if (!busy.current) onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => { dropEscLayer("library-health"); document.removeEventListener("keydown", onKey); };
  }, [onClose, skipEsc]);

  useEffect(() => {
    if (recovering || view === "ownership") return;
    const abort = new AbortController();
    setLoadingReport(true);
    setReportError("");
    void getLibraryHealth(view, offset, abort.signal).then((value) => {
      if (!abort.signal.aborted) {
        setReport(value);
        setReportView(view);
      }
    }).catch((err) => {
      if (!abort.signal.aborted) setReportError(describeError(err));
    }).finally(() => {
      if (!abort.signal.aborted) setLoadingReport(false);
    });
    return () => abort.abort();
  }, [view, offset, reload, recovering]);

  return <div className="backdrop" onClick={() => { if (!busy.current) onClose(); }}>
    <div className="drawer project-inventory-dialog" role="dialog" aria-modal="true" aria-labelledby="library-health-title" onClick={(e) => e.stopPropagation()}>
      <div className="drawer-head">
        <h3 id="library-health-title">{tt("health.title")}</h3>
        <button type="button" className="btn" data-dialog-close ref={close} disabled={applying} onClick={onClose}>{tt("common.close")}</button>
      </div>
      <div className="library-health-body">
        {recovering ? <>
          <button type="button" className="btn" disabled={applying} onClick={() => setRecovering(false)}>{tt("health.backToHealth")}</button>
          <LibraryRecovery onApplying={(active) => { busy.current = active; setApplying(active); }}
            onChanged={() => { setOffset(0); onChanged(); }} />
        </> : <>
          <div className="row wrap library-health-toolbar">
            {onOpenScan && <button type="button" className="btn" disabled={applying} onClick={onOpenScan}>{tt("health.scanLibrary")}</button>}
            {VIEW_KEYS.map(({ id, key }) => (
              <button type="button" className="btn" key={id} disabled={applying} aria-pressed={view === id} onClick={() => { setView(id); setOffset(0); }}>
                {tt(key)} {report?.counts[id] ?? "—"}
              </button>
            ))}
            <button type="button" className="btn" disabled={applying} aria-pressed={view === "ownership"} onClick={() => setView("ownership")}>{tt("health.ownership")}</button>
            {view !== "ownership" && <>
              <button type="button" className="btn" onClick={() => { setOffset(0); setReload((value) => value + 1); }}>{tt("common.refresh")}</button>
              <button type="button" className="btn primary" onClick={() => setRecovering(true)}>{tt("health.recoverFromFolder")}</button>
            </>}
          </div>
          {view === "ownership" ? <AssetOwnershipPanel onChanged={onChanged} onOpenItem={onOpenItem}
            onApplying={(value) => { busy.current = value; setApplying(value); }} /> : <>
          <p className="hint">{view === "missing" ? tt("health.hint.missing")
            : view === "duplicates" ? tt("health.hint.duplicates")
              : tt("health.hint.unlinked")}</p>
          {onJumpMaintenance && view === "duplicates" && (
            <div className="row wrap library-health-toolbar">
              <button type="button" className="btn" disabled={applying} onClick={() => onJumpMaintenance("safe-cleanup")}>
                {tt("lh.openSafeCleanup")}
              </button>
              <button type="button" className="btn" disabled={applying} onClick={() => onJumpMaintenance("duplicates")}>
                {tt("lh.openDuplicates")}
              </button>
            </div>
          )}
          {onJumpMaintenance && view === "missing" && (
            <div className="row wrap library-health-toolbar">
              <button type="button" className="btn" disabled={applying} onClick={() => onJumpMaintenance("migration")}>
                {tt("lh.openMigration")}
              </button>
            </div>
          )}
          {reportError ? <p className="err" role="alert">{reportError}</p>
            : !report || (loadingReport && reportView !== view) ? <p className="hint" role="status">{tt("health.loading")}</p>
              : <>
                {loadingReport && <p className="hint" role="status">{tt("health.loading")}</p>}
                <HealthResults report={report} view={view} onOpenItem={onOpenItem} />
              </>}
          {report && reportView === view && (offset > 0 || report.nextOffset !== null) && <div className="row">
            <button type="button" className="btn" disabled={loadingReport || offset === 0} onClick={() => setOffset(Math.max(0, offset - pageSize))}>{tt("common.prevPage")}</button>
            <span className="hint">{tt("health.pageNum", { page: Math.floor(offset / pageSize) + 1 })}</span>
            <button type="button" className="btn" disabled={loadingReport || report.nextOffset === null} onClick={() => setOffset(report.nextOffset ?? offset)}>{tt("common.nextPage")}</button>
          </div>}
          </>}
        </>}
      </div>
    </div>
  </div>;
}

function HealthResults({ report, view, onOpenItem }: { report: LibraryHealthReport; view: LibraryHealthView; onOpenItem: (id: number) => void }) {
  const tt = useToolsT();
  const { files, items, groups, counts } = report;
  if (!counts[view]) return <p className="hint">{tt("health.empty")}</p>;
  if (view === "unlinked") return <ul className="library-health-results">
    {items.map((item) => <li key={item.itemId}><button className="btn" onClick={() => onOpenItem(item.itemId)}>{item.title}</button></li>)}
  </ul>;
  if (view === "duplicates") return <div className="library-health-results">
    {groups.map(({ sha256, size, count, files: members }) => <details key={sha256 + ":" + size} className="library-health-entry">
      <summary>{tt("health.dupGroupSummary", { title: members[0]?.title ?? "", count, size: formatBytes(size) })}</summary>
      <ul className="library-health-results">
        {members.map((file) => <li key={file.assetId}>
          <button className="btn" onClick={() => onOpenItem(file.itemId)}>{file.title}</button>
          <div className="library-health-path">{file.path}</div>
        </li>)}
      </ul>
      {count > members.length && <p className="hint">{tt("health.dupTruncated", { shown: members.length, count })}</p>}
    </details>)}
  </div>;
  return <ul className="library-health-results">
    {files.map((file) => <li key={file.assetId} className="library-health-entry">
      <div className="row wrap">
        <button className="btn" onClick={() => onOpenItem(file.itemId)}>{file.title}</button>
        <span className="hint">{file.hasHash ? tt("health.hasHash") : tt("health.noHash")}</span>
      </div>
      <div className="library-health-path">{file.path}</div>
    </li>)}
  </ul>;
}

function targetLabel(target: LibraryRecoveryTarget) {
  return target.registered ? tTools("health.targetRegistered", { path: target.path, title: target.registered.title }) : target.path;
}

function LibraryRecovery({ onChanged, onApplying }: { onChanged: () => void; onApplying: (applying: boolean) => void }) {
  const tt = useToolsT();
  const [directory, setDirectory] = useState("");
  const [preview, setPreview] = useState<LibraryRecoveryPreview>();
  const [choices, setChoices] = useState<Record<number, string>>({});
  const [failures, setFailures] = useState<Record<number, string>>({});
  const [finding, setFinding] = useState(false);
  const [applying, setApplying] = useState(false);
  const [result, setResult] = useState("");
  const [error, setError] = useState("");
  const pending = useRef<AbortController | null>(null);
  const chooseFolder = window.assetVaultDesktop?.chooseImportFolder;
  useEffect(() => () => pending.current?.abort(), []);

  function updateDirectory(path: string) {
    setDirectory(path);
    setPreview(undefined);
    setChoices({});
    setResult("");
    setError("");
  }

  async function browse() {
    try {
      const folder = await chooseFolder?.(directory);
      if (folder) updateDirectory(folder);
    } catch (err) { setError(describeError(err)); }
  }

  async function findMatches() {
    const request = new AbortController();
    pending.current = request;
    setPreview(undefined);
    setChoices({});
    setFailures({});
    setError("");
    setResult("");
    setFinding(true);
    try {
      const report = await previewLibraryRecovery(directory.trim(), request.signal);
      if (request.signal.aborted) return;
      const defaults: Record<number, string> = {};
      if (!report.truncated && !report.skipped) for (const { sources, targets } of report.groups) {
        const [source] = sources;
        const [target] = targets;
        if (sources.length === 1 && targets.length === 1 && !source.unavailable &&
          (!target.registered || target.registered.itemId === source.itemId)) defaults[source.assetId] = target.path;
      }
      setChoices(defaults);
      setPreview(report);
    } catch (err) {
      if (!request.signal.aborted) setError(describeError(err));
    } finally {
      pending.current = null;
      setFinding(false);
    }
  }

  const selections: LibraryRecoverySelection[] = [];
  for (const { sources, targets, sha256 } of preview?.groups ?? []) {
    for (const source of sources) {
      const target = targets.find((file) => file.path === choices[source.assetId]);
      if (target) selections.push({ assetId: source.assetId, expectedItemId: source.itemId,
        expectedPath: source.path, acceptUnavailableSource: source.unavailable, target, sha256 });
    }
  }

  async function apply() {
    if (!preview || applying || !selections.length) return;
    setApplying(true);
    onApplying(true);
    setError("");
    setResult("");
    const restored = new Set<number>();
    const problems: Record<number, string> = {};
    const used = new Set<string>();
    let processed = 0;
    try {
      for (let start = 0; start < selections.length; start += 30) {
        const batch = selections.slice(start, start + 30);
        const { results } = await applyLibraryRecovery(preview.directory, batch);
        for (const row of results) {
          if (row.ok) {
            restored.add(row.assetId);
            used.add(choices[row.assetId]!);
          } else problems[row.assetId] = row.message;
        }
        processed += results.length;
        setResult(tt("health.applyProgress", { done: processed, total: selections.length }));
      }
    } catch (err) { setError(tt("health.applyRetryHint", { err: describeError(err) })); }
    finally {
      setPreview({ ...preview, groups: preview.groups.map((group) => ({
        ...group, sources: group.sources.filter((source) => !restored.has(source.assetId)),
        targets: group.targets.filter((target) => !used.has(target.path)),
      })).filter((group) => group.sources.length && group.targets.length) });
      setChoices((previous) => Object.fromEntries(Object.entries(previous).filter(([id]) => !restored.has(Number(id)))));
      setFailures(problems);
      setResult(tt("health.applySummary", { ok: restored.size, failed: Object.keys(problems).length }));
      if (restored.size) onChanged();
      setApplying(false);
      onApplying(false);
    }
  }

  const incomplete = !!(preview?.truncated || preview?.skipped);
  return <section className="library-recovery">
    <form onSubmit={(e) => { e.preventDefault(); if (directory.trim() && !finding && !applying) void findMatches(); }}>
      <label htmlFor="recovery-directory">{tt("health.recoveryDirLabel")}</label>
      <div className="row wrap library-health-toolbar">
        <input id="recovery-directory" type="text" value={directory} disabled={finding || applying}
          placeholder={tt("health.recoveryDirPlaceholder")} onChange={(e) => updateDirectory(e.target.value)} />
        {chooseFolder && <button type="button" className="btn" disabled={finding || applying} onClick={() => void browse()}>{tt("health.browse")}</button>}
        {finding ? <button type="button" className="btn" onClick={() => pending.current?.abort()}>{tt("health.stopPreview")}</button>
          : <button type="submit" className="btn primary" disabled={!directory.trim() || applying}>{tt("health.previewMatches")}</button>}
      </div>
    </form>
    {finding && <p className="hint" role="status">{tt("health.verifying")}</p>}
    {error && <p className="err" role="alert">{error}</p>}
    {result && <p role="status">{result}</p>}
    {preview && <>
      <p className="hint">{tt("health.recoveryStats", { visited: preview.visited, hashed: preview.hashed })}</p>
      {incomplete && <p className="hint">{tt("health.recoveryIncomplete")}{preview.truncated ? tt("health.recoveryTruncated") : ""}{preview.skipped ? tt("health.recoverySkipped", { count: preview.skipped }) : ""}</p>}
      {!preview.groups.length && !result && <p className="hint">{tt("health.recoveryEmpty")}</p>}
      {!!preview.groups.length && <>
        <p className="hint">{tt("health.recoveryConfirmHint")}</p>
        <div className="library-health-results">
          {preview.groups.flatMap(({ sources, targets }) => sources.map((source) => {
            const selected = choices[source.assetId] ?? "";
            const target = targets.find((entry) => entry.path === selected);
            return <div className="library-health-entry library-recovery-row" key={source.assetId}>
              <strong>{source.title}</strong>
              <div className="library-health-path">{source.path}</div>
              {source.unavailable && <div className="hint">{tt("health.sourceUnavailable")}</div>}
              <select aria-label={tt("health.selectTargetAria", { title: source.title })} disabled={applying} value={selected}
                onChange={(e) => {
                  const path = e.target.value;
                  setChoices((current) => ({ ...current, [source.assetId]: path }));
                }}>
                <option value="">{tt("health.skipItem")}</option>
                {targets.map((entry) => <option value={entry.path} key={entry.path}
                  disabled={entry.path !== selected && selections.some((choice) => choice.target.path === entry.path)}>
                  {targetLabel(entry)}
                </option>)}
              </select>
              {target && <div className="library-health-path">{targetLabel(target)}</div>}
              {failures[source.assetId] && <div className="err" role="alert">{failures[source.assetId]}</div>}
            </div>;
          }))}
        </div>
        <div className="library-recovery-actions">
          <button type="button" className="btn primary" disabled={!selections.length || applying} onClick={() => void apply()}>
            {applying ? tt("health.applying") : tt("health.confirmApply", { count: selections.length })}
          </button>
        </div>
      </>}
    </>}
  </section>;
}
