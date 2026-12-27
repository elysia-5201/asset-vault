import { useEffect, useState } from "react";
import { describeError, request } from "../api";
import { useDetailT } from "../i18n/modules/detail";

type UnityDependencyKind = "scene" | "prefab" | "material" | "texture" | "shader" | "model" | "script" | "other";
interface UnityDependencyNode { path: string; kind: UnityDependencyKind; direct: boolean }
interface UnityDependencyGraph { nodes: UnityDependencyNode[]; truncated: boolean; complete: boolean; evidence: "live-unity-assetdatabase" }
interface UnityReverseDependencyGraph { nodes: UnityDependencyNode[]; examinedAssets: number; candidateAssets: number; truncated: boolean; complete: boolean; evidence: "live-unity-assetdatabase" }
interface ItemDependencyReport {
  avatarAssociations: Array<{ avatarId: number; avatarName: string }>;
  projectRefs: Array<{ projectId: number; projectName: string; filePath: string; scannedAt: string }>;
  projectImports: Array<{ projectId: number; projectName: string; importedAt: string }>;
  loadouts: Array<{ avatarName: string; loadoutName: string; state: "planned" | "imported" | "verified" }>;
  safeCleanup: { conclusion: "unknown"; reason: string };
}

const DEFAULT_CLEANUP_REASON = "Project reference scan completeness is not persisted; empty evidence is not proof that this item is unused.";

export function UnityDependencyPanel({ projectPath, assetPath, itemId }: { projectPath?: string; assetPath?: string; itemId?: number }) {
  const td = useDetailT();
  const kindLabel: Record<UnityDependencyKind, string> = {
    scene: td("dep.kind.scene"), prefab: td("dep.kind.prefab"), material: td("dep.kind.material"),
    texture: td("dep.kind.texture"), shader: td("dep.kind.shader"), model: td("dep.kind.model"),
    script: td("dep.kind.script"), other: td("dep.kind.other"),
  };
  const stateLabel = {
    planned: td("dep.planned"), imported: td("dep.imported"), verified: td("dep.verified"),
  };
  const [history, setHistory] = useState<string[]>([]);
  const selected = history.at(-1) ?? assetPath ?? "";
  const [graph, setGraph] = useState<UnityDependencyGraph | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [filter, setFilter] = useState<UnityDependencyKind | "all">("all");
  const [report, setReport] = useState<ItemDependencyReport | null>(null);
  const [reportError, setReportError] = useState("");
  const [shaderUsers, setShaderUsers] = useState<UnityReverseDependencyGraph | null>(null);
  const [shaderUsersError, setShaderUsersError] = useState("");

  useEffect(() => {
    if (!itemId) { setReport(null); return; }
    const controller = new AbortController();
    setReport(null); setReportError("");
    void request<ItemDependencyReport>("GET", `/items/${itemId}/dependencies`, undefined, { signal: controller.signal })
      .then((value) => { if (!controller.signal.aborted) setReport(value); })
      .catch((cause) => { if (!controller.signal.aborted) setReportError(describeError(cause)); });
    return () => controller.abort();
  }, [itemId]);

  useEffect(() => {
    if (!projectPath || !assetPath) { setGraph(null); setLoading(false); return; }
    const controller = new AbortController();
    const query = new URLSearchParams({ path: projectPath, assetPath: selected });
    setLoading(true); setError(""); setGraph(null); setFilter("all");
    void request<UnityDependencyGraph>("GET", "/unity/dependencies?" + query, undefined, { signal: controller.signal })
      .then((value) => { if (!controller.signal.aborted) setGraph(value); })
      .catch((cause) => { if (!controller.signal.aborted) setError(describeError(cause)); })
      .finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [projectPath, assetPath, selected]);

  useEffect(() => {
    if (!projectPath || !assetPath || !/\.(shader|shadergraph|shadersubgraph)$/i.test(selected)) {
      setShaderUsers(null); setShaderUsersError(""); return;
    }
    const controller = new AbortController();
    const query = new URLSearchParams({ path: projectPath, assetPath: selected });
    setShaderUsers(null); setShaderUsersError("");
    void request<UnityReverseDependencyGraph>("GET", "/unity/dependents?" + query, undefined, { signal: controller.signal })
      .then((value) => { if (!controller.signal.aborted) setShaderUsers(value); })
      .catch((cause) => { if (!controller.signal.aborted) setShaderUsersError(describeError(cause)); });
    return () => controller.abort();
  }, [projectPath, assetPath, selected]);

  const nodes = graph?.nodes ?? [];
  const counts = new Map<UnityDependencyKind, number>();
  for (const node of nodes) counts.set(node.kind, (counts.get(node.kind) ?? 0) + 1);
  const visible = nodes.filter((node) => filter === "all" || node.kind === filter);
  return <section className="unity-dependency-panel" aria-label={td("dep.dependencies")}>
    {itemId && <section aria-label={td("dep.savedUsage")} className="unity-dependency-sources">
      <strong>{td("dep.savedUsage")}</strong>
      {reportError && <div role="alert" className="err">{reportError}</div>}
      {!report && !reportError && <div role="status" className="hint">{td("dep.loadingUsage")}</div>}
      {report && <>
        <div className="hint">{td("dep.incompleteScan")}</div>
        {report.avatarAssociations.map((row) => <div key={`a${row.avatarId}`} className="hint">{td("dep.avatarAssociation")}: {row.avatarName}</div>)}
        {report.loadouts.map((row, i) => <div key={`l${i}`} className="hint">{td("dep.loadout")} ({stateLabel[row.state]}): {row.avatarName} / {row.loadoutName}</div>)}
        {report.projectImports.map((row, i) => <div key={`i${i}`} className="hint">{td("dep.recordedImport")}: {row.projectName} · {row.importedAt}</div>)}
        {report.projectRefs.map((row, i) => <div key={`r${i}`} className="hint">{td("dep.guidMatch")}: {row.projectName} · {row.filePath} · {td("dep.scan")} {row.scannedAt}</div>)}
        <div role="status" className="hint">{td("dep.cleanupUnknown")}{report.safeCleanup.reason === DEFAULT_CLEANUP_REASON ? td("dep.cleanupReasonDefault") : report.safeCleanup.reason}</div>
      </>}
    </section>}
    {projectPath && assetPath && <>
      <div className="row wrap">
        <strong>{td("dep.dependencies")}</strong>
        {history.length > 0 && <button className="btn tiny" onClick={() => setHistory((value) => value.slice(0, -1))}>{td("dep.back")}</button>}
      </div>
      <div className="mono">{selected}</div>
      {loading && <div role="status" className="hint">{td("dep.readingProject")}</div>}
      {error && <div role="alert" className="err">{error}</div>}
      {graph && <>
        <div role="status" className="hint">{td("dep.liveEvidence")} · {graph.complete ? td("dep.complete") : td("dep.partial")}</div>
        {nodes.length > 0 && <div className="row wrap">
          <button className="btn tiny" aria-pressed={filter === "all"} onClick={() => setFilter("all")}>{td("dep.allCount", { count: nodes.length })}</button>
          {[...counts].map(([kind, count]) => <button className="btn tiny" key={kind} aria-pressed={filter === kind} onClick={() => setFilter(kind)}>{kindLabel[kind]} {count}</button>)}
        </div>}
      {graph.truncated && <div className="hint" role="status">{td("dep.truncatedHint")}</div>}
        {visible.map((node) => <div key={node.path} className="row wrap unity-dependency-row">
          <span className="badge muted">{kindLabel[node.kind]}</span>
          <span className="hint">{node.direct ? td("dep.direct") : td("dep.transitive")}</span>
          <button className="btn tiny mono unity-dependency-path" onClick={() => setHistory((value) => [...value, node.path])} title={td("dep.viewDepsOf", { path: node.path })}>{node.path}</button>
        </div>)}
        {!visible.length && <div className="hint">{td("dep.noneFound")}</div>}
      </>}
      {/\.(shader|shadergraph|shadersubgraph)$/i.test(selected) && <section aria-label={td("dep.materialsUsingShader")}>
        <strong>{td("dep.materialsUsingShader")}</strong>
        {shaderUsersError && <div role="alert" className="err">{shaderUsersError}</div>}
        {!shaderUsers && !shaderUsersError && <div role="status" className="hint">{td("dep.checkingMaterials")}</div>}
        {shaderUsers && <>
          <div role="status" className="hint">{td("dep.materialsUsingShader")} · {shaderUsers.examinedAssets} / {shaderUsers.candidateAssets} · {shaderUsers.complete ? td("dep.complete") : td("dep.scanIncomplete")}</div>
          {shaderUsers.nodes.map((node) => <div key={node.path} className="row wrap unity-dependency-row"><span className="badge muted">{kindLabel.material}</span><span className="mono">{node.path}</span></div>)}
          {!shaderUsers.nodes.length && shaderUsers.complete && <div className="hint">{td("dep.noMaterialRefs")}</div>}
        </>}
      </section>}
    </>}
  </section>;
}

export function ItemDependencyPanel({ itemId }: { itemId: number }) {
  return <UnityDependencyPanel itemId={itemId} />;
}
