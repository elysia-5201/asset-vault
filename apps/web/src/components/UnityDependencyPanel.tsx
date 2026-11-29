import { useEffect, useState } from "react";
import { describeError, request } from "../api";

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
const kindLabel: Record<UnityDependencyKind, string> = {
  scene: "\u573a\u666f", prefab: "Prefab", material: "\u6750\u8d28", texture: "\u7eb9\u7406", shader: "Shader",
  model: "\u6a21\u578b", script: "\u811a\u672c", other: "\u5176\u4ed6",
};
const label = {
  savedUsage: "\u5df2\u4fdd\u5b58\u7684\u4f7f\u7528\u8bc1\u636e", loadingUsage: "\u6b63\u5728\u8bfb\u53d6\u5df2\u4fdd\u5b58\u7684\u4f7f\u7528\u8bc1\u636e\u2026",
  avatarAssociation: "\u76f8\u5173\u865a\u62df\u5f62\u8c61\uff08\u76ee\u5f55\u5173\u8054\uff09",
  incompleteScan: "\u4f7f\u7528\u626b\u63cf\u53ef\u80fd\u4e0d\u5b8c\u6574\uff1b\u672a\u5217\u51fa\u8bc1\u636e\u4e0d\u4ee3\u8868\u672a\u4f7f\u7528\u3002",
  loadout: "\u9884\u8bbe\u642d\u914d", planned: "\u8ba1\u5212\u4e2d", imported: "\u5df2\u5bfc\u5165", verified: "\u5df2\u9a8c\u8bc1",
  recordedImport: "\u5df2\u8bb0\u5f55\u7684\u5bfc\u5165", guidMatch: "GUID \u5339\u914d", scan: "\u626b\u63cf\u4e8e",
  cleanupUnknown: "\u6e05\u7406\u5224\u5b9a\uff1a\u672a\u77e5\u3002", dependencies: "Unity \u4f9d\u8d56", back: "\u8fd4\u56de",
  readingProject: "\u6b63\u5728\u8bfb\u53d6\u6253\u5f00\u7684 Unity \u9879\u76ee\u2026", materialsUsingShader: "\u4f7f\u7528\u6b64 Shader \u7684\u6750\u8d28",
  checkingMaterials: "\u6b63\u5728\u68c0\u67e5\u76f4\u63a5\u6750\u8d28\u5f15\u7528\u2026", complete: "\u5b8c\u6574", partial: "\u90e8\u5206\uff1b\u7ed3\u679c\u53ef\u80fd\u4e0d\u5b8c\u6574",
  noMaterialRefs: "\u5b8c\u6574\u626b\u63cf\u672a\u53d1\u73b0\u76f4\u63a5\u5f15\u7528\u6b64 Shader \u7684\u6750\u8d28\u3002",
};

export function UnityDependencyPanel({ projectPath, assetPath, itemId }: { projectPath?: string; assetPath?: string; itemId?: number }) {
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
  return <section className="unity-dependency-panel" aria-label="Asset dependencies">
    {itemId && <section aria-label="Recorded asset usage" className="unity-dependency-sources">
      <strong>{label.savedUsage}</strong>
      {reportError && <div role="alert" className="err">{reportError}</div>}
      {!report && !reportError && <div role="status" className="hint">{label.loadingUsage}</div>}
      {report && <>
        <div className="hint">{label.incompleteScan}</div>
        {report.avatarAssociations.map((row) => <div key={`a${row.avatarId}`} className="hint">{label.avatarAssociation}: {row.avatarName}</div>)}
        {report.loadouts.map((row, i) => <div key={`l${i}`} className="hint">{label.loadout} ({label[row.state]}): {row.avatarName} / {row.loadoutName}</div>)}
        {report.projectImports.map((row, i) => <div key={`i${i}`} className="hint">{label.recordedImport}: {row.projectName} · {row.importedAt}</div>)}
        {report.projectRefs.map((row, i) => <div key={`r${i}`} className="hint">{label.guidMatch}: {row.projectName} · {row.filePath} · {label.scan} {row.scannedAt}</div>)}
        <div role="status" className="hint">{label.cleanupUnknown}{report.safeCleanup.reason}</div>
      </>}
    </section>}
    {projectPath && assetPath && <>
      <div className="row wrap">
        <strong>{label.dependencies}</strong>
        {history.length > 0 && <button className="btn tiny" onClick={() => setHistory((value) => value.slice(0, -1))}>{label.back}</button>}
      </div>
      <div className="mono">{selected}</div>
      {loading && <div role="status" className="hint">{label.readingProject}</div>}
      {error && <div role="alert" className="err">{error}</div>}
      {graph && <>
        <div role="status" className="hint">Live Unity AssetDatabase evidence · {graph.complete ? label.complete : label.partial}</div>
        {nodes.length > 0 && <div className="row wrap">
          <button className="btn tiny" aria-pressed={filter === "all"} onClick={() => setFilter("all")}>All {nodes.length}</button>
          {[...counts].map(([kind, count]) => <button className="btn tiny" key={kind} aria-pressed={filter === kind} onClick={() => setFilter(kind)}>{kindLabel[kind]} {count}</button>)}
        </div>}
      {graph.truncated && <div className="hint" role="status">\u6700\u591a\u663e\u793a 300 \u6761\u3002\u8bf7\u6253\u5f00\u8d44\u4ea7\u67e5\u770b\u5176\u4f9d\u8d56\u3002</div>}
        {visible.map((node) => <div key={node.path} className="row wrap unity-dependency-row">
          <span className="badge muted">{kindLabel[node.kind]}</span>
          <span className="hint">{node.direct ? "Direct" : "Transitive"}</span>
          <button className="btn tiny mono unity-dependency-path" onClick={() => setHistory((value) => [...value, node.path])} title={"View dependencies of " + node.path}>{node.path}</button>
        </div>)}
        {!visible.length && <div className="hint">No dependencies found.</div>}
      </>}
      {/\.(shader|shadergraph|shadersubgraph)$/i.test(selected) && <section aria-label="Materials using this shader">
        <strong>{label.materialsUsingShader}</strong>
        {shaderUsersError && <div role="alert" className="err">{shaderUsersError}</div>}
        {!shaderUsers && !shaderUsersError && <div role="status" className="hint">{label.checkingMaterials}</div>}
        {shaderUsers && <>
          <div role="status" className="hint">{label.materialsUsingShader} · {shaderUsers.examinedAssets} / {shaderUsers.candidateAssets} · {shaderUsers.complete ? label.complete : "\u626b\u63cf\u4e0d\u5b8c\u6574\uff0c\u7ed3\u679c\u4e0d\u5b8c\u5168"}</div>
          {shaderUsers.nodes.map((node) => <div key={node.path} className="row wrap unity-dependency-row"><span className="badge muted">Material</span><span className="mono">{node.path}</span></div>)}
          {!shaderUsers.nodes.length && shaderUsers.complete && <div className="hint">{label.noMaterialRefs}</div>}
        </>}
      </section>}
    </>}
  </section>;
}

export function ItemDependencyPanel({ itemId }: { itemId: number }) {
  return <UnityDependencyPanel itemId={itemId} />;
}
