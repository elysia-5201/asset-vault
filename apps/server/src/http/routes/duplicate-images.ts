import type { FastifyInstance } from "fastify";
import type { Repo } from "../../db/repo";
import { findSimilarImageGroups } from "../../services/dedupe-images";
import { fail } from "../routes";

export function registerDuplicateImageRoutes(app: FastifyInstance, repo: Repo, mediaRoot: string): void {
  app.get<{ Querystring: { min?: string; limit?: string; offset?: string } }>("/api/duplicates/images", async (req, reply) => {
    try {
      const { min = "0.9", limit = "100", offset = "0" } = req.query;
      if (!/^(?:0(?:\.\d+)?|1(?:\.0+)?)$/.test(min) || !/^\d+$/.test(limit) || !/^\d+$/.test(offset)) {
        return reply.code(400).send({ error: { code: "INVALID_INPUT", message: "Invalid image duplicate scan parameters" } });
      }
      return await findSimilarImageGroups(repo, mediaRoot, { minSimilarity: Number(min), limit: Number(limit), offset: Number(offset) });
    } catch (err) { return fail(reply, err); }
  });
}
