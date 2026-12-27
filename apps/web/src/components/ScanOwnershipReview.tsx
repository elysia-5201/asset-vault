import { useState } from "react";
import type { ScanOwnership, ScanOwnershipDecision, ScanOwnershipTarget } from "@core/scan-ownership";
import { describeError, listItems, scanOwnershipEvidence } from "../api";
import type { ScanPreviewItem } from "../types";
import { Badge } from "./ui";
import { tImportScan, useImportScanT } from "../i18n/modules/import_scan";

export function scanItemOwnership(item: ScanPreviewItem): ScanOwnership | undefined {
  if (!item.detail_json) return undefined;
  try { return JSON.parse(item.detail_json)?.ownership; } catch { return undefined; }
}

export function scanTargetLabel(target: ScanOwnershipTarget): string {
  if (target.kind === "existing") {
    return tImportScan("ownership.targetExisting", {
      title: target.title,
      itemId: target.itemId,
      booth: target.boothId ? " · BOOTH " + target.boothId : "",
    });
  }
  if (target.kind === "booth") return tImportScan("ownership.targetBooth", { boothId: target.boothId, title: target.title });
  return tImportScan("ownership.targetLocal", { title: target.title });
}

export function ScanOwnershipReview({ previewId, items, editable, onSave }: {
  previewId: number; items: ScanPreviewItem[]; editable: boolean; onSave: (keys: string[], decision: ScanOwnershipDecision) => void;
}) {
  const ti = useImportScanT();
  const [selected, setSelected] = useState<string[]>([]);
  const [action, setAction] = useState<ScanOwnershipDecision["action"]>("confirm");
  const [title, setTitle] = useState("");
  const [reference, setReference] = useState("");
  const [query, setQuery] = useState("");
  const [targets, setTargets] = useState<{ id: number; title: string }[]>([]);
  const [itemId, setItemId] = useState("");
  const [finding, setFinding] = useState(false);
  const [findError, setFindError] = useState("");
  const [packages, setPackages] = useState<Record<number, string[] | string>>({});
  const [loadingEvidence, setLoadingEvidence] = useState<number | null>(null);
  const groups = new Map<string, { entry: ScanPreviewItem; ownership: ScanOwnership }[]>();
  for (const entry of items) {
    const ownership = scanItemOwnership(entry);
    if (!ownership) continue;
    const target = ownership.confirmed;
    const groupKey = target ? target.kind === "local" ? target.key : target.kind === "booth" ? "booth:" + target.boothId : "item:" + target.itemId : ownership.group;
    const group = groups.get(groupKey) ?? [];
    group.push({ entry, ownership });
    groups.set(groupKey, group);
  }
  const eligible = new Set(items.filter((item) => !item.applied && scanItemOwnership(item)?.editable).map((item) => item.item_key));
  const selectedKeys = selected.filter((key) => eligible.has(key));
  const toggle = (keys: string[], checked: boolean) =>
    setSelected((prev) => checked ? [...new Set([...prev, ...keys])] : prev.filter((key) => !keys.includes(key)));
  const canSave = editable && selectedKeys.length > 0 && selectedKeys.length <= 500
    && (action !== "merge" || (selectedKeys.length > 1 && !!title.trim()))
    && (action !== "existing" || !!itemId) && (action !== "booth" || !!reference.trim());

  const search = async () => {
    setFinding(true); setFindError(""); setTargets([]); setItemId("");
    try { setTargets((await listItems({ q: query.trim(), limit: 20 })).items); }
    catch (error) { setFindError(describeError(error)); }
    finally { setFinding(false); }
  };
  const evidence = async (entry: ScanPreviewItem) => {
    setLoadingEvidence(entry.id);
    try {
      const result = await scanOwnershipEvidence(previewId, entry.item_key);
      setPackages((prior) => ({ ...prior, [entry.id]: result.entries }));
    } catch (error) { setPackages((prior) => ({ ...prior, [entry.id]: describeError(error) })); }
    finally { setLoadingEvidence(null); }
  };

  if (!groups.size) return <div className="empty">{ti("ownership.empty")}</div>;
  return <section className="scan-ownership" aria-label={ti("ownership.regionLabel")}>
    {editable && <div className="scan-ownership-controls">
      <div className="row wrap">
        <span>{ti("ownership.selectedCount", { count: selectedKeys.length })}</span>
        <select aria-label={ti("ownership.actionLabel")} value={action} onChange={(e) => setAction(e.target.value as typeof action)}>
          <option value="confirm">{ti("ownership.actConfirm")}</option>
          <option value="merge">{ti("ownership.actMerge")}</option>
          <option value="separate">{ti("ownership.actSeparate")}</option>
          <option value="existing">{ti("ownership.actExisting")}</option>
          <option value="booth">{ti("ownership.actBooth")}</option>
        </select>
        <button className="btn primary tiny" disabled={!canSave} onClick={() => {
          if (action === "existing") onSave(selectedKeys, { action, itemId: Number(itemId) });
          else if (action === "merge") onSave(selectedKeys, { action, title: title.trim() });
          else if (action === "booth") onSave(selectedKeys, { action, reference: reference.trim(), title: title.trim() || undefined });
          else onSave(selectedKeys, { action });
        }}>{ti("ownership.saveBtn")}</button>
      </div>
      {(action === "booth" || action === "merge") && <div className="row wrap">
        {action === "booth" && <input aria-label={ti("ownership.boothRefPlaceholder")} placeholder={ti("ownership.boothRefPlaceholder")} value={reference} onChange={(e) => setReference(e.target.value)} />}
        <input aria-label={ti("ownership.newTitleLabel")} placeholder={action === "merge" ? ti("ownership.newTitleLabel") : ti("ownership.newTitleOptional")} maxLength={300} value={title} onChange={(e) => setTitle(e.target.value)} />
      </div>}
      {action === "existing" && <div className="row wrap">
        <input aria-label={ti("ownership.searchExisting")} placeholder={ti("ownership.searchExisting")} value={query} onChange={(e) => { setQuery(e.target.value); setTargets([]); setItemId(""); }} onKeyDown={(e) => { if (e.key === "Enter" && !finding) void search(); }} />
        <button className="btn tiny" disabled={finding} onClick={() => void search()}>{ti("ownership.findBtn")}</button>
        <select aria-label={ti("ownership.targetItemLabel")} value={itemId} onChange={(e) => setItemId(e.target.value)}>
          <option value="">{ti("ownership.selectTargetPlaceholder")}</option>
          {targets.map((target) => <option key={target.id} value={target.id}>{target.title} #{target.id}</option>)}
        </select>
        {findError && <span role="alert">{findError}</span>}
      </div>}
      <span className="hint">{ti("ownership.saveHint")}</span>
    </div>}
    {[...groups.entries()].map(([group, members]) => {
      const groupKeys = members.map(({ entry }) => entry.item_key).filter((key) => eligible.has(key));
      const needsReview = members.some(({ ownership }) => ownership.review && !ownership.confirmed);
      const first = members[0].ownership;
      const groupTitle = (first.confirmed ?? first.proposed).title;
      return <div className="scan-ownership-group" key={group}>
        <div className="row wrap">
          {editable && groupKeys.length > 1 && <input type="checkbox" aria-label={ti("ownership.selectGroupLabel", { title: first.proposed.title })}
            checked={groupKeys.every((key) => selected.includes(key))} onChange={(e) => toggle(groupKeys, e.target.checked)} />}
          <strong>{groupTitle}</strong>
          <span className="hint">{ti("ownership.memberCount", { count: members.length })}</span>
          {needsReview && <Badge tone="warn">{ti("ownership.needsReview")}</Badge>}
        </div>
        {members.map(({ entry, ownership }) => {
          const target = ownership.confirmed ?? ownership.proposed;
          const paths = packages[entry.id];
          return <div className="scan-ownership-file" key={entry.id}>
            <div className="row wrap">
              {editable && eligible.has(entry.item_key) && <input type="checkbox" aria-label={ti("ownership.selectFileLabel", { name: entry.path.split(/[\\/]/).at(-1) ?? "" })}
                checked={selected.includes(entry.item_key)} onChange={(e) => toggle([entry.item_key], e.target.checked)} />}
              <span className="mono scan-ownership-path" title={entry.path}>{entry.path.split(/[\\/]/).at(-1)}</span>
              <span className="hint">{ownership.confirmed ? ti("ownership.confirmed") : ti("ownership.proposed")} {scanTargetLabel(target)}</span>
              {["zip", "7z", "rar"].includes(entry.container ?? "") && paths === undefined && <button className="btn tiny"
                disabled={loadingEvidence !== null} onClick={() => void evidence(entry)}>{loadingEvidence === entry.id ? ti("ownership.reading") : ti("ownership.viewEvidence")}</button>}
            </div>
            {!!ownership.evidence.length && <div className="hint">{ownership.evidence.join(" · ")}</div>}
            {paths !== undefined && <div className="hint mono scan-ownership-path">{typeof paths === "string" ? paths : paths.join(" · ") || ti("ownership.noReadableEntries")}</div>}
          </div>;
        })}
      </div>;
    })}
  </section>;
}
