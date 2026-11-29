import { useEffect, useState } from "react";
import { cancelBackupRestore, createBackup, listBackups, preflightBackup, queueBackupRestore, restoreStatus, type BackupPreflight, type BackupRow } from "../backup-api";
import { API_BASE, describeError } from "../api";
import { formatBytes } from "../util";

export function BackupPanel(props: { onToast: (kind: "ok" | "bad" | "info", text: string) => void }) {
  const [rows, setRows] = useState<BackupRow[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [selected, setSelected] = useState("");
  const [check, setCheck] = useState<BackupPreflight | null>(null);
  const [restoreQueued, setRestoreQueued] = useState(false);
  const [restoreDate, setRestoreDate] = useState("");
  const [includeLocalPaths, setIncludeLocalPaths] = useState(false);
  const exportCatalog = window.assetVaultDesktop?.exportCatalog;
  const refresh = () => Promise.all([listBackups(), restoreStatus()]).then(([x, r]) => {
    setRows(x.backups); setRestoreQueued(r.queued); setRestoreDate(r.queuedAt ?? "");
  }).catch(e => setError(describeError(e)));
  useEffect(() => { void refresh(); }, []);
  const run = async (fn: () => Promise<void>) => { setBusy(true); setError(""); try { await fn(); } catch (e) { setError(describeError(e)); } finally { setBusy(false); } };
  return <div className="section" data-testid="backup-panel">
    <h4>备份与恢复</h4>
    <div className="hint">备份包含一致的数据库快照、托管图片、元数据和设置，保存在应用数据目录中，与恢复的数据分开放置。复制完整备份文件夹可迁移到另一安装。恢复会在重启 AssetVault 后生效，当前数据会保留。</div>
    {restoreQueued && <div className="notice warn" style={{ marginTop: "6px" }}>
      已排队恢复{restoreDate ? `（${new Date(restoreDate).toLocaleString()}）` : ""}。重启后将应用恢复。
      <button className="btn tiny" style={{ marginLeft: "8px" }} disabled={busy} onClick={() => void run(async () => {
        if (!window.confirm("取消已排队的恢复？当前数据将继续使用。")) return;
        await cancelBackupRestore(); setCheck(null); props.onToast("info", "已取消排队的恢复。"); await refresh();
      })}>取消恢复</button>
    </div>}
    <div className="row wrap" style={{ gap: "6px", marginTop: "8px" }}>
      <button className="btn" disabled={busy || restoreQueued} onClick={() => void run(async () => { const x = await createBackup(); props.onToast("ok", `已创建备份（${x.backup.id.slice(0, 8)}）`); await refresh(); })}>立即备份</button>
      <button className="btn tiny" disabled={busy} onClick={() => void refresh()}>刷新</button>
    </div>
    {rows.map(row => <div className="row wrap" key={row.id} style={{ gap: "8px", padding: "5px 0", alignItems: "center" }}>
      <label className="row" style={{ gap: "6px", flex: 1 }}><input type="radio" name="restore-backup" checked={selected === row.id} onChange={() => { setSelected(row.id); setCheck(null); }} />
        <span>{new Date(row.createdAt).toLocaleString()} · {row.mediaFiles} 个媒体文件 · {formatBytes(row.mediaBytes + row.databaseBytes)}</span></label>
      <button className="btn tiny" disabled={busy || restoreQueued} onClick={() => { setSelected(row.id); void run(async () => setCheck(await preflightBackup(row.id))); }}>校验备份</button>
    </div>)}
    {!rows.length && <div className="hint" style={{ marginTop: "6px" }}>还没有备份。</div>}
    {check && check.backup.id === selected && <div className="hint" style={{ marginTop: "6px" }}>
      备份校验通过 · {check.summary.items} 个条目 · {check.summary.assets} 个文件 · {check.summary.avatars} 个头像 · {check.summary.settings} 项设置
      <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
        <button className="btn danger" disabled={busy} onClick={() => {
          const confirmed = window.confirm(`恢复 ${new Date(check.backup.createdAt).toLocaleString()} 的备份？下次重启后将替换数据库和托管图片，当前数据会保留。`);
          if (!confirmed) return;
          void run(async () => { await queueBackupRestore(check.backup.id, check.confirmationToken); setCheck(null); props.onToast("info", "已排队恢复，请重启 AssetVault 后应用。"); await refresh(); });
        }}>排队恢复</button>
        <span className="hint">需重启后生效</span>
      </div>
    </div>}
    {error && <div className="notice bad" style={{ marginTop: "6px" }}>{error}</div>}
    <div className="section" data-testid="catalog-export-panel" style={{ marginTop: "12px" }}>
      <h4>导出目录</h4>
      <div className="hint">下载可携带的目录元数据，不包含图片或素材文件本体；完整文件备份请使用上面的“立即备份”。</div>
      <label className="chk" style={{ marginTop: "6px" }}>
        <input type="checkbox" checked={includeLocalPaths} onChange={e => setIncludeLocalPaths(e.target.checked)} />
        包含本机文件路径（默认省略）
      </label>
      <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
        {(["json", "csv"] as const).map(format => exportCatalog
          ? <button key={format} className="btn" disabled={busy} onClick={() => void run(async () => {
            if (await exportCatalog(format, includeLocalPaths)) props.onToast("ok", `已导出 ${format.toUpperCase()} 目录`);
          })}>导出 {format.toUpperCase()}…</button>
          : <a key={format} className="btn" download href={`${API_BASE}/export/catalog?format=${format}&includeLocalPaths=${includeLocalPaths ? "1" : "0"}`}>
            下载 {format.toUpperCase()}
          </a>)}
      </div>
    </div>
  </div>;
}
