/**
 * Validate external URLs before rendering them into `<a href={...}>` sinks.
 * Allows only `http:` and `https:` schemes so `javascript:` / `data:` payloads
 * from metadata or upstream responses can never execute.
 */
export function safeExternalUrl(raw?: string | null): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.href;
    }
    return null;
  } catch {
    return null;
  }
}
