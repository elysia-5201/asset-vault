import { useState } from "react";
import type { ScanOwnership, ScanOwnershipDecision, ScanOwnershipTarget } from "@core/scan-ownership";
import { describeError, listItems, scanOwnershipEvidence } from "../api";
import type { ScanPreviewItem } from "../types";
import { Badge } from "./ui";

export function scanItemOwnership(item: ScanPreviewItem): ScanOwnership | undefined {
  if (!item.detail_json) return undefined;
  try { return JSON.parse(item.detail_json)?.ownership; } catch { return undefined; }
}

export function scanTargetLabel(target: ScanOwnershipTarget): string {
  if (target.kind === "existing") return target.title + "（已有 #" + target.itemId + (target.boothId ? " · BOOTH " + target.boothId : "") + "）";
  if (target.kind === "booth") return "新建 BOOTH " + target.boothId + " · " + target.title;
  return "新建 · " + target.title;
}

export function ScanOwnershipReview({ previewId, items, editable, onSave }: {
  previewId: number; items: ScanPreviewItem[]; editable: boolean; onSave: (keys: string[], decision: ScanOwnershipDecision) => void;
}) {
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

  if (!groups.size) return <div className="empty">当前筛选下没有归属条目</div>;
  return <section className="scan-ownership" aria-label="扫描商品归属">
    {editable && <div className="scan-ownership-controls">
      <div className="row wrap">
        <span>已选 {selectedKeys.length} 个文件</span>
        <select aria-label="归属操作" value={action} onChange={(e) => setAction(e.target.value as typeof action)}>
          <option value="confirm">采用各自建议</option>
          <option value="merge">合并到一个新条目</option>
          <option value="separate">分为独立条目</option>
          <option value="existing">归到已有条目</option>
          <option value="booth">指定 BOOTH 商品</option>
        </select>
        <button className="btn primary tiny" disabled={!canSave} onClick={() => {
          if (action === "existing") onSave(selectedKeys, { action, itemId: Number(itemId) });
          else if (action === "merge") onSave(selectedKeys, { action, title: title.trim() });
          else if (action === "booth") onSave(selectedKeys, { action, reference: reference.trim(), title: title.trim() || undefined });
          else onSave(selectedKeys, { action });
        }}>保存归属</button>
      </div>
      {(action === "booth" || action === "merge") && <div className="row wrap">
        {action === "booth" && <input aria-label="BOOTH 商品号或链接" placeholder="BOOTH 商品号或链接" value={reference} onChange={(e) => setReference(e.target.value)} />}
        <input aria-label="新条目标题" placeholder={action === "merge" ? "新条目标题" : "新条目标题（可选）"} maxLength={300} value={title} onChange={(e) => setTitle(e.target.value)} />
      </div>}
      {action === "existing" && <div className="row wrap">
        <input aria-label="搜索已有条目" placeholder="搜索已有条目" value={query} onChange={(e) => { setQuery(e.target.value); setTargets([]); setItemId(""); }} onKeyDown={(e) => { if (e.key === "Enter" && !finding) void search(); }} />
        <button className="btn tiny" disabled={finding} onClick={() => void search()}>查找</button>
        <select aria-label="目标条目" value={itemId} onChange={(e) => setItemId(e.target.value)}>
          <option value="">请选择目标条目</option>
          {targets.map((target) => <option key={target.id} value={target.id}>{target.title} #{target.id}</option>)}
        </select>
        {findError && <span role="alert">{findError}</span>}
      </div>}
      <span className="hint">保存后，在变化清单中勾选要入库的文件。</span>
    </div>}
    {[...groups.entries()].map(([group, members]) => {
      const groupKeys = members.map(({ entry }) => entry.item_key).filter((key) => eligible.has(key));
      const needsReview = members.some(({ ownership }) => ownership.review && !ownership.confirmed);
      const first = members[0].ownership;
      const groupTitle = (first.confirmed ?? first.proposed).title;
      return <div className="scan-ownership-group" key={group}>
        <div className="row wrap">
          {editable && groupKeys.length > 1 && <input type="checkbox" aria-label={"选择本页分组 " + first.proposed.title}
            checked={groupKeys.every((key) => selected.includes(key))} onChange={(e) => toggle(groupKeys, e.target.checked)} />}
          <strong>{groupTitle}</strong>
          <span className="hint">{members.length} 个文件</span>
          {needsReview && <Badge tone="warn">待确认</Badge>}
        </div>
        {members.map(({ entry, ownership }) => {
          const target = ownership.confirmed ?? ownership.proposed;
          const paths = packages[entry.id];
          return <div className="scan-ownership-file" key={entry.id}>
            <div className="row wrap">
              {editable && eligible.has(entry.item_key) && <input type="checkbox" aria-label={"选择归属 " + entry.path.split(/[\\/]/).at(-1)}
                checked={selected.includes(entry.item_key)} onChange={(e) => toggle([entry.item_key], e.target.checked)} />}
              <span className="mono scan-ownership-path" title={entry.path}>{entry.path.split(/[\\/]/).at(-1)}</span>
              <span className="hint">{ownership.confirmed ? "已确认" : "拟归属"} {scanTargetLabel(target)}</span>
              {["zip", "7z", "rar"].includes(entry.container ?? "") && paths === undefined && <button className="btn tiny"
                disabled={loadingEvidence !== null} onClick={() => void evidence(entry)}>{loadingEvidence === entry.id ? "读取中" : "查看包内证据"}</button>}
            </div>
            {!!ownership.evidence.length && <div className="hint">{ownership.evidence.join(" · ")}</div>}
            {paths !== undefined && <div className="hint mono scan-ownership-path">{typeof paths === "string" ? paths : paths.join(" · ") || "可读取范围内没有包内条目。"}</div>}
          </div>;
        })}
      </div>;
    })}
  </section>;
}
