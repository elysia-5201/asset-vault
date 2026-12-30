const CACHE_TTL_MS = 15_000;
const PING_TTL_MS = 6_000;
const PORTS = [7317, 7318, 7319, 7320, 7321];
const PROTOCOL = "booth-status-v1";
const cache = new Map();
let successfulPort = null;
let probePromise = null;
let connectionState = {
  state: "checking",
  port: null,
  totalItems: null,
  boothItems: null,
  checkedAt: null,
};

function isBoothUrl(raw) {
  try {
    const url = new URL(raw);
    return url.protocol === "https:" && (url.hostname === "booth.pm" || url.hostname.endsWith(".booth.pm"));
  } catch { return false; }
}

function isExtensionPage(sender) {
  if (!sender || sender.id !== chrome.runtime.id || sender.tab) return false;
  try {
    const base = chrome.runtime.getURL("");
    if (typeof sender.url === "string" && sender.url) return sender.url.startsWith(base);
    if (typeof sender.origin === "string" && sender.origin) return (sender.origin + "/").startsWith(base);
    return true;
  } catch { return !sender.tab; }
}

function cleanIds(value) {
  if (!Array.isArray(value) || value.length < 1 || value.length > 100) return null;
  if (value.some((id) => typeof id !== "string" || !/^[1-9]\d{0,15}$/.test(id))) return null;
  return [...new Set(value)].sort();
}

function setConnection(next) {
  connectionState = {
    state: next.state,
    port: next.port ?? null,
    totalItems: typeof next.totalItems === "number" ? next.totalItems : (next.state === "connected" ? connectionState.totalItems : null),
    boothItems: typeof next.boothItems === "number" ? next.boothItems : (next.state === "connected" ? connectionState.boothItems : null),
    checkedAt: Date.now(),
  };
  updateActionBadge();
}

function t(key, subs, fallback) {
  try { return chrome.i18n?.getMessage?.(key, subs) || fallback; } catch { return fallback; }
}

function updateActionBadge() {
  if (!chrome.action) return;
  const { state, port, totalItems, boothItems } = connectionState;
  if (state === "connected") {
    chrome.action.setBadgeText({ text: "ON" }).catch(() => {});
    chrome.action.setBadgeBackgroundColor({ color: "#16a34a" }).catch(() => {});
    chrome.action.setBadgeTextColor?.({ color: "#ffffff" }).catch?.(() => {});
    const counts = typeof totalItems === "number"
      ? (typeof boothItems === "number"
        ? t("badgeCountsWithBooth", [String(totalItems), String(boothItems)], " · 库内 " + totalItems + " 条（BOOTH " + boothItems + " 条）")
        : t("badgeCounts", [String(totalItems)], " · 库内 " + totalItems + " 条"))
      : "";
    chrome.action.setTitle({ title: t("actionTitleConnected", [String(port), counts], "AssetVault 已连接 (127.0.0.1:" + port + ")" + counts) }).catch(() => {});
  } else if (state === "unauthorized") {
    chrome.action.setBadgeText({ text: "403" }).catch(() => {});
    chrome.action.setBadgeBackgroundColor({ color: "#d97706" }).catch(() => {});
    chrome.action.setBadgeTextColor?.({ color: "#ffffff" }).catch?.(() => {});
    chrome.action.setTitle({ title: t("actionTitleUnauthorized", undefined, "AssetVault 拒绝了扩展访问 — 请检查桌面端扩展白名单设置") }).catch(() => {});
  } else if (state === "offline") {
    chrome.action.setBadgeText({ text: "OFF" }).catch(() => {});
    chrome.action.setBadgeBackgroundColor({ color: "#dc2626" }).catch(() => {});
    chrome.action.setBadgeTextColor?.({ color: "#ffffff" }).catch?.(() => {});
    chrome.action.setTitle({ title: t("actionTitleOffline", undefined, "AssetVault 未连接 — 请启动 AssetVault 桌面端") }).catch(() => {});
  } else {
    chrome.action.setBadgeText({ text: "…" }).catch(() => {});
    chrome.action.setBadgeBackgroundColor({ color: "#2563eb" }).catch(() => {});
    chrome.action.setBadgeTextColor?.({ color: "#ffffff" }).catch?.(() => {});
    chrome.action.setTitle({ title: t("actionTitleChecking", undefined, "正在检测 AssetVault 连接…") }).catch(() => {});
  }
}

function orderedPorts() {
  return successfulPort ? [successfulPort, ...PORTS.filter((port) => port !== successfulPort)] : PORTS;
}

async function probePort(port) {
  try {
    const response = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/ping", {
      method: "GET",
      headers: { "X-AssetVault-Extension": PROTOCOL },
      credentials: "omit",
      cache: "no-store",
      redirect: "error",
      signal: AbortSignal.timeout(1200),
    });
    if (response.ok) {
      const data = await response.json();
      if (data?.protocol === PROTOCOL && data?.ok === true) {
        return {
          port,
          unauthorized: false,
          totalItems: typeof data.totalItems === "number" ? data.totalItems : null,
          boothItems: typeof data.boothItems === "number" ? data.boothItems : null,
        };
      }
    }
    if (response.status === 403) {
      return { port, unauthorized: true, totalItems: null, boothItems: null };
    }
    if (response.status === 404) {
      // Fallback for older AssetVault desktop servers without /ping.
      const fallback = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/status", {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-AssetVault-Extension": PROTOCOL },
        body: JSON.stringify({ itemIds: ["1"] }),
        credentials: "omit",
        cache: "no-store",
        redirect: "error",
        signal: AbortSignal.timeout(1200),
      });
      if (fallback.ok) {
        const data = await fallback.json();
        if (data?.protocol === PROTOCOL && data.items) {
          return { port, unauthorized: false, totalItems: null, boothItems: null };
        }
      }
      if (fallback.status === 403) {
        return { port, unauthorized: true, totalItems: null, boothItems: null };
      }
    }
  } catch { /* Port unavailable. */ }
  return null;
}

async function parseAppError(response, port) {
  const body = await response.json().catch(() => null);
  const code = body?.error?.code;
  if (typeof code !== "string" || typeof body?.error?.message !== "string") return null;
  if (code === "FORBIDDEN" || response.status === 403) return "forbidden";
  if (code === "TRASHED") return "trashed";
  if (code === "NOT_FOUND") return "not-found";
  if (code === "INVALID_INPUT") return "invalid-request";
  if (code === "INTERNAL" || (port === successfulPort && response.status >= 500)) return "server-error";
  return null;
}

async function probeConnection(force = false) {
  if (!force && connectionState.checkedAt && Date.now() - connectionState.checkedAt < PING_TTL_MS && connectionState.state !== "checking") {
    return { ok: connectionState.state === "connected", ...connectionState };
  }
  if (probePromise) return probePromise;
  probePromise = (async () => {
    const firstPort = successfulPort;
    let unauthorizedHit = null;
    if (firstPort !== null) {
      const hit = await probePort(firstPort);
      if (hit && !hit.unauthorized) {
        successfulPort = hit.port;
        setConnection({ state: "connected", port: hit.port, totalItems: hit.totalItems, boothItems: hit.boothItems });
        return { ok: true, ...connectionState };
      }
      if (hit?.unauthorized) unauthorizedHit = hit;
    }
    const remaining = firstPort !== null ? PORTS.filter((port) => port !== firstPort) : PORTS;
    const results = await Promise.allSettled(remaining.map((port) => probePort(port)));
    const okHit = results.find((r) => r.status === "fulfilled" && r.value && !r.value.unauthorized)?.value ?? null;
    if (okHit) {
      successfulPort = okHit.port;
      setConnection({ state: "connected", port: okHit.port, totalItems: okHit.totalItems, boothItems: okHit.boothItems });
      return { ok: true, ...connectionState };
    }
    if (!unauthorizedHit) {
      unauthorizedHit = results.find((r) => r.status === "fulfilled" && r.value?.unauthorized)?.value ?? null;
    }
    if (unauthorizedHit) {
      successfulPort = null;
      setConnection({ state: "unauthorized", port: unauthorizedHit.port, totalItems: null, boothItems: null });
      return { ok: false, error: "forbidden", ...connectionState };
    }
    successfulPort = null;
    setConnection({ state: "offline", port: null, totalItems: null, boothItems: null });
    return { ok: false, ...connectionState };
  })().finally(() => { probePromise = null; });
  return probePromise;
}

async function lookup(itemIds) {
  for (const port of orderedPorts()) {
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
      if (!response.ok) {
        const appError = await parseAppError(response, port);
        if (appError === "forbidden") {
          successfulPort = null;
          setConnection({ state: "unauthorized", port, totalItems: null, boothItems: null });
          return { ok: false, error: appError, port };
        }
        if (appError) {
          successfulPort = port;
          setConnection({ state: "connected", port });
          return { ok: false, error: appError };
        }
        continue;
      }
      const data = await response.json();
      if (data?.protocol !== PROTOCOL || !data.items || !itemIds.every((id) =>
        typeof data.items[id]?.inLibrary === "boolean" && typeof data.items[id]?.hasLocalFile === "boolean")) continue;
      successfulPort = port;
      setConnection({ state: "connected", port });
      return {
        ok: true,
        items: Object.fromEntries(itemIds.map((id) => {
          const { inLibrary, hasLocalFile } = data.items[id];
          return [id, { inLibrary, hasLocalFile }];
        })),
      };
    } catch { /* Try the next known desktop port. */ }
  }
  successfulPort = null;
  setConnection({ state: "offline", port: null, totalItems: null, boothItems: null });
  return { ok: false, error: "offline" };
}

async function addInbox(itemId, title) {
  if (typeof itemId !== "string" || !/^[1-9]\d{0,15}$/.test(itemId)
    || typeof title !== "string" || !title.trim() || title.length > 300) return { ok: false, error: "invalid-request" };
  for (const port of orderedPorts()) {
    try {
      const response = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/inbox", {
        method: "POST", headers: { "Content-Type": "application/json", "X-AssetVault-Extension": PROTOCOL },
        body: JSON.stringify({ itemId, title: title.trim() }), credentials: "omit", cache: "no-store",
        redirect: "error", signal: AbortSignal.timeout(2500),
      });
      if (!response.ok) {
        const appError = await parseAppError(response, port);
        if (appError === "forbidden") {
          successfulPort = null;
          setConnection({ state: "unauthorized", port, totalItems: null, boothItems: null });
          return { ok: false, error: appError, port };
        }
        if (appError) {
          successfulPort = port;
          setConnection({ state: "connected", port });
          return { ok: false, error: appError };
        }
        continue;
      }
      const result = await response.json();
      if (result?.created === true || result?.alreadyInLibrary === true) {
        successfulPort = port;
        if (result.created === true) {
          setConnection({
            state: "connected",
            port,
            totalItems: typeof connectionState.totalItems === "number" ? connectionState.totalItems + 1 : null,
            boothItems: typeof connectionState.boothItems === "number" ? connectionState.boothItems + 1 : null,
          });
          connectionState.checkedAt = 0;
        } else {
          setConnection({ state: "connected", port });
        }
        cache.clear();
        return { ok: true, ...result };
      }
    } catch { /* Try the next known desktop port. */ }
  }
  successfulPort = null;
  setConnection({ state: "offline", port: null, totalItems: null, boothItems: null });
  return { ok: false, error: "offline" };
}

async function openLocalItem(itemId) {
  for (const port of orderedPorts()) {
    try {
      const response = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/open", {
        method: "POST", headers: { "Content-Type": "application/json", "X-AssetVault-Extension": PROTOCOL },
        body: JSON.stringify({ itemId }), credentials: "omit", cache: "no-store", redirect: "error",
        signal: AbortSignal.timeout(2000),
      });
      if (!response.ok) {
        const appError = await parseAppError(response, port);
        if (appError === "forbidden") {
          successfulPort = null;
          setConnection({ state: "unauthorized", port, totalItems: null, boothItems: null });
          return { ok: false, error: appError, port };
        }
        if (appError) {
          successfulPort = port;
          setConnection({ state: "connected", port });
          return { ok: false, error: appError };
        }
        continue;
      }
      const result = await response.json();
      if (!Number.isSafeInteger(result?.itemId) || result.itemId < 1) continue;
      successfulPort = port;
      setConnection({ state: "connected", port });
      await chrome.tabs.create({ url: "http://127.0.0.1:" + port + "/?openItem=" + result.itemId });
      return { ok: true };
    } catch { /* Try the next known desktop port. */ }
  }
  successfulPort = null;
  setConnection({ state: "offline", port: null, totalItems: null, boothItems: null });
  return { ok: false, error: "offline" };
}

async function notifyBoothTabsRescan() {
  try {
    const tabs = await chrome.tabs.query({ url: ["https://booth.pm/*", "https://*.booth.pm/*"] });
    for (const tab of tabs) {
      if (typeof tab.id === "number") {
        chrome.tabs.sendMessage(tab.id, { type: "booth-rescan" }).catch(() => {});
      }
    }
  } catch { /* tabs query is optional */ }
}

chrome.runtime.onInstalled?.addListener(() => { void probeConnection(true); });
chrome.runtime.onStartup?.addListener(() => { void probeConnection(true); });
void probeConnection(false);

chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id) return;

  if (isExtensionPage(sender)) {
    if (message?.type === "connection-status") {
      const refresh = Boolean(message.refresh);
      if (refresh) cache.clear();
      probeConnection(refresh)
        .then(async (status) => {
          if (refresh) await notifyBoothTabsRescan();
          sendResponse(status);
        })
        .catch(() => sendResponse({ ok: false, state: "offline", port: null, totalItems: null, boothItems: null, checkedAt: Date.now() }));
      return true;
    }
    if (message?.type === "open-app") {
      probeConnection(false)
        .then(async (status) => {
          if (!status.ok || !status.port) { sendResponse({ ok: false, error: "offline" }); return; }
          await chrome.tabs.create({ url: "http://127.0.0.1:" + status.port + "/" });
          sendResponse({ ok: true, port: status.port });
        })
        .catch(() => sendResponse({ ok: false, error: "offline" }));
      return true;
    }
    return;
  }

  if (sender.frameId !== 0 || !isBoothUrl(sender.url)) return;

  if (message?.type === "booth-ping") {
    const refresh = Boolean(message.refresh);
    if (refresh) cache.clear();
    probeConnection(refresh).then(sendResponse);
    return true;
  }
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
    sendResponse({ ok: true, items: cached.items, port: successfulPort });
    return;
  }
  lookup(itemIds).then((result) => {
    if (!result.ok) { sendResponse({ ok: false, error: result.error, port: successfulPort }); return; }
    cache.set(key, { at: Date.now(), items: result.items });
    if (cache.size > 150) cache.delete(cache.keys().next().value);
    sendResponse({ ok: true, items: result.items, port: successfulPort });
  });
  return true;
});
