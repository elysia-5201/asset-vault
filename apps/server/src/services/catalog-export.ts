import type { Repo } from "../db/repo";

function quoteCsv(value: unknown): string {
  let text = value === null || value === undefined ? "" : String(value);
  if (/^[=+\-@\t\r]/.test(text)) text = "'" + text;
  return `"${text.replace(/"/g, '""')}"`;
}

export function exportCatalogJson(repo: Repo, includeLocalPaths: boolean) {
  const db = repo.connection;
  const items = db.prepare(`SELECT id, uid, source_site AS sourceSite, source_item_id AS sourceItemId,
    source_url AS sourceUrl, canonical_url AS canonicalUrl, title, title_ja AS titleJa, shop_name AS shopName,
    author, price_text AS priceText, price_yen AS priceYen, purchased, purchased_at AS purchasedAt, published_at AS publishedAt,
    category_parent AS categoryParent, category_name AS categoryName, cat_id AS categoryId, cat_sub_id AS subcategoryId,
    description, adult, status, rating, favorite, notes, created_at AS createdAt, updated_at AS updatedAt FROM items ORDER BY id`).all();
  const assets = db.prepare(`SELECT id, item_id AS itemId, kind, container, ${includeLocalPaths ? "path," : ""}
    size, mtime, sha256, sha256_state AS sha256State, status, discovered_by AS discoveredBy,
    first_seen AS firstSeen, last_verified_at AS lastVerifiedAt FROM assets ORDER BY item_id,id`).all();
  const images = db.prepare(`SELECT id,item_id AS itemId,role,origin,source_url AS sourceUrl,
    ${includeLocalPaths ? "file_path AS filePath,thumb_path AS thumbPath," : ""}width,height,bytes,sha256,position,created_at AS createdAt FROM item_images ORDER BY item_id,position,id`).all();
  const roots = db.prepare(`SELECT id,${includeLocalPaths ? "path," : ""}mode,enabled,created_at AS createdAt FROM library_roots ORDER BY id`).all();
  const avatars = db.prepare(`SELECT id,name,kind,booth_item_id AS boothItemId,${includeLocalPaths ? "cover_path AS coverPath," : ""}owned,sort,created_at AS createdAt,updated_at AS updatedAt FROM avatars ORDER BY id`).all();
  const avatarAliases = db.prepare(`SELECT id,avatar_id AS avatarId,alias,lang,source FROM avatar_aliases ORDER BY avatar_id,id`).all();
  const tags = db.prepare("SELECT id,name,namespace,color,sort FROM tags ORDER BY namespace,name").all();
  const itemTags = db.prepare("SELECT item_id AS itemId,tag_id AS tagId,source FROM item_tags ORDER BY item_id,tag_id").all();
  const itemAvatars = db.prepare("SELECT item_id AS itemId,avatar_id AS avatarId,match,confidence,evidence,source FROM item_avatars ORDER BY item_id,avatar_id").all();
  return { format: "assetvault-catalog", formatVersion: 1, exportedAt: new Date().toISOString(), includesLocalPaths: includeLocalPaths,
    counts: { items: items.length, assets: assets.length, images: images.length, avatars: avatars.length, tags: tags.length },
    items, assets, images, roots, avatars, avatarAliases, tags, itemTags, itemAvatars };
}

export function exportCatalogCsv(repo: Repo, includeLocalPaths: boolean) {
  const db = repo.connection;
  const itemRows = db.prepare(`SELECT id,title,title_ja,source_site,source_item_id,source_url,author,category_parent,category_name,status,favorite FROM items ORDER BY id`).all() as Record<string, unknown>[];
  const assetRows = db.prepare(`SELECT item_id,size,${includeLocalPaths ? "path," : ""}container,status FROM assets ORDER BY item_id,id`).all() as (Record<string, unknown> & { item_id: number; size: number; path?: string })[];
  const tagRows = db.prepare("SELECT it.item_id,t.name FROM item_tags it JOIN tags t ON t.id=it.tag_id ORDER BY it.item_id,t.name").all() as { item_id: number; name: string }[];
  const avatarRows = db.prepare("SELECT ia.item_id,a.name FROM item_avatars ia JOIN avatars a ON a.id=ia.avatar_id ORDER BY ia.item_id,a.name").all() as { item_id: number; name: string }[];
  const byItem = <T extends { item_id: number }>(rows: T[]) => {
    const map = new Map<number, T[]>(); for (const row of rows) { const list = map.get(row.item_id) ?? []; list.push(row); map.set(row.item_id, list); }
    return map;
  };
  const assets = byItem(assetRows), tags = byItem(tagRows), avatars = byItem(avatarRows);
  const columns = ["item_id", "title", "title_ja", "source_site", "source_item_id", "source_url", "author", "category_parent", "category_name", "status", "favorite", "tags", "avatars", "asset_count", "asset_bytes", "asset_containers"];
  if (includeLocalPaths) columns.push("asset_paths");
  const lines = [columns.map(quoteCsv).join(",")];
  for (const item of itemRows) {
    const rows = assets.get(Number(item.id)) ?? [];
    const values: unknown[] = [item.id,item.title,item.title_ja,item.source_site,item.source_item_id,item.source_url,item.author,
      item.category_parent,item.category_name,item.status,item.favorite,
      (tags.get(Number(item.id)) ?? []).map(x => (x as { name: string }).name).join("; "),
      (avatars.get(Number(item.id)) ?? []).map(x => (x as { name: string }).name).join("; "),rows.length,
      rows.reduce((sum, x) => sum + Number(x.size ?? 0), 0),[...new Set(rows.map(x => String(x.container ?? "")))].join("; ")];
    if (includeLocalPaths) values.push(rows.map(x => x.path ?? "").join("; "));
    lines.push(values.map(quoteCsv).join(","));
  }
  return lines.join("\r\n") + "\r\n";
}
