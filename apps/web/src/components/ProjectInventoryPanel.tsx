import { lazy, Suspense, useEffect, useRef, useState } from "react";
import type { CurrentImportLocation, ProjectAssetSyncPage, ProjectInventoryFile, ProjectInventoryFiles, ProjectInventoryItem, ProjectInventoryProject } from "@core/contracts";
import { normalizePath } from "@core/pathnorm";
import { describeError, downloadProjectInventory, getInventoryFiles, getInventoryItems, getInventoryProjects, getProjectAssetSync, locateInventoryFile, locateSyncedProjectAsset, recheckProjectInventory, setProjectAssetSync } from "../api";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { formatDate } from "../util";
import type { UnityLiveStatus } from "../use-unity-live-status";
import type { WorkbenchFocus } from "../workbench-focus";
import { UnityDependencyPanel } from "./UnityDependencyPanel";
import { Badge, Spinner, useDebounced } from "./ui";
import { useI18n } from "../i18n";
import { tWorkbench, useWorkbenchT } from "../i18n/modules/workbench";

const ProjectReproductionPanel = lazy(() => import("./ProjectReproductionPanel").then((module) => ({ default: module.ProjectReproductionPanel })));

export function ProjectInventoryPanel({ unity, onClose, onOpenItem, onRecover, hidden, embedded }: {
  unity: UnityLiveStatus;
  onClose: () => void;
  onOpenItem: (id: number) => void;
  onRecover: (focus: WorkbenchFocus) => void;
  hidden?: boolean;
  embedded?: boolean;
}) {
  const { t } = useI18n();
  const [projects, setProjects] = useState<ProjectInventoryProject[]>([]);
  const [path, setPath] = useState("");
  const [loading, setLoading] = useState(true);
  const [readingEditor, setReadingEditor] = useState(false);
  const [showReproduction, setShowReproduction] = useState(false);
  const [error, setError] = useState("");
  const close = useRef<HTMLButtonElement>(null);
  const liveEditor = unity.status?.ok ? unity.status.editor : undefined;
  const liveEditorRef = useRef(liveEditor);
  liveEditorRef.current = liveEditor;
  const lastEditorPathRef = useRef(liveEditor?.projectPath ? normalizePath(liveEditor.projectPath) : "");

  useEffect(() => {
    if (hidden || embedded) return;
    close.current?.focus();
    pushEscLayer("project-inventory");
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !isTopEscLayer("project-inventory")) return;
      e.stopImmediatePropagation();
      onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => { dropEscLayer("project-inventory"); document.removeEventListener("keydown", onKey); };
  }, [hidden, embedded, onClose]);

  useEffect(() => {
    const request = new AbortController();
    void getInventoryProjects(request.signal).then(({ projects }) => {
      if (request.signal.aborted) return;
      const editor = liveEditorRef.current;
      const known = editor && projects.find((project) => normalizePath(project.path) === normalizePath(editor.projectPath));
      if (editor && !known) setProjects([...projects, { path: editor.projectPath, name: editor.projectName || tWorkbench("inv.currentProject") }]);
      else setProjects(projects);
      setPath(known?.path ?? editor?.projectPath ?? projects[0]?.path ?? "");
    }).catch((err) => {
      if (!request.signal.aborted) setError(describeError(err));
    }).finally(() => { if (!request.signal.aborted) setLoading(false); });
    return () => request.abort();
  }, []);

  const liveEditorPath = liveEditor?.projectPath ?? "";
  const liveEditorName = liveEditor?.projectName ?? "";
  useEffect(() => {
    if (!liveEditorPath) return;
    const norm = normalizePath(liveEditorPath);
    if (norm === lastEditorPathRef.current) return;
    lastEditorPathRef.current = norm;
    setProjects((before) => {
      const known = before.find((project) => normalizePath(project.path) === norm);
      if (known) {
        setPath(known.path);
        return before;
      }
      setPath(liveEditorPath);
      return [...before, { path: liveEditorPath, name: liveEditorName || tWorkbench("inv.currentProject") }];
    });
  }, [liveEditorPath, liveEditorName]);

  async function selectCurrent() {
    setReadingEditor(true);
    setError("");
    try {
      const status = await unity.refresh();
      const editor = status?.ok ? status.editor : undefined;
      if (!editor?.projectPath) throw new Error(tWorkbench("inv.notConnected"));
      const known = projects.find((project) => normalizePath(project.path) === normalizePath(editor.projectPath));
      if (!known) setProjects((before) => [...before, { path: editor.projectPath, name: editor.projectName || tWorkbench("inv.currentProject") }]);
      setPath(known?.path ?? editor.projectPath);
    } catch (err) { setError(describeError(err)); }
    finally { setReadingEditor(false); }
  }

  const content = <>
    <div className="row wrap project-inventory-toolbar">
      <select aria-label={t("inv.selectProject")} value={path} onChange={(e) => { setPath(e.target.value); setError(""); }} disabled={loading || readingEditor}>
        <option value="">{loading ? t("common.loading") : t("inv.selectProject")}</option>
        {projects.map((project) => <option key={project.path} value={project.path}>{project.name} · {project.path}</option>)}
      </select>
      <button className="btn" disabled={loading || readingEditor} onClick={() => void selectCurrent()}>{readingEditor ? t("inv.readingUnity") : t("inv.useCurrentUnity")}</button>
      <button className="btn" aria-expanded={showReproduction} onClick={() => setShowReproduction((open) => !open)}>{showReproduction ? t("inv.backToInventory") : t("inv.reproduce")}</button>
    </div>
    {error && <div className="err project-inventory-note" role="alert">{error}</div>}
    {showReproduction ? <Suspense fallback={<div className="project-inventory-note" role="status"><Spinner /></div>}>
        <ProjectReproductionPanel key={path} path={path} onOpenItem={onOpenItem} onRecover={onRecover} />
      </Suspense>
      : path ? <InventoryProject key={path} path={path} onOpenItem={onOpenItem} />
      : !loading && !error && <div className="hint project-inventory-note">{t("inv.emptyProjectHint")}</div>}
  </>;

  if (embedded) {
    return <section className="embedded-panel project-inventory-dialog" hidden={hidden} aria-label={t("inv.title")}>
      {content}
    </section>;
  }

  return <div className="backdrop" hidden={hidden} onClick={onClose}>
    <div className="drawer project-inventory-dialog" role="dialog" aria-modal="true" aria-label={t("inv.title")} onClick={(e) => e.stopPropagation()}>
      <div className="drawer-head">
        <h3>{t("inv.title")}</h3>
        <button className="btn" data-dialog-close ref={close} onClick={onClose}>{t("common.close")}</button>
      </div>
      {content}
    </div>
  </div>;
}

function InventoryProject({ path, onOpenItem }: { path: string; onOpenItem: (id: number) => void }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const [items, setItems] = useState<ProjectInventoryItem[]>([]);
  const [selectedId, setSelectedId] = useState<number>();
  const [query, setQuery] = useState("");
  const [reload, setReload] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [rechecking, setRechecking] = useState(false);
  const [recheckSummary, setRecheckSummary] = useState("");
  const [sync, setSync] = useState<ProjectAssetSyncPage | null>(null);
  const [switchingSync, setSwitchingSync] = useState(false);
  const [syncError, setSyncError] = useState("");
  const [showProjectFiles, setShowProjectFiles] = useState(false);
  const [syncQuery, setSyncQuery] = useState("");
  const [syncOffset, setSyncOffset] = useState(0);
  const [dependencyPath, setDependencyPath] = useState("");
  const [syncLocating, setSyncLocating] = useState("");
  const [syncLocateResult, setSyncLocateResult] = useState("");
  const debouncedSyncQuery = useDebounced(syncQuery, 250);
  const syncedRevision = sync?.revision ?? 0;

  useEffect(() => {
    if (switchingSync) return;
    const request = new AbortController();
    let next: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      try {
        const result = await getProjectAssetSync(path, debouncedSyncQuery, syncOffset, request.signal);
        if (request.signal.aborted) return;
        setSync(result);
        setSyncError("");
        if (result.active) next = setTimeout(poll, 2500);
      } catch (err) {
        if (!request.signal.aborted) {
          setSyncError(describeError(err));
          next = setTimeout(poll, 5000);
        }
      }
    };
    void poll();
    return () => { request.abort(); clearTimeout(next); };
  }, [path, debouncedSyncQuery, syncOffset, switchingSync]);

  async function toggleSync() {
    setSwitchingSync(true);
    setSyncError("");
    try { setSync(await setProjectAssetSync(path, !sync?.active)); }
    catch (err) { setSyncError(describeError(err)); }
    finally { setSwitchingSync(false); }
  }

  async function locateSynced(guid: string) {
    setSyncLocating(guid);
    setSyncLocateResult("");
    try {
      const result = await locateSyncedProjectAsset(path, guid);
      setSyncLocateResult(tWorkbench("inv.locatedInUnity", { path: result.path }));
    } catch (err) { setSyncLocateResult(describeError(err)); }
    finally { setSyncLocating(""); }
  }

  useEffect(() => {
    const request = new AbortController();
    setError("");
    void getInventoryItems(path, request.signal).then(({ items }) => {
      if (!request.signal.aborted) setItems(items);
    }).catch((err) => {
      if (!request.signal.aborted) setError(describeError(err));
    }).finally(() => { if (!request.signal.aborted) setLoading(false); });
    return () => request.abort();
  }, [path, reload, syncedRevision]);
  const needle = query.trim().toLowerCase();
  const visible = items.filter((item) => item.title.toLowerCase().includes(needle));
  const selected = visible.find((item) => item.itemId === selectedId) ?? visible[0];

  async function recheckAll() {
    setRechecking(true);
    setError("");
    setRecheckSummary("");
    try {
      const result = await recheckProjectInventory(path);
      setRecheckSummary(tWorkbench("inv.recheckSummary", { total: result.total, unchanged: result.unchanged, moved: result.moved, missing: result.missing }));
      setReload((n) => n + 1);
    } catch (err) { setError(describeError(err)); }
    finally { setRechecking(false); }
  }

  return <div className="drawer-body project-inventory-body">
    <div className="left">
      <div className="row wrap">
        <input aria-label={t("inv.searchPlaceholder")} placeholder={t("inv.searchPlaceholder")} value={query} onChange={(e) => setQuery(e.target.value)} />
        <button className="btn tiny" disabled={loading} onClick={() => setReload((value) => value + 1)}>{t("inv.refreshBtn")}</button>
      </div>
      <div className="row wrap inventory-bulk-actions">
        <button className="btn tiny" disabled={rechecking || loading || !items.length} onClick={() => void recheckAll()}>{rechecking ? <><Spinner /> {t("inv.verifying")}</> : t("inv.batchVerify")}</button>
        <button className="btn tiny" disabled={loading || !items.length} onClick={() => downloadProjectInventory(path)}>{t("inv.exportJson")}</button>
      </div>
      <div className="row wrap">
        <button className="btn tiny" disabled={!sync || switchingSync} onClick={() => void toggleSync()}>
          {switchingSync ? t("inv.switching") : sync?.active ? t("inv.stopSync") : t("inv.startSync")}
        </button>
        <button className="btn tiny" aria-pressed={showProjectFiles} onClick={() => setShowProjectFiles((value) => !value)}>
          {showProjectFiles ? t("inv.backToAssets") : t("inv.projectFiles")}
        </button>
        {sync?.active && <span className="hint" role="status">
          {sync.state === "indexing" ? t("inv.indexing") : t("inv.syncStats", { count: sync.fileCount, state: sync.state === "watching" ? tw("inv.syncWatching") : tw("inv.syncPartial") })}
        </span>}
      </div>
      {(syncError || sync?.problem) && <div className="notice warn" role="status">{syncError || sync?.problem}</div>}
      {recheckSummary && <div className="hint" role="status">{recheckSummary}</div>}
      {error && <div className="err" role="alert">{error}</div>}
      {loading && <div className="hint" role="status"><Spinner /> {tw("inv.loadingItems")}</div>}
      {!visible.length && !loading && !error && <div className="hint">{needle ? t("inv.noMatches") : t("inv.emptyRecords")}</div>}
      {visible.map((item) => <button className="btn project-inventory-item" key={item.itemId} title={item.title} aria-pressed={selected?.itemId === item.itemId}
        onClick={() => setSelectedId(item.itemId)}>
        <b>{item.title}</b>
        <span className="row wrap">
          {item.verifiedAt && <Badge tone="ok">{t("inv.badgeVerified")}</Badge>}
          {item.partialAt && (!item.verifiedAt || item.partialAt > item.verifiedAt) && <Badge tone="warn">{t("inv.badgePartial")}</Badge>}
          {item.scannedAt && <Badge tone="muted">{t("inv.badgeScanned")}</Badge>}
          {item.recordedAt && !item.scannedAt && !item.verifiedAt && !item.partialAt && <Badge tone="muted">{t("inv.badgeRecorded")}</Badge>}
        </span>
      </button>)}
    </div>
    <div className="right">
      {showProjectFiles ? <>
        <input aria-label={t("inv.searchFilesPlaceholder")} placeholder={t("inv.searchFilesPlaceholder")} value={syncQuery}
          onChange={(event) => { setSyncQuery(event.target.value); setSyncOffset(0); }} />
        {syncLocateResult && <div className="hint" role="status">{syncLocateResult}</div>}
        {!sync?.active && <div className="hint">{t("inv.startSyncHint")}</div>}
        {sync?.active && sync.state !== "indexing" && !sync.files.length && <div className="hint">{t("inv.noMatchingFiles")}</div>}
        {sync?.files.map((file) => <div className="project-inventory-file" key={file.path}>
          <div className="project-inventory-file-row">
            <span className="mono project-inventory-file-path" title={file.path}>{file.path}</span>
            {file.ambiguous ? <Badge tone="warn">{t("inv.dupGuid")}</Badge> : <div className="row project-inventory-file-actions">
              <button className="btn tiny" disabled={!!syncLocating} onClick={() => void locateSynced(file.guid)}>
                {syncLocating === file.guid ? t("inv.locating") : t("inv.locateInUnity")}
              </button>
              <button className="btn tiny" aria-expanded={dependencyPath === file.path}
                onClick={() => setDependencyPath((value) => value === file.path ? "" : file.path)}>{t("inv.viewDeps")}</button>
            </div>}
          </div>
          {dependencyPath === file.path && !file.ambiguous && <UnityDependencyPanel projectPath={path} assetPath={file.path} />}
        </div>)}
        {sync && sync.total > sync.pageSize && <div className="row wrap">
          <button className="btn tiny" disabled={!sync.offset} onClick={() => setSyncOffset(Math.max(0, sync.offset - sync.pageSize))}>{t("wb.prevPage")}</button>
          <span className="hint">{sync.offset + 1}–{sync.offset + sync.files.length} / {sync.total}</span>
          <button className="btn tiny" disabled={sync.offset + sync.files.length >= sync.total} onClick={() => setSyncOffset(sync.offset + sync.pageSize)}>{t("wb.nextPage")}</button>
        </div>}
      </> : selected && <>
        <div className="row wrap">
          <strong>{selected.title}</strong><span className="spacer" />
          <button className="btn tiny" onClick={() => onOpenItem(selected.itemId)}>{t("inv.openCard")}</button>
        </div>
        <InventoryLocations key={selected.itemId + ":" + reload} path={path} itemId={selected.itemId} revision={syncedRevision} />
      </>}
    </div>
  </div>;
}

function InventoryLocations({ path, itemId, revision }: { path: string; itemId: number; revision: number }) {
  const { t } = useI18n();
  const tw = useWorkbenchT();
  const [query, setQuery] = useState({ offset: 0, check: false });
  const [page, setPage] = useState<ProjectInventoryFiles | null>(null);
  const [locations, setLocations] = useState(new Map<string, CurrentImportLocation>());
  const [checkedAt, setCheckedAt] = useState<string | null>(null);
  const [busy, setBusy] = useState(true);
  const [locating, setLocating] = useState("");
  const [error, setError] = useState("");
  const [dependencyPath, setDependencyPath] = useState("");

  useEffect(() => {
    const request = new AbortController();
    setBusy(true);
    setError("");
    setLocations(new Map());
    setCheckedAt(null);
    if (!query.check) setPage(null);
    void getInventoryFiles(path, itemId, query.offset, query.check, request.signal).then((result) => {
      if (request.signal.aborted) return;
      setPage(result);
      if (result.current) {
        setLocations(new Map(result.current.map((file) => [file.guid, file])));
        setCheckedAt(new Date().toISOString());
      }
    }).catch((err) => {
      if (!request.signal.aborted) setError(describeError(err));
    }).finally(() => { if (!request.signal.aborted) setBusy(false); });
    return () => request.abort();
  }, [path, itemId, query, revision]);

  async function locate(file: ProjectInventoryFile) {
    setLocating(file.guid);
    setError("");
    try {
      const result = await locateInventoryFile(path, itemId, file.guid);
      setLocations((before) => new Map(before).set(file.guid, {
        guid: file.guid, path: result.path, state: result.path === file.path ? "unchanged" : "moved",
      }));
    } catch (err) { setError(describeError(err)); }
    finally { setLocating(""); }
  }

  const disabled = busy || !!locating;
  const nextOffset = (page?.offset ?? 0) + (page?.files.length ?? 0);
  const changePage = (offset: number) => setQuery({ offset, check: false });
  return <>
    {page && page.total > 0 && <div className="row wrap">
      <button className="btn tiny" disabled={disabled} onClick={() => setQuery({ offset: page.offset, check: true })}>{t("inv.verifyPage")}</button>
      <span className="hint">{checkedAt ? t("inv.verifiedAt", { time: formatDate(checkedAt) }) : t("inv.showingRecorded")}</span>
    </div>}
    {busy && <div className="hint" role="status"><Spinner /> {query.check ? tw("inv.queryingUnity") : tw("inv.loadingGuids")}</div>}
    {error && <div className="err" role="alert">{error}</div>}
    {page?.total === 0 && <div className="hint">{t("inv.noGuidPaths")}</div>}
    {page?.files.map((file) => {
      const current = locations.get(file.guid);
      const assetPath = current && current.state !== "missing" ? current.path : file.path;
      return <div className="project-inventory-file" key={file.guid}>
        <div className="project-inventory-file-row">
          <div className="project-inventory-file-main">
            <div className="row wrap" style={{ gap: "6px" }}>
              {current?.state === "unchanged" && <Badge tone="ok">{t("inv.stateUnchanged")}</Badge>}
              {current?.state === "moved" && <Badge tone="violet">{t("inv.stateMoved")}</Badge>}
              {current?.state === "missing" && <Badge tone="warn">{t("inv.stateMissing")}</Badge>}
              <span className="mono project-inventory-file-path" title={assetPath}>{assetPath}</span>
            </div>
            {current?.state === "moved" && <span className="hint mono">{t("inv.recordedPath")} · {file.path}</span>}
          </div>
          {current?.state !== "missing" && <div className="row project-inventory-file-actions">
            <button className="btn tiny" disabled={disabled} onClick={() => void locate(file)}>
              {locating === file.guid ? t("inv.locating") : t("inv.locateInUnity")}
            </button>
            <button className="btn tiny" aria-expanded={dependencyPath === assetPath}
              onClick={() => setDependencyPath((value) => value === assetPath ? "" : assetPath)}>{t("inv.viewDeps")}</button>
          </div>}
        </div>
        {dependencyPath === assetPath && current?.state !== "missing" && <UnityDependencyPanel projectPath={path} assetPath={assetPath} />}
      </div>;
    })}
    {page && (page.previousOffset !== null || page.nextOffset !== null) && <div className="row wrap">
      <button className="btn tiny" disabled={disabled || page.previousOffset === null} onClick={() => { if (page.previousOffset !== null) changePage(page.previousOffset); }}>{t("wb.prevPage")}</button>
      <span className="hint">{page.offset + 1}–{nextOffset} / {page.total}</span>
      <button className="btn tiny" disabled={disabled || page.nextOffset === null} onClick={() => { if (page.nextOffset !== null) changePage(page.nextOffset); }}>{t("wb.nextPage")}</button>
    </div>}
  </>;
}
