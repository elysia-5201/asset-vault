import { useEffect, useRef, useState } from "react";
import type { LibraryHealthReport, LibraryHealthView, LibraryRecoveryPreview, LibraryRecoverySelection, LibraryRecoveryTarget } from "@core/contracts";
import { applyLibraryRecovery, describeError, getLibraryHealth, previewLibraryRecovery } from "../api";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { formatBytes } from "../util";
import { AssetOwnershipPanel } from "./AssetOwnershipPanel";

const views: { id: LibraryHealthView; name: string }[] = [
  { id: "missing", name: "丢失文件" },
  { id: "duplicates", name: "内容重复" },
  { id: "unlinked", name: "未关联 BOOTH" },
];

export function LibraryHealthPanel({ onClose, onChanged, onOpenItem, onOpenScan }: {
  onClose: () => void; onChanged: () => void; onOpenItem: (id: number) => void; onOpenScan?: () => void;
}) {
  const [view, setView] = useState<LibraryHealthView | "ownership">("missing");
  const [offset, setOffset] = useState(0);
  const [reload, setReload] = useState(0);
  const [report, setReport] = useState<LibraryHealthReport>();
  const [reportError, setReportError] = useState("");
  const [recovering, setRecovering] = useState(false);
  const [applying, setApplying] = useState(false);
  const close = useRef<HTMLButtonElement>(null);
  const busy = useRef(false);

  useEffect(() => {
    close.current?.focus();
    pushEscLayer("library-health");
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !isTopEscLayer("library-health")) return;
      e.stopImmediatePropagation();
      if (!busy.current) onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => { dropEscLayer("library-health"); document.removeEventListener("keydown", onKey); };
  }, [onClose]);

  useEffect(() => {
    if (recovering || view === "ownership") return;
    const abort = new AbortController();
    setReport(undefined);
    setReportError("");
    void getLibraryHealth(view, offset, abort.signal).then((value) => {
      if (!abort.signal.aborted) setReport(value);
    }).catch((err) => {
      if (!abort.signal.aborted) setReportError(describeError(err));
    });
    return () => abort.abort();
  }, [view, offset, reload, recovering]);

  return <div className="backdrop" onClick={() => { if (!busy.current) onClose(); }}>
    <div className="drawer project-inventory-dialog" role="dialog" aria-modal="true" aria-labelledby="library-health-title" onClick={(e) => e.stopPropagation()}>
      <div className="drawer-head">
        <h3 id="library-health-title">素材库体检</h3>
        <button type="button" className="btn" data-dialog-close ref={close} disabled={applying} onClick={onClose}>关闭</button>
      </div>
      <div className="library-health-body">
        {recovering ? <>
          <button type="button" className="btn" disabled={applying} onClick={() => setRecovering(false)}>返回体检</button>
          <LibraryRecovery onApplying={(active) => { busy.current = active; setApplying(active); }}
            onChanged={() => { setOffset(0); onChanged(); }} />
        </> : <>
          <div className="row wrap library-health-toolbar">
            {onOpenScan && <button type="button" className="btn" disabled={applying} onClick={onOpenScan}>扫描库</button>}
            {views.map(({ id, name }) => (
              <button type="button" className="btn" key={id} disabled={applying} aria-pressed={view === id} onClick={() => { setView(id); setOffset(0); }}>
                {name} {report?.counts[id] ?? "—"}
              </button>
            ))}
            <button type="button" className="btn" disabled={applying} aria-pressed={view === "ownership"} onClick={() => setView("ownership")}>素材归属</button>
            {view !== "ownership" && <>
              <button type="button" className="btn" onClick={() => { setOffset(0); setReload((value) => value + 1); }}>刷新</button>
              <button type="button" className="btn primary" onClick={() => setRecovering(true)}>从新目录找回</button>
            </>}
          </div>
          {view === "ownership" ? <AssetOwnershipPanel onChanged={onChanged} onOpenItem={onOpenItem}
            onApplying={(value) => { busy.current = value; setApplying(value); }} /> : <>
          <p className="hint">{view === "missing" ? "这里列出已标记丢失的文件。整个库移动后，也可以直接从新目录找回。"
            : view === "duplicates" ? "按已校验的 SHA‑256 和文件大小分组。"
              : "打开素材卡片可补充 BOOTH 商品链接。"}</p>
          {reportError ? <p className="err" role="alert">{reportError}</p>
            : !report ? <p className="hint" role="status">正在读取体检结果…</p>
              : <HealthResults report={report} view={view} onOpenItem={onOpenItem} />}
          {report && (offset > 0 || report.nextOffset !== null) && <div className="row">
            <button type="button" className="btn" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - 24))}>上一页</button>
            <span className="hint">第 {Math.floor(offset / 24) + 1} 页</span>
            <button type="button" className="btn" disabled={report.nextOffset === null} onClick={() => setOffset(report.nextOffset ?? offset)}>下一页</button>
          </div>}
          </>}
        </>}
      </div>
    </div>
  </div>;
}

function HealthResults({ report, view, onOpenItem }: { report: LibraryHealthReport; view: LibraryHealthView; onOpenItem: (id: number) => void }) {
  const { files, items, groups, counts } = report;
  if (!counts[view]) return <p className="hint">当前没有相关记录。</p>;
  if (view === "unlinked") return <ul className="library-health-results">
    {items.map((item) => <li key={item.itemId}><button className="btn" onClick={() => onOpenItem(item.itemId)}>{item.title}</button></li>)}
  </ul>;
  if (view === "duplicates") return <div className="library-health-results">
    {groups.map(({ sha256, size, count, files: members }) => <details key={sha256 + ":" + size} className="library-health-entry">
      <summary>{members[0]?.title} · {count} 份相同文件 · {formatBytes(size)}</summary>
      <ul className="library-health-results">
        {members.map((file) => <li key={file.assetId}>
          <button className="btn" onClick={() => onOpenItem(file.itemId)}>{file.title}</button>
          <div className="library-health-path">{file.path}</div>
        </li>)}
      </ul>
      {count > members.length && <p className="hint">此处显示 {members.length} 份，共 {count} 份。可在库级查重继续查看。</p>}
    </details>)}
  </div>;
  return <ul className="library-health-results">
    {files.map((file) => <li key={file.assetId} className="library-health-entry">
      <div className="row wrap">
        <button className="btn" onClick={() => onOpenItem(file.itemId)}>{file.title}</button>
        <span className="hint">{file.hasHash ? "可按内容匹配" : "缺少内容指纹，可在素材详情处理"}</span>
      </div>
      <div className="library-health-path">{file.path}</div>
    </li>)}
  </ul>;
}

function targetLabel(target: LibraryRecoveryTarget) {
  return target.registered ? target.path + "（已登记在「" + target.registered.title + "」）" : target.path;
}

function LibraryRecovery({ onChanged, onApplying }: { onChanged: () => void; onApplying: (applying: boolean) => void }) {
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
        setResult(`已处理 ${processed} / ${selections.length} 条`);
      }
    } catch (err) { setError(describeError(err) + "。可再次确认以继续处理。"); }
    finally {
      setPreview({ ...preview, groups: preview.groups.map((group) => ({
        ...group, sources: group.sources.filter((source) => !restored.has(source.assetId)),
        targets: group.targets.filter((target) => !used.has(target.path)),
      })).filter((group) => group.sources.length && group.targets.length) });
      setChoices((previous) => Object.fromEntries(Object.entries(previous).filter(([id]) => !restored.has(Number(id)))));
      setFailures(problems);
      setResult(`已关联 ${restored.size} 条 · 失败 ${Object.keys(problems).length} 条`);
      if (restored.size) onChanged();
      setApplying(false);
      onApplying(false);
    }
  }

  const incomplete = !!(preview?.truncated || preview?.skipped);
  return <section className="library-recovery">
    <form onSubmit={(e) => { e.preventDefault(); if (directory.trim() && !finding && !applying) void findMatches(); }}>
      <label htmlFor="recovery-directory">文件移动后的目录</label>
      <div className="row wrap library-health-toolbar">
        <input id="recovery-directory" type="text" value={directory} disabled={finding || applying}
          placeholder="例如 D:\\素材库" onChange={(e) => updateDirectory(e.target.value)} />
        {chooseFolder && <button type="button" className="btn" disabled={finding || applying} onClick={() => void browse()}>浏览…</button>}
        {finding ? <button type="button" className="btn" onClick={() => pending.current?.abort()}>停止预览</button>
          : <button type="submit" className="btn primary" disabled={!directory.trim() || applying}>预览匹配</button>}
      </div>
    </form>
    {finding && <p className="hint" role="status">正在核对文件内容…</p>}
    {error && <p className="err" role="alert">{error}</p>}
    {result && <p role="status">{result}</p>}
    {preview && <>
      <p className="hint">已检查 {preview.visited} 个目录项，校验 {preview.hashed} 个文件。</p>
      {incomplete && <p className="hint">预览不完整。{preview.truncated ? "已到达预览上限。" : ""}{preview.skipped ? `有 ${preview.skipped} 项已跳过。` : ""}</p>}
      {!preview.groups.length && !result && <p className="hint">未找到可关联的文件。</p>}
      {!!preview.groups.length && <>
        <p className="hint">确认后只更新素材库中的文件关联。已登记的目标路径将由原素材记录接管。</p>
        <div className="library-health-results">
          {preview.groups.flatMap(({ sources, targets }) => sources.map((source) => {
            const selected = choices[source.assetId] ?? "";
            const target = targets.find((entry) => entry.path === selected);
            return <div className="library-health-entry library-recovery-row" key={source.assetId}>
              <strong>{source.title}</strong>
              <div className="library-health-path">{source.path}</div>
              {source.unavailable && <div className="hint">无法访问旧位置，请确认文件已经迁走。</div>}
              <select aria-label={source.title + "的新文件位置"} disabled={applying} value={selected}
                onChange={(e) => {
                  const path = e.target.value;
                  setChoices((current) => ({ ...current, [source.assetId]: path }));
                }}>
                <option value="">选择文件（跳过此条）</option>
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
            {applying ? "正在关联…" : `确认关联 ${selections.length} 条`}
          </button>
        </div>
      </>}
    </>}
  </section>;
}
