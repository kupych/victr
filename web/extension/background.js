// Watch on ViCTR (onvic.tr) — Manifest V3 background worker (Chrome, Brave, Edge, Firefox)
const VICTR_BASE = "https://onvic.tr";

function openOnVictr(sourceUrl, title) {
  if (!sourceUrl || !/^https?:\/\//i.test(sourceUrl)) return;
  const u = new URL(VICTR_BASE);
  u.searchParams.set("src", sourceUrl);
  if (title) u.searchParams.set("title", title.slice(0, 80));
  chrome.tabs.create({ url: u.toString() });
}

// Runs inside the active tab to detect Jellyfin Web detail pages or a direct playable
// HTTP(S) <video> / <source> / og:video URL (skipping blob: URLs so PeerTube/Owncast/Wikimedia
// pages pass their page URL for onvic.tr's auto-resolvers).
function detectPageMediaUrl() {
  const mediaRe = /\.(?:m3u8|mp4|webm|ogv|mov|m4v)(?:[?#]|$)/i;
  const isHttp = (u) => typeof u === "string" && /^https?:\/\//i.test(u);
  // 1. Jellyfin Web item page (#/details?id=<32-hex>) -> build 480p H.264/AAC HLS URL with session token
  try {
    const jf = JSON.parse(localStorage.getItem("jellyfin_credentials") || "{}");
    const token = jf?.Servers?.[0]?.AccessToken;
    const idMatch = (location.hash + location.search).match(/[?&]id=([0-9a-f]{32})/i);
    if (token && idMatch) {
      const id = idMatch[1];
      const title = (document.querySelector(".itemName")?.textContent || document.title || "").trim();
      const url =
        `${location.origin}/Videos/${id}/master.m3u8` +
        `?MediaSourceId=${id}&DeviceId=victr-web&VideoCodec=h264&AudioCodec=aac` +
        `&VideoBitrate=2500000&AudioBitrate=192000&MaxHeight=480` +
        `&AudioChannels=2&TranscodingMaxAudioChannels=2&SegmentContainer=ts` +
        `&MinSegments=1&BreakOnNonKeyFrames=true` +
        `&PlaySessionId=victr_${Date.now()}&api_key=${encodeURIComponent(token)}`;
      return { url, title };
    }
  } catch {}
  for (const v of document.querySelectorAll("video")) {
    const c = v.currentSrc || v.src || v.querySelector("source[src]")?.src;
    if (isHttp(c)) return { url: c, title: document.title };
  }
  const meta = document.querySelector(
    'meta[property="og:video:secure_url"],meta[property="og:video:url"],meta[property="og:video"]'
  );
  if (meta && isHttp(meta.content) && mediaRe.test(meta.content)) {
    return { url: meta.content, title: document.title };
  }
  return { url: location.href, title: document.title };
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
  let title = tab.title || "";
  try {
    const res = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      func: detectPageMediaUrl,
    });
    const out = res?.[0]?.result;
    if (out && typeof out.url === "string" && /^https?:\/\//i.test(out.url)) {
      picked = out.url;
      if (out.title) title = out.title;
    }
  } catch {
    // Restricted pages fall back cleanly to tab.url
  }
  openOnVictr(picked, title);
});
