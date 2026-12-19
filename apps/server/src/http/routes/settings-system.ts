import type { FastifyInstance } from "fastify";
import { createReadStream, existsSync, mkdirSync } from "node:fs";
import { compareVersions, parseVersion, stripVersionPrefix } from "../../../../../packages/core/src/version";
import type { Repo } from "../../db/repo";
import { matchItem } from "../../services/match";
import type { MediaStore } from "../../services/media";
import { isLoopbackMcpUrl, publicMcpUrl, UNITY_MCP_URLS, validateUnityMcpUrl } from "../../services/unity";
import { listWatches, setWatches, type InboxWatcher } from "../../services/watcher";
import { toInt } from "../../util";
import { downloadRootOf, fail } from "../routes";

const DEFAULT_UPDATE_REPO = "elysia-5201/asset-vault";
const UPDATE_REPO_KEY = "update_repo";
const UPDATE_TOKEN_KEY = "update_token";
const UPDATE_CACHE_KEY = "update_last_check";
const UPDATE_CACHE_TTL_MS = 6 * 60 * 60 * 1000;
const UPDATE_TIMEOUT_MS = 8000;
const UPDATE_NOTES_LIMIT = 2000;
const REPO_SLUG_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;

function isValidRepoSlug(slug: string): boolean {
  if (!REPO_SLUG_RE.test(slug)) return false;
  const [owner, repo] = slug.split("/");
  return owner !== "." && owner !== ".." && repo !== "." && repo !== "..";
}

interface UpdateCacheEntry { repo: string; checkedAt: string; payload: Record<string, unknown> }

function tagById(repo: Repo, id: number): any {
  const row = (repo.listTags() as any[]).find((t: any) => Number(t.id) === Number(id));
  return row ?? { id, name: "", namespace: null, color: null, sort: 0, itemCount: 0 };
}

function updateRepoSlug(repo: Repo): string {
  const raw = (repo.getSetting(UPDATE_REPO_KEY) ?? "").trim();
  const slug = raw || DEFAULT_UPDATE_REPO;
  return isValidRepoSlug(slug) ? slug : "";
}

function readUpdateCache(repo: Repo): UpdateCacheEntry | null {
  try {
    const raw = repo.getSetting(UPDATE_CACHE_KEY);
    if (!raw) return null;
    const j = JSON.parse(raw) as UpdateCacheEntry;
    if (!j || typeof j.repo !== "string" || typeof j.checkedAt !== "string" || !j.payload) return null;
    return j;
  } catch { return null; }
}

async function fetchLatestRelease(slug: string, token: string): Promise<any> {
  const ac = new AbortController();
  const timer = setTimeout(() => ac.abort(), UPDATE_TIMEOUT_MS);
  try {
    const headers: Record<string, string> = { "user-agent": "AssetVault-UpdateCheck", accept: "application/vnd.github+json" };
    if (token) headers.authorization = "Bearer " + token;
    const res = await fetch("https://api.github.com/repos/" + slug + "/releases/latest", { headers, signal: ac.signal, redirect: "follow" });
    if (!res.ok) {
      if (res.status === 404) throw new Error("仓库或 Release 不存在：" + slug + "（还没发布过 Release？）");
      if (res.status === 403 || res.status === 429) throw new Error("GitHub API 限流（HTTP " + res.status + "）：稍后重试，或配置 settings." + UPDATE_TOKEN_KEY);
      throw new Error("GitHub API HTTP " + res.status);
    }
    return await res.json();
  } finally {
    clearTimeout(timer);
  }
}

async function runUpdateCheck(repo: Repo, current: string, force: boolean): Promise<Record<string, unknown>> {
  const checkedAt = new Date().toISOString();
  const failed = (error: string): Record<string, unknown> => ({ ok: false, error, current, checkedAt });
  try {
    if (!parseVersion(current)) return failed("当前应用版本号无法解析：" + String(current));
    const slug = updateRepoSlug(repo);
    if (!slug) return failed("settings." + UPDATE_REPO_KEY + " 形状不合法（应为 owner/repo）：" + (repo.getSetting(UPDATE_REPO_KEY) ?? ""));

    const cached = readUpdateCache(repo);
    if (!force && cached && cached.repo === slug) {
      const age = Date.now() - Date.parse(cached.checkedAt);
      if (Number.isFinite(age) && age >= 0 && age < UPDATE_CACHE_TTL_MS) {
        return { ...cached.payload, fromCache: true, checkedAt: cached.checkedAt };
      }
    }

    const rel = await fetchLatestRelease(slug, (repo.getSetting(UPDATE_TOKEN_KEY) ?? "").trim());
    const tag = String(rel?.tag_name ?? "").trim();
    if (!parseVersion(tag)) return failed("Release tag 无法解析为版本号：" + (tag || "(空)"));
    const latest = stripVersionPrefix(tag);
    const assets: any[] = Array.isArray(rel?.assets) ? rel.assets : [];
    const asset = assets.find((a) => /portable/i.test(String(a?.name ?? ""))) ?? assets[0] ?? null;
    const payload: Record<string, unknown> = {
      ok: true,
      current,
      latest,
      hasUpdate: compareVersions(latest, current) > 0,
      publishedAt: typeof rel?.published_at === "string" ? rel.published_at : null,
      url: typeof rel?.html_url === "string" && rel.html_url ? rel.html_url : "https://github.com/" + slug + "/releases/tag/" + tag,
      notes: (typeof rel?.body === "string" ? rel.body : "").slice(0, UPDATE_NOTES_LIMIT),
      assetName: asset ? String(asset.name ?? "") : null,
      assetSize: asset && Number.isFinite(Number(asset.size)) ? Number(asset.size) : null,
      checkedAt,
      fromCache: false,
    };
    try { repo.setSetting(UPDATE_CACHE_KEY, JSON.stringify({ repo: slug, checkedAt, payload })); } catch { /* 缓存写失败不影响本次结果 */ }
    return payload;
  } catch (e) {
    return failed(String((e as any)?.message ?? e));
  }
}

export interface SystemRouteDeps {
  repo: Repo;
  media: MediaStore;
  watcher?: InboxWatcher;
  log: (m: string) => void;
  version: string;
  dbPath: string;
  dataDir: string;
}

export function registerSystemRoutes(app: FastifyInstance, deps: SystemRouteDeps): void {
  const { repo, media } = deps;

  // ---------- roots / tags ----------
  app.get("/api/roots", async () => ({ roots: repo.listRoots(), stats: repo.stats() }));
  app.post("/api/roots", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      if (!b?.path) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "path 必填" } });
      if (!existsSync(String(b.path))) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "路径不存在" } });
      return repo.ensureRoot(String(b.path), b.mode ?? "index_in_place", { enable: true });
    } catch (e) { return fail(reply, e); }
  });
  app.delete("/api/roots/:id", async (req, reply) => {
    try { repo.removeRoot(toInt((req.params as any).id, 0)); return { ok: true }; }
    catch (e) { return fail(reply, e); }
  });

  app.get("/api/tags", async () => ({
    tags: (repo.listTags() as any[]).slice().sort((a, b) =>
      String(a.namespace ?? "").localeCompare(String(b.namespace ?? ""))
      || (Number(a.sort ?? 0) - Number(b.sort ?? 0))
      || String(a.name).localeCompare(String(b.name))),
  }));
  app.post("/api/tags", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const name = String(b?.name ?? "").trim();
      if (!name) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "name 必填" } });
      const namespace = b?.namespace === undefined || b?.namespace === null ? null : String(b.namespace);
      const existed = (repo.listTags() as any[]).find((t: any) => String(t.name) === name && (t.namespace ?? null) === namespace);
      if (existed) return reply.status(200).send({ tag: existed, id: existed.id });
      const id = repo.ensureTag(name, namespace, b?.color === undefined || b?.color === null ? null : String(b.color));
      return reply.status(201).send({ tag: tagById(repo, id), id });
    } catch (e) { return fail(reply, e); }
  });
  app.patch("/api/tags/:id", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const patch: { name?: string; color?: string | null; sort?: number } = {};
      if (b?.name !== undefined) patch.name = String(b.name);
      if (b?.color !== undefined) patch.color = b.color === null ? null : String(b.color);
      if (b?.sort !== undefined) patch.sort = toInt(b.sort, 0);
      return { tag: repo.updateTag(toInt((req.params as any).id, 0), patch) };
    } catch (e) { return fail(reply, e); }
  });
  app.delete("/api/tags/:id", async (req, reply) => {
    try { return repo.deleteTag(toInt((req.params as any).id, 0)); }
    catch (e) { return fail(reply, e); }
  });

  // ---------- settings ----------
  app.get("/api/settings", async () => ({
    downloadRoot: downloadRootOf(repo, deps.dataDir),
    dataDir: deps.dataDir,
    dbPath: deps.dbPath,
    watchPaths: listWatches(repo),
    unityMcpUrl: publicMcpUrl((repo.getSetting("unity_mcp_url") ?? "").trim()),
    unityMcpAllowRemote: String(repo.getSetting("unity_mcp_allow_remote") ?? "") === "1",
    unityMcpCandidates: UNITY_MCP_URLS,
    updateRepo: (repo.getSetting(UPDATE_REPO_KEY) ?? "").trim(),
    updateTokenSet: !!(repo.getSetting(UPDATE_TOKEN_KEY) ?? "").trim(),
  }));

  app.put("/api/settings", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const nextAllowRemote = typeof b.unityMcpAllowRemote === "boolean"
        ? b.unityMcpAllowRemote
        : String(repo.getSetting("unity_mcp_allow_remote") ?? "") === "1";
      let nextUnityUrl: string | null = null;
      if (typeof b.unityMcpUrl === "string") {
        const check = validateUnityMcpUrl(b.unityMcpUrl, { allowRemote: nextAllowRemote });
        if (!check.ok) return reply.status(400).send({ error: { code: check.code, message: check.message } });
        nextUnityUrl = check.url;
      }
      let nextUpdateRepo: string | null = null;
      if (typeof b.updateRepo === "string") {
        const v = b.updateRepo.trim();
        if (v && !isValidRepoSlug(v)) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "updateRepo 形状应为 owner/repo" } });
        nextUpdateRepo = v;
      }
      let nextDownloadRoot: string | null = null;
      if (b.downloadRoot === null) {
        nextDownloadRoot = "";
      } else if (typeof b.downloadRoot === "string") {
        nextDownloadRoot = b.downloadRoot.trim();
      }
      const nextUpdateToken = typeof b.updateToken === "string" ? b.updateToken.trim() : null;
      if (nextDownloadRoot !== null) {
        if (nextDownloadRoot) mkdirSync(nextDownloadRoot, { recursive: true });
        repo.setSetting("download_root", nextDownloadRoot);
      }
      if (nextUnityUrl !== null) repo.setSetting("unity_mcp_url", nextUnityUrl);
      if (typeof b.unityMcpAllowRemote === "boolean") {
        repo.setSetting("unity_mcp_allow_remote", nextAllowRemote ? "1" : "");
        if (!nextAllowRemote) {
          const saved = (repo.getSetting("unity_mcp_url") ?? "").trim();
          if (saved && !isLoopbackMcpUrl(saved)) repo.setSetting("unity_mcp_url", "");
        }
      }
      if (nextUpdateRepo !== null) repo.setSetting(UPDATE_REPO_KEY, nextUpdateRepo);
      if (nextUpdateToken !== null) repo.setSetting(UPDATE_TOKEN_KEY, nextUpdateToken);
      return {
        downloadRoot: downloadRootOf(repo, deps.dataDir),
        unityMcpUrl: publicMcpUrl((repo.getSetting("unity_mcp_url") ?? "").trim()),
        unityMcpAllowRemote: String(repo.getSetting("unity_mcp_allow_remote") ?? "") === "1",
        updateRepo: (repo.getSetting(UPDATE_REPO_KEY) ?? "").trim(),
        updateTokenSet: !!(repo.getSetting(UPDATE_TOKEN_KEY) ?? "").trim(),
      };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/update-check", async (req) => {
    const q = (req.query ?? {}) as any;
    const force = q.force === "1" || q.force === "true" || q.force === 1 || q.force === true;
    return runUpdateCheck(repo, deps.version, force);
  });

  // ---------- inbox watch ----------
  app.get("/api/watch", async () => ({ watches: listWatches(repo) }));
  app.post("/api/watch", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const p = String(b?.path ?? "");
      if (!p) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "path 必填" } });
      if (!existsSync(p)) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "路径不存在" } });
      const entries = listWatches(repo).filter((e) => e.path !== p);
      entries.push({ path: p, enabled: b.enabled === false ? false : true });
      setWatches(repo, entries);
      deps.watcher?.sync();
      return { watches: listWatches(repo) };
    } catch (e) { return fail(reply, e); }
  });
  app.delete("/api/watch", async (req, reply) => {
    try {
      const p = String((req.query as any).path ?? "");
      setWatches(repo, listWatches(repo).filter((e) => e.path !== p));
      deps.watcher?.sync();
      return { watches: listWatches(repo) };
    } catch (e) { return fail(reply, e); }
  });

  // ---------- maintenance ----------
  app.post("/api/admin/rematch", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const limit = Math.max(1, toInt(b?.limit, 100000));
      const page = 500;
      const ids: number[] = [];
      for (let offset = 0; ids.length < limit; offset += page) {
        const res = repo.listItems({ limit: page, offset, includeTrashed: false });
        for (const card of res.items) { if (ids.length >= limit) break; ids.push(card.id); }
        if (res.items.length === 0 || offset + page >= res.total) break;
      }
      let done = 0, errors = 0;
      for (const id of ids) {
        try { await matchItem(repo, id, {}); done++; }
        catch { errors++; }
      }
      return { requeued: done, errors, total: ids.length };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/admin/fix-covers", async () => {
    const r = repo.fixMissingCovers();
    deps.log("fix-covers: " + r.fixed + " items");
    return r;
  });

  // ---------- media / stats / export ----------
  app.get("/api/media/:imageId", async (req, reply) => {
    try {
      const img = repo.getImage(toInt((req.params as any).imageId, 0));
      if (!img) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "图片不存在" } });
      const p = media.resolvePath(img);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "图片文件缺失" } });
      const lp = p.toLowerCase();
      const ct = lp.endsWith(".webp") ? "image/webp" : lp.endsWith(".png") ? "image/png" : lp.endsWith(".gif") ? "image/gif" : "image/jpeg";
      return reply.header("content-type", ct).header("cache-control", "public, max-age=86400").send(createReadStream(p));
    } catch (e) { return fail(reply, e); }
  });
  app.get("/api/stats", async () => repo.stats());
  app.get("/api/export/items.json", async (_req, reply) => {
    try {
      return reply.header("content-disposition", 'attachment; filename="assetvault-items.json"').send({ exportedAt: new Date().toISOString(), items: repo.exportItems(), avatars: repo.listAvatars() });
    } catch (e) { return fail(reply, e); }
  });
}
