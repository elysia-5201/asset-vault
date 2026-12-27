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
import { tWorkbench, useWorkbenchT } from "../i18n/modules/workbench";

const FILE_STATE_KEYS = {
  unchanged: "repro.fileState.unchanged", changed: "repro.fileState.changed", present: "repro.fileState.present",
  missing: "repro.fileState.missing", ambiguous: "repro.fileState.ambiguous", unknown: "repro.fileState.unknown",
} as const satisfies Record<ReproductionFileCheck["state"], string>;
const PACKAGE_STATE_KEYS = {
  exact: "repro.pkgState.exact", different: "repro.pkgState.different", missing: "repro.pkgState.missing", unknown: "repro.pkgState.unknown",
} as const satisfies Record<ReproductionPackageCheck["state"], string>;
const ITEMS_PER_PAGE = 20;
const DETAILS_PER_PAGE = 40;

export function ProjectReproductionPanel({ path, onOpenItem, onRecover }: {
  path: string;
  onOpenItem: (id: number) => void;
  onRecover: (focus: WorkbenchFocus) => void;
}) {
  const tw = useWorkbenchT();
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
        if (!selected || selected.size > REPRODUCTION_MANIFEST_BYTES) throw new Error(tWorkbench("repro.errTooLarge"));
        try { manifest = JSON.parse((await selected.text()).replace(/^\uFEFF/, "")); }
        catch { throw new Error(tWorkbench("repro.errInvalidJson")); }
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
      <input className="reproduction-project-path" aria-label={tw("repro.projectDir")} placeholder={tw("repro.projectDir")}
        value={directory} onChange={(event) => setDirectory(event.target.value)} disabled={!!busy} />
      {window.assetVaultDesktop?.chooseImportFolder && <button className="btn" disabled={!!busy} onClick={() => void chooseProjectDirectory()}>{tw("repro.chooseDir")}</button>}
    </div>
    <div className="row wrap">
      <button className="btn primary" disabled={!projectPath || !!busy} onClick={() => void run(false)}>{tw("repro.generate")}</button>
      {report?.created && <button className="btn" onClick={download}>{tw("repro.downloadJson")}</button>}
    </div>
    <div className="hint">{tw("repro.baselineHint")}</div>
    <fieldset className="reproduction-target" disabled={!!busy}>
      <legend>{tw("repro.compareLegend")}</legend>
      <div className="row wrap">
        <input aria-label={tw("repro.manifestJsonLabel")} type="file" accept=".json,application/json" onChange={(event) => setSelected(event.target.files?.[0] ?? null)} />
        <button className="btn" disabled={!selected || !projectPath} onClick={() => void run(true)}>{tw("repro.verifyTarget")}</button>
      </div>
    </fieldset>
    {busy && <div className="row wrap" role="status">
      <Spinner /> {busy === "capture" ? tw("repro.capturing") : tw("repro.comparing")}
      <button className="btn tiny" onClick={cancel}>{tw("repro.cancel")}</button>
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
  const tw = useWorkbenchT();
  const { environment, manifest, created } = report;
  const sdkIds = [...new Set([...Object.keys(manifest.environment.sdk), ...Object.keys(environment.sdk)])];
  const unity = environment.unityVersion ?? tw("repro.unverified");
  const versions = [
    { label: "Unity", before: manifest.environment.unityVersion ?? tw("repro.unverified"), after: unity },
    ...sdkIds.map((id) => ({ label: id, before: manifest.environment.sdk[id] ?? tw("repro.unverified"), after: environment.sdk[id] ?? tw("repro.unverified") })),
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
    <div className="row wrap"><strong>{manifest.projectName}</strong><span className="hint">{tw("repro.baselineDate", { date: formatDate(manifest.capturedAt) })}</span></div>
    <div className="row wrap">
      {versions.map(({ label, before, after }) => <Badge key={label} tone={!created && before !== after ? "warn" : "muted"}>
        {label} · {before}{!created && before !== after && " → " + after}
      </Badge>)}
      {!sdkIds.length && <Badge tone="muted">{tw("repro.sdkUnknown")}</Badge>}
    </div>
    <div className="hint">
      {tw("repro.summaryCounts", { items: report.items.length, files: counts.files, exact: counts.exact, packages: counts.packages })}
      {counts.missing > 0 && tw("repro.summaryMissing", { count: counts.missing })}
      {counts.moved > 0 && tw("repro.summaryMoved", { count: counts.moved })}
      {counts.changed > 0 && tw("repro.summaryChanged", { count: counts.changed })}
      {counts.ambiguous > 0 && tw("repro.summaryAmbiguous", { count: counts.ambiguous })}
    </div>
    {!report.items.length && <div className="hint">{tw("repro.noRecords")}</div>}
    {!report.scanComplete && <div className="hint">{tw("repro.scanIncomplete")}</div>}
    {report.hashLimited && <div className="hint">{tw("repro.hashLimited")}</div>}
  </section>;
}

function ReproductionItemDetails({ item, result, onOpenItem, recoveryProject, onRecover }: {
  item: ReproductionItem; result: ProjectReproductionReport["items"][number]; onOpenItem: (id: number) => void;
  recoveryProject: string; onRecover: (focus: WorkbenchFocus) => void;
}) {
  const tw = useWorkbenchT();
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
      if (!await window.assetVaultDesktop?.revealLibraryFile?.(assetId)) throw new Error(tWorkbench("repro.localMissing"));
      setLocateError("");
    } catch (err) { setLocateError(describeError(err)); }
  }
  return <section className="project-inventory-file">
    <div className="row wrap">
      <button className="btn tiny" aria-expanded={expanded} onClick={() => setExpanded((open) => !open)}>{expanded ? tw("repro.collapse") : tw("repro.expand")}</button>
      <strong>{item.title}</strong>
      <span className="hint">{tw("repro.itemCounts", { packages: item.packages.length, files: item.files.length })}</span>
      {result.itemId !== null && <button className="btn tiny" onClick={() => onOpenItem(result.itemId!)}>{tw("repro.openCard")}</button>}
      {item.boothId && <a href={"https://booth.pm/items/" + item.boothId} target="_blank" rel="noopener noreferrer">{tw("repro.boothPage")}</a>}
    </div>
    {expanded && <div className="reproduction-records">
      {!item.packages.length && <span className="hint">{tw("repro.noPkgEvidence")}</span>}
      {item.packages.slice(start, end).map((pkg, index) => {
        const check = result.packages[start + index];
        const local = check.state === "exact" ? check.local : undefined;
        const relPath = local && /\.unitypackage$/i.test(pkg.name) ? basename(local.path) : pkg.innerPath;
        const recovery = missingByPackage.has(start + index) && local && pkg.sha256
          && relPath && isReproductionPackagePath(relPath) && /\.unitypackage$/i.test(relPath)
          ? { assetId: local.assetId, relPath, sha256: pkg.sha256 } : null;
        return <div className="project-inventory-file" key={"package:" + (start + index)}>
          <div className="row wrap">
            <Badge tone={check.state === "exact" ? "ok" : "warn"}>{tw(PACKAGE_STATE_KEYS[check.state])}</Badge>
            <span>{pkg.name}{pkg.innerPath ? " › " + pkg.innerPath : ""}</span>
            {check.local && window.assetVaultDesktop?.revealLibraryFile && <button className="btn tiny"
              onClick={() => void reveal(check.local!.assetId)}>{tw("repro.revealPkg")}</button>}
            {recovery && local && <button className="btn tiny primary" onClick={() => onRecover({
              itemId: local.itemId, title: item.title, assetIds: [local.assetId], units: [recovery],
              recovery: { projectPath: recoveryProject, source: recovery },
            })}>{tw("repro.recoverPrecheck")}</button>}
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
            <Badge tone={check.state === "present" || check.state === "unchanged" ? "ok" : "warn"}>{tw(FILE_STATE_KEYS[check.state])}</Badge>
            {check.moved && <Badge tone="violet">{tw("repro.movedBadge")}</Badge>}
            <span className="mono">{check.actualPath ?? file.path}</span>
          </div>
          {check.moved && <span className="hint mono">{tw("repro.baselinePath", { path: file.path })}</span>}
        </div>;
      })}
      <PageButtons page={page} size={DETAILS_PER_PAGE} total={item.packages.length + item.files.length} onPage={setPage} />
    </div>}
  </section>;
}

function PageButtons({ page, size, total, onPage }: { page: number; size: number; total: number; onPage: (page: number) => void }) {
  const tw = useWorkbenchT();
  if (total <= size) return null;
  return <div className="row wrap">
    <button className="btn tiny" disabled={page === 0} onClick={() => onPage(page - 1)}>{tw("repro.prevPage")}</button>
    <span className="hint">{page * size + 1}–{Math.min(total, (page + 1) * size)} / {total}</span>
    <button className="btn tiny" disabled={(page + 1) * size >= total} onClick={() => onPage(page + 1)}>{tw("repro.nextPage")}</button>
  </div>;
}
