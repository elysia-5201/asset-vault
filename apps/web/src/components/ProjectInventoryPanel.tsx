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

const ProjectReproductionPanel = lazy(() => import("./ProjectReproductionPanel").then((module) => ({ default: module.ProjectReproductionPanel })));

export function ProjectInventoryPanel({ unity, onClose, onOpenItem, onRecover, hidden }: {
  unity: UnityLiveStatus;
  onClose: () => void;
  onOpenItem: (id: number) => void;
  onRecover: (focus: WorkbenchFocus) => void;
  hidden?: boolean;
}) {
  const [projects, setProjects] = useState<ProjectInventoryProject[]>([]);
  const [path, setPath] = useState("");
  const [loading, setLoading] = useState(true);
  const [readingEditor, setReadingEditor] = useState(false);
  const [showReproduction, setShowReproduction] = useState(false);
  const [error, setError] = useState("");
  const close = useRef<HTMLButtonElement>(null);
  const initial = useRef(unity.status?.ok ? unity.status.editor : undefined);

  useEffect(() => {
    if (hidden) return;
    close.current?.focus();
    pushEscLayer("project-inventory");
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !isTopEscLayer("project-inventory")) return;
      e.stopImmediatePropagation();
      onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => { dropEscLayer("project-inventory"); document.removeEventListener("keydown", onKey); };
  }, [hidden, onClose]);

  useEffect(() => {
    const request = new AbortController();
    void getInventoryProjects(request.signal).then(({ projects }) => {
      if (request.signal.aborted) return;
      const editor = initial.current;
      const known = editor && projects.find((project) => normalizePath(project.path) === normalizePath(editor.projectPath));
      if (editor && !known) setProjects([...projects, { path: editor.projectPath, name: editor.projectName || "当前 Unity 工程" }]);
      else setProjects(projects);
      setPath(known?.path ?? editor?.projectPath ?? projects[0]?.path ?? "");
    }).catch((err) => {
      if (!request.signal.aborted) setError(describeError(err));
    }).finally(() => { if (!request.signal.aborted) setLoading(false); });
    return () => request.abort();
  }, []);

  async function selectCurrent() {
    setReadingEditor(true);
    setError("");
    try {
      const status = await unity.refresh();
      const editor = status?.ok ? status.editor : undefined;
      if (!editor?.projectPath) throw new Error("未连接 Unity，请先打开工程并启用 MCP。");
      const known = projects.find((project) => normalizePath(project.path) === normalizePath(editor.projectPath));
      if (!known) setProjects((before) => [...before, { path: editor.projectPath, name: editor.projectName || "当前 Unity 工程" }]);
      setPath(known?.path ?? editor.projectPath);
    } catch (err) { setError(describeError(err)); }
    finally { setReadingEditor(false); }
  }

  return <div className="backdrop" hidden={hidden} onClick={onClose}>
    <div className="drawer project-inventory-dialog" role="dialog" aria-modal="true" aria-label="工程素材清单" onClick={(e) => e.stopPropagation()}>
      <div className="drawer-head">
        <h3>工程素材清单</h3>
        <button className="btn" data-dialog-close ref={close} onClick={onClose}>关闭</button>
      </div>
      <div className="row wrap project-inventory-toolbar">
        <select aria-label="选择 Unity 工程" value={path} onChange={(e) => { setPath(e.target.value); setError(""); }} disabled={loading || readingEditor}>
          <option value="">{loading ? "正在读取工程…" : "选择 Unity 工程"}</option>
          {projects.map((project) => <option key={project.path} value={project.path}>{project.name} · {project.path}</option>)}
        </select>
        <button className="btn" disabled={loading || readingEditor} onClick={() => void selectCurrent()}>{readingEditor ? "正在读取 Unity…" : "使用当前 Unity 工程"}</button>
        <button className="btn" aria-expanded={showReproduction} onClick={() => setShowReproduction((open) => !open)}>{showReproduction ? "返回素材清单" : "工程复现"}</button>
      </div>
      {error && <div className="err project-inventory-note" role="alert">{error}</div>}
      {showReproduction ? <Suspense fallback={<div className="project-inventory-note" role="status"><Spinner /></div>}>
          <ProjectReproductionPanel key={path} path={path} onOpenItem={onOpenItem} onRecover={onRecover} />
        </Suspense>
        : path ? <InventoryProject key={path} path={path} onOpenItem={onOpenItem} />
        : !loading && !error && <div className="hint project-inventory-note">选择已登记的工程，或读取 Unity 当前打开的工程。</div>}
    </div>
  </div>;
}

function InventoryProject({ path, onOpenItem }: { path: string; onOpenItem: (id: number) => void }) {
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
      setSyncLocateResult("已在 Unity 定位 " + result.path);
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
      setRecheckSummary(`已核对 ${result.total} 项：${result.unchanged} 项未移动，${result.moved} 项已移动，${result.missing} 项缺失。`);
      setReload((n) => n + 1);
    } catch (err) { setError(describeError(err)); }
    finally { setRechecking(false); }
  }

  return <div className="drawer-body project-inventory-body">
    <div className="left">
      <div className="row wrap">
        <input aria-label="搜索工程素材" placeholder="搜索素材名称…" value={query} onChange={(e) => setQuery(e.target.value)} />
        <button className="btn tiny" disabled={loading} onClick={() => setReload((value) => value + 1)}>刷新清单</button>
      </div>
      <div className="row wrap inventory-bulk-actions">
        <button className="btn tiny" disabled={rechecking || loading || !items.length} onClick={() => void recheckAll()}>{rechecking ? <><Spinner /> 正在核对…</> : "批量核对"}</button>
        <button className="btn tiny" disabled={loading || !items.length} onClick={() => downloadProjectInventory(path)}>导出 JSON</button>
      </div>
      <div className="row wrap">
        <button className="btn tiny" disabled={!sync || switchingSync} onClick={() => void toggleSync()}>
          {switchingSync ? "正在切换…" : sync?.active ? "停止同步" : "开始同步"}
        </button>
        <button className="btn tiny" aria-pressed={showProjectFiles} onClick={() => setShowProjectFiles((value) => !value)}>
          {showProjectFiles ? "返回关联素材" : "工程文件"}
        </button>
        {sync?.active && <span className="hint" role="status">
          {sync.state === "indexing" ? "正在建立工程索引…" : `${sync.fileCount} 个工程文件 · ${sync.state === "watching" ? "同步中" : "部分可用"}`}
        </span>}
      </div>
      {(syncError || sync?.problem) && <div className="notice warn" role="status">{syncError || sync?.problem}</div>}
      {recheckSummary && <div className="hint" role="status">{recheckSummary}</div>}
      {error && <div className="err" role="alert">{error}</div>}
      {loading && <div className="hint" role="status"><Spinner /> 正在读取素材记录…</div>}
      {!visible.length && !loading && !error && <div className="hint">{needle ? "没有匹配的素材。" : "这个工程暂无导入或扫描记录。可在素材卡片的「工程使用记录」扫描工程引用。"}</div>}
      {visible.map((item) => <button className="btn project-inventory-item" key={item.itemId} title={item.title} aria-pressed={selected?.itemId === item.itemId}
        onClick={() => setSelectedId(item.itemId)}>
        <b>{item.title}</b>
        <span className="row wrap">
          {item.verifiedAt && <Badge tone="ok">导入已验证</Badge>}
          {item.partialAt && (!item.verifiedAt || item.partialAt > item.verifiedAt) && <Badge tone="warn">部分成功</Badge>}
          {item.scannedAt && <Badge tone="muted">扫描命中</Badge>}
          {item.recordedAt && !item.scannedAt && !item.verifiedAt && !item.partialAt && <Badge tone="muted">仅登记</Badge>}
        </span>
      </button>)}
    </div>
    <div className="right">
      {showProjectFiles ? <>
        <input aria-label="搜索工程文件" placeholder="按路径搜索工程文件…" value={syncQuery}
          onChange={(event) => { setSyncQuery(event.target.value); setSyncOffset(0); }} />
        {syncLocateResult && <div className="hint" role="status">{syncLocateResult}</div>}
        {!sync?.active && <div className="hint">开始同步后可浏览带 Unity GUID 的工程文件。</div>}
        {sync?.active && sync.state !== "indexing" && !sync.files.length && <div className="hint">没有匹配的工程文件。</div>}
        {sync?.files.map((file) => <div className="project-inventory-file" key={file.path}>
          <div className="project-inventory-file-row">
            <span className="mono project-inventory-file-path" title={file.path}>{file.path}</span>
            {file.ambiguous ? <Badge tone="warn">重复 GUID</Badge> : <div className="row project-inventory-file-actions">
              <button className="btn tiny" disabled={!!syncLocating} onClick={() => void locateSynced(file.guid)}>
                {syncLocating === file.guid ? "正在定位…" : "在 Unity 定位"}
              </button>
              <button className="btn tiny" aria-expanded={dependencyPath === file.path}
                onClick={() => setDependencyPath((value) => value === file.path ? "" : file.path)}>查看依赖</button>
            </div>}
          </div>
          {dependencyPath === file.path && !file.ambiguous && <UnityDependencyPanel projectPath={path} assetPath={file.path} />}
        </div>)}
        {sync && sync.total > sync.pageSize && <div className="row wrap">
          <button className="btn tiny" disabled={!sync.offset} onClick={() => setSyncOffset(Math.max(0, sync.offset - sync.pageSize))}>上一页</button>
          <span className="hint">{sync.offset + 1}–{sync.offset + sync.files.length} / {sync.total}</span>
          <button className="btn tiny" disabled={sync.offset + sync.files.length >= sync.total} onClick={() => setSyncOffset(sync.offset + sync.pageSize)}>下一页</button>
        </div>}
      </> : selected && <>
        <div className="row wrap">
          <strong>{selected.title}</strong><span className="spacer" />
          <button className="btn tiny" onClick={() => onOpenItem(selected.itemId)}>打开素材卡片</button>
        </div>
        <InventoryLocations key={selected.itemId + ":" + reload} path={path} itemId={selected.itemId} revision={syncedRevision} />
      </>}
    </div>
  </div>;
}

function InventoryLocations({ path, itemId, revision }: { path: string; itemId: number; revision: number }) {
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
      <button className="btn tiny" disabled={disabled} onClick={() => setQuery({ offset: page.offset, check: true })}>核对当前页</button>
      <span className="hint">{checkedAt ? "核对于 " + formatDate(checkedAt) : "显示已记录的路径"}</span>
    </div>}
    {busy && <div className="hint" role="status"><Spinner /> {query.check ? "正在查询 Unity…" : "正在读取 GUID 记录…"}</div>}
    {error && <div className="err" role="alert">{error}</div>}
    {page?.total === 0 && <div className="hint">这条素材暂无可核对的 GUID 路径。</div>}
    {page?.files.map((file) => {
      const current = locations.get(file.guid);
      const assetPath = current && current.state !== "missing" ? current.path : file.path;
      return <div className="project-inventory-file" key={file.guid}>
        <div className="project-inventory-file-row">
          <div className="project-inventory-file-main">
            <div className="row wrap" style={{ gap: "6px" }}>
              {current?.state === "unchanged" && <Badge tone="ok">仍在原位</Badge>}
              {current?.state === "moved" && <Badge tone="violet">已移动</Badge>}
              {current?.state === "missing" && <Badge tone="warn">工程中已找不到</Badge>}
              <span className="mono project-inventory-file-path" title={assetPath}>{assetPath}</span>
            </div>
            {current?.state === "moved" && <span className="hint mono">记录路径 · {file.path}</span>}
          </div>
          {current?.state !== "missing" && <div className="row project-inventory-file-actions">
            <button className="btn tiny" disabled={disabled} onClick={() => void locate(file)}>
              {locating === file.guid ? "定位中…" : "在 Unity 定位"}
            </button>
            <button className="btn tiny" aria-expanded={dependencyPath === assetPath}
              onClick={() => setDependencyPath((value) => value === assetPath ? "" : assetPath)}>查看依赖</button>
          </div>}
        </div>
        {dependencyPath === assetPath && current?.state !== "missing" && <UnityDependencyPanel projectPath={path} assetPath={assetPath} />}
      </div>;
    })}
    {page && (page.previousOffset !== null || page.nextOffset !== null) && <div className="row wrap">
      <button className="btn tiny" disabled={disabled || page.previousOffset === null} onClick={() => { if (page.previousOffset !== null) changePage(page.previousOffset); }}>上一页</button>
      <span className="hint">{page.offset + 1}–{nextOffset} / {page.total}</span>
      <button className="btn tiny" disabled={disabled || page.nextOffset === null} onClick={() => { if (page.nextOffset !== null) changePage(page.nextOffset); }}>下一页</button>
    </div>}
  </>;
}
