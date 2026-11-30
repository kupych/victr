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
async function detectPageMediaUrl() {
  const mediaRe = /\.(?:m3u8|mp4|webm|ogv|mov|m4v)(?:[?#]|$)/i;
  const isHttp = (u) => typeof u === "string" && /^https?:\/\//i.test(u);
  // 1. Jellyfin Web item page (#/details?id=<32-hex>) -> ask Jellyfin PlaybackInfo for the
  //    exact server-blessed DirectStream or HLS TranscodingUrl (avoids 500s on DynamicHls).
  try {
    const jf = JSON.parse(localStorage.getItem("jellyfin_credentials") || "{}");
    const srv = jf?.Servers?.[0];
    const token = srv?.AccessToken;
    const userId = srv?.UserId;
    const idMatch = (location.hash + location.search).match(/[?&]id=([0-9a-f]{32})/i);
    if (token && idMatch) {
      const id = idMatch[1];
      const title = (document.querySelector(".itemName")?.textContent || document.title || "").trim();
      const q = userId ? `?UserId=${encodeURIComponent(userId)}` : "";
      const auth = `MediaBrowser Client="ViCTR", Device="ViCTR Web", DeviceId="victr-web-crt", Version="0.5.0", Token="${token}"`;
      const resp = await fetch(`${location.origin}/Items/${id}/PlaybackInfo${q}`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Emby-Token": token,
          Authorization: auth,
        },
        body: JSON.stringify({
          UserId: userId || undefined,
          DeviceProfile: {
            MaxStreamingBitrate: 3000000,
            DirectPlayProfiles: [
              { Container: "mp4,m4v,webm", Type: "Video", VideoCodec: "h264,vp8,vp9", AudioCodec: "aac,mp3,opus" },
            ],
            TranscodingProfiles: [
              {
                Container: "ts",
                Type: "Video",
                VideoCodec: "h264",
                AudioCodec: "aac",
                Protocol: "hls",
                MaxAudioChannels: "2",
                CopyTimestamps: true,
                BreakOnNonKeyFrames: true,
                Context: "Streaming",
              },
            ],
          },
        }),
      });
      if (resp.ok) {
        const data = await resp.json();
        const ms = data?.MediaSources?.[0];
        if (ms?.TranscodingUrl) {
          const sep = /[?&]api_?key=/i.test(ms.TranscodingUrl) ? "" : `&api_key=${encodeURIComponent(token)}`;
          return { url: `${location.origin}${ms.TranscodingUrl}${sep}`, title };
        }
        if (ms?.Id) {
          return {
            url: `${location.origin}/Videos/${id}/stream?Static=true&MediaSourceId=${encodeURIComponent(ms.Id)}&api_key=${encodeURIComponent(token)}`,
            title,
          };
        }
      }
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
