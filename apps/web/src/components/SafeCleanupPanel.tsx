import { useEffect, useRef, useState } from "react";
import type { LibraryRootRow } from "@core/contracts";
import { describeError, request } from "../api";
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

const views: { id: View; label: string }[] = [
  { id: "duplicates", label: "内容相同" },
  { id: "unused", label: "暂无使用记录" },
  { id: "orphans", label: "未登记文件" },
];

const blockerLabels: Record<string, string> = {
  project_guid_reference: "有工程 GUID 引用",
  project_import_record: "有工程导入记录",
  active_index_task: "索引任务尚未结束",
  saved_loadout_reference: "有搭配清单",
  indexed_structure_dependency: "有素材单元依赖关系",
  confirmed_version_link: "有已确认的版本关系",
  active_import_plan: "Unity 导入作业尚未结束",
  file_verification_limit: "文件超过本次复核上限",
  usage_coverage_unknown: "已登记的工程使用情况有待核对",
};

export function SafeCleanupPanel({ roots, onClose, onChanged, onOpenItem }: {
  roots: LibraryRootRow[];
  onClose: () => void;
  onChanged: () => void;
  onOpenItem: (id: number) => void;
}) {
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
  useEffect(() => () => pending.current?.abort(), []);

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
    if (!window.confirm(`将选中的 ${selected.length} 条文件记录移入回收站？可从撤销记录恢复，原文件保留在原路径。`)) return;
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
        <h3 id="safe-cleanup-title">安全清理</h3>
        <button type="button" className="btn" data-dialog-close disabled={applying} onClick={onClose}>关闭</button>
      </div>
      <div className="library-health-body">
        <div className="row wrap library-health-toolbar">
          {views.map(({ id, label }) => <button className="btn" type="button" key={id} aria-pressed={view === id}
            disabled={applying} onClick={() => { if (view !== id) { resetScan(); setResult(undefined); setView(id); } }}>{label}</button>)}
        </div>
        <div className="row wrap library-health-toolbar">
          {view === "orphans" && <select aria-label="素材库目录" value={rootId} onChange={(event) => {
            resetScan();
            setRootId(event.target.value);
          }}>
            <option value="">选择已登记的库目录</option>
            {roots.filter((root) => root.enabled).map((root) => <option key={root.id} value={root.id}>{root.path}</option>)}
          </select>}
          <button type="button" className="btn primary" disabled={busy || applying || (view === "orphans" && !rootId)}
            onClick={() => void scan()}>{busy ? "检查中…" : "检查候选"}</button>
          {preview && selected.length > 0 && <button type="button" className="btn danger" disabled={applying}
            onClick={() => void recycle()}>{applying ? "复核文件中…" : `移入回收站（${selected.length}）`}</button>}
        </div>
        <p className="hint">{view === "duplicates" ? "移入回收站前会复核内容和依赖，原文件保留在原路径。"
          : view === "unused" ? "仅根据 AssetVault 当前掌握的记录列出候选。工程扫描范围和时效会影响结果。"
            : "按所选库目录检查尚未登记的文件，结果供人工核对。"}</p>
        {error && <p className="err" role="alert">{error}</p>}
        {result && <div className="notice" role="status">
          {result.results.filter((row) => row.ok).length} 条记录已移入回收站。
          {result.undoIds.length > 0 && "可从「更多工具 → 撤销记录」恢复。"}
          {result.results.filter((row) => !row.ok).map((row) => <div key={row.assetId}>文件 #{row.assetId} · {row.reason ?? "检查未通过"}</div>)}
        </div>}
        {preview && <>
          <p className="hint" role="status">已检查 {preview.coverage.examined} / {preview.coverage.totalAssets} 个文件 · {preview.candidates.length} 个候选
            {(!preview.coverage.complete || preview.coverage.candidatesTruncated) && " · 本次覆盖有限"}</p>
          {preview.candidates.length === 0 && <p className="hint">当前检查范围内没有候选。</p>}
          <ul className="library-health-results">
            {preview.candidates.map((row) => <li key={row.assetId} className="library-health-entry">
              <div className="row wrap">
                {row.canTrash && <input type="checkbox" aria-label={`选择 ${row.path}`} checked={selected.includes(row.assetId)}
                  disabled={applying || (selected.length >= 100 && !selected.includes(row.assetId))}
                  onChange={(event) => setSelected((ids) => event.target.checked ? [...ids, row.assetId] : ids.filter((id) => id !== row.assetId))} />}
                <button type="button" className="btn tiny" disabled={applying} onClick={() => onOpenItem(row.itemId)}>{row.title || `素材 #${row.itemId}`}</button>
                <span className="hint">{formatBytes(row.size)}</span>
              </div>
              <div className="library-health-path">{row.path}</div>
              {row.keeperPath && <p className="hint library-health-path">保留 {row.keeperPath}</p>}
              {row.blockers.length > 0 && <p className="hint">{row.blockers.map((blocker) => blockerLabels[blocker] ?? blocker).join(" · ")}</p>}
            </li>)}
          </ul>
        </>}
        {orphans && <>
          <p className="hint" role="status">已检查 {orphans.scanned} 项 · {orphans.files.length} 个未登记文件{!orphans.complete && " · 本次覆盖有限"}</p>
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
