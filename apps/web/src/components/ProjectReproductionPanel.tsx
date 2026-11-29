import { useEffect, useRef, useState } from "react";
import { basename } from "@core/pathnorm";
import {
  isReproductionPackagePath, REPRODUCTION_MANIFEST_BYTES, type ProjectReproductionManifest, type ProjectReproductionReport,
  type ReproductionFileCheck, type ReproductionItem, type ReproductionPackageCheck,
} from "@core/project-reproduction";
import { describeError, runProjectReproduction } from "../api";
import { formatDate } from "../util";
import type { WorkbenchFocus } from "../workbench-focus";
import { Badge, Spinner } from "./ui";

const FILE_STATES = {
  unchanged: "哈希一致", changed: "内容或导入设置已修改", present: "已定位 GUID", missing: "工程缺失",
  ambiguous: "重复 GUID", unknown: "待确认",
} satisfies Record<ReproductionFileCheck["state"], string>;
const PACKAGE_STATES = {
  exact: "安装包哈希一致", different: "同名安装包哈希不同", missing: "库内缺少对应版本", unknown: "安装包版本待确认",
} satisfies Record<ReproductionPackageCheck["state"], string>;
const ITEMS_PER_PAGE = 20;
const DETAILS_PER_PAGE = 40;

export function ProjectReproductionPanel({ path, onOpenItem, onRecover }: {
  path: string;
  onOpenItem: (id: number) => void;
  onRecover: (focus: WorkbenchFocus) => void;
}) {
  const [directory, setDirectory] = useState(path);
  const [selected, setSelected] = useState<File | null>(null);
  const [report, setReport] = useState<ProjectReproductionReport | null>(null);
  const [checkedPath, setCheckedPath] = useState("");
  const [page, setPage] = useState(0);
  const [busy, setBusy] = useState<"capture" | "compare" | null>(null);
  const [error, setError] = useState("");
  const active = useRef<AbortController | null>(null);
  const projectPath = directory.trim();
  useEffect(() => () => active.current?.abort(), []);

  async function run(compare: boolean) {
    if (active.current || !projectPath) return;
    const abort = new AbortController();
    active.current = abort;
    setBusy(compare ? "compare" : "capture");
    setError("");
    setPage(0);
    setReport(null);
    try {
      let manifest: ProjectReproductionManifest | undefined;
      if (compare) {
        if (!selected || selected.size > REPRODUCTION_MANIFEST_BYTES) throw new Error("请选择不超过 8 MB 的复现清单 JSON。");
        try { manifest = JSON.parse((await selected.text()).replace(/^\uFEFF/, "")); }
        catch { throw new Error("无法读取 JSON，请选择 AssetVault 导出的复现清单。"); }
      }
      if (abort.signal.aborted) return;
      const result = await runProjectReproduction(projectPath, manifest, abort.signal);
      if (!abort.signal.aborted) {
        setCheckedPath(projectPath);
        setReport(result);
      }
    } catch (err) {
      if (!abort.signal.aborted) setError(describeError(err));
    } finally {
      if (active.current === abort) {
        active.current = null;
        if (!abort.signal.aborted) setBusy(null);
      }
    }
  }

  function cancel() {
    active.current?.abort();
    active.current = null;
    setBusy(null);
  }

  function download() {
    if (!report?.created) return;
    const url = URL.createObjectURL(new Blob([JSON.stringify(report.manifest)], { type: "application/json" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = "assetvault-project-reproduction-" + report.manifest.capturedAt.slice(0, 10) + ".json";
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
  }

  async function chooseProjectDirectory() {
    try {
      const picked = await window.assetVaultDesktop?.chooseImportFolder?.(projectPath || undefined);
      if (picked) setDirectory(picked);
    } catch (err) { setError(describeError(err)); }
  }

  return <div className="project-reproduction">
    <div className="row wrap">
      <input className="reproduction-project-path" aria-label="Unity 工程目录" placeholder="Unity 工程目录"
        value={directory} onChange={(event) => setDirectory(event.target.value)} disabled={!!busy} />
      {window.assetVaultDesktop?.chooseImportFolder && <button className="btn" disabled={!!busy} onClick={() => void chooseProjectDirectory()}>选择工程目录</button>}
    </div>
    <div className="row wrap">
      <button className="btn primary" disabled={!projectPath || !!busy} onClick={() => void run(false)}>生成复现清单</button>
      {report?.created && <button className="btn" onClick={download}>下载 JSON</button>}
    </div>
    <div className="hint">按 AssetVault 已记录的导入和 GUID 建立基线。Unity 可以关闭，检查过程只读。</div>
    <fieldset className="reproduction-target" disabled={!!busy}>
      <legend>对比已保存的复现清单</legend>
      <div className="row wrap">
        <input aria-label="复现清单 JSON" type="file" accept=".json,application/json" onChange={(event) => setSelected(event.target.files?.[0] ?? null)} />
        <button className="btn" disabled={!selected || !projectPath} onClick={() => void run(true)}>核对目标工程</button>
      </div>
    </fieldset>
    {busy && <div className="row wrap" role="status">
      <Spinner /> {busy === "capture" ? "正在建立工程文件基线…" : "正在核对工程与素材库…"}
      <button className="btn tiny" onClick={cancel}>取消</button>
    </div>}
    {error && <div className="err" role="alert">{error}</div>}
    {report && <>
      <ReproductionSummary report={report} />
      {report.manifest.items.slice(page * ITEMS_PER_PAGE, (page + 1) * ITEMS_PER_PAGE).map((item, index) => {
        const result = report.items[page * ITEMS_PER_PAGE + index];
        return <ReproductionItemDetails key={item.uid + ":" + index} item={item} result={result} onOpenItem={onOpenItem}
          recoveryProject={report.created ? "" : checkedPath} onRecover={onRecover} />;
      })}
      <PageButtons page={page} size={ITEMS_PER_PAGE} total={report.items.length} onPage={setPage} />
    </>}
  </div>;
}

function ReproductionSummary({ report }: { report: ProjectReproductionReport }) {
  const { environment, manifest, created } = report;
  const sdkIds = [...new Set([...Object.keys(manifest.environment.sdk), ...Object.keys(environment.sdk)])];
  const unity = environment.unityVersion ?? "未确认";
  const versions = [
    { label: "Unity", before: manifest.environment.unityVersion ?? "未确认", after: unity },
    ...sdkIds.map((id) => ({ label: id, before: manifest.environment.sdk[id] ?? "未确认", after: environment.sdk[id] ?? "未确认" })),
  ];
  const counts = { missing: 0, moved: 0, changed: 0, ambiguous: 0, files: 0, exact: 0, packages: 0 };
  for (const item of report.items) {
    for (const file of item.files) {
      counts.files++;
      if (file.state === "missing" || file.state === "changed" || file.state === "ambiguous") counts[file.state]++;
      if (file.moved) counts.moved++;
    }
    for (const pkg of item.packages) {
      counts.packages++;
      if (pkg.state === "exact") counts.exact++;
    }
  }
  return <section className="project-inventory-file">
    <div className="row wrap"><strong>{manifest.projectName}</strong><span className="hint">基线 {formatDate(manifest.capturedAt)}</span></div>
    <div className="row wrap">
      {versions.map(({ label, before, after }) => <Badge key={label} tone={!created && before !== after ? "warn" : "muted"}>
        {label} · {before}{!created && before !== after && " → " + after}
      </Badge>)}
      {!sdkIds.length && <Badge tone="muted">VRChat SDK 版本未确认</Badge>}
    </div>
    <div className="hint">
      {report.items.length} 个素材 · {counts.files} 条 GUID · {counts.exact}/{counts.packages} 个安装包哈希一致
      {counts.missing > 0 && " · 工程缺失 " + counts.missing}
      {counts.moved > 0 && " · 已移动 " + counts.moved}
      {counts.changed > 0 && " · 内容或设置变化 " + counts.changed}
      {counts.ambiguous > 0 && " · 重复 GUID " + counts.ambiguous}
    </div>
    {!report.items.length && <div className="hint">AssetVault 尚无该工程的素材记录。清单只包含工程环境版本。</div>}
    {!report.scanComplete && <div className="hint">部分工程目录未能完整检查，无法确认的条目已标记为待确认。</div>}
    {report.hashLimited && <div className="hint">本次已达哈希读取上限，部分文件或安装包版本待确认。</div>}
  </section>;
}

function ReproductionItemDetails({ item, result, onOpenItem, recoveryProject, onRecover }: {
  item: ReproductionItem; result: ProjectReproductionReport["items"][number]; onOpenItem: (id: number) => void;
  recoveryProject: string; onRecover: (focus: WorkbenchFocus) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [page, setPage] = useState(0);
  const [locateError, setLocateError] = useState("");
  const start = page * DETAILS_PER_PAGE;
  const end = start + DETAILS_PER_PAGE;
  const missingByPackage = new Set<number>();
  if (recoveryProject) item.files.forEach((file, index) => {
    if (file.packageIndex !== null && result.files[index]?.state === "missing") missingByPackage.add(file.packageIndex);
  });
  async function reveal(assetId: number) {
    try {
      if (!await window.assetVaultDesktop?.revealLibraryFile?.(assetId)) throw new Error("本地安装包已不可用，请重新核对。");
      setLocateError("");
    } catch (err) { setLocateError(describeError(err)); }
  }
  return <section className="project-inventory-file">
    <div className="row wrap">
      <button className="btn tiny" aria-expanded={expanded} onClick={() => setExpanded((open) => !open)}>{expanded ? "收起" : "展开"}</button>
      <strong>{item.title}</strong>
      <span className="hint">{item.packages.length} 个安装包 · {item.files.length} 条 GUID</span>
      {result.itemId !== null && <button className="btn tiny" onClick={() => onOpenItem(result.itemId!)}>打开素材卡片</button>}
      {item.boothId && <a href={"https://booth.pm/items/" + item.boothId} target="_blank" rel="noopener noreferrer">BOOTH 商品页</a>}
    </div>
    {expanded && <div className="reproduction-records">
      {!item.packages.length && <span className="hint">没有保留该素材的安装包版本证据。</span>}
      {item.packages.slice(start, end).map((pkg, index) => {
        const check = result.packages[start + index];
        const local = check.state === "exact" ? check.local : undefined;
        const relPath = local && /\.unitypackage$/i.test(pkg.name) ? basename(local.path) : pkg.innerPath;
        const recovery = missingByPackage.has(start + index) && local && pkg.sha256
          && relPath && isReproductionPackagePath(relPath) && /\.unitypackage$/i.test(relPath)
          ? { assetId: local.assetId, relPath, sha256: pkg.sha256 } : null;
        return <div className="project-inventory-file" key={"package:" + (start + index)}>
          <div className="row wrap">
            <Badge tone={check.state === "exact" ? "ok" : "warn"}>{PACKAGE_STATES[check.state]}</Badge>
            <span>{pkg.name}{pkg.innerPath ? " › " + pkg.innerPath : ""}</span>
            {check.local && window.assetVaultDesktop?.revealLibraryFile && <button className="btn tiny"
              onClick={() => void reveal(check.local!.assetId)}>定位安装包</button>}
            {recovery && local && <button className="btn tiny primary" onClick={() => onRecover({
              itemId: local.itemId, title: item.title, assetIds: [local.assetId], units: [recovery],
              recovery: { projectPath: recoveryProject, source: recovery },
            })}>恢复预检</button>}
          </div>
          {pkg.sha256 && <span className="hint mono">SHA-256 · {pkg.sha256}</span>}
          {check.local && <span className="hint mono">{check.local.path}</span>}
        </div>;
      })}
      {locateError && <div className="err" role="alert">{locateError}</div>}
      {item.files.slice(Math.max(0, start - item.packages.length), Math.max(0, end - item.packages.length)).map((file, index) => {
        const check = result.files[Math.max(0, start - item.packages.length) + index];
        return <div className="project-inventory-file" key={file.guid}>
          <div className="row wrap">
            <Badge tone={check.state === "present" || check.state === "unchanged" ? "ok" : "warn"}>{FILE_STATES[check.state]}</Badge>
            {check.moved && <Badge tone="violet">已移动</Badge>}
            <span className="mono">{check.actualPath ?? file.path}</span>
          </div>
          {check.moved && <span className="hint mono">基线路径 · {file.path}</span>}
        </div>;
      })}
      <PageButtons page={page} size={DETAILS_PER_PAGE} total={item.packages.length + item.files.length} onPage={setPage} />
    </div>}
  </section>;
}

function PageButtons({ page, size, total, onPage }: { page: number; size: number; total: number; onPage: (page: number) => void }) {
  if (total <= size) return null;
  return <div className="row wrap">
    <button className="btn tiny" disabled={page === 0} onClick={() => onPage(page - 1)}>上一页</button>
    <span className="hint">{page * size + 1}–{Math.min(total, (page + 1) * size)} / {total}</span>
    <button className="btn tiny" disabled={(page + 1) * size >= total} onClick={() => onPage(page + 1)}>下一页</button>
  </div>;
}
