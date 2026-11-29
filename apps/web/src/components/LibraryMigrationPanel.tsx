import { useEffect, useState } from "react";
import { describeError } from "../api";
import { applyLibraryMigration, listMigrationRoots, previewLibraryMigration, type MigrationPreview, type MigrationRoot } from "../library-migration-api";
import { formatBytes, shortenPath } from "../util";

export function LibraryMigrationPanel(props: { onClose: () => void; onChanged: () => void }) {
  const [directory, setDirectory] = useState("");
  const [roots, setRoots] = useState<MigrationRoot[]>([]);
  const [sourceRootId, setSourceRootId] = useState(0);
  const [preview, setPreview] = useState<MigrationPreview | null>(null);
  const [selected, setSelected] = useState<number[]>([]);
  const [result, setResult] = useState<{ applied: number; failed: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => { void listMigrationRoots().then(({ roots: rows }) => {
    setRoots(rows); setSourceRootId(rows.find(root => root.enabled === 1)?.id ?? rows[0]?.id ?? 0);
  }).catch(e => setError(describeError(e))); }, []);

  const runPreview = async () => {
    setBusy(true); setError(""); setPreview(null); setResult(null);
    try {
      const p = await previewLibraryMigration(sourceRootId, directory.trim());
      setPreview(p); setSelected(p.candidates.map(row => row.assetId));
    } catch (e) { setError(describeError(e)); }
    finally { setBusy(false); }
  };
  const apply = async () => {
    if (!preview || selected.length === 0) return;
    if (!window.confirm(`將 ${selected.length} 個已校驗文件记录重新绑定到目标目录？不会移动或修改任何磁盘文件。`)) return;
    setBusy(true); setError("");
    try {
      const r = await applyLibraryMigration(preview.previewId, selected);
      setResult({ applied: r.applied, failed: r.failed });
      props.onChanged();
      if (r.remainingCandidates > 0 || preview.truncated) await runPreview();
      else setPreview(null);
    } catch (e) { setError(describeError(e)); }
    finally { setBusy(false); }
  };
  const toggle = (id: number) => setSelected(current => current.includes(id) ? current.filter(x => x !== id) : [...current, id]);

  return <div className="backdrop" onClick={() => { if (!busy) props.onClose(); }}>
    <div className="drawer project-inventory-dialog" role="dialog" aria-modal="true" aria-labelledby="migration-title" onClick={e => e.stopPropagation()}>
      <div className="drawer-head">
        <h3 id="migration-title">迁移素材库</h3>
        <button className="btn" data-dialog-close disabled={busy} onClick={props.onClose}>关闭</button>
      </div>
      <div className="library-health-body">
        <p className="hint">先把源磁盘上的素材复制到目标目录，保持目录结构不变。预览会按相对路径匹配，并校验目标文件 SHA-256 与数据库记录一致。应用只重新绑定记录，不会移动或删除旧文件。</p>
        <label className="hint" style={{ display: "block", marginBottom: "4px" }}>源库目录</label>
        <select style={{ width: "100%", marginBottom: "8px" }} value={sourceRootId} onChange={e => setSourceRootId(Number(e.target.value))} disabled={busy || roots.length === 0}>
          {roots.map(root => <option key={root.id} value={root.id}>{root.path}{root.enabled !== 1 ? "（已停用）" : ""}</option>)}
        </select>
        {!roots.length && <p className="hint">没有已登记的源库目录。请先在设置中添加旧库根目录。</p>}
        <label className="hint" style={{ display: "block", marginBottom: "4px" }}>目标素材目录</label>
        <div className="row wrap" style={{ gap: "6px" }}>
          <input style={{ flex: 1, minWidth: "240px" }} value={directory} onChange={e => setDirectory(e.target.value)} placeholder="例如 D:\\AssetVault-Library" />
          <button className="btn primary" disabled={busy || !sourceRootId || !directory.trim()} onClick={() => void runPreview()}>{busy ? "正在处理…" : "预览迁移"}</button>
        </div>
        {error && <p className="notice bad" role="alert" style={{ marginTop: "8px" }}>{error}</p>}
        {result && <p className="notice ok" role="status" style={{ marginTop: "8px" }}>已重新绑定 {result.applied} 个记录；失败 {result.failed} 个。文件仍在原位置。</p>}
        {preview && <div style={{ marginTop: "12px" }}>
          <div className="hint">扫描 {preview.visited} 项，校验 {preview.hashed} 个文件；发现 {preview.available} 个唯一匹配，歧义或已登记目标 {preview.ambiguous} 组，跳过 {preview.skipped} 项。</div>
          {(preview.truncated || preview.available > preview.candidates.length) && <div className="notice warn" style={{ marginTop: "6px" }}>本次最多显示 {preview.applyLimit} 个匹配项。应用后可再次预览剩余记录。</div>}
          {preview.candidates.length > 0 ? <>
            <div className="row wrap" style={{ gap: "8px", margin: "8px 0" }}>
              <button className="btn tiny" disabled={busy} onClick={() => setSelected(preview.candidates.map(row => row.assetId))}>全选唯一匹配</button>
              <button className="btn tiny" disabled={busy} onClick={() => setSelected([])}>清空选择</button>
              <span className="hint">已选 {selected.length} / {preview.candidates.length}</span>
            </div>
            <div className="library-health-results">
              {preview.candidates.map(row => <label className="row" key={row.assetId} style={{ gap: "8px", padding: "5px 0", alignItems: "flex-start" }}>
                <input type="checkbox" checked={selected.includes(row.assetId)} onChange={() => toggle(row.assetId)} />
                <span style={{ minWidth: 0, flex: 1 }}>
                  <strong>{row.title || `项目 #${row.itemId}`}</strong> · {formatBytes(row.size)}
                  <span className="hint"> · {row.sourceUnavailable ? "旧文件不可用" : "旧文件仍可读取，保留原件"}</span>
                  <div className="hint mono" title={row.oldPath}>{shortenPath(row.oldPath, 90)}</div>
                  <div className="hint mono" title={row.newPath}>→ {shortenPath(row.newPath, 90)}</div>
                </span>
              </label>)}
            </div>
            <button className="btn primary" style={{ marginTop: "8px" }} disabled={busy || selected.length === 0} onClick={() => void apply()}>重新绑定所选记录</button>
          </> : <p className="hint" style={{ marginTop: "8px" }}>没有可安全自动匹配的缺失记录。歧义项和已登记目标不会自动改绑。</p>}
        </div>}
      </div>
    </div>
  </div>;
}
