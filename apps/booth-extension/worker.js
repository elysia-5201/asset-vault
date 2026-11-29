const CACHE_TTL_MS = 15_000;
const PORTS = [7317, 7318, 7319, 7320, 7321];
const PROTOCOL = "booth-status-v1";
const cache = new Map();
let successfulPort = null;

function isBoothUrl(raw) {
  try {
    const url = new URL(raw);
    return url.protocol === "https:" && (url.hostname === "booth.pm" || url.hostname.endsWith(".booth.pm"));
  } catch { return false; }
}

function cleanIds(value) {
  if (!Array.isArray(value) || value.length < 1 || value.length > 100) return null;
  if (value.some((id) => typeof id !== "string" || !/^[1-9]\d{0,15}$/.test(id))) return null;
  return [...new Set(value)].sort();
}

async function lookup(itemIds) {
  const ports = successfulPort ? [successfulPort, ...PORTS.filter((port) => port !== successfulPort)] : PORTS;
  for (const port of ports) {
    try {
      const response = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/status", {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-AssetVault-Extension": PROTOCOL },
        body: JSON.stringify({ itemIds }),
        credentials: "omit",
        cache: "no-store",
        redirect: "error",
        signal: AbortSignal.timeout(1200),
      });
      if (!response.ok) continue;
      const data = await response.json();
      if (data?.protocol !== PROTOCOL || !data.items || !itemIds.every((id) =>
        typeof data.items[id]?.inLibrary === "boolean" && typeof data.items[id]?.hasLocalFile === "boolean")) continue;
      successfulPort = port;
      return Object.fromEntries(itemIds.map((id) => {
        const { inLibrary, hasLocalFile } = data.items[id];
        return [id, { inLibrary, hasLocalFile }];
      }));
    } catch { /* Try the next known desktop port. */ }
  }
  successfulPort = null;
  return null;
}

async function addInbox(itemId, title) {
  if (typeof itemId !== "string" || !/^[1-9]\d{0,15}$/.test(itemId)
    || typeof title !== "string" || !title.trim() || title.length > 300) return { ok: false, error: "invalid-request" };
  for (const port of PORTS) {
    try {
      const response = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/inbox", {
        method: "POST", headers: { "Content-Type": "application/json", "X-AssetVault-Extension": PROTOCOL },
        body: JSON.stringify({ itemId, title: title.trim() }), credentials: "omit", cache: "no-store",
        redirect: "error", signal: AbortSignal.timeout(2500),
      });
      if (!response.ok) {
        if (response.status === 409) {
          const error = await response.json().catch(() => null);
          if (error?.error?.code === "TRASHED") return { ok: false, error: "trashed" };
        }
        continue;
      }
      const result = await response.json();
      if (result?.created === true || result?.alreadyInLibrary === true) {
        cache.clear();
        return { ok: true, ...result };
      }
    } catch { /* Try the next known desktop port. */ }
  }
  return { ok: false, error: "offline" };
}

async function openLocalItem(itemId) {
  for (const port of PORTS) {
    try {
      const response = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/open", {
        method: "POST", headers: { "Content-Type": "application/json", "X-AssetVault-Extension": PROTOCOL },
        body: JSON.stringify({ itemId }), credentials: "omit", cache: "no-store", redirect: "error",
        signal: AbortSignal.timeout(2000),
      });
      if (!response.ok) continue;
      const result = await response.json();
      if (!Number.isSafeInteger(result?.itemId) || result.itemId < 1) continue;
      await chrome.tabs.create({ url: "http://127.0.0.1:" + port + "/?openItem=" + result.itemId });
      return { ok: true };
    } catch { /* Try the next known desktop port. */ }
  }
  return { ok: false, error: "offline" };
}

chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id || sender.frameId !== 0 || !isBoothUrl(sender.url)) return;
  if (message?.type === "booth-inbox") {
    const currentId = (() => { try { return new URL(sender.url).pathname.match(/^\/(?:[a-z]{2}(?:-[a-z]{2,4})?\/)?items\/([1-9]\d{0,15})\/?$/i)?.[1] ?? null; } catch { return null; } })();
    if (!currentId || message.itemId !== currentId) { sendResponse({ ok: false, error: "invalid-request" }); return; }
    addInbox(currentId, message.title).then(sendResponse);
    return true;
  }
  if (message?.type === "booth-open") {
    const currentId = (() => { try { return new URL(sender.url).pathname.match(/^\/(?:[a-z]{2}(?:-[a-z]{2,4})?\/)?items\/([1-9]\d{0,15})\/?$/i)?.[1] ?? null; } catch { return null; } })();
    if (!currentId || message.itemId !== currentId) { sendResponse({ ok: false, error: "invalid-request" }); return; }
    openLocalItem(currentId).then(sendResponse);
    return true;
  }
  if (message?.type !== "booth-status") return;
  const itemIds = cleanIds(message.itemIds);
  if (!itemIds) { sendResponse({ ok: false, error: "invalid-request" }); return; }

  const key = itemIds.join(",");
  const cached = cache.get(key);
  if (cached && Date.now() - cached.at < CACHE_TTL_MS) {
    sendResponse({ ok: true, items: cached.items });
    return;
  }
  lookup(itemIds).then((items) => {
    if (!items) { sendResponse({ ok: false, error: "offline" }); return; }
    cache.set(key, { at: Date.now(), items });
    if (cache.size > 150) cache.delete(cache.keys().next().value);
    sendResponse({ ok: true, items });
  });
  return true;
});
