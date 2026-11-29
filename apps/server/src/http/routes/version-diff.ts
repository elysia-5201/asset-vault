import type { FastifyInstance } from "fastify";
import { extname } from "node:path";
import { listUnityPackage } from "../../../../../packages/core/src/unitypackage";
import { diffOrdinaryArchives } from "../../services/archive-version-diff";
import { AppError } from "../../../../../packages/core/src/contracts";
import type { Repo } from "../../db/repo";
import { fail } from "../routes";

const invalid = (message: string) => new AppError("INVALID_INPUT", message, 400);

export function registerVersionDiffRoutes(app: FastifyInstance, repo: Repo): void {
  app.get<{ Params: { id: string }; Querystring: { assetAId?: string; assetBId?: string } }>("/api/items/:id/version-diff", async (req, reply) => {
    try {
      const itemId = Number(req.params.id), assetAId = Number(req.query.assetAId), assetBId = Number(req.query.assetBId);
      if (![itemId, assetAId, assetBId].every((n) => Number.isSafeInteger(n) && n > 0) || assetAId === assetBId) throw invalid("Choose two distinct assets from this item");
      const a = repo.getAsset(assetAId), b = repo.getAsset(assetBId);
      if (!a || !b || a.item_id !== itemId || b.item_id !== itemId) throw new AppError("NOT_FOUND", "Version diff assets must belong to the selected item", 404);
      const signature = (id: number) => repo.connection.prepare("SELECT file_sha, struct_hash, guid_hash, entry_count, total_size, version_key FROM asset_signatures WHERE asset_id=?").get(id) as any ?? null;
      const [sigA, sigB] = [signature(a.id), signature(b.id)];
      const report: Record<string, unknown> = {
        itemId, generatedAt: new Date().toISOString(),
        a: { assetId: a.id, path: a.path, size: a.size, sha256: a.sha256, signature: sigA },
        b: { assetId: b.id, path: b.path, size: b.size, sha256: b.sha256, signature: sigB },
        content: null,
      };
      if (a.status !== "present" || b.status !== "present") {
        report.content = { kind: "unavailable", reason: "One or both recorded assets are not present" };
        return report;
      }
      if (extname(a.path).toLowerCase() !== ".unitypackage" || extname(b.path).toLowerCase() !== ".unitypackage") {
        const archiveDiff = await diffOrdinaryArchives(a.path, b.path);
        if (archiveDiff) {
          report.content = archiveDiff;
          return report;
        }
        report.content = {
          kind: "signature",
          sameFileHash: !!a.sha256 && !!b.sha256 ? a.sha256 === b.sha256 : null,
          sameStructure: sigA?.struct_hash && sigB?.struct_hash ? sigA.struct_hash === sigB.struct_hash : null,
          sameGuidSet: sigA?.guid_hash && sigB?.guid_hash ? sigA.guid_hash === sigB.guid_hash : null,
          note: "Archive entry paths can only be compared for Unity packages.",
        };
        return report;
      }
      const [la, lb] = await Promise.all([
        listUnityPackage(a.path, { maxAssets: 2000, maxTotalBytes: 256 * 1024 * 1024, maxEntryBytes: 64 * 1024 * 1024, includeContentHashes: true }),
        listUnityPackage(b.path, { maxAssets: 2000, maxTotalBytes: 256 * 1024 * 1024, maxEntryBytes: 64 * 1024 * 1024, includeContentHashes: true }),
      ]);
      const mapA = new Map(la.assets.map((entry) => [entry.guid.toLowerCase(), entry]));
      const mapB = new Map(lb.assets.map((entry) => [entry.guid.toLowerCase(), entry]));
      const entries = [...new Set([...mapA.keys(), ...mapB.keys()])].sort().map((guid) => {
        const left = mapA.get(guid), right = mapB.get(guid);
        const contentChanged = left && right && left.contentSha256 && right.contentSha256 ? left.contentSha256 !== right.contentSha256 : null;
        const state = !left ? "added" : !right ? "removed" : left.assetPath !== right.assetPath ? "path_changed" : contentChanged ? "content_changed" : "present_in_both";
        return { guid, state, aPath: left?.assetPath ?? null, bPath: right?.assetPath ?? null, aType: left?.type ?? null, bType: right?.type ?? null,
          aSize: left?.size ?? null, bSize: right?.size ?? null, aContentSha256: left?.contentSha256 ?? null, bContentSha256: right?.contentSha256 ?? null, contentChanged };
      });
      const byType: Record<string, { added: number; removed: number; contentChanged: number }> = {};
      for (const entry of entries) {
        const type = entry.bType ?? entry.aType ?? "Unknown";
        byType[type] ??= { added: 0, removed: 0, contentChanged: 0 };
        if (entry.state === "added") byType[type].added++;
        else if (entry.state === "removed") byType[type].removed++;
        else if (entry.contentChanged === true) byType[type].contentChanged++;
      }
      report.content = {
        kind: "unitypackage", truncated: la.truncated || lb.truncated,
        limitedA: la.limited, limitedB: lb.limited,
        counts: {
          a: la.assets.length, b: lb.assets.length,
          added: entries.filter((e) => e.state === "added").length,
          removed: entries.filter((e) => e.state === "removed").length,
          pathChanged: entries.filter((e) => e.state === "path_changed").length,
          samePath: entries.filter((e) => e.aPath !== null && e.aPath === e.bPath).length,
          contentChanged: entries.filter((e) => e.contentChanged === true).length,
          sameContent: entries.filter((e) => e.contentChanged === false).length,
          unknownContent: entries.filter((e) => e.contentChanged === null).length,
          byType,
        }, entries,
      };
      return report;
    } catch (e) { return fail(reply, e); }
  });
}
