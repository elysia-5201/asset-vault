(() => {
  "use strict";
  const PORTS = [7317, 7318, 7319, 7320, 7321];
  const PROTOCOL = "booth-status-v1";
  const dot = document.getElementById("dot");
  const statusText = document.getElementById("statusText");
  const meta = document.getElementById("meta");
  const refreshBtn = document.getElementById("refreshBtn");
  const openBtn = document.getElementById("openBtn");
  const versionEl = document.getElementById("version");
  let lastConnectedPort = null;

  try {
    const manifest = chrome.runtime.getManifest();
    if (manifest?.version && versionEl) versionEl.textContent = "v" + manifest.version;
  } catch { /* optional */ }

  function formatTime(ts) {
    if (!ts) return "—";
    try { return new Date(ts).toLocaleTimeString(); } catch { return "—"; }
  }

  async function probePort(port) {
    try {
      const res = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/ping", {
        method: "GET",
        headers: { "X-AssetVault-Extension": PROTOCOL },
        credentials: "omit",
        cache: "no-store",
        redirect: "error",
        signal: AbortSignal.timeout(1500),
      });
      if (res.ok) {
        const data = await res.json();
        if (data?.protocol === PROTOCOL && data?.ok === true) {
          return {
            ok: true,
            state: "connected",
            port,
            totalItems: typeof data.totalItems === "number" ? data.totalItems : null,
            boothItems: typeof data.boothItems === "number" ? data.boothItems : null,
            checkedAt: Date.now(),
          };
        }
      }
      if (res.status === 404) {
        const fb = await fetch("http://127.0.0.1:" + port + "/api/booth-extension/status", {
          method: "POST",
          headers: { "Content-Type": "application/json", "X-AssetVault-Extension": PROTOCOL },
          body: JSON.stringify({ itemIds: ["1"] }),
          credentials: "omit",
          cache: "no-store",
          redirect: "error",
          signal: AbortSignal.timeout(1500),
        });
        if (fb.ok) {
          const data = await fb.json();
          if (data?.protocol === PROTOCOL && data.items) {
            return { ok: true, state: "connected", port, totalItems: null, boothItems: null, checkedAt: Date.now() };
          }
        }
      }
      return { ok: false, reason: "HTTP " + res.status };
    } catch (e) {
      return { ok: false, reason: e?.name === "TimeoutError" ? "连接超时" : "无法连接" };
    }
  }

  async function directProbe() {
    const results = await Promise.allSettled(PORTS.map((port) => probePort(port)));
    let lastError = "";
    for (const r of results) {
      if (r.status === "fulfilled" && r.value?.ok) return r.value;
      if (r.status === "fulfilled" && r.value?.reason) lastError = r.value.reason;
    }
    return { ok: false, state: "offline", port: null, totalItems: null, boothItems: null, checkedAt: Date.now(), reason: lastError };
  }

  function syncBadge(info) {
    if (!chrome.action) return;
    if (info?.ok && info.state === "connected") {
      chrome.action.setBadgeText({ text: "ON" }).catch(() => {});
      chrome.action.setBadgeBackgroundColor({ color: "#16a34a" }).catch(() => {});
      chrome.action.setBadgeTextColor?.({ color: "#ffffff" }).catch?.(() => {});
      const counts = typeof info.totalItems === "number"
        ? " · 库内 " + info.totalItems + " 条" + (typeof info.boothItems === "number" ? "（BOOTH " + info.boothItems + " 条）" : "")
        : "";
      chrome.action.setTitle({ title: "AssetVault 已连接 (127.0.0.1:" + info.port + ")" + counts }).catch(() => {});
    } else if (info?.state === "offline") {
      chrome.action.setBadgeText({ text: "OFF" }).catch(() => {});
      chrome.action.setBadgeBackgroundColor({ color: "#dc2626" }).catch(() => {});
      chrome.action.setBadgeTextColor?.({ color: "#ffffff" }).catch?.(() => {});
      chrome.action.setTitle({ title: "AssetVault 未连接 — 请启动 AssetVault 桌面端" }).catch(() => {});
    }
  }

  function render(info) {
    meta.replaceChildren();
    if (info && info.state === "checking") {
      dot.className = "dot";
      statusText.textContent = "正在检测连接…";
      meta.textContent = "正在探测本机 AssetVault 服务 (127.0.0.1:7317–7321)…";
      openBtn.disabled = true;
      return;
    }
    if (info?.ok && info.state === "connected") {
      lastConnectedPort = info.port ?? lastConnectedPort;
      dot.className = "dot ok";
      statusText.textContent = "已连接 AssetVault";
      const line1 = document.createElement("div");
      line1.append("本机地址：");
      const addr = document.createElement("span");
      addr.className = "mono";
      addr.textContent = "http://127.0.0.1:" + info.port;
      line1.append(addr);
      meta.append(line1);
      if (typeof info.totalItems === "number") {
        const line2 = document.createElement("div");
        line2.textContent = "库内素材：" + info.totalItems + " 条"
          + (typeof info.boothItems === "number" ? "（BOOTH " + info.boothItems + " 条）" : "");
        meta.append(line2);
      }
      const line3 = document.createElement("div");
      line3.textContent = "上次检测：" + formatTime(info.checkedAt);
      meta.append(line3);
      openBtn.disabled = false;
    } else {
      lastConnectedPort = null;
      dot.className = "dot bad";
      statusText.textContent = "未连接到 AssetVault";
      const line1 = document.createElement("div");
      line1.textContent = "请确认 AssetVault 桌面端已启动（并确保代理未接管 127.0.0.1），然后点击「重新检测」。";
      const line2 = document.createElement("div");
      line2.textContent = "上次检测：" + formatTime(info?.checkedAt ?? Date.now())
        + (info?.reason ? "（" + info.reason + "）" : "");
      meta.append(line1, line2);
      openBtn.disabled = true;
    }
  }

  async function check(refresh) {
    refreshBtn.disabled = true;
    render({ state: "checking" });
    try {
      let reply = null;
      try {
        reply = await chrome.runtime.sendMessage({ type: "connection-status", refresh });
      } catch {
        reply = null;
      }
      if (!reply || (reply.state !== "connected" && reply.state !== "offline")) {
        reply = await directProbe();
      }
      syncBadge(reply);
      render(reply);
    } catch {
      const fallback = { ok: false, state: "offline", checkedAt: Date.now(), reason: "检测异常" };
      syncBadge(fallback);
      render(fallback);
    } finally {
      refreshBtn.disabled = false;
    }
  }

  refreshBtn.addEventListener("click", () => { void check(true); });
  openBtn.addEventListener("click", async () => {
    openBtn.disabled = true;
    try {
      let reply = null;
      try {
        reply = await chrome.runtime.sendMessage({ type: "open-app" });
      } catch {
        reply = null;
      }
      if (!reply?.ok && lastConnectedPort) {
        await chrome.tabs.create({ url: "http://127.0.0.1:" + lastConnectedPort + "/" });
        window.close();
        return;
      }
      if (!reply?.ok) render({ ok: false, state: "offline", checkedAt: Date.now() });
      else window.close();
    } finally {
      openBtn.disabled = false;
    }
  });

  void check(false);
})();
