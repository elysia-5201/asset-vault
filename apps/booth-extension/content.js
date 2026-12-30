(() => {
  "use strict";
  const MAX_IDS = 100;
  const REFRESH_MS = 20_000;
  const RETRY_MS = 8_000;
  const BADGE = "data-assetvault-booth-status";
  const CONN_ATTR = "data-assetvault-booth-conn";
  function t(key, subs, fallback) {
    try { return chrome.i18n?.getMessage?.(key, subs) || fallback; } catch { return fallback; }
  }
  const styles = {
    imported: [t("badgeImported", undefined, "已导入 AssetVault"), "#e8f5ee", "#17663a"],
    saved: [t("badgeSaved", undefined, "已入库 AssetVault · 无本地文件"), "#fff4d6", "#755300"],
    offline: [t("badgeOffline", undefined, "AssetVault 暂不可连接"), "#edf0f4", "#4b5563"],
  };

  const statuses = new Map();
  const badges = new Map();
  let timer = null;
  let scanning = false;
  let pending = false;
  let connState = "checking";
  let connPort = null;
  let connCheckedAt = 0;
  let connMinimized = false;
  let lastConnKey = null;

  const OWN_SELECTOR = "[" + BADGE + "],[" + CONN_ATTR + '],[data-assetvault-booth-inbox="1"],[data-assetvault-booth-open="1"]';

  function isOwnNode(node) {
    const el = node instanceof Element ? node : node?.parentElement;
    return Boolean(el?.closest?.(OWN_SELECTOR));
  }

  function boothItemId(raw) {
    try {
      const url = new URL(raw, location.href);
      if (url.protocol !== "https:" || (url.hostname !== "booth.pm" && !url.hostname.endsWith(".booth.pm"))) return null;
      return /^\/(?:[a-z]{2}(?:-[a-z]{2,4})?\/)?items\/([1-9]\d{0,15})\/?$/i.exec(url.pathname)?.[1] ?? null;
    } catch { return null; }
  }

  function targetsForPage(detailId) {
    const targets = new Map();
    const title = detailId ? document.querySelector("main h1, h1") : null;
    if (detailId) targets.set(detailId, title);
    for (const link of document.querySelectorAll('a[href*="/items/"]')) {
      const id = boothItemId(link.href);
      if (!id || id === detailId) continue;
      const previous = targets.get(id);
      if (!previous && targets.size >= MAX_IDS) continue;
      if (!previous || (!previous.textContent.trim() && link.textContent.trim())) targets.set(id, link);
    }
    return targets;
  }

  function badgeAnchor(target) {
    const summary = target.closest(".item-card__summary");
    if (!summary) return null;
    let row = target;
    while (row && row.parentElement !== summary) row = row.parentElement;
    return row && row !== summary ? row : null;
  }

  async function query(itemIds) {
    try {
      const reply = await chrome.runtime.sendMessage({ type: "booth-status", itemIds });
      if (reply?.ok) {
        connState = "connected";
        connPort = reply.port ?? connPort;
        connCheckedAt = Date.now();
        return reply.items;
      }
      if (reply?.error === "forbidden") {
        connState = "unauthorized";
        connPort = reply.port ?? connPort;
        connCheckedAt = Date.now();
        return null;
      }
      if (reply?.error && reply.error !== "offline") {
        connCheckedAt = Date.now();
        return null;
      }
      connState = "offline";
      connPort = null;
      connCheckedAt = Date.now();
      return null;
    } catch {
      connState = "offline";
      connPort = null;
      connCheckedAt = Date.now();
      return null;
    }
  }

  async function ping(refresh = false) {
    try {
      const reply = await chrome.runtime.sendMessage({ type: "booth-ping", refresh });
      if (reply?.ok) {
        connState = "connected";
        connPort = reply.port ?? connPort;
      } else if (reply?.state === "unauthorized" || reply?.error === "forbidden") {
        connState = "unauthorized";
        connPort = reply.port ?? null;
      } else {
        connState = "offline";
        connPort = null;
      }
      connCheckedAt = Date.now();
      return Boolean(reply?.ok);
    } catch {
      connState = "offline";
      connPort = null;
      connCheckedAt = Date.now();
      return false;
    }
  }

  function renderConnectionPill() {
    if (!document.body) return;
    let host = document.querySelector("[" + CONN_ATTR + '="1"]');
    let created = false;
    if (!host) {
      created = true;
      lastConnKey = null;
      host = document.createElement("div");
      host.setAttribute(CONN_ATTR, "1");
      host.style.cssText = "position:fixed;right:14px;bottom:14px;z-index:2147483000;display:inline-flex;align-items:center;gap:6px;padding:5px 10px;border-radius:999px;font:600 12px/1.4 system-ui,-apple-system,sans-serif;box-shadow:0 4px 14px rgba(0,0,0,0.28);backdrop-filter:blur(8px);user-select:none;transition:opacity 120ms ease;";
      const mainBtn = document.createElement("button");
      mainBtn.type = "button";
      mainBtn.dataset.role = "status";
      mainBtn.style.cssText = "display:inline-flex;align-items:center;gap:6px;padding:0;margin:0;border:0;background:transparent;color:inherit;font:inherit;cursor:pointer;";
      const dot = document.createElement("span");
      dot.dataset.role = "dot";
      dot.style.cssText = "width:8px;height:8px;border-radius:50%;flex:0 0 auto;";
      const label = document.createElement("span");
      label.dataset.role = "label";
      mainBtn.append(dot, label);
      mainBtn.addEventListener("click", async () => {
        if (connMinimized) {
          connMinimized = false;
          renderConnectionPill();
          return;
        }
        connState = "checking";
        renderConnectionPill();
        statuses.clear();
        await ping(true);
        renderConnectionPill();
        schedule();
      });
      const minBtn = document.createElement("button");
      minBtn.type = "button";
      minBtn.dataset.role = "toggle";
      minBtn.textContent = "×";
      minBtn.title = t("pillCollapseTitle", undefined, "折叠状态角标");
      minBtn.style.cssText = "padding:0 2px;margin:0 0 0 2px;border:0;background:transparent;color:inherit;opacity:0.7;font:700 13px/1 system-ui,sans-serif;cursor:pointer;";
      minBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        connMinimized = true;
        renderConnectionPill();
      });
      host.append(mainBtn, minBtn);
      document.body.append(host);
    }

    const nextKey = connState + "|" + connMinimized + "|" + (connPort ?? "");
    if (!created && lastConnKey === nextKey) return;

    const dot = host.querySelector('[data-role="dot"]');
    const label = host.querySelector('[data-role="label"]');
    const minBtn = host.querySelector('[data-role="toggle"]');
    if (!dot || !label || !minBtn) return;

    const palette = connState === "connected"
      ? {
          bg: "rgba(15, 23, 35, 0.92)",
          border: "1px solid rgba(34, 197, 94, 0.55)",
          color: "#dcfce7",
          dot: "#22c55e",
          text: t("pillConnected", undefined, "AssetVault 已连接"),
          title: connPort
            ? t("pillConnectedTitlePort", [String(connPort)], "AssetVault 已连接 (127.0.0.1:" + connPort + ") · 点击刷新状态")
            : t("pillConnectedTitle", undefined, "AssetVault 已连接 · 点击刷新状态"),
        }
      : connState === "unauthorized"
        ? {
            bg: "rgba(33, 25, 14, 0.94)",
            border: "1px solid rgba(245, 158, 11, 0.65)",
            color: "#fef3c7",
            dot: "#f59e0b",
            text: t("pillUnauthorized", undefined, "AssetVault 拒绝访问 · 重试"),
            title: t("pillUnauthorizedTitle", undefined, "扩展访问被 AssetVault 桌面端拒绝，请检查扩展白名单设置 · 点击重试"),
          }
      : connState === "offline"
        ? {
            bg: "rgba(28, 19, 22, 0.94)",
            border: "1px solid rgba(239, 68, 68, 0.6)",
            color: "#fee2e2",
            dot: "#ef4444",
            text: t("pillOffline", undefined, "AssetVault 未连接 · 重试"),
            title: t("pillOfflineTitle", undefined, "未连接到 AssetVault 桌面端 · 点击重试"),
          }
        : {
            bg: "rgba(15, 23, 35, 0.92)",
            border: "1px solid rgba(96, 165, 250, 0.5)",
            color: "#dbeafe",
            dot: "#60a5fa",
            text: t("pillChecking", undefined, "AssetVault 连接中…"),
            title: t("pillCheckingTitle", undefined, "正在检测 AssetVault 连接…"),
          };

    const dotShadow = "0 0 0 3px " + palette.dot + "33";
    if (host.style.background !== palette.bg) host.style.background = palette.bg;
    if (host.style.border !== palette.border) host.style.border = palette.border;
    if (host.style.color !== palette.color) host.style.color = palette.color;
    if (host.title !== palette.title) host.title = palette.title;
    if (dot.style.background !== palette.dot) dot.style.background = palette.dot;
    if (dot.style.boxShadow !== dotShadow) dot.style.boxShadow = dotShadow;
    if (connMinimized) {
      if (host.style.padding !== "7px") host.style.padding = "7px";
      if (label.style.display !== "none") label.style.display = "none";
      if (minBtn.style.display !== "none") minBtn.style.display = "none";
    } else {
      if (host.style.padding !== "5px 10px") host.style.padding = "5px 10px";
      if (label.style.display !== "inline") label.style.display = "inline";
      if (label.textContent !== palette.text) label.textContent = palette.text;
      if (minBtn.style.display !== "inline") minBtn.style.display = "inline";
    }
    lastConnKey = nextKey;
  }

  function render(targets, detailId) {
    renderConnectionPill();
    const expected = new Map();
    for (const [id, target] of targets) {
      if (!target?.parentElement || !target.isConnected) continue;
      const state = statuses.get(id);
      const row = id === detailId ? target : badgeAnchor(target);
      if (state?.inLibrary) {
        expected.set(row ?? target, { state: state.hasLocalFile ? "imported" : "saved", overlay: !row });
      }
      if (id === detailId && state?.offline) expected.set(target, { state: "offline", overlay: false });
    }
    for (const [target, { badge, overlay, position }] of badges) {
      const next = expected.get(target);
      const attached = overlay ? badge.parentElement === target : target.nextElementSibling === badge;
      if (next?.state !== badge.getAttribute(BADGE) || next.overlay !== overlay || !attached) {
        badge.remove();
        if (position && target.style.position === "relative") {
          target.style.setProperty("position", position.value, position.priority);
        }
        badges.delete(target);
      }
    }
    for (const [target, { state, overlay }] of expected) {
      if (badges.has(target)) continue;
      const [label, background, color] = styles[state];
      const badge = document.createElement("span");
      badge.setAttribute(BADGE, state);
      let position;
      if (overlay) {
        const layout = getComputedStyle(target);
        if (layout.display === "contents") continue;
        if (layout.position === "static") {
          position = { value: target.style.position, priority: target.style.getPropertyPriority("position") };
          target.style.setProperty("position", "relative", position.priority);
        }
        badge.textContent = state === "imported" ? "✓" : t("badgeSavedShort", undefined, "库");
        badge.title = label;
        badge.setAttribute("role", "img");
        badge.setAttribute("aria-label", label);
        badge.style.cssText = "position:absolute;top:3px;left:3px;z-index:1;display:grid;place-items:center;width:18px;height:18px;white-space:nowrap;";
        target.append(badge);
      } else {
        badge.textContent = label;
        badge.style.cssText = "display:table;align-self:flex-start;max-width:100%;box-sizing:border-box;margin:4px 0;padding:2px 8px;overflow-wrap:anywhere;";
        target.after(badge);
      }
      badge.style.cssText += "border-radius:999px;font:600 12px/1.5 system-ui,sans-serif;background:"
        + background + ";color:" + color;
      badges.set(target, { badge, overlay, position });
    }
    if (detailId) {
      const title = targets.get(detailId);
      const state = statuses.get(detailId);
      let old = document.querySelector('[data-assetvault-booth-inbox="1"]');
      if (old && old.dataset.itemId !== detailId) { old.remove(); old = null; }
      if (state?.inLibrary || state?.offline || !title?.isConnected) old?.remove();
      else if (!old) {
        const button = document.createElement("button");
        button.type = "button";
        button.dataset.assetvaultBoothInbox = "1";
        button.dataset.itemId = detailId;
        button.textContent = t("btnAddInbox", undefined, "添加到 AssetVault 收件箱");
        button.style.cssText = "display:inline-block;margin:8px 0;padding:6px 12px;border:0;border-radius:6px;background:#315fca;color:white;font:600 13px system-ui,sans-serif;cursor:pointer";
        button.addEventListener("click", async () => {
          button.disabled = true;
          button.textContent = t("btnAdding", undefined, "正在添加…");
          let reply;
          try {
            reply = await chrome.runtime.sendMessage({ type: "booth-inbox", itemId: detailId, title: title.textContent.trim().slice(0, 300) });
          } catch {
            button.disabled = false;
            button.textContent = t("msgExtUpdated", undefined, "扩展已更新，请刷新页面");
            return;
          }
          if (reply?.ok) {
            connState = "connected";
            renderConnectionPill();
            button.textContent = reply.alreadyInLibrary
              ? t("msgAlreadyInLibrary", undefined, "已在 AssetVault 中")
              : t("msgAddedInbox", undefined, "已添加到 AssetVault 收件箱");
            statuses.set(detailId, { inLibrary: true, hasLocalFile: false, expires: Date.now() + REFRESH_MS });
            setTimeout(() => { button.remove(); schedule(); }, 1200);
          } else {
            if (reply?.error === "offline") { connState = "offline"; renderConnectionPill(); }
            else if (reply?.error === "forbidden") { connState = "unauthorized"; connPort = reply.port ?? connPort; renderConnectionPill(); }
            button.disabled = false;
            button.textContent = reply?.error === "invalid-request" ? t("errCannotAdd", undefined, "无法添加此商品")
              : reply?.error === "forbidden" ? t("errForbidden", undefined, "扩展访问被拒绝，请检查桌面端设置")
              : reply?.error === "trashed" ? t("errTrashed", undefined, "该商品已在 AssetVault 回收站，请先恢复")
                : reply?.error === "server-error" ? t("errServerError", undefined, "AssetVault 服务异常，请稍后重试")
                  : t("errUnavailableRetry", undefined, "AssetVault 不可用，点击重试");
          }
        });
        title.after(button);
      }
      let oldOpen = document.querySelector('[data-assetvault-booth-open="1"]');
      if (oldOpen && oldOpen.dataset.itemId !== detailId) { oldOpen.remove(); oldOpen = null; }
      if (!state?.inLibrary || !title?.isConnected) oldOpen?.remove();
      else if (!oldOpen) {
        const button = document.createElement("button");
        button.type = "button";
        button.dataset.assetvaultBoothOpen = "1";
        button.dataset.itemId = detailId;
        button.textContent = t("btnOpenInApp", undefined, "在 AssetVault 中打开商品");
        button.style.cssText = "display:inline-block;margin:8px 0 8px 6px;padding:6px 12px;border:0;border-radius:6px;background:#17663a;color:white;font:600 13px system-ui,sans-serif;cursor:pointer";
        button.addEventListener("click", async () => {
          button.disabled = true;
          button.textContent = t("btnOpening", undefined, "正在打开 AssetVault…");
          let reply;
          try {
            reply = await chrome.runtime.sendMessage({ type: "booth-open", itemId: detailId });
          } catch {
            button.disabled = false;
            button.textContent = t("msgExtUpdated", undefined, "扩展已更新，请刷新页面");
            return;
          }
          if (reply?.ok) { connState = "connected"; renderConnectionPill(); }
          else if (reply?.error === "offline") { connState = "offline"; renderConnectionPill(); }
          else if (reply?.error === "forbidden") { connState = "unauthorized"; connPort = reply.port ?? connPort; renderConnectionPill(); }
          button.disabled = false;
          button.textContent = reply?.ok ? t("msgOpened", undefined, "已在 AssetVault 中打开")
            : reply?.error === "forbidden" ? t("errForbidden", undefined, "扩展访问被拒绝，请检查桌面端设置")
            : reply?.error === "not-found" ? t("errNotFound", undefined, "库中未找到该商品")
              : reply?.error === "invalid-request" ? t("errInvalidId", undefined, "无效的商品编号")
                : reply?.error === "server-error" ? t("errServerError", undefined, "AssetVault 服务异常，请稍后重试")
                  : t("errUnavailableRetry", undefined, "AssetVault 不可用，点击重试");
          if (reply?.ok) setTimeout(() => { button.textContent = t("btnOpenInApp", undefined, "在 AssetVault 中打开商品"); }, 1500);
        });
        title.after(button);
      }
    } else document.querySelector('[data-assetvault-booth-inbox="1"]')?.remove();
    if (!detailId) document.querySelector('[data-assetvault-booth-open="1"]')?.remove();
  }

  async function scan() {
    const page = location.href;
    const detailId = boothItemId(page);
    const targets = targetsForPage(detailId);
    const now = Date.now();
    const ids = [...targets.keys()].filter((id) => (statuses.get(id)?.expires ?? 0) <= now);
    if (ids.length) {
      const items = await query(ids);
      for (const id of ids) {
        const item = items?.[id];
        statuses.set(id, item
          ? { ...item, expires: Date.now() + REFRESH_MS }
          : { offline: true, expires: Date.now() + RETRY_MS });
      }
      for (const id of statuses.keys()) {
        if (statuses.size <= 300) break;
        if (!targets.has(id)) statuses.delete(id);
      }
    } else if (now - connCheckedAt >= (connState === "connected" ? REFRESH_MS : RETRY_MS)) {
      await ping(false);
    }
    if (location.href === page) render(targets, detailId);
    else schedule();
  }

  function schedule() {
    if (scanning) { pending = true; return; }
    if (timer !== null) return;
    timer = setTimeout(async () => {
      timer = null;
      scanning = true;
      try { await scan(); }
      finally {
        scanning = false;
        if (pending) { pending = false; schedule(); }
      }
    }, 200);
  }

  chrome.runtime.onMessage?.addListener((message) => {
    if (message?.type === "booth-rescan") {
      statuses.clear();
      connCheckedAt = 0;
      schedule();
    }
  });

  new MutationObserver((records) => {
    const changedOutsideBadges = records.some((record) => {
      if (isOwnNode(record.target)) return false;
      return record.type === "attributes"
        || [...record.addedNodes, ...record.removedNodes].some((node) => !isOwnNode(node));
    });
    if (changedOutsideBadges) schedule();
  }).observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ["href"] });
  addEventListener("focus", schedule);
  addEventListener("pageshow", schedule);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) schedule(); });
  let lastPage = location.href;
  setInterval(() => {
    if (lastPage !== location.href) { lastPage = location.href; schedule(); }
  }, 1000);
  setInterval(() => { if (!document.hidden) schedule(); }, RETRY_MS);
  schedule();
})();
