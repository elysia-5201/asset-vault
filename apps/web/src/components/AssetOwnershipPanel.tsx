import { useEffect, useState, type FormEvent } from "react";
import type { OwnershipCandidate, OwnershipReport, OwnershipResult } from "@core/asset-ownership";
import { applyAssetOwnership, describeError, getAssetOwnership, listItems } from "../api";
import { useDetailT } from "../i18n/modules/detail";
import type { ItemCardWeb } from "../types";
import { useDebounced } from "./ui";

export function AssetOwnershipPanel({ onOpenItem, onChanged, onApplying }: {
  onOpenItem: (id: number) => void; onChanged: () => void; onApplying: (busy: boolean) => void;
}) {
  const td = useDetailT();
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

  return <section className="library-health-results" aria-label={td("owner.aria")}>
    <p className="hint">{td("owner.intro")}</p>
    <form className="row wrap" onSubmit={searchItems}>
      <input type="search" aria-label={td("owner.searchAria")} placeholder={td("owner.searchPlaceholder")} value={search} disabled={busy} onChange={(e) => setSearch(e.target.value)} />
      <button className="btn" disabled={busy}>{td("owner.searchBtn")}</button>
      <button type="button" className="btn" disabled={busy} onClick={() => { setActive(null); setReload((n) => n + 1); }}>{td("owner.refreshBtn")}</button>
      {query && <button type="button" className="btn" disabled={busy} onClick={() => { setSearch(""); setQuery(""); setOffset(0); setActive(null); }}>{td("owner.viewSuspected")}</button>}
    </form>
    {result && <div className="row wrap" role="status">
      <span>{td("owner.movedSummary", { count: result.moved })}</span>
      {result.galleryJobId !== undefined && <span className="hint">{td("owner.galleryJob", { id: result.galleryJobId })}</span>}
      <button type="button" className="btn tiny" onClick={() => onOpenItem(result.itemId)}>{td("owner.openItem", { title: result.title })}</button>
    </div>}
    {error && <p className="err" role="alert">{error}</p>}
    {!page && !error && <p className="hint" role="status">{td("owner.loading")}</p>}
    {page && !page.candidates.length && <p className="hint">{query ? td("owner.emptySearch") : td("owner.emptySuspected")}</p>}
    {page?.candidates.map((item) => <div key={item.itemId} className="library-health-entry">
      <div className="row wrap">
        <button type="button" disabled={busy} className="btn" onClick={() => onOpenItem(item.itemId)}>{item.title}</button>
        {item.sourceUrl && <span className="hint" title={item.sourceUrl}>{td("owner.linkedProduct")}</span>}
        <span className="hint">{td("owner.fileCount", {
          count: item.assetCount,
          families: Array.from(new Set(item.files.flatMap((file) => file.family ? [file.family] : []))).join(" / "),
        })}</span>
        <span className="spacer" />
        <button type="button" className="btn tiny" disabled={busy} aria-expanded={active?.itemId === item.itemId}
          onClick={() => setActive(active?.itemId === item.itemId ? null : item)}>{active?.itemId === item.itemId ? td("owner.collapse") : td("owner.review")}</button>
      </div>
      {active?.itemId === item.itemId && <SplitSelection key={active.revision} item={active}
        onApplying={(value) => { setBusy(value); onApplying(value); }}
        onApplied={(value) => { setResult(value); setActive(null); setReload((n) => n + 1); onChanged(); }} />}
    </div>)}
    {page && (offset > 0 || page.nextOffset !== null) && <div className="row">
      <button type="button" className="btn tiny" disabled={busy || offset === 0} onClick={() => { setActive(null); setOffset(Math.max(0, offset - 24)); }}>{td("owner.prevPage")}</button>
      <span className="hint">{td("owner.pageNum", { page: Math.floor(offset / 24) + 1 })}</span>
      <button type="button" className="btn tiny" disabled={busy || page.nextOffset === null} onClick={() => { setActive(null); setOffset(page.nextOffset ?? offset); }}>{td("owner.nextPage")}</button>
    </div>}
  </section>;
}

function SplitSelection({ item, onApplied, onApplying }: {
  item: OwnershipCandidate; onApplied: (result: OwnershipResult) => void; onApplying: (busy: boolean) => void;
}) {
  const td = useDetailT();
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
        {file.family && <span className="hint">{td("owner.namePrefix", { family: file.family })}</span>}
        {file.avatars.length > 0 && <span className="hint">{td("owner.archiveAvatarEvidence", { avatars: file.avatars.join(", ") })}</span>}
      </label>
      {file.evidence.map((path) => <div key={path} className="library-health-path">{path}</div>)}
    </div>)}
    {item.assetCount > item.files.length && <p className="hint">{td("owner.showingSubset", { shown: item.files.length, total: item.assetCount })}</p>}
    <div className="row wrap">
      <select aria-label={td("owner.targetAria")} value={mode} disabled={busy || confirming} onChange={(e) => setMode(e.target.value === "new" ? "new" : "existing")}>
        <option value="new">{td("owner.modeNew")}</option><option value="existing">{td("owner.modeExisting")}</option>
      </select>
      {mode === "new" ? <>
        <input aria-label={td("owner.newTitlePlaceholder")} placeholder={td("owner.newTitlePlaceholder")} value={title} maxLength={300} disabled={busy || confirming} onChange={(e) => setTitle(e.target.value)} />
        <input aria-label={td("owner.boothUrlAria")} placeholder={td("owner.boothUrlPlaceholder")} value={boothUrl} maxLength={1000} disabled={busy || confirming} onChange={(e) => setBoothUrl(e.target.value)} />
      </> : <>
        <input type="search" aria-label={td("owner.searchTargetAria")} placeholder={td("owner.searchTargetPlaceholder")} value={targetQuery} disabled={busy || confirming} onChange={(e) => { setTargetQuery(e.target.value); setTarget(null); setTargets([]); setTargetError(""); }} />
        <select aria-label={td("owner.selectExistingAria")} value={target ?? ""} disabled={busy || confirming} onChange={(e) => setTarget(Number(e.target.value) || null)}>
          <option value="">{td("owner.selectTargetOption")}</option>
          {targets.map(({ id, title: name }) => <option key={id} value={id}>{name}</option>)}
        </select>
      </>}
    </div>
    {targetError && <p className="err" role="alert">{targetError}</p>}
    {error && <p className="err" role="alert">{error}</p>}
    {confirming ? <div className="row wrap">
      <span>{td("owner.confirmText", { moved: selected.length, target: targetTitle ?? "", kept: item.assetCount - selected.length })}</span>
      <button type="button" className="btn" disabled={busy} onClick={() => setConfirming(false)}>{td("owner.backToEdit")}</button>
      <button type="button" className="btn primary" disabled={busy} onClick={() => void submit()}>{busy ? td("owner.applying") : td("owner.confirmApply")}</button>
    </div> : <div className="row wrap"><button type="button" className="btn primary" disabled={!valid} onClick={() => setConfirming(true)}>{td("owner.reviewSplitBtn", { count: selected.length })}</button>
      <span className="hint">{selected.length === item.assetCount ? td("owner.keepAtLeastOne") : td("owner.undoableHint")}</span></div>}
  </div>;
}
