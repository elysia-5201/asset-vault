import type { ScanJobProgress } from "@core/contracts";
import { useImportScanT } from "../i18n/modules/import_scan";

const LABEL_KEYS: Record<ScanJobProgress["phase"], "scanProgress.walk" | "scanProgress.verify" | "scanProgress.classify" | "scanProgress.commit" | "scanProgress.apply" | "scanProgress.index"> = {
  walk: "scanProgress.walk",
  verify: "scanProgress.verify",
  classify: "scanProgress.classify",
  commit: "scanProgress.commit",
  apply: "scanProgress.apply",
  index: "scanProgress.index",
};

export function ScanProgress({ value }: { value: ScanJobProgress }) {
  const ti = useImportScanT();
  const label = ti(LABEL_KEYS[value.phase]);
  const total = value.phase === "apply" && value.totalFiles && value.totalFiles > 0 ? value.totalFiles : undefined;
  return <div className="scan-live-progress" role="status">
    <div className="row wrap">
      <strong>{label}</strong>
      <span>{total ? ti("scanProgress.filesOf", { files: value.files, total }) : ti("scanProgress.files", { files: value.files })}</span>
      {value.dirs > 0 && <span>{ti("scanProgress.dirs", { dirs: value.dirs })}</span>}
      {!!value.skipped && <span>{ti("scanProgress.skipped", { skipped: value.skipped })}</span>}
      {!!value.errors && <span>{ti("scanProgress.errors", { errors: value.errors })}</span>}
      {value.remainingTasks !== undefined && <span>{ti("scanProgress.remaining", { count: value.remainingTasks })}</span>}
    </div>
    <div className="hint mono scan-live-path" title={value.path}>{value.path}</div>
    {total !== undefined && <progress aria-label={label} max={total} value={Math.min(total, value.files)} />}
  </div>;
}
