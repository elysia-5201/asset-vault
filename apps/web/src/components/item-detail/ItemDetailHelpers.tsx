import { useEffect, useState, type ReactNode } from "react";
import { describeError, listImportPlans, request } from "../../api";
import type { AssetRow, DuplicateFileDiff, DuplicateLevel, ImportPlan, ItemDependencyReport } from "../../types";
import { formatBytes, shortenPath } from "../../util";
import { ArchiveView } from "../ArchiveView";
import { ImportResult } from "../AvatarWorkbench";
import { Section, Spinner } from "../ui";
import { useI18n } from "../../i18n";
import { tDetail, useDetailT } from "../../i18n/modules/detail";

export function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

/** 「疑似重复」的 level 徽章文案 / 色调（契约：exact | same-content | near）。 */
export const DUP_LEVEL_KEY: Record<DuplicateLevel, Parameters<typeof tDetail>[0]> = {
  exact: "dup.exact",
  "same-content": "dup.sameContent",
  near: "dup.near",
};
export const DUP_LEVEL_TONE: Record<DuplicateLevel, "bad" | "warn" | "muted"> = {
  exact: "bad",
  "same-content": "warn",
  near: "muted",
};

/** 差异三组里的一组：最多铺 10 条，其余折成 "+N 更多"（避免大包差异把面板淹掉）。 */
export function DiffGroup(props: { label: string; items: DuplicateFileDiff[] }) {
  const td = useDetailT();
  if (!props.items.length) return null;
  const shown = props.items.slice(0, 10);
  return (
    <div>
      <div className="k">{props.label} {props.items.length}</div>
      {shown.map((x, i) => (
        <div className="dup-file" key={props.label + i + x.path} title={x.path}>
          <span className="p">{shortenPath(x.path, 64)}</span>
          <span className="sz">{formatBytes(x.size)}</span>
        </div>
      ))}
      {props.items.length > shown.length && <div className="hint">{td("dup.moreCount", { count: props.items.length - shown.length })}</div>}
    </div>
  );
}

export function DetailDisclosure({ label, meta, children, onOpen, defaultOpen = false }: {
  label: ReactNode; meta?: ReactNode; children: ReactNode; onOpen?: () => void; defaultOpen?: boolean;
}) {
  const [opened, setOpened] = useState(defaultOpen);
  return (
    <details className="detail-disclosure" open={defaultOpen || undefined} onToggle={(event) => {
      if (event.currentTarget.open && !opened) {
        setOpened(true);
        onOpen?.();
      }
    }}>
      <summary>
        {label}
        {meta != null && <span className="detail-disclosure-meta">{meta}</span>}
      </summary>
      {opened && <div className="detail-disclosure-body">{children}</div>}
    </details>
  );
}

export function ItemRecycleCheck({ itemId, disabled, onConfirm, buttonClass = "btn tiny danger", label }: {
  itemId: number;
  disabled: boolean;
  onConfirm: (force: boolean) => void;
  buttonClass?: string;
  label?: string;
}) {
  const { t } = useI18n();
  const td = useDetailT();
  const [usage, setUsage] = useState<ItemDependencyReport>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");

  async function checkDependencies() {
    setPending(true);
    setError("");
    try {
      setUsage(await request<ItemDependencyReport>("GET", `/items/${itemId}/dependencies`));
    } catch (err) {
      setError(describeError(err));
    } finally {
      setPending(false);
    }
  }

  const projectCount = usage ? new Set([...usage.projectRefs, ...usage.projectImports].map((entry) => entry.projectId)).size : 0;
  const loadoutCount = usage?.loadouts.length ?? 0;
  const blocked = projectCount > 0 || loadoutCount > 0;

  return <div>
    {!usage && <button type="button" className={buttonClass} disabled={disabled || pending} onClick={() => void checkDependencies()}>
      {pending ? td("recycle.checking") : (label ?? td("recycle.deleteItem"))}
    </button>}
    {error && <p className="err" role="alert">{error}</p>}
    {usage && <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
      <span className="hint" role="status">{blocked
        ? td("recycle.blocked", { projects: projectCount, loadouts: loadoutCount })
        : td("recycle.unblocked")}</span>
      <button type="button" className="btn tiny danger" disabled={disabled} onClick={() => { setUsage(undefined); onConfirm(blocked); }}>
        {blocked ? td("recycle.forceTrash") : t("detail.trash")}
      </button>
      <button type="button" className="btn tiny" disabled={disabled} onClick={() => setUsage(undefined)}>{t("common.cancel")}</button>
    </div>}
  </div>;
}

export function ItemUnityImportHistory({ itemId }: { itemId: number }) {
  const { t } = useI18n();
  const [records, setRecords] = useState<ImportPlan[] | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    listImportPlans(itemId).then((plans) => {
      if (active) setRecords(plans.filter((plan) => plan.runId !== null));
    }).catch((failure) => {
      if (active) setError(describeError(failure));
    });
    return () => { active = false; };
  }, [itemId]);
  return <Section title={t("detail.unityImportHistory")}>
    {error ? <div className="err" role="alert">{error}</div>
      : records === null ? <Spinner />
      : records.length === 0 ? <div className="hint">{t("detail.noUnityImportHistory")}</div>
      : records.map((plan) => <ImportResult key={plan.id} plan={plan} />)}
  </Section>;
}

export function renderLinkedDescription(text: string): ReactNode[] {
  const urlRe = /(https?:\/\/[^\s<>"'`]+)/g;
  const parts = text.split(urlRe);
  return parts.map((part, idx) =>
    idx % 2 === 1 ? (
      <a key={idx} href={part} target="_blank" rel="noreferrer">{part}</a>
    ) : part,
  );
}

export function DetailFile({ asset, onToast, unityConnected, defaultOpen = false }: {
  asset: AssetRow; onToast: (kind: "ok" | "bad" | "info", text: string) => void; unityConnected?: boolean; defaultOpen?: boolean;
}) {
  const fileName = asset.path.split(/[\\/]/).filter(Boolean).at(-1) ?? asset.path;
  return (
    <DetailDisclosure
      label={<span className="detail-file-name" title={asset.path}>{fileName}</span>}
      meta={formatBytes(asset.size)}
      defaultOpen={defaultOpen}
    >
      <ArchiveView asset={asset} onToast={onToast} unityConnected={unityConnected} />
    </DetailDisclosure>
  );
}
