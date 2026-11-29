import type { ScanJobProgress } from "@core/contracts";

const labels: Record<ScanJobProgress["phase"], string> = {
  walk: "检查目录", verify: "核对变动路径", classify: "比对库内记录",
  commit: "保存预览", apply: "应用文件变化", index: "后台解析",
};

export function ScanProgress({ value }: { value: ScanJobProgress }) {
  const total = value.phase === "apply" && value.totalFiles && value.totalFiles > 0 ? value.totalFiles : undefined;
  return <div className="scan-live-progress" role="status">
    <div className="row wrap">
      <strong>{labels[value.phase]}</strong>
      <span>{total ? `${value.files} / ${total} 个文件` : `${value.files} 个文件`}</span>
      {value.dirs > 0 && <span>{value.dirs} 个目录</span>}
      {!!value.skipped && <span>跳过 {value.skipped}</span>}
      {!!value.errors && <span>读取失败 {value.errors}</span>}
      {value.remainingTasks !== undefined && <span>剩余 {value.remainingTasks} 项解析任务</span>}
    </div>
    <div className="hint mono scan-live-path" title={value.path}>{value.path}</div>
    {total !== undefined && <progress aria-label={labels[value.phase]} max={total} value={Math.min(total, value.files)} />}
  </div>;
}
