/**
 * 版本关系面板（import-precheck spec §8.2）。
 *
 * 只按已准路由读写：GET/POST/PATCH/DELETE /api/items/:id/version-links。
 * 人工建立的关系是 candidate（需确认），不冒充 proven；缺版本键/证据时显示「未知」，
 * 不写「已验证版本 / 确认是新版本 / 实时磁盘检查」。确认/更正/撤销都带 expectedVersion，
 * 409 明确提示「已被其他操作修改，请刷新」。
 */
import { useCallback, useEffect, useState } from "react";
import {
  ApiError, createVersionLink, deleteVersionLink, describeError, getItem, getVersionDiff, listVersionLinks, patchVersionLink,
  type VersionDiffReport,
  type VersionLinkBasis, type VersionLinkRelation, type VersionLinkState,
} from "../api";
import type { VersionLink } from "../types";
import { getVersionHistory, rollbackVersionHistory, type VersionHistoryEvent } from "../version-history-api";
import { tDetail, useDetailT } from "../i18n/modules/detail";
import { Badge, Section, Spinner } from "./ui";

const RELATION_KEY: Record<VersionLinkRelation, Parameters<typeof tDetail>[0]> = {
  a_newer: "version.relANewer", b_newer: "version.relBNewer", same: "version.relSame", companion: "version.relCompanion",
};
const BASIS_KEY: Record<VersionLinkBasis, Parameters<typeof tDetail>[0]> = {
  filename: "version.basisFilename", title: "version.basisTitle", manual: "version.basisManual",
};
const STATE_KEY: Record<VersionLinkState, Parameters<typeof tDetail>[0]> = {
  candidate: "version.stateCandidate", confirmed: "version.stateConfirmed", revoked: "version.stateRevoked",
};
const RELATIONS: VersionLinkRelation[] = ["a_newer", "b_newer", "same", "companion"];

function baseName(p: string): string {
  const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
  return i >= 0 ? p.slice(i + 1) : p;
}

function localTime(value: string | null | undefined): string {
  if (!value) return tDetail("version.unknown");
  const parsed = new Date(value);
  return Number.isNaN(parsed.getTime()) ? value : parsed.toLocaleString();
}

/** evidence 里的版本键：只认显式字符串；缺就「未知」，不猜、不把候选当已证实。 */
function versionKeysOf(evidence: unknown): { incoming: string | null; existing: string | null } {
  if (!evidence || typeof evidence !== "object") return { incoming: null, existing: null };
  const e = evidence as Record<string, unknown>;
  return {
    incoming: typeof e.incomingKey === "string" && e.incomingKey !== "" ? e.incomingKey : null,
    existing: typeof e.existingKey === "string" && e.existingKey !== "" ? e.existingKey : null,
  };
}

export function VersionLinksSection(props: {
  itemId: number;
  onToast?: (kind: "ok" | "bad" | "info", text: string) => void;
  onChanged?: () => void;
}) {
  const td = useDetailT();
  const [links, setLinks] = useState<VersionLink[]>([]);
  const [total, setTotal] = useState(0);
  const [assets, setAssets] = useState<{ id: number; path: string; originKey: "local" | "download" | "manual" }[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [form, setForm] = useState<{ a: string; b: string; relation: VersionLinkRelation }>({ a: "", b: "", relation: "a_newer" });
  const [editing, setEditing] = useState<{ id: number; relation: VersionLinkRelation } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<number | null>(null);
  const [diffs, setDiffs] = useState<Record<number, VersionDiffReport>>({});
  const [diffBusy, setDiffBusy] = useState<number | null>(null);
  const [history, setHistory] = useState<VersionHistoryEvent[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);

  const toast = (kind: "ok" | "bad" | "info", text: string) => props.onToast?.(kind, text);

  const load = useCallback(() => {
    setLoading(true); setError("");
    listVersionLinks(props.itemId)
      .then((res) => { setLinks(res.links); setTotal(res.total); })
      .catch((e) => setError(describeError(e)))
      .finally(() => setLoading(false));
    getVersionHistory(props.itemId).then((res) => setHistory(res.events)).catch(() => setHistory([]));
    // 资产列表只用于「新建候选」的下拉：读失败不影响已有关联的展示。
    getItem(props.itemId)
      .then((detail) => setAssets((detail.assets ?? []).map((a) => ({ id: a.id, path: a.path, originKey: a.discovered_by === "scan" || a.discovered_by === "watch" ? "local" : a.discovered_by === "download" ? "download" : "manual" }))))
      .catch(() => setAssets([]));
  }, [props.itemId]);

  useEffect(() => { load(); }, [load]);

  const originLabel = (originKey: "local" | "download" | "manual" | undefined) =>
    originKey === "local" ? td("version.originLocal")
      : originKey === "download" ? td("version.originDownload")
        : originKey === "manual" ? td("version.originManual")
          : td("version.unknownOrigin");

  /** 统一执行：409 明确「已被其他操作修改，请刷新」并重载（CAS 失败后本地 version 已过期）。 */
  const run = (key: string, p: Promise<unknown>, okText: string, onOk?: () => void) => {
    setBusy(key);
    p.then(() => { toast("ok", okText); onOk?.(); load(); props.onChanged?.(); })
      .catch((e) => {
        if (e instanceof ApiError && e.status === 409) {
          toast("bad", tDetail("version.conflict", { err: describeError(e) }));
          load();
        } else toast("bad", describeError(e));
      })
      .finally(() => setBusy(""));
  };

  const confirmLink = (l: VersionLink) =>
    run("confirm:" + l.id, patchVersionLink(props.itemId, l.id, { state: "confirmed", expectedVersion: l.version }), tDetail("version.confirmedToast", { id: l.id }));

  const revokeLink = (l: VersionLink) =>
    run("revoke:" + l.id, patchVersionLink(props.itemId, l.id, { state: "revoked", expectedVersion: l.version }), tDetail("version.revokedToast", { id: l.id }));

  const correctLink = (l: VersionLink) => {
    if (!editing || editing.id !== l.id) return;
    run("correct:" + l.id, patchVersionLink(props.itemId, l.id, { relation: editing.relation, expectedVersion: l.version }), tDetail("version.correctedToast", { id: l.id }));
    setEditing(null);
  };

  const removeLink = (l: VersionLink) => {
    setConfirmDelete(null);
    run("delete:" + l.id, deleteVersionLink(props.itemId, l.id), tDetail("version.deletedToast", { id: l.id }));
  };

  const compareLink = async (l: VersionLink) => {
    setDiffBusy(l.id);
    try {
      const report = await getVersionDiff(props.itemId, l.assets.a.id, l.assets.b.id);
      setDiffs((before) => ({ ...before, [l.id]: report }));
    }
    catch (e) { toast("bad", describeError(e)); }
    finally { setDiffBusy(null); }
  };

  const rollbackEvent = async (event: VersionHistoryEvent, link: VersionLink) => {
    if (!window.confirm(tDetail("version.confirmRollback"))) return;
    setBusy("rollback:" + event.id);
    try {
      await rollbackVersionHistory(props.itemId, event.id, link.version);
      toast("ok", tDetail("version.rolledBackToast"));
      load();
      props.onChanged?.();
    } catch (e) { toast("bad", describeError(e)); load(); }
    finally { setBusy(""); }
  };

  const a = Number(form.a);
  const b = Number(form.b);
  const canCreate = Number.isInteger(a) && a > 0 && Number.isInteger(b) && b > 0 && a !== b;

  const create = () => {
    if (!canCreate) { toast("bad", tDetail("version.pickTwoDifferent")); return; }
    run(
      "create",
      createVersionLink(props.itemId, { assetAId: a, assetBId: b, relation: form.relation, basis: "manual" }),
      tDetail("version.createdToast"),
      () => setForm((s) => ({ ...s, a: "", b: "" })),
    );
  };

  return (
    <Section
      title={<>{td("version.title")} {total > 0 && <Badge tone="muted">{total}</Badge>}</>}
      right={<button className="btn tiny" onClick={load} disabled={loading}>{loading ? "…" : td("version.refresh")}</button>}
    >
      {error && <div className="hint" style={{ color: "var(--bad)" }}>{error}</div>}
      {!loading && !error && links.length === 0 && (
        <div className="hint">{td("version.empty")}</div>
      )}
      {links.map((l) => {
        const keys = versionKeysOf(l.evidence);
        const diff = diffs[l.id]?.content;
        const originA = originLabel(assets.find((asset) => asset.id === l.assets.a.id)?.originKey);
        const originB = originLabel(assets.find((asset) => asset.id === l.assets.b.id)?.originKey);
        return (
          <div key={l.id} style={{ borderTop: "1px solid var(--line-soft)", padding: "6px 0" }}>
            <div className="row wrap" style={{ gap: "6px" }}>
              <Badge tone={l.state === "confirmed" ? "ok" : l.state === "revoked" ? "muted" : "warn"}>{td(STATE_KEY[l.state])}</Badge>
              <span className="mono" style={{ fontSize: "11px", wordBreak: "break-all" }}>
                {baseName(l.assets.a.path)} ↔ {baseName(l.assets.b.path)}
              </span>
              <span className="hint">{td("version.origins", { a: originA, b: originB })}</span>
              <span className="hint">#{l.id} · v{l.version}</span>
              <span className="spacer" />
              <button className="btn tiny" disabled={diffBusy !== null} onClick={() => void compareLink(l)}>{diffBusy === l.id ? <Spinner /> : td("version.compareContent")}</button>
              {l.state !== "confirmed" && (
                <button className="btn tiny" disabled={busy !== ""} onClick={() => confirmLink(l)}>{td("version.confirm")}</button>
              )}
              <button className="btn tiny" disabled={busy !== ""} onClick={() => setEditing({ id: l.id, relation: l.relation })}>{td("version.correct")}</button>
              {l.state !== "revoked" && (
                <button className="btn tiny" disabled={busy !== ""} onClick={() => revokeLink(l)}>{td("version.revoke")}</button>
              )}
              {confirmDelete === l.id
                ? <button className="btn tiny danger" disabled={busy !== ""} onClick={() => removeLink(l)}>{td("version.confirmDelete")}</button>
                : <button className="btn tiny danger" disabled={busy !== ""} onClick={() => setConfirmDelete(l.id)}>{td("version.deleteRecord")}</button>}
            </div>
            <div className="hint" style={{ marginTop: "2px" }}>
              {td("version.metaLine", {
                rel: td(RELATION_KEY[l.relation]),
                basis: td(BASIS_KEY[l.basis]),
                inc: keys.incoming ?? td("version.unknown"),
                ext: keys.existing ?? td("version.unknown"),
                pending: l.state === "candidate" ? td("version.needsConfirm") : "",
              })}
            </div>
            <div className="hint">{td("version.timesLine", { a: localTime(l.assets.a.mtime), b: localTime(l.assets.b.mtime), updated: localTime(l.updatedAt) })}</div>
            {diff?.kind === "unitypackage" && <div className="hint" style={{ marginTop: "3px" }}>
              {td("version.upDiffSummary", { a: diff.counts.a, b: diff.counts.b, added: diff.counts.added, removed: diff.counts.removed, pathChanged: diff.counts.pathChanged, samePath: diff.counts.samePath })}
              {" "}
              {td("version.upDiffContent", { changed: diff.counts.contentChanged, same: diff.counts.sameContent, unknown: diff.counts.unknownContent })}
              {Object.entries(diff.counts.byType).filter(([, c]) => c.added + c.removed + c.contentChanged > 0).map(([type, c]) => <div key={type}>{td("version.upDiffByType", { type, added: c.added, removed: c.removed, changed: c.contentChanged })}</div>)}
              {diff.truncated ? td("version.diffTruncated") : ""}
              {diff.entries.filter((entry) => entry.state !== "present_in_both").slice(0, 8).map((entry) => <div key={entry.guid} className="mono">{entry.state === "added" ? td("version.stateAdded") : entry.state === "removed" ? td("version.stateRemoved") : entry.contentChanged ? td("version.stateContentChanged") : td("version.statePathChanged")}: {entry.aPath ?? "∅"} → {entry.bPath ?? "∅"}</div>)}
            </div>}
            {diff?.kind === "signature" && <div className="hint" style={{ marginTop: "3px" }}>
              {td("version.sigDiff", { hash: String(diff.sameFileHash), struct: String(diff.sameStructure), guid: String(diff.sameGuidSet) })}
            </div>}
            {diff?.kind === "archive" && <div className="hint" style={{ marginTop: "3px" }}>
              {td("version.archDiffSummary", { added: diff.counts.added, removed: diff.counts.removed, sizeChanged: diff.counts.sizeChanged, contentChanged: diff.counts.contentChanged, sameContent: diff.counts.sameContent, unknownContent: diff.counts.unknownContent })}
              <div>{td("version.archDiffCats", { mat: diff.counts.byCategory.material.changed, tex: diff.counts.byCategory.texture.changed, model: diff.counts.byCategory.model.changed, hashed: diff.hashLimits.bytesHashed, limit: diff.hashLimits.totalSourceBytes })}</div>
              {(diff.truncatedA || diff.truncatedB || diff.hashLimits.budgetExceeded) && <div>{td("version.archDiffLimited")}</div>}
              {diff.entries.filter((entry) => entry.state !== "same" || entry.contentChanged === true || entry.nestedPackage).slice(0, 10).map((entry) => <div key={entry.path} className="mono">{entry.state === "added" ? td("version.stateAdded") : entry.state === "removed" ? td("version.stateRemoved") : entry.state === "size_changed" ? td("version.stateSizeChanged") : entry.contentChanged === true ? td("version.stateContentChanged") : entry.nestedPackage ? td("version.stateNestedPkg") : td("version.stateSame")}: {entry.path} · {entry.sizeA ?? "∅"} → {entry.sizeB ?? "∅"}{entry.contentHashStatus.startsWith("unknown") ? td("version.contentUnknownSuffix") : ""}</div>)}
              {diff.nestedPackages.length > 0 && <div>{td("version.nestedCompared", { count: diff.nestedPackages.length })}</div>}
            </div>}
            {editing?.id === l.id && (
              <div className="row wrap" style={{ marginTop: "3px" }}>
                <select value={editing.relation} onChange={(e) => setEditing({ id: l.id, relation: e.target.value as VersionLinkRelation })}>
                  {RELATIONS.map((r) => <option key={r} value={r}>{td(RELATION_KEY[r])}</option>)}
                </select>
                <button className="btn tiny" disabled={busy !== ""} onClick={() => correctLink(l)}>{td("version.saveCorrection")}</button>
                <button className="btn tiny" onClick={() => setEditing(null)}>{td("version.cancel")}</button>
              </div>
            )}
          </div>
        );
      })}
      <div className="row" style={{ marginTop: "8px" }}>
        <button className="btn tiny" onClick={() => setHistoryOpen((v) => !v)}>{historyOpen ? td("version.hideHistory") : td("version.showHistory", { count: history.length })}</button>
      </div>
      {historyOpen && history.map((event) => {
        const link = links.find((candidate) => candidate.id === event.linkId);
        return <div key={event.id} className="hint" style={{ borderTop: "1px solid var(--line-soft)", padding: "5px 0" }}>
          #{event.id} · {event.eventType === "created" ? td("version.eventCreated") : event.eventType === "rollback" ? td("version.eventRollback", { id: event.rollbackOf }) : td("version.eventUpdated")}
          · {localTime(event.changedAt)} · {baseName(event.assetAPath ?? "asset A")} ↔ {baseName(event.assetBPath ?? "asset B")}
          {link && event.eventType !== "rollback" && history.find((candidate) => candidate.linkId === event.linkId)?.id === event.id && <button className="btn tiny" style={{ marginLeft: "6px" }} disabled={busy !== ""} onClick={() => void rollbackEvent(event, link)}>{td("version.rollbackLatest")}</button>}
        </div>;
      })}
      <div className="row wrap" style={{ marginTop: "8px" }}>
        <span className="hint">{td("version.newCandidate")}</span>
        <select value={form.a} onChange={(e) => setForm((s) => ({ ...s, a: e.target.value }))}>
          <option value="">{td("version.assetA")}</option>
          {assets.map((x) => <option key={x.id} value={x.id}>#{x.id} [{originLabel(x.originKey)}] {baseName(x.path)}</option>)}
        </select>
        <select value={form.b} onChange={(e) => setForm((s) => ({ ...s, b: e.target.value }))}>
          <option value="">{td("version.assetB")}</option>
          {assets.map((x) => <option key={x.id} value={x.id}>#{x.id} [{originLabel(x.originKey)}] {baseName(x.path)}</option>)}
        </select>
        <select value={form.relation} onChange={(e) => setForm((s) => ({ ...s, relation: e.target.value as VersionLinkRelation }))}>
          {RELATIONS.map((r) => <option key={r} value={r}>{td(RELATION_KEY[r])}</option>)}
        </select>
        <button className="btn tiny" disabled={!canCreate || busy !== ""} onClick={create}>{busy === "create" ? <Spinner /> : td("version.createCandidate")}</button>
      </div>
      <div className="hint" style={{ marginTop: "3px" }}>{td("version.manualNote")}</div>
    </Section>
  );
}
