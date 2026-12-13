import type { FastifyInstance, FastifyReply } from "fastify";
import { SEARCH_FACETS } from "../../../../../packages/core/src/search-query";
import type { ItemQuery, Repo } from "../../db/repo";
import { saveSearchConcept } from "../../services/search";
import { SEARCH_PAUSE_KEY, searchIndexStatus } from "../../services/search-index";
import type { SearchReader } from "../../services/search-reader";
import { fail } from "../routes";

export interface SearchRouteDeps {
  repo: Repo;
  readSearch: (task: Parameters<SearchReader["read"]>[0], reply: FastifyReply) => Promise<unknown>;
  parseItemQuery: (q: any) => ItemQuery;
}

export function registerSearchRoutes(app: FastifyInstance, deps: SearchRouteDeps): void {
  const { repo, readSearch, parseItemQuery } = deps;

  app.get("/api/search/suggestions", async (req, reply) => {
    try { return await readSearch({ kind: "suggestions", input: String((req.query as { q?: string }).q ?? "") }, reply); }
    catch (e) { return fail(reply, e); }
  });

  app.get("/api/search/facets", async (req, reply) => {
    try {
      const query = req.query as Record<string, string>;
      const dimension = SEARCH_FACETS.find((d) => d === query.dimension);
      if (!dimension) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "请选择有效的筛选维度" } });
      return await readSearch({ kind: "facets", dimension, query: parseItemQuery(query) }, reply);
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/search/alternatives", async (req, reply) => {
    try {
      return await readSearch({ kind: "alternatives", query: parseItemQuery(req.query) }, reply);
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/search/index", async () => ({
    ...searchIndexStatus(repo.connection), paused: repo.getSetting(SEARCH_PAUSE_KEY) === "1",
  }));

  app.post("/api/search/index", async (req, reply) => {
    try {
      const { action } = (req.body ?? {}) as { action?: string };
      if (action === "pause" || action === "resume") {
        repo.setSetting(SEARCH_PAUSE_KEY, action === "pause" ? "1" : "0");
      } else if (action === "cancel-rebuild") {
        repo.connection.transaction(() => {
          const jobs = repo.connection.prepare("SELECT id,state FROM jobs WHERE kind='reindex' AND state IN ('queued','resolving','paused')"
            + " AND json_extract(payload,'$.searchMaintenance')='rebuild'").all() as { id: number; state: string }[];
          for (const job of jobs) {
            if (job.state === "paused") repo.transitionJob(job.id, "resume");
            repo.transitionJob(job.id, "stop");
            repo.transitionJob(job.id, "cancel_apply");
          }
          repo.connection.prepare("DELETE FROM search_dirty WHERE refresh_only=1").run();
        }).immediate();
      } else if (action === "rebuild" || action === "repair") {
        const job = repo.connection.transaction(() => {
          const queued = repo.connection.prepare("SELECT id FROM jobs WHERE kind='reindex' AND state IN ('queued','resolving','paused')"
            + " AND json_extract(payload,'$.searchMaintenance')=? ORDER BY id DESC LIMIT 1").pluck().get(action);
          return queued ? { id: Number(queued) } : repo.createJob("reindex", null, { searchMaintenance: action });
        }).immediate();
        return { jobId: job.id };
      } else return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "未知搜索维护操作" } });
      return { ...searchIndexStatus(repo.connection), paused: repo.getSetting(SEARCH_PAUSE_KEY) === "1" };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/search/lexicon", async () => ({
    concepts: (repo.connection.prepare("SELECT concept_json FROM search_lexicon ORDER BY id").pluck().all() as string[]).map((json) => JSON.parse(json)),
  }));

  app.put("/api/search/lexicon/:id", async (req, reply) => {
    try {
      const id = (req.params as { id: string }).id;
      saveSearchConcept(repo.connection, { ...(req.body as Parameters<typeof saveSearchConcept>[1]), id });
      return { id };
    } catch (e) { return fail(reply, e); }
  });

  app.delete("/api/search/lexicon/:id", async (req) => ({
    removed: repo.connection.prepare("DELETE FROM search_lexicon WHERE id=?").run((req.params as { id: string }).id).changes > 0,
  }));
}
