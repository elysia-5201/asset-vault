import { useEffect, useState } from "react";
import { cancelBackupRestore, createBackup, listBackups, preflightBackup, queueBackupRestore, restoreStatus, type BackupPreflight, type BackupRow } from "../backup-api";
import { API_BASE, describeError } from "../api";
import { useI18n } from "../i18n";
import { formatBytes } from "../util";

export function BackupPanel(props: { onToast: (kind: "ok" | "bad" | "info", text: string) => void }) {
  const { t, formatDateTime } = useI18n();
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
    <h4>{t("backup.title")}</h4>
    <div className="hint">{t("backup.hint")}</div>
    {restoreQueued && <div className="notice warn" style={{ marginTop: "6px" }}>
      {t("backup.queueRestoreBtn")}{restoreDate ? ` (${formatDateTime(restoreDate)})` : ""} · {t("backup.restartHint")}
      <button className="btn tiny" style={{ marginLeft: "8px" }} disabled={busy} onClick={() => void run(async () => {
        if (!window.confirm(t("backup.cancelRestoreBtn") + "?")) return;
        await cancelBackupRestore(); setCheck(null); props.onToast("info", t("backup.cancelRestoreBtn")); await refresh();
      })}>{t("backup.cancelRestoreBtn")}</button>
    </div>}
    <div className="row wrap" style={{ gap: "6px", marginTop: "8px" }}>
      <button className="btn" disabled={busy || restoreQueued} onClick={() => void run(async () => { const x = await createBackup(); props.onToast("ok", `${t("backup.nowBtn")} (${x.backup.id.slice(0, 8)})`); await refresh(); })}>{t("backup.nowBtn")}</button>
      <button className="btn tiny" disabled={busy} onClick={() => void refresh()}>{t("common.refresh")}</button>
    </div>
    {rows.map(row => <div className="row wrap" key={row.id} style={{ gap: "8px", padding: "5px 0", alignItems: "center" }}>
      <label className="row" style={{ gap: "6px", flex: 1 }}><input type="radio" name="restore-backup" checked={selected === row.id} onChange={() => { setSelected(row.id); setCheck(null); }} />
        <span>{formatDateTime(row.createdAt)} · {t("backup.mediaFiles", { count: row.mediaFiles })} · {formatBytes(row.mediaBytes + row.databaseBytes)}</span></label>
      <button className="btn tiny" disabled={busy || restoreQueued} onClick={() => { setSelected(row.id); void run(async () => setCheck(await preflightBackup(row.id))); }}>{t("backup.verifyBtn")}</button>
    </div>)}
    {!rows.length && <div className="hint" style={{ marginTop: "6px" }}>{t("backup.empty")}</div>}
    {check && check.backup.id === selected && <div className="hint" style={{ marginTop: "6px" }}>
      OK · {check.summary.items} items · {check.summary.assets} files · {check.summary.avatars} avatars · {check.summary.settings} settings
      <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
        <button className="btn danger" disabled={busy} onClick={() => {
          const confirmed = window.confirm(`${t("backup.queueRestoreBtn")} (${formatDateTime(check.backup.createdAt)})?`);
          if (!confirmed) return;
          void run(async () => { await queueBackupRestore(check.backup.id, check.confirmationToken); setCheck(null); props.onToast("info", t("backup.restartHint")); await refresh(); });
        }}>{t("backup.queueRestoreBtn")}</button>
        <span className="hint">{t("backup.restartHint")}</span>
      </div>
    </div>}
    {error && <div className="notice bad" style={{ marginTop: "6px" }}>{error}</div>}
    <div className="section" data-testid="catalog-export-panel" style={{ marginTop: "12px" }}>
      <h4>{t("backup.exportTitle")}</h4>
      <div className="hint">{t("backup.exportHint")}</div>
      <label className="chk" style={{ marginTop: "6px" }}>
        <input type="checkbox" checked={includeLocalPaths} onChange={e => setIncludeLocalPaths(e.target.checked)} />
        {t("backup.includePaths")}
      </label>
      <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
        {(["json", "csv"] as const).map(format => exportCatalog
          ? <button key={format} className="btn" disabled={busy} onClick={() => void run(async () => {
            if (await exportCatalog(format, includeLocalPaths)) props.onToast("ok", `${t("backup.exportTitle")}: ${format.toUpperCase()}`);
          })}>{t("backup.exportBtn", { format: format.toUpperCase() })}</button>
          : <a key={format} className="btn" download href={`${API_BASE}/export/catalog?format=${format}&includeLocalPaths=${includeLocalPaths ? "1" : "0"}`}>
            {t("backup.downloadBtn", { format: format.toUpperCase() })}
          </a>)}
      </div>
    </div>
  </div>;
}
