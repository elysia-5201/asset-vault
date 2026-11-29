import type { Repo } from "../db/repo";
import { matchItem } from "./match";
import { reclassifyCategories } from "./categories";

export const MAX_LIBRARY_MAINTENANCE_ITEMS = 5000;

export interface LibraryMaintenanceOptions {
  scope: "all" | "uncategorized";
  limit?: number;
  offset?: number;
  log?: (message: string) => void;
}

export async function maintainLibrary(repo: Repo, opts: LibraryMaintenanceOptions) {
  const limit = Math.max(1, Math.min(MAX_LIBRARY_MAINTENANCE_ITEMS, Math.floor(Number(opts.limit) || 500)));
  // Title order is stable while matching/classification updates timestamps and category state.
  const result = repo.listItems({
    uncategorized: opts.scope === "uncategorized",
    includeTrashed: false,
    sort: "title",
    limit,
    offset: opts.scope === "all" ? Math.max(0, Math.floor(Number(opts.offset) || 0)) : 0,
  });
  const out = {
    scope: opts.scope,
    scanned: 0,
    matched: 0,
    avatarLinksAdded: 0,
    categoryApplied: 0,
    categorySuggested: 0,
    protected: 0,
    skipped: 0,
    errors: [] as { itemId: number; message: string }[],
    totalInScope: result.total,
    nextOffset: null as number | null,
  };
  for (const item of result.items) {
    out.scanned++;
    try {
      const match = await matchItem(repo, item.id);
      out.matched++;
      out.avatarLinksAdded += match.addedItem;
      const categorized = reclassifyCategories(repo, { itemIds: [item.id], apply: true, log: opts.log });
      out.categoryApplied += categorized.applied;
      out.categorySuggested += categorized.suggested;
      out.protected += categorized.protected;
      out.skipped += categorized.skipped;
    } catch (err) {
      out.skipped++;
      if (out.errors.length < 50) out.errors.push({ itemId: item.id, message: String((err as any)?.message ?? err) });
    }
  }
  const offset = opts.scope === "all" ? Math.max(0, Math.floor(Number(opts.offset) || 0)) : 0;
  if (offset + out.scanned < result.total && out.scanned > 0) out.nextOffset = offset + out.scanned;
  try { opts.log?.(`library maintenance: scope=${opts.scope} scanned=${out.scanned}/${result.total} matched=${out.matched} categorized=${out.categoryApplied} suggested=${out.categorySuggested} protected=${out.protected} skipped=${out.skipped}`); } catch { /* logging is observational */ }
  return out;
}
