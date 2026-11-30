// Watch on ViCTR (onvic.tr) — Manifest V3 background worker (Chrome, Brave, Edge, Firefox)
const VICTR_BASE = "https://onvic.tr";

function openOnVictr(sourceUrl, title) {
  if (!sourceUrl || !/^https?:\/\//i.test(sourceUrl)) return;
  const u = new URL(VICTR_BASE);
  u.searchParams.set("src", sourceUrl);
  if (title) u.searchParams.set("title", title.slice(0, 80));
  chrome.tabs.create({ url: u.toString() });
}

// Runs inside the active tab to prefer a direct playable HTTP(S) <video> / <source> / og:video URL
// when available (skipping blob: URLs so PeerTube/Owncast/Wikimedia pages pass their page URL).
function detectPageMediaUrl() {
  const mediaRe = /\.(?:m3u8|mp4|webm|ogv|mov|m4v)(?:[?#]|$)/i;
  const isHttp = (u) => typeof u === "string" && /^https?:\/\//i.test(u);
  for (const v of document.querySelectorAll("video")) {
    const c = v.currentSrc || v.src || v.querySelector("source[src]")?.src;
    if (isHttp(c)) return c;
  }
  const meta = document.querySelector(
    'meta[property="og:video:secure_url"],meta[property="og:video:url"],meta[property="og:video"]'
  );
  if (meta && isHttp(meta.content) && mediaRe.test(meta.content)) {
    return meta.content;
  }
  return location.href;
}

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "victr-open-target",
      title: "Watch on ViCTR (onvic.tr)",
      contexts: ["link", "video", "audio", "image"],
    });
    chrome.contextMenus.create({
      id: "victr-open-page",
      title: "Open Page on ViCTR (onvic.tr)",
      contexts: ["page"],
    });
  });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId === "victr-open-target") {
    const target = info.srcUrl || info.linkUrl || info.pageUrl || tab?.url || "";
    openOnVictr(target, tab?.title || "");
  } else if (info.menuItemId === "victr-open-page") {
    openOnVictr(info.pageUrl || tab?.url || "", tab?.title || "");
  }
});

chrome.action.onClicked.addListener(async (tab) => {
  if (!tab?.id || !tab.url || !/^https?:\/\//i.test(tab.url)) return;
  let picked = tab.url;
  try {
    const res = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      func: detectPageMediaUrl,
    });
    if (res?.[0]?.result && /^https?:\/\//i.test(res[0].result)) {
      picked = res[0].result;
    }
  } catch {
    // Restricted pages fall back cleanly to tab.url
  }
  openOnVictr(picked, tab.title || "");
});
