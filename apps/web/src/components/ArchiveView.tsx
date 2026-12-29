import { useCallback, useEffect, useMemo, useRef, useState, type HTMLAttributes } from "react";
import type { ArchiveEntry, AssetRow, UnityPackageAsset } from "@core/contracts";
import { extractAssetTemp, getAsset, getAssetTree, getUnityPackage, readEntry, reindexAsset, sendFilesToUnity, translateText, describeError, type EntryPreview } from "../api";
import { useArchiveFileDrag } from "../archive-file-drag";
import { useI18n } from "../i18n";
import { tDetail, useDetailT } from "../i18n/modules/detail";
import { buildTree, extOf, filterTree, formatBytes, isImageish, isTextish, type TreeNode } from "../util";
import { Badge, Collapsible, EvidenceLine, Section } from "./ui";
import { AssetIndexProgress } from "./AssetIndexProgress";

const INITIAL_CHILDREN = 200;
const ROOT_ENTRIES = "";
const UP_ENTRIES = "__unitypackage__";
const UNKNOWN_TYPE_KEY = "(未知)";

/** 压缩包里解析出来的 .unitypackage 资产多带一个"来自哪个包"。 */
type UpAssetRow = UnityPackageAsset & { package?: string; packageSource?: string };
type PkgRow = { label: string; source: string; size: number; assets: number; note?: string };

/** 这些内层包可以直接点开看目录（zip 进程内直读；7z/rar 走各自后端）。 */
const NESTABLE = /\.(zip|7z|rar)$/i;

function TreeNodeView(props: {
  node: TreeNode; depth: number; expanded: Set<string>; toggle: (p: string) => void; onFile: (p: string, opts?: { nested?: string }) => void;
  needle: string;
  visibleCounts: ReadonlyMap<string, number>; showMore: (p: string) => void;
  canNest: boolean; nestedOpen: Set<string>; nested: Record<string, ArchiveEntry[]>; nestedBusy: string | null; onNested: (p: string) => void;
  dragFile?: (path: string, nested?: string) => HTMLAttributes<HTMLSpanElement> | undefined;
  extractingKey?: string | null;
  onExtractDir?: (path: string, label: string) => void;
  onExtractNested?: (path: string, label: string) => void;
  selectedForUnity?: ReadonlySet<string>;
  onToggleUnityFile?: (path: string) => void;
  sendingToUnity?: boolean;
  onSendSingleToUnity?: (path: string, nested?: string) => void;
}) {
  const td = useDetailT();
  const { node } = props;
  const open = node.isDir ? props.expanded.has(node.path) || !!props.needle.trim() : false;
  const nestable = props.canNest && !node.isDir && NESTABLE.test(node.path);
  const nOpen = props.nestedOpen.has(node.path);
  const kids = props.nested[node.path] ?? [];
  const visible = props.visibleCounts.get(node.path) ?? INITIAL_CHILDREN;
  const remaining = (node.isDir ? node.children.length : kids.length) - visible;
  const fileDrag = node.isDir ? undefined : props.dragFile?.(node.path);
  const pad = (d: number) => ({ paddingLeft: 4 + d * 12 });
  const dirBusy = props.extractingKey === "dir:" + node.path;
  const nestedExtractBusy = props.extractingKey === "nested:" + node.path;
  return (
    <>
      <div className={"tree-node " + (node.isDir ? "dir" : "file")} style={pad(props.depth)}>
        {!node.isDir && !nestable && props.onToggleUnityFile && (
          <input
            type="checkbox"
            checked={!!props.selectedForUnity?.has(node.path)}
            disabled={props.sendingToUnity}
            onClick={(e) => e.stopPropagation()}
            onChange={() => props.onToggleUnityFile?.(node.path)}
            title={td("archive.unityCheckTitle")}
            style={{ marginRight: "4px", flex: "none" }}
          />
        )}
        {node.isDir
          ? <span className="nm" onClick={() => props.toggle(node.path)}>{open ? "▾" : "▸"} 📁 {node.name}</span>
          : nestable
            ? <span className="nm" {...fileDrag} onClick={() => props.onNested(node.path)} title={fileDrag ? td("archive.nestedDragTitle") : td("archive.nestedOpenTitle")}>{nOpen ? "▾" : "▸"} 📦 {node.name}</span>
            : <span className="nm" {...fileDrag} onClick={() => props.onFile(node.path)} title={fileDrag ? td("archive.fileDragTitle") : td("archive.filePreviewTitle")}>📄 {node.name}</span>}
        <span className="sz">{node.isDir ? td("archive.itemCount", { count: node.fileCount, size: formatBytes(node.totalSize) }) : formatBytes(node.size)}</span>
        {!node.isDir && !nestable && props.onSendSingleToUnity && (
          <button
            type="button"
            className="tree-act"
            disabled={props.sendingToUnity}
            onClick={(e) => { e.stopPropagation(); props.onSendSingleToUnity?.(node.path); }}
            title={td("archive.sendToUnityTitle", { name: node.name })}
          >
            {td("archive.sendToUnityShort")}
          </button>
        )}
        {node.isDir && props.onExtractDir && (
          <button
            type="button"
            className={"tree-act" + (dirBusy ? " busy" : "")}
            disabled={props.extractingKey !== null && props.extractingKey !== undefined}
            onClick={(e) => { e.stopPropagation(); props.onExtractDir?.(node.path, node.name); }}
            title={td("archive.extractDirTitle", { name: node.name })}
          >
            {dirBusy ? td("archive.extracting") : td("archive.extractAndOpen")}
          </button>
        )}
        {nestable && props.onExtractNested && (
          <button
            type="button"
            className={"tree-act" + (nestedExtractBusy ? " busy" : "")}
            disabled={props.extractingKey !== null && props.extractingKey !== undefined}
            onClick={(e) => { e.stopPropagation(); props.onExtractNested?.(node.path, node.name); }}
            title={td("archive.extractNestedTitle", { name: node.name })}
          >
            {nestedExtractBusy ? td("archive.extracting") : td("archive.extractAndOpen")}
          </button>
        )}
      </div>
      {open && node.children.slice(0, visible).map((c) => <TreeNodeView key={c.path} {...props} node={c} depth={props.depth + 1} />)}
      {nestable && nOpen && (
        props.nestedBusy === node.path
          ? <div className="tree-node file" style={pad(props.depth + 1)}><span className="hint"><span className="spin" /> {td("archive.readingNested")}</span></div>
          : kids.length === 0
            ? <div className="tree-node file" style={pad(props.depth + 1)}><span className="hint">{td("archive.nestedEmpty")}</span></div>
            : kids.slice(0, visible).map((e) => (
                <div className={"tree-node " + (e.isDir ? "dir" : "file")} key={node.path + "/" + e.path} style={pad(props.depth + 1)} title={e.isDir ? e.path : td("archive.nestedItemTitle")}>
                  <span
                    className="nm"
                    {...(!e.isDir ? props.dragFile?.(e.path, node.path) : undefined)}
                    onClick={!e.isDir ? () => props.onFile(e.path, { nested: node.path }) : undefined}
                  >{e.isDir ? "📁 " : "📄 "}{e.path}</span>
                  {!e.isDir && <span className="sz">{formatBytes(e.size)}</span>}
                  {!e.isDir && props.onSendSingleToUnity && (
                    <button
                      type="button"
                      className="tree-act"
                      disabled={props.sendingToUnity}
                      onClick={(ev) => { ev.stopPropagation(); props.onSendSingleToUnity?.(e.path, node.path); }}
                      title={td("archive.sendDirectTitle")}
                    >
                      {td("archive.sendToUnityShort")}
                    </button>
                  )}
                </div>
              ))
      )}
      {(open || nOpen) && remaining > 0 && (
        <button className="btn tiny" style={pad(props.depth + 1)} onClick={() => props.showMore(node.path)}>
          {td("archive.showMore", { count: Math.min(INITIAL_CHILDREN, remaining) })}
        </button>
      )}
    </>
  );
}

export function ArchiveView(props: {
  asset: AssetRow;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
  unityConnected?: boolean;
}) {
  const { asset } = props;
  const td = useDetailT();
  const isUp = asset.container === "unitypackage";
  const [tab, setTab] = useState<"tree" | "unitypackage">(isUp ? "unitypackage" : "tree");
  const [entries, setEntries] = useState<ArchiveEntry[]>([]);
  /** 按资产缓存解析结果：切 tab / 切资产不会把已经拿到的数据丢掉（也避免在 effect 里 setState 引发竞态）。 */
  const [pkgByAsset, setPkgByAsset] = useState<Record<number, { assets: UpAssetRow[]; byType: Record<string, number> | null; packages: PkgRow[]; truncated?: boolean; error?: string }>>({});
  const [pkgLoadingId, setPkgLoadingId] = useState<number | null>(null);
  const inFlight = useRef<Set<number>>(new Set());
  const nestedInFlight = useRef<Set<string>>(new Set());
  const previewSeq = useRef(0);
  const previewUrlRef = useRef<string | null>(null);
  const mountedRef = useRef(true);
  const currentAssetId = useRef(asset.id);
  currentAssetId.current = asset.id;
  const revokePreviewUrl = useCallback(() => {
    if (previewUrlRef.current) {
      URL.revokeObjectURL(previewUrlRef.current);
      previewUrlRef.current = null;
    }
  }, []);
  const [meta, setMeta] = useState<{
    truncated?: boolean | null; passwordProtected?: boolean; note?: string;
    /** 目录枚举摘要（null = 旧条目无记录 → 完整性未知，不冒充完整） */
    listing?: { mode?: string; complete?: boolean; contentReadLimited?: boolean } | null;
    completeness?: string;
    stoppedReason?: { code: string; message: string } | null;
    contentReadLimited?: boolean;
    quick?: boolean;
    ready?: boolean;
    reason?: string;
    message?: string;
  }>({});
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState("");
  const [needle, setNeedle] = useState("");
  const [typeFilter, setTypeFilter] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [visibleCounts, setVisibleCounts] = useState<ReadonlyMap<string, number>>(() => new Map());
  const [nested, setNested] = useState<Record<string, ArchiveEntry[]>>({});
  const [nestedOpen, setNestedOpen] = useState<Set<string>>(new Set());
  const [nestedBusy, setNestedBusy] = useState<string | null>(null);
  const { translateTargetLang, t } = useI18n();
  const [preview, setPreview] = useState<{ path: string; data: EntryPreview } | null>(null);
  const [previewTranslations, setPreviewTranslations] = useState<Record<string, string>>({});
  const [previewShowZh, setPreviewShowZh] = useState(false);
  const [previewTranslating, setPreviewTranslating] = useState(false);
  const [assetAvatars, setAssetAvatars] = useState<{ avatar_id: number; name?: string | null; source?: string | null; entry_prefix: string | null; confidence: number; evidence: string | null }[]>([]);
  const [extractingKey, setExtractingKey] = useState<string | null>(null);
  const [unitySelected, setUnitySelected] = useState<Set<string>>(() => new Set());
  const [sendingToUnity, setSendingToUnity] = useState(false);
  const sendableArchiveEntries = useMemo(
    () => entries.filter((e) => !e.isDir && !NESTABLE.test(e.path)).map((e) => e.path),
    [entries],
  );
  const toggleUnityFile = useCallback((p: string) => {
    setUnitySelected((prev) => {
      const next = new Set(prev);
      if (next.has(p)) next.delete(p);
      else next.add(p);
      return next;
    });
  }, []);
  const doSendToUnity = useCallback(async (paths?: string[], nested?: string) => {
    if (sendingToUnity) return;
    setSendingToUnity(true);
    try {
      const res = await sendFilesToUnity({ assetId: asset.id, entries: paths, nested: nested ?? null });
      props.onToast("ok", tDetail("archive.sentToUnity", { count: res.count, folder: res.targetFolder }));
      if (paths?.length && !nested) {
        setUnitySelected((prev) => {
          const next = new Set(prev);
          for (const p of paths) next.delete(p);
          return next;
        });
      }
    } catch (e) {
      props.onToast("bad", tDetail("archive.sendToUnityFailed", { err: describeError(e) }));
    } finally {
      setSendingToUnity(false);
    }
  }, [asset.id, props, sendingToUnity]);
  const looseDragAllowed = asset.container === "file" && /\.(png|jpe?g|tga|tiff?|bmp|psd|psb|fbx)$/i.test(asset.path);
  const archiveDragAllowed = /^(zip|7z|rar)$/.test(asset.container ?? "") && !meta.passwordProtected;
  const canExtractArchive = asset.status === "present" && archiveDragAllowed;
  const hasDesktopExtractOpen = typeof window !== "undefined" && typeof window.assetVaultDesktop?.extractArchiveAndOpen === "function";
  const dragFile = useArchiveFileDrag(asset.id, asset.status === "present" && (archiveDragAllowed || looseDragAllowed), props.onToast);
  const looseFileName = asset.path.split(/[\\/]/).filter(Boolean).pop() ?? "";
  const looseDragProps = looseDragAllowed ? dragFile?.(looseFileName) : undefined;

  // 资产切换：重置 + 拉"包内目录"（压缩包）或直接进 unitypackage 页（.unitypackage 本体）
  useEffect(() => {
    let alive = true;
    previewSeq.current++;
    revokePreviewUrl();
    nestedInFlight.current.clear();
    setErr(""); setPreview(null); setPreviewShowZh(false); setPreviewTranslating(false); setEntries([]);
    setNested({}); setNestedOpen(new Set()); setNestedBusy(null); setNeedle(""); setTypeFilter(null);
    setExpanded(new Set()); setVisibleCounts(new Map()); setUnitySelected(new Set());
    setTab(isUp ? "unitypackage" : "tree");
    getAsset(asset.id).then((d) => { if (alive) setAssetAvatars(d.avatars ?? []); }).catch(() => { /* 证据可缺省 */ });
    if (asset.container === "file") {
      setLoading(false);
      setMeta({ ready: true, note: tDetail("archive.looseFileNote") });
    } else if (!isUp) {
      setLoading(true);
      getAssetTree(asset.id, { quick: true })
        .then((d) => {
          if (!alive) return;
          setEntries(d.entries);
          setMeta({
            truncated: d.truncated, passwordProtected: d.passwordProtected, note: d.note,
            listing: d.listing ?? null, completeness: d.completeness,
            stoppedReason: d.stoppedReason ?? null, contentReadLimited: !!d.contentReadLimited,
            ready: d.ready, reason: d.reason, message: d.message,
            quick: d.quick,
          });
        })
        .catch((e) => { if (alive) setErr(describeError(e)); })
        .finally(() => { if (alive) setLoading(false); });
    }
    return () => { alive = false; };
  }, [asset.id, isUp, asset.container, revokePreviewUrl]);

  const refreshCachedTree = useCallback(() => {
    if (isUp) return;
    const id = asset.id;
    getAssetTree(id).then((d) => {
      if (!mountedRef.current || currentAssetId.current !== id || d.ready === false) return;
      setEntries(d.entries);
      setMeta((m) => ({ ...m, truncated: d.truncated, passwordProtected: d.passwordProtected, note: d.note,
        listing: d.listing ?? null, completeness: d.completeness, stoppedReason: d.stoppedReason ?? null,
        contentReadLimited: !!d.contentReadLimited, ready: d.ready, reason: d.reason, message: d.message, quick: false }));
    }).catch(() => { /* keep the fast preview visible if the cache refresh races indexing */ });
  }, [asset.id, isUp]);

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; previewSeq.current++; revokePreviewUrl(); };
  }, [revokePreviewUrl]);

  // unitypackage 页懒加载（压缩包要先把里面的 .unitypackage 解出来解析，别拖慢抽屉打开）
  useEffect(() => {
    if (tab !== "unitypackage") return;
    if (pkgByAsset[asset.id] || inFlight.current.has(asset.id)) return;
    inFlight.current.add(asset.id);
    setPkgLoadingId(asset.id);
    getUnityPackage(asset.id)
      .then((d) => {
        if (!mountedRef.current) return;
        setPkgByAsset((m) => ({ ...m, [asset.id]: { assets: d.assets as UpAssetRow[], byType: d.byType ?? null, packages: (d.packages ?? []) as PkgRow[], truncated: d.truncated } }));
      })
      .catch((e) => {
        if (!mountedRef.current) return;
        setPkgByAsset((m) => ({ ...m, [asset.id]: { assets: [], byType: null, packages: [], error: describeError(e) } }));
      })
      .finally(() => { inFlight.current.delete(asset.id); if (mountedRef.current) setPkgLoadingId(null); });
  }, [tab, asset.id, pkgByAsset]);

  const pkg = pkgByAsset[asset.id];
  const upAssets = pkg?.assets ?? [];
  const upByType = pkg?.byType ?? null;
  const upPackages = pkg?.packages ?? [];
  const upReady = !!pkg;
  const upLoading = pkgLoadingId === asset.id;

  // .unitypackage 本体：顺手用解析出来的资产路径把"包内目录"也填上（不然那一页永远是 0 条）
  useEffect(() => {
    if (isUp && upAssets.length && !entries.length) {
      setEntries(upAssets.map((a) => ({ path: a.assetPath, size: a.size ?? 0, isDir: false })));
      setMeta((m) => ({ ...m, note: tDetail("archive.unitypackageTreeNote") }));
    }
  }, [isUp, upAssets, entries.length]);

  const archiveTree = useMemo(() => buildTree(entries), [entries]);
  const tree = useMemo(() => filterTree(archiveTree, needle), [archiveTree, needle]);
  const visibleRoots = visibleCounts.get(ROOT_ENTRIES) ?? INITIAL_CHILDREN;
  const visibleUp = visibleCounts.get(UP_ENTRIES) ?? INITIAL_CHILDREN;
  const typeStats = useMemo<[string, number][]>(() => {
    if (upByType && Object.keys(upByType).length) return Object.entries(upByType).sort((a, b) => b[1] - a[1]);
    const m = new Map<string, number>();
    for (const a of upAssets) m.set(a.type ?? UNKNOWN_TYPE_KEY, (m.get(a.type ?? UNKNOWN_TYPE_KEY) ?? 0) + 1);
    return [...m].sort((a, b) => b[1] - a[1]);
  }, [upAssets, upByType]);
  /** 一行的类型标签：服务端 byType 用 "other" 兜底，前端自算时用 UNKNOWN_TYPE_KEY。 */
  const typeOf = useCallback((a: UpAssetRow) => a.type ?? (upByType ? "other" : UNKNOWN_TYPE_KEY), [upByType]);
  const upFiltered = useMemo(() => {
    const n = needle.trim().toLowerCase();
    return upAssets.filter((a) => (!typeFilter || typeOf(a) === typeFilter) && (!n || a.assetPath.toLowerCase().includes(n)));
  }, [upAssets, needle, typeFilter, typeOf]);
  const multiPkg = upPackages.length > 1;

  const toggle = (p: string) => setExpanded((s) => { const n = new Set(s); if (n.has(p)) n.delete(p); else n.add(p); return n; });
  const showMore = (p: string) => setVisibleCounts((counts) => new Map(counts).set(p, (counts.get(p) ?? INITIAL_CHILDREN) + INITIAL_CHILDREN));

  const openNested = useCallback((p: string) => {
    setNestedOpen((s) => { const n = new Set(s); if (n.has(p)) n.delete(p); else n.add(p); return n; });
    if (nested[p] || nestedInFlight.current.has(p)) return;
    const id = asset.id;
    nestedInFlight.current.add(p);
    setNestedBusy(p);
    getAssetTree(id, { nested: p })
      .then((d) => {
        if (!mountedRef.current || currentAssetId.current !== id) return;
        setNested((mm) => ({ ...mm, [p]: d.entries }));
      })
      .catch((e) => {
        if (!mountedRef.current || currentAssetId.current !== id) return;
        setNested((mm) => ({ ...mm, [p]: [] }));
        props.onToast("bad", tDetail("archive.nestedReadError", { err: describeError(e) }));
      })
      .finally(() => {
        nestedInFlight.current.delete(p);
        if (mountedRef.current && currentAssetId.current === id) setNestedBusy((cur) => (cur === p ? null : cur));
      });
  }, [asset.id, nested, props]);

  const openFile = (p: string, opts?: { package?: string; guid?: string; nested?: string }) => {
    const id = asset.id;
    const seq = ++previewSeq.current;
    revokePreviewUrl();
    setPreviewShowZh(false);
    setPreviewTranslating(false);
    setPreview({ path: p, data: { contentType: "…", url: null, text: tDetail("archive.loadingPreview") } });
    readEntry(id, p, opts)
      .then((d) => {
        if (!mountedRef.current || currentAssetId.current !== id || previewSeq.current !== seq) {
          if (d.url) URL.revokeObjectURL(d.url);
          return;
        }
        revokePreviewUrl();
        previewUrlRef.current = d.url;
        setPreview({ path: p, data: d });
      })
      .catch((e) => {
        if (!mountedRef.current || currentAssetId.current !== id || previewSeq.current !== seq) return;
        setPreview(null);
        props.onToast("bad", describeError(e));
      });
  };

  const previewKey = preview ? `${asset.id}:${preview.path}:${translateTargetLang}` : "";
  const cachedZh = previewKey ? previewTranslations[previewKey] : undefined;
  const canTranslatePreview = !!(
    preview
    && preview.data.url == null
    && preview.data.contentType !== "…"
    && preview.data.contentType !== "application/octet-stream"
    && preview.data.text
  );

  const togglePreviewTranslate = async () => {
    if (!preview || !canTranslatePreview || previewTranslating) return;
    if (previewShowZh) {
      setPreviewShowZh(false);
      return;
    }
    if (previewTranslations[previewKey]) {
      setPreviewShowZh(true);
      return;
    }
    const seq = previewSeq.current;
    const id = asset.id;
    const key = previewKey;
    const text = preview.data.text ?? "";
    setPreviewTranslating(true);
    try {
      const res = await translateText(text, true, translateTargetLang);
      if (!mountedRef.current || currentAssetId.current !== id || previewSeq.current !== seq) return;
      setPreviewTranslations((prev) => ({ ...prev, [key]: res.translated }));
      setPreviewShowZh(true);
    } catch (e) {
      if (!mountedRef.current || currentAssetId.current !== id || previewSeq.current !== seq) return;
      props.onToast("bad", describeError(e));
    } finally {
      if (mountedRef.current && currentAssetId.current === id && previewSeq.current === seq) {
        setPreviewTranslating(false);
      }
    }
  };

  const doReindex = () => {
    reindexAsset(asset.id).then((r) => props.onToast("ok", tDetail("archive.reindexStarted", { id: r.jobId }))).catch((e) => props.onToast("bad", describeError(e)));
  };

  const extractAndOpen = useCallback(async (opts: { key: string; label: string; entryPrefix?: string; nested?: string }) => {
    if (extractingKey !== null) return;
    setExtractingKey(opts.key);
    try {
      const bridge = typeof window !== "undefined" ? window.assetVaultDesktop?.extractArchiveAndOpen : undefined;
      if (bridge) {
        const res = await bridge({ assetId: asset.id, entryPrefix: opts.entryPrefix, nested: opts.nested });
        if (!res.ok) {
          props.onToast("bad", res.error || tDetail("archive.extractFailed"));
          return;
        }
        props.onToast(
          "ok",
          res.reused
            ? tDetail("archive.reopenedTemp", { label: opts.label, files: res.files, size: formatBytes(res.bytes) })
            : tDetail("archive.extractedAndOpened", { label: opts.label, files: res.files, size: formatBytes(res.bytes) }),
        );
      } else {
        const res = await extractAssetTemp(asset.id, { entryPrefix: opts.entryPrefix, nested: opts.nested });
        props.onToast("ok", tDetail("archive.extractedToDir", { label: opts.label, files: res.files, size: formatBytes(res.bytes), dir: res.dir }));
      }
    } catch (e) {
      props.onToast("bad", tDetail("archive.extractFailedErr", { err: describeError(e) }));
    } finally {
      if (mountedRef.current) setExtractingKey(null);
    }
  }, [asset.id, extractingKey, props]);

  return (
    <Section
      title={td("archive.sectionTitle", { id: asset.id, container: asset.container, size: formatBytes(asset.size) })}
      right={
        <div className="row" style={{ gap: "6px" }}>
          {canExtractArchive && (
            <button
              type="button"
              className="btn tiny"
              disabled={extractingKey !== null}
              onClick={() => void extractAndOpen({ key: "__root__", label: td("archive.wholePackage") })}
              title={hasDesktopExtractOpen ? td("archive.extractWholeDesktopTitle") : td("archive.extractWholeTitle")}
            >
              {extractingKey === "__root__" ? td("archive.extracting") : (hasDesktopExtractOpen ? td("archive.extractWholeOpenBtn") : td("archive.extractWholeBtn"))}
            </button>
          )}
          <button className="btn tiny" onClick={doReindex} title="POST /assets/:id/reindex">{td("archive.reindexBtn")}</button>
        </div>
      }
    >
      <div className="row wrap" style={{ marginBottom: "6px" }}>
        <Badge tone={asset.status === "present" ? "ok" : "warn"}>{asset.status}</Badge>
        <Badge>{asset.kind}</Badge>
        <Badge tone={asset.sha256_state === "ok" ? "ok" : "muted"}>sha256:{asset.sha256_state}</Badge>
        <Badge tone="muted">{asset.discovered_by}</Badge>
      </div>
      <div className="evidence" style={{ marginBottom: "6px" }} title="assets.path">{asset.path}</div>
      {looseDragProps && <div className="row wrap archive-drag-hint" style={{ marginBottom: "6px" }}>
        <span className="btn tiny" {...looseDragProps}>{td("archive.dragToUnity")}</span>
        {props.unityConnected && (
          <button type="button" className="btn tiny primary" disabled={sendingToUnity} onClick={() => void doSendToUnity(undefined)}>
            {sendingToUnity ? td("archive.sending") : td("archive.sendToSelectedUnity")}
          </button>
        )}
        <span className="hint">{td("archive.looseDragHint")}</span>
      </div>}
      <AssetIndexProgress assetId={asset.id} active={asset.status === "present"} onArchiveReady={isUp ? undefined : refreshCachedTree} />
      {assetAvatars.length > 0 && (
        <div style={{ marginBottom: "6px" }}>
          <Collapsible label={td("archive.assetAvatarsLabel")} count={assetAvatars.length} defaultOpen={assetAvatars.length <= 3}>
            {assetAvatars.map((x, i) => (
              <EvidenceLine
                key={i} name={x.name || ("avatar#" + x.avatar_id)} prefix={x.entry_prefix} confidence={x.confidence} evidence={x.evidence} source={x.source ?? "auto"}
              />
            ))}
          </Collapsible>
        </div>
      )}
      <div className="seg" style={{ marginBottom: "6px" }}>
        <button className={tab === "tree" ? "on" : ""} onClick={() => setTab("tree")}>{td("archive.tabTree", { count: entries.length })}</button>
        <button className={tab === "unitypackage" ? "on" : ""} onClick={() => setTab("unitypackage")}>{td("archive.tabUnityPackage", { count: upReady ? upAssets.length : "…" })}</button>
      </div>
      <input type="search" placeholder={td("archive.filterPlaceholder")} value={needle} onChange={(e) => setNeedle(e.target.value)} style={{ marginBottom: "6px" }} />
      {loading && <div className="hint"><span className="spin" /> {td("archive.reading")}</div>}
      {tab === "unitypackage" && upLoading && <div className="hint"><span className="spin" /> {td("archive.parsingUp")}</div>}
      {err && <div className="err">{err}</div>}
      {meta.passwordProtected && <div className="err">{td("archive.passwordProtected")}</div>}
      {meta.truncated && (
        <div className="notice">
          {td("archive.truncated", { count: entries.length })}
          {meta.stoppedReason ? ": " + meta.stoppedReason.message : ""}
        </div>
      )}
      {meta.completeness === "unknown" && (
        <div className="hint">{td("archive.completenessUnknown")}</div>
      )}
      {meta.listing?.complete === true && meta.contentReadLimited && (
        <div className="hint">{td("archive.contentReadLimited")}</div>
      )}
      {meta.note && <div className="hint">{meta.note}</div>}
      {meta.ready === false && (
        <div className="notice">
          {meta.message ?? td("archive.cacheNotReady")}
        </div>
      )}
      {meta.quick && <div className="hint">{td("archive.quickPreviewNote")}</div>}

      {tab === "tree" && !loading && !err && (
        <>
          {props.unityConnected && canExtractArchive && !isUp && sendableArchiveEntries.length > 0 && (
            <div className="row wrap" style={{ gap: "6px", marginBottom: "6px", padding: "6px 8px", borderRadius: "8px", background: "var(--surface-inset)", border: "1px solid var(--line-soft)" }}>
              <button
                type="button"
                className="btn tiny primary"
                disabled={sendingToUnity || unitySelected.size === 0}
                onClick={() => void doSendToUnity([...unitySelected])}
                title={td("archive.sendSelectedUnityTitle")}
              >
                {sendingToUnity ? td("archive.sending") : td("archive.sendSelectedUnity", { count: unitySelected.size })}
              </button>
              <button
                type="button"
                className="btn tiny"
                disabled={sendingToUnity}
                onClick={() => setUnitySelected(new Set(sendableArchiveEntries.slice(0, 100)))}
              >
                {td("archive.selectAllFiles", { count: sendableArchiveEntries.length })}
              </button>
              {unitySelected.size > 0 && (
                <button type="button" className="btn tiny ghost" disabled={sendingToUnity} onClick={() => setUnitySelected(new Set())}>
                  {td("archive.clearSelection")}
                </button>
              )}
            </div>
          )}
          {dragFile && tree.length > 0 && <div className="hint archive-drag-hint">{td("archive.dragHint")}</div>}
          {!isUp && entries.some((e) => NESTABLE.test(e.path)) && (
            <div className="hint" style={{ marginBottom: "4px" }}>{td("archive.nestedHint")}</div>
          )}
          {tree.length
            ? <div className="tree">{tree.slice(0, visibleRoots).map((n) => (
                <TreeNodeView
                  key={n.path} node={n} depth={0} expanded={expanded} toggle={toggle} onFile={openFile} needle={needle}
                  visibleCounts={visibleCounts} showMore={showMore}
                  canNest nestedOpen={nestedOpen} nested={nested} nestedBusy={nestedBusy} onNested={openNested} dragFile={dragFile}
                  extractingKey={extractingKey}
                  onExtractDir={canExtractArchive && !isUp ? (p, name) => void extractAndOpen({ key: "dir:" + p, label: name, entryPrefix: p }) : undefined}
                  onExtractNested={canExtractArchive && !isUp ? (p, name) => void extractAndOpen({ key: "nested:" + p, label: name, nested: p }) : undefined}
                  selectedForUnity={props.unityConnected && canExtractArchive && !isUp ? unitySelected : undefined}
                  onToggleUnityFile={props.unityConnected && canExtractArchive && !isUp ? toggleUnityFile : undefined}
                  sendingToUnity={sendingToUnity}
                  onSendSingleToUnity={props.unityConnected && canExtractArchive && !isUp ? (p, nestedPath) => void doSendToUnity([p], nestedPath) : undefined}
                />
              ))}{tree.length > visibleRoots && <button className="btn tiny" onClick={() => showMore(ROOT_ENTRIES)}>{td("archive.showMore", { count: Math.min(INITIAL_CHILDREN, tree.length - visibleRoots) })}</button>}</div>
            : <div className="hint">{td("archive.noEntries")}</div>}
        </>
      )}

      {tab === "unitypackage" && pkg?.error && <div className="err">{pkg.error}</div>}
      {tab === "unitypackage" && !upLoading && !err && (
        <>
          {upPackages.length > 0 && (
            <div style={{ marginBottom: "6px" }}>
              {upPackages.map((p, i) => (
                <div className="evidence" key={i} title={p.source}>
                  📦 {p.label} · {formatBytes(p.size)} · {td("archive.pkgItemCount", { count: p.assets })}{p.note ? td("archive.pkgFrom", { note: p.note }) : ""}
                </div>
              ))}
            </div>
          )}
          {typeStats.length > 0 && (
            <div className="row wrap" style={{ gap: "4px", marginBottom: "6px" }}>
              <button className={"tag-chip" + (typeFilter === null ? " on" : "")} onClick={() => setTypeFilter(null)} title={td("archive.showAllTypes")}>{td("archive.allTypesCount", { count: upAssets.length })}</button>
              {typeStats.map(([t, n]) => {
                const label = t === UNKNOWN_TYPE_KEY ? td("archive.unknownType") : t;
                return (
                  <button
                    key={t}
                    className={"tag-chip" + (typeFilter === t ? " on" : "")}
                    title={td("archive.onlyTypeTitle", { type: label, count: n })}
                    onClick={() => setTypeFilter(typeFilter === t ? null : t)}
                  >{label} {n}</button>
                );
              })}
              <span className="hint" style={{ alignSelf: "center" }}>{td("archive.clickTypeFilter")}</span>
            </div>
          )}
          <div className="tree">
            {upFiltered.slice(0, visibleUp).map((a) => (
              <div
                className="tree-node file" key={(a.package ?? "") + a.guid}
                title={td("archive.upEntryTitle", { guid: a.guid })}
                style={{ cursor: "pointer" }}
                onClick={() => openFile(a.assetPath, { package: a.packageSource, guid: a.guid })}
              >
                <span className="nm">{a.hasPreview ? "🖼" : "📄"} {a.assetPath}</span>
                <span className="sz">{multiPkg && a.package ? a.package + " · " : ""}{a.type ?? "?"} · {formatBytes(a.size)} · {a.guid.slice(0, 8)}</span>
              </div>
            ))}
            {upFiltered.length > visibleUp && (
              <button className="btn tiny" onClick={() => showMore(UP_ENTRIES)}>
                {td("archive.showMore", { count: Math.min(INITIAL_CHILDREN, upFiltered.length - visibleUp) })}
              </button>
            )}
            {!upFiltered.length && <div className="hint">{upAssets.length ? td("archive.upNoMatch", { filter: (typeFilter ? td("archive.upFilterType", { type: typeFilter === UNKNOWN_TYPE_KEY ? td("archive.unknownType") : typeFilter }) : "") + (needle ? td("archive.upFilterPath", { needle }) : "") }) : td("archive.upEmpty")}</div>}
          </div>
        </>
      )}

      {preview && (
        <div style={{ marginTop: "7px" }}>
          <div className="row">
            <span className="hint mono">{preview.path}</span>
            <span className="spacer" />
            <span className="hint">{preview.data.contentType}</span>
            {canTranslatePreview && (
              <button
                type="button"
                className="btn tiny"
                disabled={previewTranslating}
                onClick={() => void togglePreviewTranslate()}
              >
                {previewTranslating ? t("modding.translating") : previewShowZh ? t("modding.showOriginal") : cachedZh ? t("translate.viewTranslation") : `🌐 ${t("modding.translateDesc")}`}
              </button>
            )}
            <button className="btn tiny" onClick={() => { previewSeq.current++; revokePreviewUrl(); setPreviewShowZh(false); setPreviewTranslating(false); setPreview(null); }}>{t("translate.closePreview")}</button>
          </div>
          {preview.data.url
            ? <img src={preview.data.url} alt="" style={{ maxWidth: "100%", maxHeight: "300px", borderRadius: "8px", marginTop: "5px" }} />
            : preview.data.contentType === "application/octet-stream"
              ? <div className="hint" style={{ marginTop: "5px" }}>{td("archive.binaryNoPreview", { size: formatBytes(preview.data.bytes ?? 0) })}</div>
              : <div className="pre" style={{ marginTop: "5px" }}>{previewShowZh && cachedZh ? cachedZh : (preview.data.text ?? td("archive.emptyPreview"))}</div>}
          {preview.data.url == null && preview.data.contentType !== "application/octet-stream" && preview.data.text && !isTextish(extOf(preview.path)) && !isImageish(extOf(preview.path)) && (
            <div className="hint">{td("archive.textPreviewFallback")}</div>
          )}
        </div>
      )}
    </Section>
  );
}
