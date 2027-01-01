import { safeExternalUrl } from "../shared/safe-url";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { AvatarMatch, ItemAssetScanResult, UnitySelectionSource } from "@core/contracts";
import { COMPONENTS, COMPOSITION, COMPOSITIONS, CONTENTS, FEATURE } from "@core/categories/facets";
import {
  addAsset, addImages, addItemAvatars, addItemTags, addToCollection, apiMode, boothPeek, checkUpdate, createCollection, deleteImage, deleteItem, describeError,
  deleteCollection, getCollection, getItem, getItemDuplicates, getRelatedItems, linkBooth, listItems, matchAvatars, mediaUrl, mergeItems, patchItem, pruneItemAvatars, refreshItemImages, removeFromCollection, removeItemAvatar, reorderImages, restoreItem, setCover, translateItem,
  type CollectionMember,
  itemUsage, listImportPlans, request, scanItemFiles, scanProjectUsage,
  type EntryPreview,
} from "../api";
import type { AssetRow, AvatarCard, DuplicateFileDiff, DuplicateLevel, DuplicateMatch, ImportPlan, ItemDependencyReport, ItemDetailWeb, ProjectRefUsage, RelatedMatch } from "../types";
import type { WorkbenchFocus } from "../workbench-focus";
import { formatBytes, formatDate, formatYen, shortenPath } from "../util";
import { ArchiveView } from "./ArchiveView";
import { ImportResult } from "./AvatarWorkbench";
import { MissingAssetActions } from "./MissingAssetActions";
import { MergePreview } from "./MergePreview";
import { VersionLinksSection } from "./VersionLinksSection";
import { AddToLoadoutButton } from "./AddToLoadoutButton";
import { RegisterAvatarSection } from "./RegisterAvatarSection";
import { BoothCorrectionSection } from "./BoothCorrectionSection";
import { CategoryEditor } from "./CategoryEditor";
import { UnityDependencyPanel } from "./UnityDependencyPanel";
import { Badge, Collapsible, EvidenceLine, MATCH_LABEL, Section, SITE_LABEL, STATUS_LABEL, Spinner } from "./ui";
import { ImageLightbox, type LightboxSlide } from "./ImageLightbox";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import {
  getTranslateTargetLabel, matchesTranslateTargetLang,
  shouldShowTranslatedSubtitle, useI18n,
} from "../i18n";
import { tDetail, useDetailT } from "../i18n/modules/detail";

const ITEM_DETAIL_ESC_LAYER = "item-detail";

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

export interface ProjectLite { id: number; name: string; path: string }

const orderKey = (id: number) => "av.imgorder." + id;

/** 「疑似重复」的 level 徽章文案 / 色调（契约：exact | same-content | near）。 */
const DUP_LEVEL_KEY: Record<DuplicateLevel, Parameters<typeof tDetail>[0]> = { exact: "dup.exact", "same-content": "dup.sameContent", near: "dup.near" };
const DUP_LEVEL_TONE: Record<DuplicateLevel, "bad" | "warn" | "muted"> = { exact: "bad", "same-content": "warn", near: "muted" };

/** 差异三组里的一组：最多铺 10 条，其余折成 "+N 更多"（避免大包差异把面板淹掉）。 */
function DiffGroup(props: { label: string; items: DuplicateFileDiff[] }) {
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

function DetailDisclosure({ label, meta, children, onOpen, defaultOpen = false }: {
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

function ItemRecycleCheck({ itemId, disabled, onConfirm, buttonClass = "btn tiny danger", label }: {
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

function ItemUnityImportHistory({ itemId }: { itemId: number }) {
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

function renderLinkedDescription(text: string): ReactNode[] {
  const urlRe = /(https?:\/\/[^\s<>"'`]+)/g;
  const parts = text.split(urlRe);
  return parts.map((part, idx) =>
    idx % 2 === 1 ? (
      <a key={idx} href={part} target="_blank" rel="noreferrer">{part}</a>
    ) : part,
  );
}

function DetailFile({ asset, onToast, unityConnected, defaultOpen = false }: {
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

export function ItemDetail(props: {
  itemId: number;
  galleryRevision?: number;
  unitySource?: UnitySelectionSource | null;
  hidden?: boolean;
  avatars: AvatarCard[];
  projects: ProjectLite[];
  onClose: () => void;
  onChanged: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
  importedIds: number[];
  onMarkImported: (itemId: number, projectId: number) => void;
  /** 打开另一个条目的详情（「疑似重复」里点「打开 #id」用）。 */
  onOpenItem: (itemId: number) => void;
  /** 当前列表前后条目 id 与位置（用于 ←/→ 快捷翻条）。 */
  prevItemId?: number | null;
  nextItemId?: number | null;
  itemPosition?: { index: number; total: number } | null;
  /** 打开工作台并定位到本条素材。 */
  onOpenWorkbench?: (focus: WorkbenchFocus) => void;
  /**
   * 用户在头像轨显式选中的模型（恰好一个时才有值）。只用于「加入搭配清单」的显式目标，
   * 不从条目的适配模型自动推断；null = 未选/多选，按钮只提示。
   */
  selectedAvatarId?: number | null;
  /** 条目被登记为模型本体后，通知父刷新 avatars 列表（详情与 items 由本组件/onChanged 负责）。 */
  onAvatarRegistered?: () => void;
  /** Active project path from the connected Unity editor and its direct locate request. */
  currentUnityProjectPath?: string;
  onLocateInUnity?: (itemId: number, projectPath: string) => Promise<{ path: string }>;
}) {
  const { itemId } = props;
  const { locale, translateTargetLang, t, tc } = useI18n();
  const td = useDetailT();
  const [detail, setDetail] = useState<ItemDetailWeb | null>(null);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState("");
  const [notesDraft, setNotesDraft] = useState<string | null>(null);
  const [notesSaving, setNotesSaving] = useState(false);
  const [imgUrl, setImgUrl] = useState("");
  const [imgPaths, setImgPaths] = useState("");
  const [assetPath, setAssetPath] = useState("");
  const [fileScanBusy, setFileScanBusy] = useState(false);
  const [fileScan, setFileScan] = useState<ItemAssetScanResult | null>(null);
  const [fileScanError, setFileScanError] = useState("");
  const [newTag, setNewTag] = useState("");
  const [boothUrl, setBoothUrl] = useState("");
  const [collName, setCollName] = useState("");
  const [mergeQ, setMergeQ] = useState("");
  const [mergeHits, setMergeHits] = useState<{ id: number; title: string }[]>([]);
  const [boothBusy, setBoothBusy] = useState(false);
  const [refreshingImages, setRefreshingImages] = useState(false);
  const [imageRevision, setImageRevision] = useState(0);
  const [boothHint, setBoothHint] = useState("");
  const [mergePreview, setMergePreview] = useState<{ sourceId: number; targetId: number } | null>(null);
  const [lightboxIndex, setLightboxIndex] = useState<number | null>(null);
  const [localTags, setLocalTags] = useState<string[] | null>(null);
  const [localTagNote, setLocalTagNote] = useState(false);
  const [order, setOrder] = useState<number[] | null>(null);
  const [compatPick, setCompatPick] = useState<number | "">("");
  const [compatMatch, setCompatMatch] = useState<AvatarMatch>("any");
  const [detailTab, setDetailTab] = useState<"meta" | "unity" | "media" | "source" | "organize">("meta");
  const [busy, setBusy] = useState(false);
  const mountedRef = useRef(true);
  const detailRequest = useRef(0);
  const mergeSearchSeq = useRef(0);
  const relatedSeq = useRef(0);
  const dupSeq = useRef(0);
  const usageSeq = useRef(0);
  const translateSeq = useRef(0);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      relatedSeq.current++;
      dupSeq.current++;
      usageSeq.current++;
      translateSeq.current++;
    };
  }, []);
  useEffect(() => { mergeSearchSeq.current++; setMergeQ(""); setMergeHits([]); }, [itemId]);
  /** 只在商品页标题/标签/描述里出现过、素材内容里毫无痕迹的适配模型（可用「按包内证据校正」一键去掉）。 */
  const weakAvatars = useMemo(() => {
    const FILE_SOURCES = ["archive_path", "unitypackage_path", "filename"];
    return (detail?.avatars ?? []).filter((a) => {
      try {
        const j = JSON.parse(String(a.evidence ?? "")) as { sources?: unknown };
        const s = Array.isArray(j.sources) ? j.sources.map(String) : [];
        return s.length > 0 && !s.some((x) => FILE_SOURCES.includes(x));
      } catch { return false; }
    });
  }, [detail]);
  /** 这个条目在各工程里"真的被用到"的文件（GUID 求交；未扫描/旧后端 → 空数组，静默不报错） */
  const [usage, setUsage] = useState<ProjectRefUsage[] | null>(null);
  const [usageOpen, setUsageOpen] = useState<number | null>(null);
  const [usageBusy, setUsageBusy] = useState(0);
  /** 套装 id → 成员条目（用来一键"并到本条"） */
  const [collMembers, setCollMembers] = useState<Record<number, CollectionMember[]>>({});
  /**
   * 详情页「疑似重复」。后端端点还没上线 / 请求失败时一律静默（不打断主流程）；
   * 没有重复时整块不渲染，避免给正常素材加噪音。
   */
  const [dups, setDups] = useState<DuplicateMatch[]>([]);
  const [dupBusy, setDupBusy] = useState(false);
  const [dupOpen, setDupOpen] = useState<Set<number>>(new Set());
  /**
   * 详情页「疑似同商品」（模型包 / 材质包 / DLC 分开打包）—— **手动查**，不自动列。
   * 原因：自动列出非常容易误报（卖家把"支持的全部 base"打成一堆 tag，标签一相同就命中；
   * 实测一个条目的 8 条建议里 7 条是标签命中）。所以默认严格（min=0.75，只认"两侧标题共有产品名"），
   * 勾「更宽松」才降到 0.6（含标签命中）并给结果标「弱」。null = 还没查过。
   */
  const [related, setRelated] = useState<RelatedMatch[] | null>(null);
  const [relatedLoose, setRelatedLoose] = useState(false);
  const [relatedBusy, setRelatedBusy] = useState(false);
  const [locateBusy, setLocateBusy] = useState(false);
  const [descExpanded, setDescExpanded] = useState(false);
  const tabsRef = useRef<HTMLDivElement | null>(null);
  const [localTitleZh, setLocalTitleZh] = useState<string | null>(null);
  const [descByLang, setDescByLang] = useState<Record<string, string>>({});
  const [showDescZh, setShowDescZh] = useState(false);
  const [translating, setTranslating] = useState(false);
  useEffect(() => {
    relatedSeq.current++;
    usageSeq.current++;
    translateSeq.current++;
    setRelated(null);
    setRelatedBusy(false);
    setUsage(null);
    setDescExpanded(false);
    setLocalTitleZh(null);
    setDescByLang({});
    setShowDescZh(false);
    setTranslating(false);
  }, [itemId]);

  const findRelated = useCallback((loose: boolean) => {
    const seq = ++relatedSeq.current;
    setRelatedBusy(true);
    getRelatedItems(itemId, loose ? 0.6 : 0.75)
      .then((r) => {
        if (!mountedRef.current || relatedSeq.current !== seq) return;
        setRelated(r.matches);
      })
      .catch(() => {
        if (!mountedRef.current || relatedSeq.current !== seq) return;
        setRelated([]);
      })
      .finally(() => {
        if (mountedRef.current && relatedSeq.current === seq) setRelatedBusy(false);
      });
  }, [itemId]);

  /** 把某条「疑似同商品」与本条归入同一套装（保留各自条目）；套装名优先用输入框，其次共有产品名。 */
  const doRelateCollect = (m: RelatedMatch) => {
    const name = collName.trim() || m.shared[0] || m.title || detail?.title || tDetail("detail.relatedDefaultColl");
    guard(createCollection(name, [m.itemId, itemId]), tDetail("detail.addedRelatedCollToast", { id: m.itemId, name }));
  };

  /** 把某条「疑似同商品」并进本条（对方进回收站，可恢复）——与「合并到本条」同风格。 */
  const doRelateMerge = (m: RelatedMatch) => {
    if (busy) return;
    if (!window.confirm(tDetail("detail.confirmRelateMerge", { id: m.itemId, title: m.title }))) return;
    setBusy(true);
    mergeItems(m.itemId, itemId)
      .then(() => {
        props.onToast("ok", tDetail("dup.mergedToast", { id: m.itemId }));
        setRelated((prev) => (prev ?? []).filter((x) => x.itemId !== m.itemId));
        load();
        props.onChanged();
      })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setBusy(false));
  };

  const load = useCallback(() => {
    const request = ++detailRequest.current;
    setErr("");
    getItem(itemId)
      .then((result) => {
        if (detailRequest.current !== request) return;
        setDetail(result);
        setLocalTags(null);
      })
      .catch((error) => { if (detailRequest.current === request) setErr(describeError(error)); })
      .finally(() => { if (detailRequest.current === request) setLoading(false); });
  }, [itemId]);

  useEffect(() => {
    load();
    return () => { detailRequest.current++; };
  }, [load, props.galleryRevision]);

  const scanFiles = async () => {
    setFileScanBusy(true);
    setFileScan(null);
    setFileScanError("");
    try {
      const result = await scanItemFiles(itemId);
      setFileScan(result);
      load();
      if (result.files.some((file) => file.changed)) props.onChanged();
    } catch (error) {
      setFileScanError(describeError(error));
    } finally {
      setFileScanBusy(false);
    }
  };

  /** 拉一次本条的疑似重复；失败静默（空列表）。 */
  const loadDups = useCallback(() => {
    const seq = ++dupSeq.current;
    setDupBusy(true);
    getItemDuplicates(itemId)
      .then((r) => {
        if (!mountedRef.current || dupSeq.current !== seq) return;
        setDups(r.matches);
      })
      .catch(() => {
        if (!mountedRef.current || dupSeq.current !== seq) return;
        setDups([]);
      })
      .finally(() => {
        if (mountedRef.current && dupSeq.current === seq) setDupBusy(false);
      });
  }, [itemId]);
  useEffect(() => {
    setDups([]);
    setDupOpen(new Set());
    loadDups();
    return () => { dupSeq.current++; };
  }, [itemId, loadDups]);

  const toggleDup = (assetId: number) => setDupOpen((prev) => {
    const n = new Set(prev);
    if (n.has(assetId)) n.delete(assetId); else n.add(assetId);
    return n;
  });

  /** 把某个疑似重复的条目并进本条（对方进回收站，可恢复）。 */
  const doMergeDuplicate = (m: DuplicateMatch) => {
    if (busy) return;
    if (!window.confirm(tDetail("dup.confirmMerge", { id: m.otherItemId, title: m.otherTitle }))) return;
    setBusy(true);
    mergeItems(m.otherItemId, itemId)
      .then(() => {
        props.onToast("ok", tDetail("dup.mergedToast", { id: m.otherItemId }));
        load();
        loadDups();
        props.onChanged();
      })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setBusy(false));
  };
  useEffect(() => {
    try {
      const raw = localStorage.getItem(orderKey(itemId));
      if (raw) setOrder(JSON.parse(raw) as number[]);
    } catch { setOrder(null); }
  }, [itemId]);

  const images = useMemo(() => {
    const list = detail ? [...detail.images] : [];
    list.sort((a, b) => a.position - b.position);
    if (order) {
      const rank = new Map(order.map((id, i) => [id, i]));
      list.sort((a, b) => (rank.get(a.id) ?? 9999) - (rank.get(b.id) ?? 9999));
    }
    return list;
  }, [detail, order]);

  const guard = (p: Promise<unknown>, okText: string) => {
    if (busy) return;
    setBusy(true);
    p.then(() => { props.onToast("ok", okText); load(); props.onChanged(); })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setBusy(false));
  };

  const moveImage = (id: number, delta: number) => {
    const ids = images.map((i) => i.id);
    const i = ids.indexOf(id);
    const j = i + delta;
    if (i < 0 || j < 0 || j >= ids.length) return;
    const next = [...ids];
    const tmp = next[i]; next[i] = next[j]; next[j] = tmp;
    setOrder(next); // 乐观显示
    setBusy(true);
    reorderImages(itemId, next)
      .then(() => {
        try { localStorage.removeItem(orderKey(itemId)); } catch { /* 忽略 */ }
        setOrder(null);
        load();
        props.onToast("ok", tDetail("detail.reorderSavedToast"));
      })
      .catch((e) => {
        try { localStorage.setItem(orderKey(itemId), JSON.stringify(next)); } catch { /* 存储满则仅会话内生效 */ }
        props.onToast("bad", tDetail("detail.reorderLocalToast", { err: describeError(e) }));
      })
      .finally(() => setBusy(false));
  };

  /** 一键校正：去掉"只有商品页证据"的适配模型（保留有包内路径/文件名证据的）。 */
  const doPruneAvatars = () => {
    if (!weakAvatars.length) { props.onToast("info", tDetail("detail.pruneNoWeak")); return; }
    const names = weakAvatars.map((a) => "@" + a.name).join(", ");
    if (!window.confirm(tDetail("detail.pruneConfirm", { names }))) return;
    setBusy(true);
    pruneItemAvatars(itemId)
      .then((r) => {
        props.onToast("ok", r.removed.length
          ? tDetail("detail.pruneDone", {
              count: r.removed.length,
              removed: r.removed.map((x) => "@" + x.name).join(", "),
              kept: r.kept.join(", "),
            })
          : (r.note ?? tDetail("detail.pruneNone")));
        load();
        props.onChanged();
      })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setBusy(false));
  };

  const savedNotes = detail?.notes ?? "";
  const notes = notesDraft ?? savedNotes;
  const notesDirty = detail !== null && notesDraft !== null && notesDraft !== savedNotes;

  const saveNotes = useCallback(() => {
    if (!detail || notesSaving) return;
    const textToSave = notesDraft ?? detail.notes ?? "";
    setNotesSaving(true);
    patchItem(itemId, { notes: textToSave })
      .then(() => {
        setDetail((current) => current ? { ...current, notes: textToSave, item: { ...current.item, notes: textToSave } } : current);
        setNotesDraft((current) => current === textToSave ? null : current);
        props.onToast("ok", tDetail("detail.notesSavedToast"));
        props.onChanged();
      })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setNotesSaving(false));
  }, [detail, itemId, notesDraft, notesSaving, props.onChanged, props.onToast]);

  const confirmLeaveNotes = useCallback(() => {
    if (!notesDirty) return true;
    return window.confirm(tDetail("detail.notesLeaveConfirm"));
  }, [notesDirty]);

  const requestClose = useCallback(() => {
    if (!confirmLeaveNotes()) return;
    props.onClose();
  }, [confirmLeaveNotes, props.onClose]);

  const requestOpenItem = useCallback((targetId: number) => {
    if (!confirmLeaveNotes()) return;
    props.onOpenItem(targetId);
  }, [confirmLeaveNotes, props.onOpenItem]);

  const keyboardRef = useRef({
    requestClose,
    requestOpenItem,
    saveNotes,
    notesDirty,
    prevItemId: props.prevItemId ?? null,
    nextItemId: props.nextItemId ?? null,
  });
  keyboardRef.current = {
    requestClose,
    requestOpenItem,
    saveNotes,
    notesDirty,
    prevItemId: props.prevItemId ?? null,
    nextItemId: props.nextItemId ?? null,
  };

  useEffect(() => {
    if (props.hidden || mergePreview || lightboxIndex !== null) return;
    pushEscLayer(ITEM_DETAIL_ESC_LAYER);
    const onKeyDown = (e: KeyboardEvent) => {
      const state = keyboardRef.current;
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "s") {
        if (!state.notesDirty) return;
        e.preventDefault();
        state.saveNotes();
        return;
      }
      if (e.key === "Escape") {
        if (!isTopEscLayer(ITEM_DETAIL_ESC_LAYER)) return;
        if (isEditableElement(e.target)) {
          (e.target as HTMLElement).blur();
          e.stopImmediatePropagation();
          return;
        }
        e.stopImmediatePropagation();
        state.requestClose();
        return;
      }
      if (e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
      if (isEditableElement(e.target)) return;
      if (e.key === "ArrowLeft" && state.prevItemId != null) {
        e.preventDefault();
        state.requestOpenItem(state.prevItemId);
      } else if (e.key === "ArrowRight" && state.nextItemId != null) {
        e.preventDefault();
        state.requestOpenItem(state.nextItemId);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      dropEscLayer(ITEM_DETAIL_ESC_LAYER);
    };
  }, [props.hidden, mergePreview, lightboxIndex]);

  const chooseLocalImages = async () => {
    const picked = await window.assetVaultDesktop?.chooseLocalFiles?.({ kind: "images" });
    if (!picked?.length) return;
    setImgPaths((prev) => {
      const existing = prev.split(/[\r\n]+/).map((s) => s.trim()).filter(Boolean);
      const merged = [...existing];
      for (const file of picked) {
        if (!merged.includes(file)) merged.push(file);
      }
      return merged.join("\n");
    });
  };

  const chooseAssetFile = async () => {
    const picked = await window.assetVaultDesktop?.chooseLocalFiles?.({ kind: "any" });
    if (picked?.[0]) setAssetPath(picked[0]);
  };

  const chooseAssetFolder = async () => {
    const picked = await window.assetVaultDesktop?.chooseImportFolder?.(assetPath.trim() || undefined);
    if (picked) setAssetPath(picked);
  };

  /** 追加：优先 POST /items/:id/tags；删除：PATCH 全量替换（api.md v1.1）。都失败才本地生效。 */
  const applyTags = (next: string[], mode: "add" | "remove") => {
    if (busy) return;
    const prev = tags;
    setBusy(true);
    setLocalTags(next);
    setLocalTagNote(false);
    const req = mode === "add"
      ? addItemTags(itemId, next.filter((t) => !prev.includes(t)))
      : patchItem(itemId, { tags: next });
    req
      .then(() => { setLocalTags(null); load(); props.onChanged(); props.onToast("ok", mode === "add" ? tDetail("detail.tagAddedToast") : tDetail("detail.tagUpdatedToast")); })
      .catch((e) => {
        setLocalTagNote(true);
        props.onToast("bad", tDetail("detail.tagLocalFallbackToast", { err: describeError(e) }));
      })
      .finally(() => setBusy(false));
  };

  const doRefreshImages = async () => {
    if (refreshingImages || boothBusy) return;
    setRefreshingImages(true);
    try {
      const result = await refreshItemImages(itemId);
      setImageRevision(Date.now());
      load();
      props.onChanged();
      const message = tDetail("detail.refreshImagesSummary", { downloaded: result.downloaded, added: result.added });
      props.onToast(result.failed ? "info" : "ok", result.failed ? message + tDetail("detail.refreshImagesFailed", { failed: result.failed }) : message);
    } catch (error) {
      props.onToast("bad", describeError(error));
    } finally {
      setRefreshingImages(false);
    }
  };

  /** 「关联 BOOTH 商品」：把商品页的标题/店铺/价格/分类/标签 + 图集灌进当前条目；已关联的条目重跑即"补全"。 */
  const runBoothLink = (url: string, okText: (r: any) => string) => {
    const u = url.trim();
    if (!u || boothBusy) return;
    setBoothBusy(true); setBoothHint("");
    linkBooth(itemId, u, false)
      .then((res: any) => { props.onToast("ok", okText(res)); setBoothUrl(""); load(); props.onChanged(); })
      .catch((e) => props.onToast("bad", describeError(e)))
      .finally(() => setBoothBusy(false));
  };

  /**
   * 拉这个条目的"实际引用"（工程里真的在用哪些文件）。
   * 接口 404/失败一律静默：旧后端没有 /items/:id/usage，不能因此弹错或崩。
   */
  const loadUsage = useCallback(() => {
    const seq = ++usageSeq.current;
    itemUsage(itemId)
      .then((r) => {
        if (!mountedRef.current || usageSeq.current !== seq) return;
        setUsage(r.projects);
      })
      .catch(() => {
        if (!mountedRef.current || usageSeq.current !== seq) return;
        setUsage((prev) => prev ?? []);
      });
  }, [itemId]);

  /** 扫某个工程的引用（会写 project_refs、可能跑几十秒），完成后刷新本条的 usage。 */
  const doScanUsage = (p: ProjectLite) => {
    if (usageBusy) return;
    setUsageBusy(p.id);
    scanProjectUsage(p.id)
      .then((r) => {
        props.onToast("ok", tDetail("detail.scanUsageDone", {
          name: p.name,
          files: r.scannedFiles,
          guids: r.guidCount,
          items: r.matchedItems,
          matchedGuids: r.matchedGuids,
          assets: r.matchedAssets,
          tail: r.remaining ? tDetail("detail.scanUsageRemaining") : tDetail("detail.scanUsageFinished"),
        }));
        loadUsage();
      })
      .catch((e) => props.onToast("bad", tDetail("detail.scanUsageFailed", { err: describeError(e) })))
      .finally(() => setUsageBusy(0));
  };

  /** 套装成员（用于"把套装里的其他条目并到本条"）；套装 id 变了才重拉。 */
  const collIds = (detail?.collections ?? []).map((c) => c.id).join(",");
  useEffect(() => {
    const ids = (detail?.collections ?? []).map((c) => c.id);
    if (!ids.length) { setCollMembers({}); return; }
    let alive = true;
    Promise.all(ids.map((id) => getCollection(id).catch(() => null))).then((rs) => {
      if (!alive) return;
      const next: Record<number, CollectionMember[]> = {};
      rs.forEach((r, i) => { const id = ids[i]; if (r && id !== undefined) next[id] = r.items; });
      setCollMembers(next);
    });
    return () => { alive = false; };
  }, [collIds]);

  const backdropProps = { className: "backdrop item-detail-backdrop", hidden: props.hidden };
  if (loading) return (
    <div {...backdropProps} onClick={requestClose}>
      <div className="drawer" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head"><h3>{td("detail.itemTitle", { id: itemId })}</h3><button className="btn" data-dialog-close onClick={requestClose}>{t("common.close")}</button></div>
        <div className="empty"><Spinner /> {t("common.loading")}</div>
      </div>
    </div>
  );
  if (!detail) return (
    <div {...backdropProps} onClick={requestClose}>
      <div className="drawer" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head"><h3>{td("detail.itemTitle", { id: itemId })}</h3><button className="btn" data-dialog-close onClick={requestClose}>{t("common.close")}</button></div>
        <div className="pane-body"><div className="err">{err || td("detail.noData")}</div></div>
      </div>
    </div>
  );

  const it = detail.item;
  /** 已有 BOOTH 商品链接 → 该按钮直接重跑抓取（补全元数据/图集）；否则只引导到粘贴框。 */
  const boothUrlFromItem = it.source_site === "booth" && it.source_url ? it.source_url : "";
  const canRefreshImages = apiMode() === "live" && detail.status !== "trashed" && it.source_site === "booth"
    && Boolean(it.source_item_id || boothUrlFromItem);
  const tags = localTags ?? detail.tags ?? [];
  const imported = props.importedIds.includes(itemId);
  const cover = images.find((image) => image.id === detail.coverImageId) ?? images[0];
  const coverUrl = detail.coverUrl ?? (cover ? cover.thumbUrl ?? mediaUrl(cover.id, 240) : null);
  const refreshedImageUrl = (url: string) => imageRevision && url.startsWith("/api/media/")
    ? url + (url.includes("?") ? "&" : "?") + "v=" + imageRevision
    : url;
  const category = [
    detail.category?.categoryName ? tc(detail.category.categoryId, detail.category.categoryName) : null,
    detail.category?.subCategoryName ? tc(detail.category.subCategoryId, detail.category.subCategoryName) : null,
  ].filter(Boolean).join(" › ");
  const siteLabel = it.source_site === "local" ? t("card.sourceLocal") : it.source_site === "other" ? t("search.siteOther") : SITE_LABEL[it.source_site];
  const sourceName = [siteLabel, it.source_item_id].filter(Boolean).join(" ");
  const statusBadgeText = detail.status === "inbox" ? t("search.statusInbox")
    : detail.status === "active" ? t("search.statusActive")
      : detail.status === "archived" ? t("search.statusArchived")
        : detail.status === "trashed" ? t("search.statusTrashed")
          : STATUS_LABEL[detail.status];
  const visibleFiles = 4;
  const availableFiles = detail.assets.filter((asset) => asset.status === "present");
  const missingFiles = detail.assets.filter((asset) => asset.status === "missing");
  const inboxTodos: Array<{ key: string; label: string; tab?: "meta" | "media" | "source" | "organize" }> = [];
  if (detail.status === "inbox") {
    if (!detail.category?.categoryId) {
      inboxTodos.push({ key: "category", label: td("detail.inboxTodoCategory"), tab: "meta" });
    }
    if (detail.avatars.length === 0 && !detail.isUniversal && !it.is_universal) {
      inboxTodos.push({ key: "avatar", label: td("detail.inboxTodoAvatar"), tab: "meta" });
    }
    if (!coverUrl && images.length === 0) {
      inboxTodos.push({ key: "cover", label: td("detail.inboxTodoCover"), tab: "media" });
    }
    if (!(it.source_url ?? "").trim() && !it.source_gone) {
      inboxTodos.push({ key: "source", label: td("detail.inboxTodoSource"), tab: "source" });
    }
    if (missingFiles.length > 0) {
      inboxTodos.push({ key: "missing_files", label: td("detail.inboxTodoMissingFiles", { count: missingFiles.length }) });
    } else if (availableFiles.length === 0) {
      inboxTodos.push({ key: "no_files", label: td("detail.inboxTodoNoFiles") });
    }
    if (dups.length > 0) {
      inboxTodos.push({ key: "duplicates", label: td("detail.inboxTodoDuplicates", { count: dups.length }), tab: "organize" });
    }
  }
  const jumpToDetailTab = (tab: "meta" | "media" | "source" | "organize") => {
    setDetailTab(tab);
    requestAnimationFrame(() => tabsRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" }));
  };
  const unavailable = fileScan?.files.filter((file) => file.state === "unavailable") ?? [];
  const canPickLocalFiles = typeof window !== "undefined" && typeof window.assetVaultDesktop?.chooseLocalFiles === "function";
  const canPickLocalFolder = typeof window !== "undefined" && typeof window.assetVaultDesktop?.chooseImportFolder === "function";
  const hasNav = props.prevItemId != null || props.nextItemId != null || props.itemPosition != null;

  const coverIndex = Math.max(0, images.findIndex((image) => image.id === detail.coverImageId));
  const resolvedTitleZh = (localTitleZh ?? detail.titleZh ?? it.title_zh ?? "").trim();
  const displayTitleZh = shouldShowTranslatedSubtitle(resolvedTitleZh, detail.title, locale) ? resolvedTitleZh : "";
  const storedDesc = (detail.descriptionZh ?? it.description_zh ?? "").trim();
  const storedDescMatches = matchesTranslateTargetLang(storedDesc, translateTargetLang);
  const resolvedDescForLang = (descByLang[translateTargetLang] ?? (storedDescMatches ? storedDesc : "")).trim();
  const toggleTranslateDesc = async () => {
    if (translating) return;
    if (showDescZh) {
      setShowDescZh(false);
      return;
    }
    if (resolvedDescForLang) {
      setShowDescZh(true);
      return;
    }
    const seq = ++translateSeq.current;
    const lang = translateTargetLang;
    setTranslating(true);
    try {
      const res = await translateItem(itemId, {
        fields: ["title", "description"],
        targetLang: lang,
        force: true,
        persist: true,
      });
      if (!mountedRef.current || translateSeq.current !== seq) return;
      if (res.titleZh !== undefined) setLocalTitleZh(res.titleZh);
      const textOut = (res.descriptionZh ?? "").trim();
      if (textOut) {
        setDescByLang((prev) => ({ ...prev, [lang]: textOut }));
        setShowDescZh(true);
      } else {
        props.onToast("info", t("settings.translateTargetLang") + ": " + getTranslateTargetLabel(lang));
      }
    } catch (e) {
      if (!mountedRef.current || translateSeq.current !== seq) return;
      props.onToast("bad", describeError(e));
    } finally {
      if (mountedRef.current && translateSeq.current === seq) setTranslating(false);
    }
  };
  const lightboxSlides: LightboxSlide[] = images.length
    ? images.map((im, i) => ({
        id: im.id,
        src: refreshedImageUrl(mediaUrl(im.id, 1600)),
        thumbSrc: refreshedImageUrl(im.thumbUrl ?? mediaUrl(im.id, 240)),
        label: td("detail.slideLabel", { title: detail.title, index: i + 1 }),
        meta: [im.width && im.height ? `${im.width} × ${im.height}` : "", im.role].filter(Boolean).join(" · "),
      }))
    : (coverUrl ? [{ id: "cover", src: refreshedImageUrl(coverUrl), label: detail.title }] : []);

  return (
    <div {...backdropProps} onClick={requestClose}>
      <div className="drawer" role="dialog" aria-labelledby="item-detail-title" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head item-detail-head">
          <div className="item-detail-head-title">
            <h3 id="item-detail-title" title={detail.title}>{detail.title}</h3>
            {displayTitleZh && <div className="detail-title-zh" title={displayTitleZh}>{displayTitleZh}</div>}
          </div>
          {detail.status === "inbox" ? (
            <div className="item-detail-status-wrap">
              <button
                type="button"
                className="item-detail-status-trigger"
                aria-label={td("detail.inboxTipTitle")}
              >
                <Badge tone="warn">
                  {statusBadgeText}
                  {inboxTodos.length > 0 ? ` · ${inboxTodos.length}` : ""}
                </Badge>
              </button>
              <div className="item-detail-inbox-popover" role="tooltip">
                <div className="item-detail-inbox-card">
                  <div className="item-detail-inbox-head">
                    <span>{td("detail.inboxTipTitle")}</span>
                    {inboxTodos.length > 0 && <span className="hint">{inboxTodos.length}</span>}
                  </div>
                  {inboxTodos.length > 0 ? (
                    <ul className="item-detail-inbox-list">
                      {inboxTodos.map((todo) => (
                        <li key={todo.key}>
                          {todo.tab ? (
                            <button
                              type="button"
                              className="item-detail-inbox-item clickable"
                              onClick={() => jumpToDetailTab(todo.tab!)}
                            >
                              <span className="item-detail-inbox-dot warn" aria-hidden="true" />
                              <span>{todo.label}</span>
                              <span className="item-detail-inbox-arrow" aria-hidden="true">›</span>
                            </button>
                          ) : (
                            <div className="item-detail-inbox-item">
                              <span className="item-detail-inbox-dot warn" aria-hidden="true" />
                              <span>{todo.label}</span>
                            </div>
                          )}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <div className="item-detail-inbox-ready">
                      <span className="item-detail-inbox-dot ok" aria-hidden="true" />
                      <span>{td("detail.inboxAllReady")}</span>
                    </div>
                  )}
                  <div className="item-detail-inbox-foot">
                    <button
                      type="button"
                      className="btn tiny primary"
                      disabled={busy}
                      onClick={() => guard(patchItem(itemId, { status: "active" }), td("detail.inboxMarkedActiveToast"))}
                    >✓ {td("detail.inboxMarkActiveBtn")}</button>
                  </div>
                </div>
              </div>
            </div>
          ) : (
            <Badge tone="muted">{statusBadgeText}</Badge>
          )}
          {imported && <Badge tone="ok">{t("card.imported")}</Badge>}
          {busy && <Spinner />}
          {hasNav && (
            <div className="detail-nav" role="group" aria-label={td("detail.navGroup")}>
              <button
                type="button"
                className="btn tiny"
                disabled={props.prevItemId == null}
                title={td("detail.prevItemTitle")}
                aria-label={td("detail.prevItem")}
                onClick={() => props.prevItemId != null && requestOpenItem(props.prevItemId)}
              >‹</button>
              {props.itemPosition && (
                <span className="detail-nav-pos" title={td("detail.navPosTitle")}>
                  {props.itemPosition.index}/{props.itemPosition.total}
                </span>
              )}
              <button
                type="button"
                className="btn tiny"
                disabled={props.nextItemId == null}
                title={td("detail.nextItemTitle")}
                aria-label={td("detail.nextItem")}
                onClick={() => props.nextItemId != null && requestOpenItem(props.nextItemId)}
              >›</button>
            </div>
          )}
          <button className="btn" data-dialog-close title={t("common.close")} onClick={requestClose}>{t("common.close")}</button>
        </div>
        <div className="item-detail-body">
          {err && <div className="err" role="status">{td("detail.refreshFailed", { err })}</div>}
          {(() => {
            const descText = (detail.description ?? "").trim();
            const shownDesc = showDescZh && resolvedDescForLang ? resolvedDescForLang : descText;
            const descLong = shownDesc.length > 260 || shownDesc.split(/\r?\n/).length > 7;
            return (
              <div className={"item-detail-top" + (descText ? " has-desc" : "")}>
                <div className="item-detail-top-main">
                  <div className="item-detail-overview">
                    {coverUrl ? (
                      <button
                        type="button"
                        className="item-detail-cover item-detail-cover-btn"
                        title={t("card.viewImages")}
                        onClick={() => setLightboxIndex(images.length ? coverIndex : 0)}
                      >
                        <img src={refreshedImageUrl(coverUrl)} alt="" />
                        <span className="cover-zoom-pill" aria-hidden="true">{t("card.viewImages")}</span>
                      </button>
                    ) : (
                      <div className="item-detail-cover"><span>{t("card.noImage")}</span></div>
                    )}
                    <dl className="item-detail-facts">
                      <div>
                        <dt>{t("search.advSite")}</dt>
                        <dd className="row wrap">
                          <span>
                            {safeExternalUrl(it.source_url) ? <a href={safeExternalUrl(it.source_url)!} target="_blank" rel="noreferrer">{sourceName}</a> : sourceName}
                            {it.shop_name && <> · {it.shop_name}</>}
                          </span>
                          {canRefreshImages && <button type="button" className="btn tiny" disabled={refreshingImages || boothBusy}
                            onClick={() => void doRefreshImages()}>{refreshingImages ? t("common.loading") : t("detail.refreshImages")}</button>}
                        </dd>
                      </div>
                      <div><dt>{t("detail.mainCategory")}</dt><dd>{category || t("common.uncategorized")}</dd></div>
                      <div>
                        <dt>{t("detail.avatars")}</dt>
                        <dd>
                          {detail.avatars.length ? detail.avatars.slice(0, 3).map((avatar) => avatar.name).join(", ") : t("detail.notTagged")}
                          {detail.avatars.length > 3 && <span className="hint"> · {t("detail.moreCount", { count: detail.avatars.length - 3 })}</span>}
                        </dd>
                      </div>
                    </dl>
                  </div>

                  {props.unitySource && (
                    <div className="unity-source-summary">
                      <div className="row wrap">
                        <strong>{td("detail.unitySource")}</strong>
                        {props.unitySource.status === "missing" && <span className="hint">{td("detail.localFileMissing")}</span>}
                        {safeExternalUrl(props.unitySource.boothUrl) && <a href={safeExternalUrl(props.unitySource.boothUrl)!} target="_blank" rel="noreferrer">{t("detail.openBooth")}</a>}
                      </div>
                      <div className="mono unity-source-path">{props.unitySource.packagePath}</div>
                      {props.unitySource.packageEntry && <div className="hint mono unity-source-path">{props.unitySource.packageEntry}</div>}
                    </div>
                  )}
                  <Section title={t("detail.localFiles") + " " + availableFiles.length} right={detail.assets.length > 0 && detail.status !== "trashed" ? (
                    <>
                      <span className="hint">{formatBytes(availableFiles.reduce((total, file) => total + file.size, 0))}</span>
                      <button className="btn tiny" disabled={fileScanBusy} onClick={() => void scanFiles()}>
                        {fileScanBusy ? t("common.loading") : t("detail.scanItem")}
                      </button>
                    </>
                  ) : undefined}>
                    <div className="item-detail-file-list">
                      {fileScanError && <div className="err" role="alert">{td("detail.scanFailed", { err: fileScanError })}</div>}
                      {fileScan && (
                        <div className="hint" role="status">
                          {td("detail.scanSummary", {
                            total: fileScan.files.length,
                            missing: fileScan.files.filter((file) => file.state === "missing").length,
                          })}
                          {unavailable.length > 0 && <>{td("detail.scanUnavailableCount", { count: unavailable.length })}</>}
                        </div>
                      )}
                      {unavailable.length > 0 && (
                        <DetailDisclosure label={td("detail.unavailablePaths")} meta={unavailable.length}>
                          {unavailable.map((file) => <div key={file.assetId}><span className="mono">{file.path}</span> · {file.reason}</div>)}
                        </DetailDisclosure>
                      )}
                      {availableFiles.slice(0, visibleFiles).map((asset) => (
                        <DetailFile
                          key={asset.id}
                          asset={asset}
                          onToast={props.onToast}
                          unityConnected={Boolean(props.currentUnityProjectPath)}
                          defaultOpen={availableFiles.length === 1}
                        />
                      ))}
                      {!availableFiles.length && <span className="hint">{t("detail.noLocalFiles")}</span>}
                      {availableFiles.length > visibleFiles && (
                        <DetailDisclosure label={t("detail.remainingFiles", { count: availableFiles.length - visibleFiles })}>
                          <div className="item-detail-file-list">
                            {availableFiles.slice(visibleFiles).map((asset) => <DetailFile key={asset.id} asset={asset} onToast={props.onToast} unityConnected={Boolean(props.currentUnityProjectPath)} />)}
                          </div>
                        </DetailDisclosure>
                      )}
                      {missingFiles.length > 0 && (
                        <DetailDisclosure label={t("detail.missingRecords")} meta={missingFiles.length}>
                          {missingFiles.map((asset) => (
                            <div className="missing-asset-row" key={asset.id}>
                              <div className="mono missing-asset-path">{asset.path}</div>
                              {detail.status !== "trashed" && <MissingAssetActions asset={asset} onToast={props.onToast}
                                onChanged={() => { setFileScan(null); load(); props.onChanged(); }} />}
                            </div>
                          ))}
                        </DetailDisclosure>
                      )}
                    </div>
                  </Section>
                </div>

                {descText && (
                  <div className={"item-detail-desc-slot" + (descExpanded ? " expanded" : "")}>
                    <aside className={"item-detail-desc-card" + (descExpanded ? " expanded" : "")} aria-label={t("detail.description")}>
                      <div className="item-detail-desc-head">
                        <span>{t("detail.description")}{showDescZh && resolvedDescForLang ? ` (${getTranslateTargetLabel(translateTargetLang)})` : ""}</span>
                        <div className="item-detail-desc-actions">
                          <button
                            type="button"
                            className={"btn tiny" + (showDescZh ? " primary" : "")}
                            disabled={translating}
                            onClick={() => void toggleTranslateDesc()}
                          >
                            {translating ? t("modding.translating") : showDescZh ? t("modding.showOriginal") : t("modding.translateDesc")}
                          </button>
                          {descLong && (
                            <button
                              type="button"
                              className="btn tiny"
                              onClick={() => setDescExpanded((v) => !v)}
                            >{descExpanded ? t("modding.collapse") : t("modding.expandAll")}</button>
                          )}
                        </div>
                      </div>
                      <div className="item-detail-desc-scroll">
                        <div className="item-detail-description">{renderLinkedDescription(shownDesc)}</div>
                      </div>
                    </aside>
                  </div>
                )}

                {props.onLocateInUnity && (
                  <button
                    className="btn item-detail-locate-btn"
                    disabled={locateBusy || !props.currentUnityProjectPath || detail.status === "trashed"}
                    title={t("inv.locateInUnity")}
                    onClick={async () => {
                      if (!props.currentUnityProjectPath || locateBusy) return;
                      setLocateBusy(true);
                      try {
                        const result = await props.onLocateInUnity!(itemId, props.currentUnityProjectPath);
                        props.onToast("ok", `${t("inv.locateInUnity")}: ${result.path}`);
                      } catch (error) {
                        props.onToast("bad", describeError(error));
                      } finally {
                        setLocateBusy(false);
                      }
                    }}
                  >{locateBusy ? t("inv.locating") : t("inv.locateInUnity")}</button>
                )}
              </div>
            );
          })()}

          <div className="item-detail-panels">
            <div className="item-detail-primary-bar">
              {props.onOpenWorkbench && detail.status !== "trashed" && (
                <button className="btn primary item-detail-import" onClick={() => props.onOpenWorkbench?.({
                  itemId, title: detail.title, assetIds: [], units: [],
                })}>{t("card.importUnity")}</button>
              )}
              {detail.status === "trashed" ? (
                <>
                  <button
                    type="button"
                    className="btn primary"
                    disabled={busy}
                    title={td("detail.restoreTitle")}
                    onClick={() => guard(restoreItem(itemId), td("detail.restoredToast"))}
                  >{t("detail.restore")}</button>
                  <button
                    type="button"
                    className="btn danger"
                    disabled={busy}
                    title={td("detail.permanentDeleteTitle")}
                    onClick={async () => {
                      if (!window.confirm(td("detail.confirmPermanentDelete", { title: detail.title }))) return;
                      setBusy(true);
                      try {
                        await deleteItem(itemId, { permanent: true, force: true });
                        props.onToast("ok", td("detail.permanentDeletedToast"));
                        props.onChanged();
                        props.onClose();
                      } catch (e) {
                        props.onToast("bad", describeError(e));
                      } finally {
                        setBusy(false);
                      }
                    }}
                  >{t("detail.permanentDelete")}</button>
                </>
              ) : (
                <ItemRecycleCheck
                  key={"top-" + itemId}
                  itemId={itemId}
                  disabled={busy}
                  buttonClass="btn danger"
                  label={t("detail.trash")}
                  onConfirm={async (force) => {
                    setBusy(true);
                    try {
                      await deleteItem(itemId, { force });
                      props.onToast("ok", td("detail.trashedToast"));
                      props.onChanged();
                      props.onClose();
                    } catch (e) {
                      props.onToast("bad", describeError(e));
                    } finally {
                      setBusy(false);
                    }
                  }}
                />
              )}
            </div>

            <div ref={tabsRef} className="item-detail-tabs" role="tablist" aria-label={td("detail.tabsAria")}>
              <button
                type="button"
                role="tab"
                aria-selected={detailTab === "meta"}
                className={"item-detail-tab" + (detailTab === "meta" ? " active" : "")}
                onClick={() => setDetailTab("meta")}
              >
                {td("detail.tabMeta")}
                {notesDirty && <span className="item-detail-tab-dot" title={t("detail.unsaved")} />}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={detailTab === "unity"}
                className={"item-detail-tab" + (detailTab === "unity" ? " active" : "")}
                onClick={() => { setDetailTab("unity"); loadUsage(); }}
              >
                {td("detail.tabUnity")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={detailTab === "media"}
                className={"item-detail-tab" + (detailTab === "media" ? " active" : "")}
                onClick={() => setDetailTab("media")}
              >
                {td("detail.tabMedia")}
                {images.length > 0 && <span className="item-detail-tab-count">{images.length}</span>}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={detailTab === "source"}
                className={"item-detail-tab" + (detailTab === "source" ? " active" : "")}
                onClick={() => setDetailTab("source")}
              >
                {td("detail.tabSource")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={detailTab === "organize"}
                className={"item-detail-tab" + (detailTab === "organize" ? " active" : "")}
                onClick={() => setDetailTab("organize")}
              >
                {td("detail.tabOrganize")}
                {dups.length > 0 && <span className="item-detail-tab-count warn">{dups.length}</span>}
              </button>
            </div>

            <div className="item-detail-tab-body" role="tabpanel">
              {detailTab === "meta" && (
                <div className="item-detail-tab-stack">
                  {/* 物品分类编辑区（docs/categories.md §7）。注意：来源页里的「分类」是 BOOTH 来源分类，两者不是一回事。 */}
                  <CategoryEditor detail={detail} onToast={props.onToast} onBusy={setBusy} onSaved={() => { load(); props.onChanged(); }} />

                  <Section title={t("detail.tags")}>
                    <div className="row wrap">
                      {tags.map((t) => (
                        <span className="tag-chip" key={t}>{t}<button disabled={busy} onClick={() => applyTags(tags.filter((x) => x !== t), "remove")} title={td("detail.removeTagTitle")}>×</button></span>
                      ))}
                      {!tags.length && <span className="hint">{td("detail.noTags")}</span>}
                    </div>
                    <div className="row wrap" style={{ marginTop: "6px" }}>
                      <input type="text" placeholder={t("detail.addTagPlaceholder")} value={newTag} onChange={(e) => setNewTag(e.target.value)} />
                      <button className="btn" disabled={busy || !newTag.trim()} onClick={() => { applyTags([...tags, newTag.trim()], "add"); setNewTag(""); }}>{t("detail.addTag")}</button>
                      <select aria-label={td("detail.addCategoryTag")} disabled={busy} value="" onChange={(e) => { if (e.target.value) applyTags([...tags, e.target.value], "add"); }}>
                        <option value="">{td("detail.addCategoryTagOption")}</option>
                        <optgroup label={COMPOSITION}>{COMPOSITIONS.map((name) => {
                          const key = COMPOSITION + ":" + name;
                          return <option key={key} value={key} disabled={tags.includes(key)}>{name}</option>;
                        })}</optgroup>
                        <optgroup label={CONTENTS}>{COMPONENTS.map(({ id, label }) => {
                          const key = CONTENTS + ":" + label;
                          return <option key={id} value={key} disabled={tags.includes(key)}>{label}</option>;
                        })}</optgroup>
                        <optgroup label={FEATURE}><option value={FEATURE + ":抚摸"} disabled={tags.includes(FEATURE + ":抚摸")}>{td("detail.featurePetting")}</option></optgroup>
                      </select>
                    </div>
                    {localTagNote && <div className="notice" style={{ marginTop: "6px" }}>{td("detail.tagLocalNotice")}</div>}
                  </Section>

                  <Section
                    title={<>{t("detail.avatars")} {detail.avatars.length}</>}
                    right={
                      <div className="row" style={{ gap: "6px" }}>
                        <button
                          type="button"
                          className={"btn tiny" + (it.is_universal ? " primary" : "")}
                          disabled={busy}
                          title={it.is_universal ? td("detail.universalOnTitle") : td("detail.universalOffTitle")}
                          onClick={() => guard(
                            patchItem(itemId, { is_universal: it.is_universal ? 0 : 1 }),
                            it.is_universal ? td("detail.universalOffToast") : td("detail.universalOnToast"),
                          )}
                        >{it.is_universal ? td("detail.universalBadge") : td("detail.universalMarkBtn")}</button>
                        {weakAvatars.length > 0 && (
                          <button
                            className="btn tiny"
                            disabled={busy}
                            title={td("detail.pruneAvatarsTitle", { names: weakAvatars.map((a) => "@" + a.name).join(", ") })}
                            onClick={doPruneAvatars}
                          >{td("detail.pruneAvatarsBtn", { count: weakAvatars.length })}</button>
                        )}
                      </div>
                    }
                  >
                    <div className="row wrap" style={{ marginBottom: "6px" }}>
                      {detail.avatars.map((a) => (
                        <span className="tag-chip" key={a.id} title={a.evidence ?? td("detail.noEvidenceField")}>
                          @{a.name} · {MATCH_LABEL[a.match]}{a.confidence !== undefined && a.confidence !== null ? " · " + a.confidence.toFixed(2) : ""}
                          <button disabled={busy} onClick={() => guard(removeItemAvatar(itemId, a.id), td("detail.removedAvatarToast", { name: a.name }))} title={td("detail.removeBtn")}>×</button>
                        </span>
                      ))}
                      {!detail.avatars.length && <span className="hint">{td("detail.noCompatAvatars")}</span>}
                    </div>
                    <Collapsible label={td("detail.compatEvidence")} count={detail.avatars.length}>
                      <div className="asset-list">
                        {detail.avatars.map((a) => (
                          <EvidenceLine key={"ev" + a.id} name={a.name} source={a.source} evidence={a.evidence} confidence={a.confidence} />
                        ))}
                        {!detail.avatars.length && <div className="hint">{td("detail.noEvidenceRows")}</div>}
                      </div>
                    </Collapsible>
                    {weakAvatars.length > 0 && (
                      <div className="notice" style={{ marginTop: "6px" }}>
                        {td("detail.weakAvatarsNoticeLead", {
                          count: weakAvatars.length,
                          names: weakAvatars.map((a) => "@" + a.name).join(", "),
                        })}
                        <b>{td("detail.weakAvatarsNoticeBold")}</b>
                        {td("detail.weakAvatarsNoticeTail")}
                      </div>
                    )}
                    <div className="row wrap" style={{ marginTop: "7px" }}>
                      <AddToLoadoutButton
                        itemId={itemId}
                        avatarId={props.selectedAvatarId ?? null}
                        onToast={props.onToast}
                        onAdded={() => props.onChanged()}
                      />
                    </div>
                    <div className="hint" style={{ marginTop: "7px" }}>
                      {td("detail.registerAvatarHint")}
                    </div>
                    <RegisterAvatarSection
                      itemId={itemId}
                      onToast={props.onToast}
                      onRegistered={() => { load(); props.onChanged(); props.onAvatarRegistered?.(); }}
                    />
                    <div className="row wrap" style={{ marginTop: "7px" }}>
                      <select aria-label={td("detail.selectCompatAvatar")} value={compatPick} onChange={(e) => setCompatPick(e.target.value ? Number(e.target.value) : "")} style={{ flex: 1, minWidth: "130px" }}>
                        <option value="">{td("detail.selectAvatarOption")}</option>
                        {props.avatars.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}
                      </select>
                      <select aria-label={td("detail.compatMatchMode")} value={compatMatch} onChange={(e) => setCompatMatch(e.target.value as AvatarMatch)} style={{ width: "110px" }}>
                        <option value="any">{MATCH_LABEL.any}{td("detail.matchAnySuffix")}</option>
                        <option value="all">{MATCH_LABEL.all}{td("detail.matchAllSuffix")}</option>
                        <option value="exclude">{MATCH_LABEL.exclude}</option>
                      </select>
                      <button
                        className="btn"
                        disabled={busy || compatPick === ""}
                        onClick={() => { if (compatPick !== "") guard(addItemAvatars(itemId, [compatPick], compatMatch), td("detail.avatarAddedToast")); }}
                      >{td("detail.addBtn")}</button>
                    </div>
                  </Section>

                  <Section
                    title={<>{t("detail.notes")} {notesDirty && <Badge tone="warn">{t("detail.unsaved")}</Badge>}</>}
                    right={
                      <button
                        className={"btn tiny" + (notesDirty ? " primary" : "")}
                        disabled={notesSaving || !notesDirty}
                        title={t("detail.saveNotes")}
                        onClick={saveNotes}
                      >{notesSaving ? t("common.saving") : t("detail.saveNotes")}</button>
                    }
                  >
                    <textarea
                      rows={4}
                      value={notes}
                      onChange={(e) => setNotesDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "s") {
                          e.preventDefault();
                          if (notesDirty) saveNotes();
                        }
                      }}
                      placeholder={td("detail.notesPlaceholder")}
                      aria-label={t("detail.notes")}
                    />
                  </Section>
                </div>
              )}

              {detailTab === "unity" && (
                <div className="item-detail-tab-stack">
                  <UnityDependencyPanel key={itemId} itemId={itemId} />
                  <ItemUnityImportHistory key={itemId} itemId={itemId} />
                  <Section title={t("detail.registeredProjects")}>
                    <div className="row wrap">
                      {props.projects.map((p) => {
                        const u = usage ? usage.find((x) => x.projectId === p.id) ?? null : null;
                        return (
                          <span key={p.id} className="row" style={{ gap: "4px", alignItems: "center" }}>
                            <button className="btn tiny" onClick={() => props.onMarkImported(itemId, p.id)} title={p.path}>{td("detail.markImported", { name: p.name })}</button>
                            {u && u.files > 0 ? (
                              <button
                                className="btn tiny"
                                onClick={() => setUsageOpen(usageOpen === p.id ? null : p.id)}
                                title={td("detail.usedInProjectTitle", { files: u.files, paths: u.paths.slice(0, 10).join(" / ") })}
                              >{td("detail.usedInProject", { name: u.name || p.name, files: u.files })}</button>
                            ) : usage ? (
                              <span className="hint">{td("detail.notScanned")}</span>
                            ) : null}
                            <button className="btn tiny" disabled={usageBusy !== 0} onClick={() => doScanUsage(p)}>
                              {usageBusy === p.id ? td("detail.scanningUsage") : td("detail.scanUsage")}
                            </button>
                          </span>
                        );
                      })}
                      {!props.projects.length && <span className="hint">{t("detail.noRegisteredProjects")}</span>}
                    </div>
                    {usageOpen !== null && (() => {
                      const u = usage ? usage.find((x) => x.projectId === usageOpen) : null;
                      if (!u || !u.paths.length) return null;
                      return (
                        <div className="hint mono" style={{ marginTop: "4px", wordBreak: "break-all", fontSize: "10px" }}>
                          {td("detail.actualRefs", {
                            name: u.name || "#" + u.projectId,
                            shown: Math.min(5, u.paths.length),
                            total: u.files,
                            paths: u.paths.slice(0, 5).join(" | "),
                          })}
                        </div>
                      );
                    })()}
                    <div className="hint" style={{ marginTop: "4px" }}>{td("detail.usageHint")}</div>
                  </Section>
                </div>
              )}

              {detailTab === "media" && (
                <div className="item-detail-tab-stack">
                  <Section
                    title={t("detail.images")}
                    right={order ? <span className="hint">{td("detail.usingLocalOrder")}</span> : undefined}
                  >
                    <div className="img-grid">
                      {images.map((im, i) => (
                        <div className={"img-cell" + (detail.coverImageId === im.id ? " cover" : "")} key={im.id}>
                          <img
                            src={refreshedImageUrl(im.thumbUrl ?? mediaUrl(im.id, 240))}
                            alt={im.role}
                            loading="lazy"
                            style={{ cursor: "zoom-in" }}
                            title={td("detail.clickToZoom")}
                            onClick={() => setLightboxIndex(i)}
                          />
                          <div className="tags">
                            {detail.coverImageId === im.id && <Badge tone="ok">{td("detail.coverBadge")}</Badge>}
                            <Badge tone="muted">{im.role}</Badge>
                          </div>
                          <div className="ops">
                            <button className="btn tiny" disabled={busy || i === 0} onClick={() => moveImage(im.id, -1)} title={td("detail.moveUp")}>↑</button>
                            <button className="btn tiny" disabled={busy || i === images.length - 1} onClick={() => moveImage(im.id, 1)} title={td("detail.moveDown")}>↓</button>
                            <button className="btn tiny" disabled={busy} onClick={() => guard(setCover(itemId, im.id), td("detail.coverSetToast"))}>{t("detail.setCover")}</button>
                            <button className="btn tiny danger" disabled={busy} onClick={() => guard(deleteImage(itemId, im.id), td("detail.imageDeletedToast"))}>{td("detail.deleteShort")}</button>
                          </div>
                        </div>
                      ))}
                      {!images.length && <div className="hint">{td("detail.noImages")}</div>}
                    </div>
                    <div className="hr" />
                    <label className="hint">{td("detail.addImgUrlLabel")}</label>
                    <div className="row">
                      <input type="url" placeholder="https://booth.pximg.net/…" value={imgUrl} onChange={(e) => setImgUrl(e.target.value)} style={{ flex: 1, minWidth: 0 }} />
                      <button className="btn" disabled={busy || !imgUrl.trim()} onClick={() => { guard(addImages(itemId, { url: imgUrl.trim(), origin: "user", role: "user" }), td("detail.addImgUrlToast")); setImgUrl(""); }}>{td("detail.addImgUrlBtn")}</button>
                    </div>
                    <label className="hint" style={{ display: "block", marginTop: "6px" }}>{td("detail.addLocalImgLabel")}</label>
                    <textarea rows={2} placeholder={td("detail.addLocalImgPlaceholder")} value={imgPaths} onChange={(e) => setImgPaths(e.target.value)} />
                    <div className="row wrap">
                      {canPickLocalFiles && (
                        <button type="button" className="btn tiny" onClick={() => void chooseLocalImages()}>{td("detail.chooseImages")}</button>
                      )}
                      <span className="spacer" />
                      <button className="btn" disabled={busy || !imgPaths.trim()} onClick={() => { guard(addImages(itemId, { paths: imgPaths.split(/[\r\n]+/).map((s) => s.trim()).filter(Boolean), origin: "user", role: "user" }), td("detail.addLocalImgToast")); setImgPaths(""); }}>{td("detail.addBtn")}</button>
                    </div>
                  </Section>

                  <Section title={t("detail.attachFiles")}>
                    <div className="col" style={{ gap: "6px" }}>
                      <input type="text" aria-label={td("detail.attachPathLabel")} placeholder={td("detail.attachPathPlaceholder")} value={assetPath} onChange={(e) => setAssetPath(e.target.value)} style={{ width: "100%" }} />
                      <div className="row wrap">
                        {canPickLocalFiles && <button type="button" className="btn tiny" onClick={() => void chooseAssetFile()}>{td("detail.chooseFile")}</button>}
                        {canPickLocalFolder && <button type="button" className="btn tiny" onClick={() => void chooseAssetFolder()}>{td("detail.chooseFolder")}</button>}
                        <span className="spacer" />
                        <button className="btn" disabled={busy || !assetPath.trim()} onClick={() => { guard(addAsset(itemId, assetPath.trim()), td("detail.attachedToast")); setAssetPath(""); }}>{td("detail.attachBtn")}</button>
                      </div>
                    </div>
                  </Section>

                  <Section title={t("detail.versionsHistory")}>
                    <VersionLinksSection itemId={itemId} onToast={props.onToast} onChanged={() => { load(); props.onChanged(); }} />
                  </Section>
                </div>
              )}

              {detailTab === "source" && (
                <div className="item-detail-tab-stack">
                  <div className="row wrap item-detail-actions">
                    <button className="btn tiny" disabled={busy} onClick={() => guard(checkUpdate(itemId), td("detail.checkUpdateToast"))}>{td("detail.checkUpdateBtn")}</button>
                    <button className="btn tiny" disabled={busy} onClick={() => guard(matchAvatars(itemId), td("detail.matchAvatarsToast"))}>{t("detail.matchAvatars")}</button>
                  </div>
                  <Section title={td("detail.metadataTitle")}>
                    <table className="kv">
                      <tbody>
                        <tr><td className="k">id / uid</td><td className="mono">{it.id} · {it.uid}</td></tr>
                        <tr>
                          <td className="k">{td("detail.metaSource")}</td>
                          <td>
                            {safeExternalUrl(it.source_url)
                              ? <a href={safeExternalUrl(it.source_url)!} target="_blank" rel="noreferrer" title={td("detail.openSourceTitle", { url: it.source_url! })}>{SITE_LABEL[it.source_site]} {it.source_item_id ?? ""}</a>
                              : <span>{SITE_LABEL[it.source_site]}{it.source_item_id ? " " + it.source_item_id : ""}</span>}
                            {boothUrlFromItem && (
                              <>
                                {" "}
                                <button className="btn tiny" disabled={boothBusy}
                                  onClick={() => runBoothLink(boothUrlFromItem, (res) => td("detail.enrichedBoothToast", { count: res?.images ?? 0 }))}
                                >{td("detail.enrichBoothBtn")}</button>
                                <BoothCorrectionSection
                                  itemId={itemId}
                                  reload={load}
                                  onChanged={props.onChanged}
                                  onToast={props.onToast}
                                />
                              </>
                            )}
                          </td>
                        </tr>
                        <tr><td className="k">{td("detail.metaShopAuthor")}</td><td>{it.shop_name ?? "—"} / {it.author ?? "—"}</td></tr>
                        <tr><td className="k">{td("detail.metaSourceCategory")}</td><td>{it.category_parent ? it.category_parent + " › " : ""}{it.category_name ?? "—"}</td></tr>
                        <tr><td className="k">{td("detail.metaPrice")}</td><td>{formatYen(it.price_yen, it.price_text)} {it.purchased ? td("detail.metaPurchased") : ""}</td></tr>
                        <tr><td className="k">{td("detail.metaDeclaredCompat")}</td><td>{td("detail.metaBodies", { count: it.compat_declared_count ?? "—" })}</td></tr>
                        <tr><td className="k">{td("detail.metaMatch")}</td><td>{it.id_match_method ?? "—"} · conf {it.id_confidence ?? "—"}</td></tr>
                        <tr><td className="k">{td("detail.metaPublished")}</td><td>{formatDate(it.published_at)}</td></tr>
                        <tr><td className="k">{td("detail.metaUpdated")}</td><td>{formatDate(it.updated_at)}</td></tr>
                        <tr><td className="k">{td("detail.metaSize")}</td><td>{formatBytes(detail.totalBytes)}</td></tr>
                      </tbody>
                    </table>
                  </Section>
                  {!boothUrlFromItem && (
                    <Section title={t("detail.linkBooth")}>
                      <div className="row wrap">
                        <input
                          type="url"
                          placeholder="https://booth.pm/zh-cn/items/6747912"
                          value={boothUrl}
                          onChange={(e) => setBoothUrl(e.target.value)}
                          style={{ flex: 1, minWidth: "180px" }}
                        />
                        <button
                          className="btn tiny"
                          disabled={!boothUrl.trim() || boothBusy}
                          onClick={async () => {
                            setBoothBusy(true); setBoothHint("");
                            try {
                              const p: any = await boothPeek(boothUrl.trim());
                              setBoothHint(td("detail.boothPeekResult", {
                                title: String(p.title ?? "").slice(0, 40),
                                images: p.images?.length ?? 0,
                                files: p.files?.length ?? 0,
                              }));
                            } catch (e) { setBoothHint(td("detail.boothPeekFailed", { err: describeError(e) })); }
                            finally { setBoothBusy(false); }
                          }}
                        >{td("detail.boothPreviewBtn")}</button>
                        <button
                          className="btn"
                          disabled={!boothUrl.trim() || boothBusy}
                          onClick={() => runBoothLink(boothUrl, (r) => {
                            const s = r?.imageStats;
                            if (!s) return td("detail.boothLinkedSimple", { id: r?.meta?.itemId ?? "", count: r?.images ?? 0 });
                            return td("detail.boothLinkedStats", {
                              id: r?.meta?.itemId ?? "",
                              downloaded: s.downloaded,
                              added: s.added,
                              reused: s.reused,
                              duplicates: s.duplicates,
                              failed: s.failed,
                            });
                          })}
                        >{td("detail.boothFetchBtn")}</button>
                        {boothBusy && <Spinner />}
                      </div>
                      {boothHint && <div className="notice" style={{ marginTop: "6px" }}>{boothHint}</div>}
                    </Section>
                  )}
                  {detail.updates && detail.updates.length > 0 && (
                    <Section title={td("detail.updateLog")}>
                      <table className="kv">
                        <tbody>
                          {detail.updates.map((u) => (
                            <tr key={u.id}><td className="k">{u.kind}</td><td>{u.detail ?? "—"}<div className="hint">{formatDate(u.created_at)}</div></td></tr>
                          ))}
                        </tbody>
                      </table>
                    </Section>
                  )}
                </div>
              )}

              {detailTab === "organize" && (
                <div className="item-detail-tab-stack">
                  <Section title={t("detail.collectionsMerge")}>
                    <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                      {(detail.collections ?? []).length === 0 && <span className="hint">{td("detail.noCollections")}</span>}
                      {(detail.collections ?? []).map((c) => (
                        <span key={c.id} className="row" style={{ gap: "2px", alignItems: "center" }}>
                          <Badge tone="violet">{c.name}</Badge>
                          <button className="btn tiny" disabled={busy} title={td("detail.removeFromCollTitle")} onClick={() => guard(removeFromCollection(c.id, itemId), td("detail.removedFromCollToast"))}>×</button>
                          <button className="btn tiny danger" disabled={busy} title={td("detail.deleteCollTitle")} onClick={() => { if (window.confirm(td("detail.confirmDeleteColl", { name: c.name }))) guard(deleteCollection(c.id), td("detail.deletedCollToast", { name: c.name })); }}>🗑</button>
                        </span>
                      ))}
                    </div>
                    <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginTop: "4px" }}>
                      <button
                        className="btn tiny"
                        disabled={relatedBusy}
                        title={td("detail.findRelatedTitle")}
                        onClick={() => findRelated(relatedLoose)}
                      >{relatedBusy ? td("detail.findingRelated") : related === null ? td("detail.findRelated") : td("detail.refindRelated")}</button>
                      <label className="row" style={{ gap: "4px", alignItems: "center", cursor: "pointer" }} title={td("detail.relatedLooseTitle")}>
                        <input
                          type="checkbox"
                          checked={relatedLoose}
                          onChange={(e) => { const v = e.target.checked; setRelatedLoose(v); if (related !== null) findRelated(v); }}
                        />
                        <span className="hint">{td("detail.relatedLooseLabel")}</span>
                      </label>
                      {related !== null && !relatedBusy && (
                        <span className="hint">{related.length ? td("detail.relatedFound", { count: related.length }) : td("detail.relatedNone")}</span>
                      )}
                    </div>
                    {related !== null && related.length > 0 && (
                      <div style={{ marginTop: "4px" }}>
                        {related.map((m) => (
                          <div key={m.itemId} className="row wrap" style={{ gap: "6px", alignItems: "center", marginTop: "2px" }}>
                            {m.score < 0.75 && <span className="badge warn" title={td("detail.similarityTitle", { pct: (m.score * 100).toFixed(0) })}>{td("detail.weakBadge")}</span>}
                            <span className="hint">{td("detail.relatedRow", { id: m.itemId, title: m.title, shared: m.shared[0] ?? m.reason })}</span>
                            <button className="btn tiny" disabled={busy} title={td("detail.addToCollTitle", { id: m.itemId })} onClick={() => doRelateCollect(m)}>{td("detail.addToCollBtn")}</button>
                            <button className="btn tiny" disabled={busy} title={td("dup.mergeIntoThisTitle", { id: m.itemId })} onClick={() => doRelateMerge(m)}>{td("detail.mergeIntoBtn")}</button>
                          </div>
                        ))}
                      </div>
                    )}
                    {(detail.collections ?? []).map((c) => {
                      const others = (collMembers[c.id] ?? []).filter((m) => m.id !== itemId && m.status !== "trashed");
                      if (!others.length) return null;
                      return (
                        <div key={"m" + c.id} className="row wrap" style={{ gap: "4px", alignItems: "center", marginTop: "4px" }}>
                          <span className="hint">{td("detail.collOthers", { name: c.name })}</span>
                          {others.map((m) => (
                            <button
                              key={m.id}
                              className="btn tiny"
                              disabled={busy}
                              title={td("detail.collMergeTitle", { id: m.id, title: m.title })}
                              onClick={() => setMergePreview({ sourceId: m.id, targetId: itemId })}
                            >{td("detail.collMergeBtn", { id: m.id, title: m.title.slice(0, 20) })}</button>
                          ))}
                        </div>
                      );
                    })}
                    <div className="row" style={{ marginTop: "6px" }}>
                      <input placeholder={td("detail.collNamePlaceholder")} value={collName} onChange={(e) => setCollName(e.target.value)} style={{ flex: 1 }} />
                      <button className="btn tiny" disabled={!collName.trim() || busy} onClick={() => guard(createCollection(collName.trim(), [itemId]), td("detail.addedToCollToast", { name: collName.trim() }))}>{td("detail.addToCollBtn")}</button>
                    </div>
                    <div className="hint">{td("detail.collExplanation")}</div>
                    <div className="hr" />
                    <label className="hint">
                      {td("detail.mergeExplainLead")}<b>{td("detail.mergeExplainDir")}</b>{td("detail.mergeExplainTail")}
                    </label>
                    <div className="row">
                      <input placeholder={td("detail.mergeSearchPlaceholder")} value={mergeQ} onChange={(e) => {
                        const raw = e.target.value;
                        setMergeQ(raw);
                        const q = raw.trim();
                        const seq = ++mergeSearchSeq.current;
                        if (q.length >= 2) {
                          listItems({ q, limit: 6 })
                            .then((r) => {
                              if (mergeSearchSeq.current !== seq) return;
                              setMergeHits(r.items.filter((x) => x.id !== itemId).map((x) => ({ id: x.id, title: x.title })));
                            })
                            .catch(() => { if (mergeSearchSeq.current === seq) setMergeHits([]); });
                        } else {
                          setMergeHits([]);
                        }
                      }} style={{ flex: 1 }} />
                    </div>
                    {mergeQ.trim().length >= 2 && mergeHits.length === 0 && (
                      <div className="hint">{td("detail.mergeNoHits")}</div>
                    )}
                    {mergeHits.length > 0 && (
                      <div className="row wrap" style={{ gap: "4px", marginTop: "4px" }}>
                        {mergeHits.map((h) => (
                          <button key={h.id} className="btn tiny" onClick={() => setMergePreview({ sourceId: itemId, targetId: h.id })}>#{h.id} {h.title.slice(0, 24)}</button>
                        ))}
                      </div>
                    )}
                  </Section>

                  {dups.length > 0 && (
                    <Section
                      title={td("dup.suspectedTitle", { count: dups.length })}
                      right={<button className="btn tiny" disabled={dupBusy} onClick={loadDups}>{dupBusy ? td("dup.checking") : td("dup.recheck")}</button>}
                    >
                      {dups.map((m) => {
                        const open = dupOpen.has(m.otherAssetId);
                        return (
                          <div className="dup-card" key={m.otherAssetId}>
                            <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                              <span>{td("dup.overlapWith", { title: m.otherTitle })}<b>{(m.similarity * 100).toFixed(1)}%</b></span>
                              <Badge tone={DUP_LEVEL_TONE[m.level]}>{td(DUP_LEVEL_KEY[m.level])}</Badge>
                              <span className="spacer" />
                              <button className="btn tiny" onClick={() => toggleDup(m.otherAssetId)}>{open ? td("dup.hideDiff") : td("dup.showDiff")}</button>
                              <button className="btn tiny" disabled={busy} title={td("dup.mergeIntoThisTitle", { id: m.otherItemId })} onClick={() => doMergeDuplicate(m)}>{td("dup.mergeIntoThis")}</button>
                              <button className="btn tiny" title={td("dup.openOtherTitle", { id: m.otherItemId })} onClick={() => requestOpenItem(m.otherItemId)}>{td("dup.openOther", { id: m.otherItemId })}</button>
                            </div>
                            <div className="hint">{m.reason}{m.otherVersionKey ? td("dup.versionSuffix", { key: m.otherVersionKey }) : ""}</div>
                            <div className="hint mono dup-path" title={m.otherPath}>{shortenPath(m.otherPath)}</div>
                            {open && (
                              <div className="dup-diff">
                                <DiffGroup label={td("dup.diffAdded")} items={m.diff.added} />
                                <DiffGroup label={td("dup.diffRemoved")} items={m.diff.removed} />
                                <DiffGroup label={td("dup.diffChanged")} items={m.diff.changed} />
                                {!m.diff.added.length && !m.diff.removed.length && !m.diff.changed.length && (
                                  <div className="hint">{td("dup.noFileDiff")}</div>
                                )}
                              </div>
                            )}
                          </div>
                        );
                      })}
                    </Section>
                  )}
                </div>
              )}
            </div>
          </div>
        </div>
        {mergePreview && (() => {
          const node = (
            <MergePreview
              sourceId={mergePreview.sourceId}
              targetId={mergePreview.targetId}
              onClose={() => setMergePreview(null)}
              onConfirm={(sourceId, targetId) => { setMergePreview(null); guard(mergeItems(sourceId, targetId), tDetail("detail.mergedPairToast", { src: sourceId, dst: targetId })); }}
            />
          );
          return typeof document !== "undefined" ? createPortal(node, document.body) : node;
        })()}
        {lightboxIndex !== null && lightboxSlides.length > 0 && (() => {
          const node = (
            <ImageLightbox
              title={detail.title}
              slides={lightboxSlides}
              initialIndex={lightboxIndex}
              onClose={() => setLightboxIndex(null)}
            />
          );
          return typeof document !== "undefined" ? createPortal(node, document.body) : node;
        })()}
      </div>
    </div>
  );
}

export type { EntryPreview };
