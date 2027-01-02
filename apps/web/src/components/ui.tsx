import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { AvatarMatch, CategoryRefSource, ContainerKind, ItemStatus, SourceSite } from "@core/contracts";
import { parseEvidence, shortenPath } from "../util";
import { tCore, useCoreT } from "../i18n/modules/categories_core";

/**
 * 来源枚举 → 中文（只做展示映射；不改 source 枚举/DTO/匹配规则）。
 * 未知/空值明确回退「来源未知」，原始值放 title 便于排查。
 */
const SOURCE_LABEL_KEYS: Record<string, Parameters<typeof tCore>[0]> = {
  auto: "ui.source.auto",
  manual: "ui.source.manual",
  confirmed: "ui.source.confirmed",
};
export function sourceLabel(source?: string | null): { text: string; known: boolean } {
  const key = String(source ?? "").trim().toLowerCase();
  if (!key) return { text: tCore("ui.source.unknown"), known: false };
  const hit = SOURCE_LABEL_KEYS[key];
  return hit ? { text: tCore(hit), known: true } : { text: tCore("ui.source.unknown"), known: false };
}

/** 置信度 → 百分比；缺失/非有限/越界一律「置信度未知」，绝不输出 NaN。 */
export function confidenceLabel(confidence?: number | null): { text: string; known: boolean } {
  if (confidence === undefined || confidence === null) return { text: tCore("ui.confidenceUnknown"), known: false };
  const n = Number(confidence);
  if (!Number.isFinite(n) || n < 0 || n > 1) return { text: tCore("ui.confidenceUnknown"), known: false };
  return { text: Math.round(n * 100) + "%", known: true };
}

export function Badge(props: { tone?: "ok" | "warn" | "bad" | "busy" | "muted" | "violet" | ""; children: ReactNode; title?: string }) {
  return <span className={"badge " + (props.tone ?? "")} title={props.title}>{props.children}</span>;
}

export function Section(props: { title: ReactNode; right?: ReactNode; children: ReactNode }) {
  return (
    <div className="section">
      <h4>{props.title}<span className="spacer" />{props.right}</h4>
      {props.children}
    </div>
  );
}

export function Spinner() {
  const tc2 = useCoreT();
  return <span className="spin" aria-label={tc2("ui.loading")} />;
}

/** 可折叠区块：默认收起时只占一行（标题 + 条数），点开才铺开内容。 */
export function Collapsible(props: { label: ReactNode; count?: number; defaultOpen?: boolean; children: ReactNode }) {
  const tc2 = useCoreT();
  const [open, setOpen] = useState(props.defaultOpen ?? false);
  return (
    <div>
      <div className="row" style={{ gap: "6px", alignItems: "center" }}>
        <button className="btn tiny" onClick={() => setOpen((v) => !v)} title={open ? tc2("ui.collapse") : tc2("ui.expand")}>
          {open ? "▾" : "▸"}{props.count !== undefined ? " " + tc2("ui.countItems", { count: props.count }) : ""}
        </button>
        <span className="hint">{props.label}</span>
      </div>
      {open && <div style={{ marginTop: "4px" }}>{props.children}</div>}
    </div>
  );
}

/**
 * 证据来源一行：默认只显示"哪几类证据、各多少条"，点开才看前几条。
 * 起因：一条 avatar 的 evidence 里可能有 100+ 条 unitypackage 路径，原样铺开会把面板淹掉。
 */
export function EvidenceLine(props: { name: string; source?: string | null; evidence?: string | null; prefix?: string | null; confidence?: number | null }) {
  const tc2 = useCoreT();
  const [open, setOpen] = useState(false);
  const { groups } = useMemo(() => parseEvidence(props.evidence), [props.evidence]);
  const total = groups.reduce((n, g) => n + g.items.length, 0);
  // 证据很少时直接铺一行文字，别为了 1 条证据给一排标签 + 展开按钮
  const inline = total > 0 && total <= 2 && groups.every((g) => g.items.every((t) => t.length <= 200));
  return (
    <div className="evidence">
      <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
        <b>@{props.name}</b>
        {props.prefix ? <span className="hint" title="entry_prefix">prefix={shortenPath(props.prefix, 40)}</span> : null}
        <span className="hint" title={tc2("ui.rawSource", { value: props.source ?? "—" })}>{tc2("ui.sourcePrefix", { value: sourceLabel(props.source).text })}</span>
        {confidenceLabel(props.confidence).known
          ? <span className="hint" title={tc2("ui.rawConfidence", { value: String(props.confidence) })}>{tc2("ui.confidenceLabel", { value: confidenceLabel(props.confidence).text })}</span>
          : <span className="hint">{tc2("ui.confidenceUnknown")}</span>}
        {inline && <span className="hint" style={{ wordBreak: "break-all" }}>{groups.map((g) => g.key + ": " + shortenPath(g.items.join("、"), 96)).join(" · ")}</span>}
        <span className="spacer" />
        {!inline && groups.map((g) => (
          <span className="tag-chip" key={g.key} title={g.items.slice(0, 3).map((t) => shortenPath(t, 160)).join("\n")}>{g.key} × {g.items.length}</span>
        ))}
        {!total && <span className="hint">{tc2("ui.noEvidenceField")}</span>}
        {!inline && total > 0 && <button className="btn tiny" onClick={() => setOpen((v) => !v)}>{open ? tc2("ui.collapseArrow") : tc2("ui.expandCount", { count: total })}</button>}
      </div>
      {open && (
        <div style={{ marginTop: "4px" }}>
          {groups.map((g) => (
            <div key={g.key} style={{ marginBottom: "3px" }}>
              <div className="hint">{tc2("ui.groupCount", { key: g.key, count: g.items.length })}</div>
              {g.items.slice(0, 5).map((t, i) => (
                <div key={i} className="hint mono" style={{ fontSize: "10.5px", wordBreak: "break-all" }}>{shortenPath(t)}</div>
              ))}
              {g.items.length > 5 && <div className="hint">{tc2("ui.moreEvidenceHint", { count: g.items.length - 5 })}</div>}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export interface ToastAction { label: string; onClick: () => void | Promise<void> }
export interface Toast { id: number; kind: "ok" | "bad" | "info"; text: string; action?: ToastAction; countdownMs?: number }

export function ToastHost(props: { toasts: Toast[]; onClose: (id: number) => void }) {
  const tc2 = useCoreT();
  return (
    <div className="toast-wrap">
      {props.toasts.map((t) => (
        <div
          key={t.id}
          role={t.kind === "bad" ? "alert" : "status"}
          aria-live={t.kind === "bad" ? "assertive" : "polite"}
          className={"toast " + (t.kind === "info" ? "" : t.kind) + (t.countdownMs ? " toast-has-countdown" : "")}
          onClick={() => props.onClose(t.id)}
          title={tc2("ui.clickToClose")}
        >
          <span className="toast-text">{t.text}</span>
          {t.action && (
            <button
              type="button"
              className="btn tiny toast-action"
              onClick={(event) => {
                event.stopPropagation();
                props.onClose(t.id);
                void t.action?.onClick();
              }}
            >{t.action.label}</button>
          )}
          {t.countdownMs ? (
            <span
              className="toast-progress"
              style={{ animationDuration: `${t.countdownMs}ms` }}
              aria-hidden="true"
            />
          ) : null}
        </div>
      ))}
    </div>
  );
}

export function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

export const SITE_LABEL: Record<SourceSite, string> = {
  booth: "BOOTH",
  gumroad: "Gumroad",
  unity_asset_store: "Unity Asset Store",
  itch: "itch.io",
  get other() { return tCore("ui.site.other"); },
  get local() { return tCore("ui.site.local"); },
};
export const STATUS_LABEL: Record<ItemStatus, string> = {
  get inbox() { return tCore("ui.status.inbox"); },
  get active() { return tCore("ui.status.active"); },
  get archived() { return tCore("ui.status.archived"); },
  get trashed() { return tCore("ui.status.trashed"); },
};
export const CONTAINER_LABEL: Record<ContainerKind, string> = {
  zip: "zip",
  "7z": "7z",
  rar: "rar",
  unitypackage: "unitypackage",
  get dir() { return tCore("ui.container.dir"); },
  get file() { return tCore("ui.container.file"); },
};
export const MATCH_LABEL: Record<AvatarMatch, string> = {
  get any() { return tCore("ui.match.any"); },
  get all() { return tCore("ui.match.all"); },
  get exclude() { return tCore("ui.match.exclude"); },
};
/** 物品分类归属来源（docs/categories.md §6）。 */
export const CATEGORY_SOURCE_LABEL: Record<CategoryRefSource, string> = {
  get manual() { return tCore("ui.catSrc.manual"); },
  get confirmed() { return tCore("ui.catSrc.confirmed"); },
  get auto() { return tCore("ui.catSrc.auto"); },
  get migrated() { return tCore("ui.catSrc.migrated"); },
};

export const SITES: SourceSite[] = ["booth", "gumroad", "unity_asset_store", "itch", "other", "local"];
export const STATUSES: ItemStatus[] = ["inbox", "active", "archived", "trashed"];
export const CONTAINERS: ContainerKind[] = ["zip", "7z", "rar", "unitypackage", "dir", "file"];
