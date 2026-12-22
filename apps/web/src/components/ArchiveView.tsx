import { useCallback, useEffect, useMemo, useRef, useState, type HTMLAttributes } from "react";
import type { ArchiveEntry, AssetRow, UnityPackageAsset } from "@core/contracts";
import { extractAssetTemp, getAsset, getAssetTree, getUnityPackage, readEntry, reindexAsset, sendFilesToUnity, translateText, describeError, type EntryPreview } from "../api";
import { useArchiveFileDrag } from "../archive-file-drag";
import { buildTree, extOf, filterTree, formatBytes, isImageish, isTextish, type TreeNode } from "../util";
import { Badge, Collapsible, EvidenceLine, Section } from "./ui";
import { AssetIndexProgress } from "./AssetIndexProgress";

const INITIAL_CHILDREN = 200;
const ROOT_ENTRIES = "";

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
            title="勾选后批量发送到 Unity 当前选中的目录"
            style={{ marginRight: "4px", flex: "none" }}
          />
        )}
        {node.isDir
          ? <span className="nm" onClick={() => props.toggle(node.path)}>{open ? "▾" : "▸"} 📁 {node.name}</span>
          : nestable
            ? <span className="nm" {...fileDrag} onClick={() => props.onNested(node.path)} title={fileDrag ? "点开目录，或拖出整个内层压缩包" : "点开看这个内层压缩包的目录"}>{nOpen ? "▾" : "▸"} 📦 {node.name}</span>
            : <span className="nm" {...fileDrag} onClick={() => props.onFile(node.path)} title={fileDrag ? "单击预览，拖动到 Unity 的 Project 面板" : "读取包内文件预览"}>📄 {node.name}</span>}
        <span className="sz">{node.isDir ? node.fileCount + " 项 · " + formatBytes(node.totalSize) : formatBytes(node.size)}</span>
        {!node.isDir && !nestable && props.onSendSingleToUnity && (
          <button
            type="button"
            className="tree-act"
            disabled={props.sendingToUnity}
            onClick={(e) => { e.stopPropagation(); props.onSendSingleToUnity?.(node.path); }}
            title={`直接将「${node.name}」发送到 Unity 当前选中的文件夹`}
          >
            发到 Unity
          </button>
        )}
        {node.isDir && props.onExtractDir && (
          <button
            type="button"
            className={"tree-act" + (dirBusy ? " busy" : "")}
            disabled={props.extractingKey !== null && props.extractingKey !== undefined}
            onClick={(e) => { e.stopPropagation(); props.onExtractDir?.(node.path, node.name); }}
            title={`将「${node.name}」解压到临时目录并打开`}
          >
            {dirBusy ? "解压中…" : "解压打开"}
          </button>
        )}
        {nestable && props.onExtractNested && (
          <button
            type="button"
            className={"tree-act" + (nestedExtractBusy ? " busy" : "")}
            disabled={props.extractingKey !== null && props.extractingKey !== undefined}
            onClick={(e) => { e.stopPropagation(); props.onExtractNested?.(node.path, node.name); }}
            title={`将内层压缩包「${node.name}」解压到临时目录并打开`}
          >
            {nestedExtractBusy ? "解压中…" : "解压打开"}
          </button>
        )}
      </div>
      {open && node.children.slice(0, visible).map((c) => <TreeNodeView key={c.path} {...props} node={c} depth={props.depth + 1} />)}
      {nestable && nOpen && (
        props.nestedBusy === node.path
          ? <div className="tree-node file" style={pad(props.depth + 1)}><span className="hint"><span className="spin" /> 解内层包…</span></div>
          : kids.length === 0
            ? <div className="tree-node file" style={pad(props.depth + 1)}><span className="hint">（内层包读不出条目）</span></div>
            : kids.slice(0, visible).map((e) => (
                <div className={"tree-node " + (e.isDir ? "dir" : "file")} key={node.path + "/" + e.path} style={pad(props.depth + 1)} title={e.isDir ? e.path : "单击预览，或拖动到 Unity 的 Project 面板"}>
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
                      title="直接发送到 Unity 当前选中的文件夹"
                    >
                      发到 Unity
                    </button>
                  )}
                </div>
              ))
      )}
      {(open || nOpen) && remaining > 0 && (
        <button className="btn tiny" style={pad(props.depth + 1)} onClick={() => props.showMore(node.path)}>
          再显示 {Math.min(INITIAL_CHILDREN, remaining)} 项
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
      props.onToast("ok", `已发送 ${res.count} 个文件到 Unity：${res.targetFolder}`);
      if (paths?.length && !nested) {
        setUnitySelected((prev) => {
          const next = new Set(prev);
          for (const p of paths) next.delete(p);
          return next;
        });
      }
    } catch (e) {
      props.onToast("bad", "发送到 Unity 失败：" + describeError(e));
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
    setExpanded(new Set()); setVisibleCounts(new Map());
    setTab(isUp ? "unitypackage" : "tree");
    getAsset(asset.id).then((d) => { if (alive) setAssetAvatars(d.avatars ?? []); }).catch(() => { /* 证据可缺省 */ });
    if (asset.container === "file") {
      setLoading(false);
      setMeta({ ready: true, note: "支持的图片、PSD/PSB 和 FBX 文件可拖入 Unity 项目。" });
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
      setMeta((m) => ({ ...m, note: "包内目录由 unitypackage 里的 pathname 生成" }));
    }
  }, [isUp, upAssets, entries.length]);

  const archiveTree = useMemo(() => buildTree(entries), [entries]);
  const tree = useMemo(() => filterTree(archiveTree, needle), [archiveTree, needle]);
  const visibleRoots = visibleCounts.get(ROOT_ENTRIES) ?? INITIAL_CHILDREN;
  const typeStats = useMemo<[string, number][]>(() => {
    if (upByType && Object.keys(upByType).length) return Object.entries(upByType).sort((a, b) => b[1] - a[1]);
    const m = new Map<string, number>();
    for (const a of upAssets) m.set(a.type ?? "(未知)", (m.get(a.type ?? "(未知)") ?? 0) + 1);
    return [...m].sort((a, b) => b[1] - a[1]);
  }, [upAssets, upByType]);
  /** 一行的类型标签：服务端 byType 用 "other" 兜底，前端自算时用 "(未知)"。 */
  const typeOf = useCallback((a: UpAssetRow) => a.type ?? (upByType ? "other" : "(未知)"), [upByType]);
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
        props.onToast("bad", "内层包读不出目录：" + describeError(e));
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
    setPreview({ path: p, data: { contentType: "…", url: null, text: "载入中…" } });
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

  const previewKey = preview ? `${asset.id}:${preview.path}` : "";
  const cachedZh = previewKey ? previewTranslations[previewKey] : undefined;
  const canTranslatePreview = !!(
    preview
    && preview.data.url == null
    && preview.data.contentType !== "application/octet-stream"
    && preview.data.text
    && preview.data.text !== "载入中…"
  );

  const togglePreviewTranslate = async () => {
    if (!preview || !canTranslatePreview || previewTranslating) return;
    if (previewShowZh) {
      setPreviewShowZh(false);
      return;
    }
    const key = `${asset.id}:${preview.path}`;
    if (previewTranslations[key]) {
      setPreviewShowZh(true);
      return;
    }
    const seq = previewSeq.current;
    const id = asset.id;
    const text = preview.data.text ?? "";
    setPreviewTranslating(true);
    try {
      const res = await translateText(text, true);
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
    reindexAsset(asset.id).then((r) => props.onToast("ok", "已起 reindex 作业 #" + r.jobId)).catch((e) => props.onToast("bad", describeError(e)));
  };

  const extractAndOpen = useCallback(async (opts: { key: string; label: string; entryPrefix?: string; nested?: string }) => {
    if (extractingKey !== null) return;
    setExtractingKey(opts.key);
    try {
      const bridge = typeof window !== "undefined" ? window.assetVaultDesktop?.extractArchiveAndOpen : undefined;
      if (bridge) {
        const res = await bridge({ assetId: asset.id, entryPrefix: opts.entryPrefix, nested: opts.nested });
        if (!res.ok) {
          props.onToast("bad", res.error || "解压失败");
          return;
        }
        props.onToast(
          "ok",
          res.reused
            ? `已重新打开「${opts.label}」临时目录（${res.files} 个文件 · ${formatBytes(res.bytes)}）`
            : `已解压「${opts.label}」并打开文件夹（${res.files} 个文件 · ${formatBytes(res.bytes)}）`,
        );
      } else {
        const res = await extractAssetTemp(asset.id, { entryPrefix: opts.entryPrefix, nested: opts.nested });
        props.onToast("ok", `已解压「${opts.label}」（${res.files} 个文件 · ${formatBytes(res.bytes)}）到：${res.dir}`);
      }
    } catch (e) {
      props.onToast("bad", "解压失败：" + describeError(e));
    } finally {
      if (mountedRef.current) setExtractingKey(null);
    }
  }, [asset.id, extractingKey, props]);

  return (
    <Section
      title={<>资产 #{asset.id} · {asset.container} · {formatBytes(asset.size)}</>}
      right={
        <div className="row" style={{ gap: "6px" }}>
          {canExtractArchive && (
            <button
              type="button"
              className="btn tiny"
              disabled={extractingKey !== null}
              onClick={() => void extractAndOpen({ key: "__root__", label: "整包" })}
              title={hasDesktopExtractOpen ? "将整个压缩包解压到临时目录并自动打开资源管理器（原压缩包不动）" : "将整个压缩包解压到临时目录"}
            >
              {extractingKey === "__root__" ? "解压中…" : (hasDesktopExtractOpen ? "解压整包并打开" : "解压整包")}
            </button>
          )}
          <button className="btn tiny" onClick={doReindex} title="POST /assets/:id/reindex">重解析</button>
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
        <span className="btn tiny" {...looseDragProps}>按住拖到 Unity Project</span>
        {props.unityConnected && (
          <button type="button" className="btn tiny primary" disabled={sendingToUnity} onClick={() => void doSendToUnity(undefined)}>
            {sendingToUnity ? "发送中…" : "📤 发送到 Unity 选中目录"}
          </button>
        )}
        <span className="hint">放到 Unity Project 窗口中的目标文件夹；原库文件不会移动。</span>
      </div>}
      <AssetIndexProgress assetId={asset.id} active={asset.status === "present"} onArchiveReady={isUp ? undefined : refreshCachedTree} />
      {assetAvatars.length > 0 && (
        <div style={{ marginBottom: "6px" }}>
          <Collapsible label="该资产的适配模型证据（GET /assets/:id → avatars）" count={assetAvatars.length} defaultOpen={assetAvatars.length <= 3}>
            {assetAvatars.map((x, i) => (
              <EvidenceLine
                key={i} name={x.name || ("avatar#" + x.avatar_id)} prefix={x.entry_prefix} confidence={x.confidence} evidence={x.evidence} source={x.source ?? "auto"}
              />
            ))}
          </Collapsible>
        </div>
      )}
      <div className="seg" style={{ marginBottom: "6px" }}>
        <button className={tab === "tree" ? "on" : ""} onClick={() => setTab("tree")}>包内目录 ({entries.length})</button>
        <button className={tab === "unitypackage" ? "on" : ""} onClick={() => setTab("unitypackage")}>unitypackage 资产 ({upReady ? upAssets.length : "…"})</button>
      </div>
      <input type="search" placeholder="过滤路径…" value={needle} onChange={(e) => setNeedle(e.target.value)} style={{ marginBottom: "6px" }} />
      {loading && <div className="hint"><span className="spin" /> 读取中…</div>}
      {tab === "unitypackage" && upLoading && <div className="hint"><span className="spin" /> 解析包里的 .unitypackage…</div>}
      {err && <div className="err">{err}</div>}
      {meta.passwordProtected && <div className="err">压缩包已加密（ARCHIVE_PASSWORD），无法列目录</div>}
      {meta.truncated && (
        <div className="notice">
          目录不完整（已列出 {entries.length} 条即停止）
          {meta.stoppedReason ? "：" + meta.stoppedReason.message : ""}
        </div>
      )}
      {meta.completeness === "unknown" && (
        <div className="hint">目录完整性未知：该条目由旧版本索引，需显式重新解析后才能确认是否列全。</div>
      )}
      {meta.listing?.complete === true && meta.contentReadLimited && (
        <div className="hint">目录已完整列出；其中部分文件超过内容读取上限，预览/解压仍会受限（目录完整不等于文件都能解压）。</div>
      )}
      {meta.note && <div className="hint">{meta.note}</div>}
      {meta.ready === false && (
        <div className="notice">
          {meta.message ?? "目录缓存未就绪；请使用「重解析」显式重建。"}
        </div>
      )}
      {meta.quick && <div className="hint">快速目录预览；条目可能受上限影响，完整索引仍在后台运行。</div>}

      {tab === "tree" && !loading && !err && (
        <>
          {props.unityConnected && canExtractArchive && !isUp && sendableArchiveEntries.length > 0 && (
            <div className="row wrap" style={{ gap: "6px", marginBottom: "6px", padding: "6px 8px", borderRadius: "8px", background: "var(--surface-inset)", border: "1px solid var(--line-soft)" }}>
              <button
                type="button"
                className="btn tiny primary"
                disabled={sendingToUnity || unitySelected.size === 0}
                onClick={() => void doSendToUnity([...unitySelected])}
                title="将勾选的包内文件直接解压发送到 Unity Project 面板当前选中的目录并自动刷新"
              >
                {sendingToUnity ? "发送中…" : `📤 发送选中到 Unity 目录 (${unitySelected.size})`}
              </button>
              <button
                type="button"
                className="btn tiny"
                disabled={sendingToUnity}
                onClick={() => setUnitySelected(new Set(sendableArchiveEntries.slice(0, 100)))}
              >
                全选文件 ({sendableArchiveEntries.length})
              </button>
              {unitySelected.size > 0 && (
                <button type="button" className="btn tiny ghost" disabled={sendingToUnity} onClick={() => setUnitySelected(new Set())}>
                  清空勾选
                </button>
              )}
            </div>
          )}
          {dragFile && tree.length > 0 && <div className="hint archive-drag-hint">按住文件名拖到 Unity 的 Project 面板，或勾选后一键发送到 Unity 选中目录</div>}
          {!isUp && entries.some((e) => NESTABLE.test(e.path)) && (
            <div className="hint" style={{ marginBottom: "4px" }}>📦 的行是内层压缩包，点一下展开它的目录</div>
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
              ))}{tree.length > visibleRoots && <button className="btn tiny" onClick={() => showMore(ROOT_ENTRIES)}>再显示 {Math.min(INITIAL_CHILDREN, tree.length - visibleRoots)} 项</button>}</div>
            : <div className="hint">无条目</div>}
        </>
      )}

      {tab === "unitypackage" && pkg?.error && <div className="err">{pkg.error}</div>}
      {tab === "unitypackage" && !upLoading && !err && (
        <>
          {upPackages.length > 0 && (
            <div style={{ marginBottom: "6px" }}>
              {upPackages.map((p, i) => (
                <div className="evidence" key={i} title={p.source}>
                  📦 {p.label} · {formatBytes(p.size)} · {p.assets} 项{p.note ? " · 来自 " + p.note : ""}
                </div>
              ))}
            </div>
          )}
          {typeStats.length > 0 && (
            <div className="row wrap" style={{ gap: "4px", marginBottom: "6px" }}>
              <button className={"tag-chip" + (typeFilter === null ? " on" : "")} onClick={() => setTypeFilter(null)} title="显示全部类型">全部 {upAssets.length}</button>
              {typeStats.map(([t, n]) => (
                <button
                  key={t}
                  className={"tag-chip" + (typeFilter === t ? " on" : "")}
                  title={"只看 " + t + "（" + n + " 项）"}
                  onClick={() => setTypeFilter(typeFilter === t ? null : t)}
                >{t} {n}</button>
              ))}
              <span className="hint" style={{ alignSelf: "center" }}>点类型筛选</span>
            </div>
          )}
          <div className="tree">
            {upFiltered.map((a) => (
              <div
                className="tree-node file" key={(a.package ?? "") + a.guid}
                title={a.guid + " · 点一下看能否预览（Unity 的 .asset/.mat/.prefab/.anim 都是文本，很多能直接读）"}
                style={{ cursor: "pointer" }}
                onClick={() => openFile(a.assetPath, { package: a.packageSource, guid: a.guid })}
              >
                <span className="nm">{a.hasPreview ? "🖼" : "📄"} {a.assetPath}</span>
                <span className="sz">{multiPkg && a.package ? a.package + " · " : ""}{a.type ?? "?"} · {formatBytes(a.size)} · {a.guid.slice(0, 8)}</span>
              </div>
            ))}
            {!upFiltered.length && <div className="hint">{upAssets.length ? "过滤后无匹配（当前 " + (typeFilter ? "类型=" + typeFilter + " " : "") + (needle ? "路径含「" + needle + "」" : "") + "）" : "这个资产里没有解析出 .unitypackage 资产"}</div>}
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
                {previewTranslating ? "翻译中…" : previewShowZh ? "显示原文" : cachedZh ? "查看译文" : "🌐 译成中文"}
              </button>
            )}
            <button className="btn tiny" onClick={() => { previewSeq.current++; revokePreviewUrl(); setPreviewShowZh(false); setPreviewTranslating(false); setPreview(null); }}>关闭预览</button>
          </div>
          {preview.data.url
            ? <img src={preview.data.url} alt="" style={{ maxWidth: "100%", maxHeight: "300px", borderRadius: "8px", marginTop: "5px" }} />
            : preview.data.contentType === "application/octet-stream"
              ? <div className="hint" style={{ marginTop: "5px" }}>二进制文件（{formatBytes(preview.data.bytes ?? 0)}），不预览。</div>
              : <div className="pre" style={{ marginTop: "5px" }}>{previewShowZh && cachedZh ? cachedZh : (preview.data.text ?? "（空）")}</div>}
          {preview.data.url == null && preview.data.contentType !== "application/octet-stream" && preview.data.text && !isTextish(extOf(preview.path)) && !isImageish(extOf(preview.path)) && (
            <div className="hint">非文本/图片扩展名，按文本前 64KB 预览</div>
          )}
        </div>
      )}
    </Section>
  );
}
