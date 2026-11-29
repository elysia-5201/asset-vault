import { useEffect, useState, type FormEvent } from "react";
import type { OwnershipCandidate, OwnershipReport, OwnershipResult } from "@core/asset-ownership";
import { applyAssetOwnership, describeError, getAssetOwnership, listItems } from "../api";
import type { ItemCardWeb } from "../types";
import { useDebounced } from "./ui";

export function AssetOwnershipPanel({ onOpenItem, onChanged, onApplying }: {
  onOpenItem: (id: number) => void; onChanged: () => void; onApplying: (busy: boolean) => void;
}) {
  const [search, setSearch] = useState("");
  const [query, setQuery] = useState("");
  const [offset, setOffset] = useState(0);
  const [reload, setReload] = useState(0);
  const [page, setPage] = useState<OwnershipReport>();
  const [error, setError] = useState("");
  const [active, setActive] = useState<OwnershipCandidate | null>(null);
  const [result, setResult] = useState<OwnershipResult>();
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const request = new AbortController();
    setPage(undefined);
    setError("");
    getAssetOwnership(offset, query, request.signal)
      .then((report) => { if (!request.signal.aborted) setPage(report); })
      .catch((err) => { if (!request.signal.aborted) setError(describeError(err)); });
    return () => request.abort();
  }, [offset, query, reload]);

  const searchItems = (e: FormEvent) => {
    e.preventDefault();
    setActive(null); setOffset(0); setQuery(search.trim()); setReload((n) => n + 1);
  };

  return <section className="library-health-results" aria-label="素材归属">
    <p className="hint">根据文件名和已索引内容提示可能混在同一条目里的素材。也可以按标题或条目编号查找。</p>
    <form className="row wrap" onSubmit={searchItems}>
      <input type="search" aria-label="按标题或编号查找条目" placeholder="商品标题或条目编号" value={search} disabled={busy} onChange={(e) => setSearch(e.target.value)} />
      <button className="btn" disabled={busy}>查找</button>
      <button type="button" className="btn" disabled={busy} onClick={() => { setActive(null); setReload((n) => n + 1); }}>刷新</button>
      {query && <button type="button" className="btn" disabled={busy} onClick={() => { setSearch(""); setQuery(""); setOffset(0); setActive(null); }}>查看疑似错绑</button>}
    </form>
    {result && <div className="row wrap" role="status">
      <span>已调整 {result.moved} 个文件的归属，可在撤销记录中恢复。</span>
      {result.galleryJobId !== undefined && <span className="hint">已安排同步 BOOTH 商品图集（作业 #{result.galleryJobId}）</span>}
      <button type="button" className="btn tiny" onClick={() => onOpenItem(result.itemId)}>打开 {result.title}</button>
    </div>}
    {error && <p className="err" role="alert">{error}</p>}
    {!page && !error && <p className="hint" role="status">正在读取归属证据…</p>}
    {page && !page.candidates.length && <p className="hint">{query ? "本页没有匹配的多文件条目。" : "本页未发现疑似错绑。"}</p>}
    {page?.candidates.map((item) => <div key={item.itemId} className="library-health-entry">
      <div className="row wrap">
        <button type="button" disabled={busy} className="btn" onClick={() => onOpenItem(item.itemId)}>{item.title}</button>
        {item.sourceUrl && <span className="hint" title={item.sourceUrl}>已关联商品</span>}
        <span className="hint">{item.assetCount} 个文件 · {Array.from(new Set(item.files.flatMap((file) => file.family ? [file.family] : []))).join(" / ")}</span>
        <span className="spacer" />
        <button type="button" className="btn tiny" disabled={busy} aria-expanded={active?.itemId === item.itemId}
          onClick={() => setActive(active?.itemId === item.itemId ? null : item)}>{active?.itemId === item.itemId ? "收起" : "核对归属"}</button>
      </div>
      {active?.itemId === item.itemId && <SplitSelection key={active.revision} item={active}
        onApplying={(value) => { setBusy(value); onApplying(value); }}
        onApplied={(value) => { setResult(value); setActive(null); setReload((n) => n + 1); onChanged(); }} />}
    </div>)}
    {page && (offset > 0 || page.nextOffset !== null) && <div className="row">
      <button type="button" className="btn tiny" disabled={busy || offset === 0} onClick={() => { setActive(null); setOffset(Math.max(0, offset - 24)); }}>上一页</button>
      <span className="hint">第 {Math.floor(offset / 24) + 1} 页</span>
      <button type="button" className="btn tiny" disabled={busy || page.nextOffset === null} onClick={() => { setActive(null); setOffset(page.nextOffset ?? offset); }}>下一页</button>
    </div>}
  </section>;
}

function SplitSelection({ item, onApplied, onApplying }: {
  item: OwnershipCandidate; onApplied: (result: OwnershipResult) => void; onApplying: (busy: boolean) => void;
}) {
  const [selected, setSelected] = useState<number[]>([]);
  const [mode, setMode] = useState<"new" | "existing">("new");
  const [title, setTitle] = useState("");
  const [boothUrl, setBoothUrl] = useState("");
  const [targetQuery, setTargetQuery] = useState("");
  const targetSearch = useDebounced(targetQuery.trim(), 220);
  const [targets, setTargets] = useState<ItemCardWeb[]>([]);
  const [target, setTarget] = useState<number | null>(null);
  const [targetError, setTargetError] = useState("");
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (mode !== "existing" || !targetSearch || targetSearch !== targetQuery.trim()) return;
    let active = true;
    listItems({ q: targetSearch, limit: 30 }).then((page) => {
      if (active) setTargets(page.items.filter((row) => row.id !== item.itemId));
    }).catch((err) => { if (active) setTargetError(describeError(err)); });
    return () => { active = false; };
  }, [mode, targetSearch, targetQuery, item.itemId]);

  const valid = selected.length > 0 && selected.length < item.assetCount && (mode === "new" ? Boolean(title.trim()) : Boolean(target));
  const targetTitle = mode === "new" ? title.trim() : targets.find((row) => row.id === target)?.title;
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true); onApplying(true); setError("");
    try {
      const result = await applyAssetOwnership({ itemId: item.itemId, revision: item.revision, assetIds: selected,
        destination: mode === "existing" ? { itemId: target! } : { title: title.trim(), boothUrl: boothUrl.trim() || undefined } });
      onApplied(result);
    } catch (err) { setError(describeError(err)); }
    finally { setBusy(false); onApplying(false); }
  };

  return <div className="library-health-results">
    {item.files.map((file) => <div key={file.assetId} className="library-health-entry">
      <label className="row wrap" title={file.path}>
        <input type="checkbox" checked={selected.includes(file.assetId)} disabled={busy || confirming} onChange={(e) =>
          setSelected((ids) => e.target.checked ? [...ids, file.assetId] : ids.filter((id) => id !== file.assetId))} />
        <strong>{file.name}</strong>
        {file.family && <span className="hint">文件名前缀 {file.family}</span>}
        {file.avatars.length > 0 && <span className="hint">包内适配证据 · {file.avatars.join("、")}</span>}
      </label>
      {file.evidence.map((path) => <div key={path} className="library-health-path">{path}</div>)}
    </div>)}
    {item.assetCount > item.files.length && <p className="hint">当前显示 {item.files.length} 个文件，共 {item.assetCount} 个。</p>}
    <div className="row wrap">
      <select aria-label="拆分目标" value={mode} disabled={busy || confirming} onChange={(e) => setMode(e.target.value === "new" ? "new" : "existing")}>
        <option value="new">拆成新条目</option><option value="existing">转到已有条目</option>
      </select>
      {mode === "new" ? <>
        <input aria-label="新条目标题" placeholder="新条目标题" value={title} maxLength={300} disabled={busy || confirming} onChange={(e) => setTitle(e.target.value)} />
        <input aria-label="BOOTH 商品链接" placeholder="BOOTH 商品链接（可选）" value={boothUrl} maxLength={1000} disabled={busy || confirming} onChange={(e) => setBoothUrl(e.target.value)} />
      </> : <>
        <input type="search" aria-label="查找目标条目" placeholder="搜索目标条目" value={targetQuery} disabled={busy || confirming} onChange={(e) => { setTargetQuery(e.target.value); setTarget(null); setTargets([]); setTargetError(""); }} />
        <select aria-label="选中已有条目" value={target ?? ""} disabled={busy || confirming} onChange={(e) => setTarget(Number(e.target.value) || null)}>
          <option value="">请选择目标条目</option>
          {targets.map(({ id, title: name }) => <option key={id} value={id}>{name}</option>)}
        </select>
      </>}
    </div>
    {targetError && <p className="err" role="alert">{targetError}</p>}
    {error && <p className="err" role="alert">{error}</p>}
    {confirming ? <div className="row wrap">
      <span>将 {selected.length} 个文件登记到「{targetTitle}」，原条目保留 {item.assetCount - selected.length} 个文件。</span>
      <button type="button" className="btn" disabled={busy} onClick={() => setConfirming(false)}>返回修改</button>
      <button type="button" className="btn primary" disabled={busy} onClick={() => void submit()}>{busy ? "正在调整…" : "确认调整归属"}</button>
    </div> : <div className="row wrap"><button type="button" className="btn primary" disabled={!valid} onClick={() => setConfirming(true)}>核对拆分（{selected.length} 个文件）</button>
      <span className="hint">{selected.length === item.assetCount ? "原条目需保留至少一个文件。" : "归属变更可撤销，原文件留在原位。"}</span></div>}
  </div>;
}
