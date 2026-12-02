// ViCTR Web (onvic.tr) — Thin ES-module shell over victr-web WASM + WebGPU.
// Supports direct HLS/MP4/image streams, Owncast & PeerTube auto-resolve,
// shareable ?m3u= & ?feed=channels.json lineups with 90s Prevue Cable Guide (G),
// localStorage watched/favorite/last-episode memory, and ?embed=1 mode.
import init, { VictrWeb } from "/pkg/victr_web.js";

const WATCH_STORAGE_KEY = "victr_web_watch_state_v1";
const CUSTOM_CHANNELS_KEY = "victr_web_custom_channels_v1";
const GITHUB_REPO = "kupych/victr";
const RELEASES_LATEST_URL = `https://github.com/${GITHUB_REPO}/releases/latest`;

const DEFAULT_LINEUP = [
  {
    number: 4,
    id: "cbs-news-live",
    name: "CBS News 24/7",
    callsign: "CBSN",
    kind: "live",
    group: "Live News",
    profile: "Late-90s aperture-grille TV",
    badge: { text: "CBSN", style: "glass", corner: "bottom_right" },
    now_title: "24/7 Live US News",
    overview: "Live US news broadcast showcasing crisp late-90s aperture-grille phosphor definition.",
    stream_url: "https://cbsn-us.cbsnstream.cbsnews.com/out/v1/55a8648e8f134e82a470f83d562deeca/master.m3u8",
  },
  {
    number: 7,
    id: "bloomberg-tv-live",
    name: "Bloomberg TV",
    callsign: "BLMBG",
    kind: "live",
    group: "Live News",
    profile: "Studio broadcast monitor",
    badge: { text: "LIVE", style: "boxed", corner: "top_right", color: "#F5C542" },
    now_title: "Markets & Business Live",
    overview: "Dense financial tickers & chyrons on a razor-sharp studio PVM broadcast monitor.",
    stream_url: "https://www.bloomberg.com/media-manifest/streams/us.m3u8",
  },
  {
    number: 12,
    id: "open-cinema-anthology",
    name: "Open Cinema Anthology",
    callsign: "OPEN",
    kind: "series",
    group: "Movies & Shorts",
    profile: "Late-90s aperture-grille TV",
    badge: { text: "OPEN", style: "checker", corner: "bottom_right" },
    now_title: "Multi-Item Feature Reel (Press E)",
    overview: "Curated Creative Commons open films — press E to browse episodes, W to mark watched, * to favorite, N for next.",
    items: [
      {
        id: "open-bbb",
        title: "Big Buck Bunny (Blender Open Movie)",
        season: 1,
        episode: 1,
        runtime_secs: 596,
        overview: "Blender Foundation open-source animated short showcasing vivid phosphor color & bloom.",
        stream_url: "https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8",
      },
      {
        id: "open-tos",
        title: "Tears of Steel (Sci-Fi Short)",
        season: 1,
        episode: 2,
        runtime_secs: 734,
        overview: "Live-action & VFX sci-fi short from Blender Institute in Amsterdam.",
        stream_url: "https://demo.unified-streaming.com/k8s/features/stable/video/tears-of-steel/tears-of-steel.ism/.m3u8",
      },
      {
        id: "open-montage",
        title: "Action Broadcast Reel",
        season: 1,
        episode: 3,
        runtime_secs: 420,
        overview: "Fast-cut broadcast montage demonstrating CRT motion clarity & phosphor decay.",
        stream_url: "https://test-streams.mux.dev/dai-discontinuity-deltatre/manifest.m3u8",
      },
    ],
  },
  {
    number: 24,
    id: "vhs-scifi-tape",
    name: "Late-Night VHS Sci-Fi",
    callsign: "VHS",
    kind: "live",
    group: "VHS & Retro",
    profile: "Worn VHS rental",
    badge: { text: "VHS", style: "brackets", corner: "bottom_right" },
    now_title: "Tears of Steel (Worn Tape)",
    overview: "Showcases helical-scan VHS chroma smearing, oxide dropouts, tracking jitter & linear mono tape audio.",
    stream_url: "https://test-streams.mux.dev/tos_ismc/main.m3u8",
  },
  {
    number: 31,
    id: "midnight-horror-1968",
    name: "Midnight Horror (RF)",
    callsign: "HORR",
    kind: "live",
    group: "VHS & Retro",
    profile: "Weak rural antenna",
    badge: { text: "CH 31", style: "outline", corner: "bottom_right" },
    now_title: "Night of the Living Dead (1968)",
    overview: "Public-domain 1968 B&W horror classic received over a snowy weak VHF rabbit-ears antenna with FM hiss.",
    stream_url: "https://upload.wikimedia.org/wikipedia/commons/b/bb/Night_of_the_Living_Dead_%281968_film%29.webm",
  },
  {
    number: 44,
    id: "red-bull-tv-live",
    name: "Red Bull TV",
    callsign: "RBTV",
    kind: "live",
    group: "Sports & Action",
    profile: "Retro console on a home TV",
    badge: { text: "RBTV", style: "boxed", corner: "bottom_right", color: "#FF5A5F" },
    now_title: "Live Action & Motorsport",
    overview: "High-motion outdoor sports & events through curved consumer slot-mask glass.",
    stream_url: "https://rbmn-live.akamaized.net/hls/live/590964/BoRB-AT/master.m3u8",
  },
  {
    number: 80,
    id: "nhk-world-live",
    name: "NHK World-Japan",
    callsign: "NHK",
    kind: "live",
    group: "Public Broadcast",
    profile: "Late-90s aperture-grille TV",
    badge: { text: "NHK", style: "glass", corner: "top_right" },
    now_title: "24/7 Live Broadcast",
    overview: "Third-party public broadcast stream from Japan — news, documentaries, and culture.",
    stream_url: "https://media-tyo.hls.nhkworld.jp/hls/w/live/master.m3u8",
  },
  {
    number: 81,
    id: "dw-news-live",
    name: "DW News",
    callsign: "DW",
    kind: "live",
    group: "Public Broadcast",
    profile: "Late-90s aperture-grille TV",
    now_title: "24/7 International News",
    overview: "Third-party English international news and documentary stream from Deutsche Welle.",
    stream_url: "https://dwamdstream102.akamaized.net/hls/live/2015525/dwstream102/index.m3u8",
  },
  {
    number: 82,
    id: "france24-en-live",
    name: "France 24 English",
    callsign: "FR24",
    kind: "live",
    group: "Public Broadcast",
    profile: "Retro console on a home TV",
    now_title: "24/7 International News",
    overview: "Live English global news broadcast from Paris.",
    stream_url: "https://dash3.antik.sk/live/test_france24_eng/playlist.m3u8",
  },
  {
    number: 83,
    id: "al-jazeera-en-live",
    name: "Al Jazeera English",
    callsign: "AJE",
    kind: "live",
    group: "Public Broadcast",
    profile: "Late-90s aperture-grille TV",
    now_title: "24/7 World News",
    overview: "Live international English news and current affairs stream.",
    stream_url: "https://live-hls-apps-aje-fa.getaj.net/AJE/index.m3u8",
  },
  {
    number: 99,
    id: "broadcast-test-feed",
    name: "Broadcast Calibration",
    callsign: "TEST",
    kind: "live",
    group: "Engineering",
    profile: "Studio broadcast monitor",
    badge: { text: "CAL", style: "boxed", corner: "top_left", color: "#6EE7B7" },
    now_title: "BipBop Timecode & Sync",
    overview: "Broadcast timecode, frame-counter & audio sync pips on a calibrated Studio PVM monitor.",
    stream_url: "https://devstreaming-cdn.apple.com/videos/streaming/examples/img_bipbop_adv_example_fmp4/master.m3u8",
  },
];

const $ = (id) => document.getElementById(id);

const canvas = $("crt");
const video = $("video");
const drawerTab = $("drawer-tab");
const remoteEl = $("remote");
const legalModal = $("legal-modal");
const soundPill = $("sound-pill");
const toastEl = $("toast");

let victr = null;
let hls = null;
let mediaStream = null;
let audioCtx = null;
let audioSource = null;
let audioProc = null;
let audioUnlocked = false;
let chaosEnabled = false;
let toastTimer = null;
let proxyBase = "";
let activeFeedUrl = "";
let activeM3uUrl = "";
let baseLineupDefs = [...DEFAULT_LINEUP];
let customChannels = [];
let urlAddedChannels = [];
let lineupDefs = [...DEFAULT_LINEUP];

let currentSource = {
  type: "pattern",
  key: "demo_scene",
  url: "",
  title: "Demo Scene",
  ch: 0,
  callsign: "LIVE",
  sourceKey: "",
  itemId: "",
  itemPlayed: false,
  itemFavorite: false,
  hasItems: false,
};

function showToast(msg) {
  toastEl.textContent = msg;
  toastEl.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toastEl.classList.add("hidden"), 2400);
}

function showWebGpuError(msg) {
  $("webgpu-error-msg").textContent = msg;
  $("webgpu-error").classList.remove("hidden");
}

let resizePpTimer = null;
function resizeCanvas() {
  const rect = canvas.getBoundingClientRect();
  const cssW = rect.width > 1 ? rect.width : (window.visualViewport?.width || window.innerWidth);
  const cssH = rect.height > 1 ? rect.height : (window.visualViewport?.height || window.innerHeight);
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.round(cssW * dpr));
  const h = Math.max(1, Math.round(cssH * dpr));
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
    if (victr) {
      victr.resize(w, h);
      clearTimeout(resizePpTimer);
      resizePpTimer = setTimeout(() => {
        if (!victr) return;
        victr.snap_pixel_perfect();
        syncUiFromEngine();
      }, 220);
    }
  }
}

function isStandalonePwa() {
  return window.matchMedia?.("(display-mode: fullscreen)")?.matches
    || window.matchMedia?.("(display-mode: standalone)")?.matches
    || Boolean(window.navigator.standalone);
}

function toggleFullscreen() {
  const doc = document;
  const el = document.documentElement;
  const fsEl = doc.fullscreenElement || doc.webkitFullscreenElement;
  if (fsEl) {
    (doc.exitFullscreen || doc.webkitExitFullscreen)?.call(doc)?.catch?.(() => {});
    document.documentElement.classList.remove("mobile-fs");
    document.body.classList.remove("mobile-fs");
    $("btn-fs")?.classList.remove("active");
    return;
  }
  const req = el.requestFullscreen || el.webkitRequestFullscreen;
  if (req) {
    try {
      const p = req.call(el);
      if (p && typeof p.catch === "function") {
        p.catch(() => toggleMobileChromeFullscreen());
      }
      document.body.classList.remove("drawer-open");
      return;
    } catch {}
  }
  toggleMobileChromeFullscreen();
}

function toggleMobileChromeFullscreen() {
  const on = !document.body.classList.contains("mobile-fs");
  document.documentElement.classList.toggle("mobile-fs", on);
  document.body.classList.toggle("mobile-fs", on);
  $("btn-fs")?.classList.toggle("active", on);
  if (on) {
    document.body.classList.remove("drawer-open");
    remoteEl.classList.add("hidden");
    // Nudge scroll by 1px so iOS Safari collapses the search bar & bottom tabs
    setTimeout(() => {
      window.scrollTo(0, 1);
      resizeCanvas();
    }, 60);
    if (!isStandalonePwa()) {
      showToast("Tip: on iPhone, Share -> Add to Home Screen gives true 100% fullscreen");
    }
  } else {
    window.scrollTo(0, 0);
    setTimeout(resizeCanvas, 60);
  }
}

function proxiedUrl(rawUrl) {
  if (!proxyBase) return rawUrl;
  return proxyBase + encodeURIComponent(rawUrl);
}

function persistWatchState() {
  if (!victr) return;
  try {
    localStorage.setItem(WATCH_STORAGE_KEY, victr.export_watch_state_json());
  } catch {
    // Private browsing or storage quota disabled
  }
}

function loadPersistedWatchState() {
  if (!victr) return;
  try {
    const raw = localStorage.getItem(WATCH_STORAGE_KEY);
    if (raw) victr.import_watch_state_json(raw);
  } catch {}
}

function loadCustomChannels() {
  try {
    const raw = localStorage.getItem(CUSTOM_CHANNELS_KEY);
    const parsed = raw ? JSON.parse(raw) : [];
    if (Array.isArray(parsed)) {
      customChannels = parsed.filter((c) => c && typeof c.stream_url === "string" && c.stream_url.trim());
    }
  } catch {
    customChannels = [];
  }
}

function saveCustomChannels() {
  try {
    localStorage.setItem(CUSTOM_CHANNELS_KEY, JSON.stringify(customChannels));
  } catch {}
}

function makeCallsign(name, url) {
  const src = (name || url.replace(/^https?:\/\//i, "").split("/")[0] || "LIVE").replace(/[^A-Za-z0-9]/g, "");
  return (src.slice(0, 5) || "LIVE").toUpperCase();
}

function nextFreeChannelNumber(used) {
  let n = 82;
  while (used.has(n)) n++;
  return n;
}

// Parses `URL`, `Name|URL`, or `ChNum|Name|URL` for ?add=... query params
function parseChannelSpec(rawSpec) {
  const raw = (rawSpec || "").trim();
  if (!raw) return null;
  const parts = raw.split("|").map((s) => s.trim());
  let number = 0;
  let name = "";
  let url = "";
  if (parts.length >= 3 && /^\d+$/.test(parts[0])) {
    number = parseInt(parts[0], 10);
    name = parts[1];
    url = parts.slice(2).join("|");
  } else if (parts.length >= 2 && /^https?:\/\//i.test(parts[1])) {
    name = parts[0];
    url = parts.slice(1).join("|");
  } else {
    url = raw;
  }
  if (!url) return null;
  if (!name) {
    try {
      const u = new URL(url);
      name = u.hostname.replace(/^www\./, "");
    } catch {
      name = url.slice(0, 24);
    }
  }
  return { number: number > 1 ? number : 0, name, url };
}

function rebuildLineup() {
  const used = new Set();
  const merged = [];
  const pushUnique = (ch, isCustom) => {
    let num = Number(ch.number) > 1 ? Number(ch.number) : 0;
    if (!num || used.has(num)) num = nextFreeChannelNumber(used);
    used.add(num);
    merged.push({
      ...ch,
      number: num,
      callsign: (ch.callsign || makeCallsign(ch.name, ch.stream_url || "")).toUpperCase().slice(0, 5),
      _custom: isCustom,
    });
  };
  for (const ch of baseLineupDefs) pushUnique(ch, false);
  for (const ch of urlAddedChannels) pushUnique(ch, false);
  for (const ch of customChannels) pushUnique(ch, true);
  lineupDefs = merged;
  if (victr) {
    victr.set_lineup_json(JSON.stringify(lineupDefs));
  }
  renderChannelChips();
}

function addChannelToLineup(rawUrl, rawName = "", desiredNum = 0, opts = {}) {
  const url = (rawUrl || "").trim();
  if (!url) return null;
  let name = (rawName || "").trim();
  if (!name) {
    try {
      name = new URL(url).hostname.replace(/^www\./, "");
    } catch {
      name = url.slice(0, 24);
    }
  }
  const chObj = {
    number: desiredNum > 1 ? desiredNum : 0,
    id: `custom-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
    name,
    callsign: makeCallsign(name, url),
    kind: "live",
    group: opts.fromUrl ? "Shared Channels" : "My Channels",
    now_title: name,
    overview: `User-added direct stream (${url}). Played directly in your browser.`,
    stream_url: url,
  };
  if (opts.fromUrl) {
    urlAddedChannels.push(chObj);
  } else {
    customChannels.push(chObj);
    saveCustomChannels();
  }
  rebuildLineup();
  return lineupDefs.find((c) => c.id === chObj.id) || chObj;
}

function removeCustomChannel(id) {
  customChannels = customChannels.filter((c) => c.id !== id);
  saveCustomChannels();
  rebuildLineup();
  showToast("Removed channel from Guide");
}

function renderChannelChips() {
  const host = $("channel-chips");
  if (!host) return;
  host.innerHTML = "";
  const maxChips = 12;
  const shown = lineupDefs.slice(0, maxChips);
  for (const ch of shown) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "chip" + (currentSource.ch === ch.number ? " active" : "");
    const presetHint = ch.profile ? ` · Preset: ${ch.profile}` : "";
    btn.title = `${ch.name}${presetHint}${ch.overview ? "\n" + ch.overview : ""}`;
    const lbl = document.createElement("span");
    lbl.textContent = `CH ${String(ch.number).padStart(2, "0")} · ${ch.name.slice(0, 16)}`;
    btn.appendChild(lbl);
    btn.addEventListener("click", () => {
      ensureAudioGraph();
      tuneChannelNumber(ch.number);
    });
    if (ch._custom) {
      const del = document.createElement("span");
      del.className = "chip-del";
      del.textContent = "×";
      del.title = "Remove this saved channel";
      del.addEventListener("click", (ev) => {
        ev.stopPropagation();
        removeCustomChannel(ch.id);
      });
      btn.appendChild(del);
    }
    host.appendChild(btn);
  }
  if (lineupDefs.length > maxChips) {
    const more = document.createElement("button");
    more.type = "button";
    more.className = "chip";
    more.textContent = `+${lineupDefs.length - maxChips} in Guide (G)`;
    more.addEventListener("click", () => {
      ensureAudioGraph();
      if (!victr.is_guide_active()) victr.toggle_guide();
      syncUiFromEngine();
    });
    host.appendChild(more);
  }
}

// ---- WebAudio Analog TV DSP Bridge
function ensureAudioGraph() {
  if (!victr) return;
  if (!audioCtx) {
    const AudioContextCtor = window.AudioContext || window.webkitAudioContext;
    if (!AudioContextCtor) return;
    audioCtx = new AudioContextCtor({ sampleRate: 48000 });
    audioProc = audioCtx.createScriptProcessor(1024, 2, 2);
    audioProc.onaudioprocess = (ev) => {
      if (!victr) return;
      const inL = ev.inputBuffer.getChannelData(0);
      const inR = ev.inputBuffer.numberOfChannels > 1 ? ev.inputBuffer.getChannelData(1) : inL;
      const outL = ev.outputBuffer.getChannelData(0);
      const outR = ev.outputBuffer.getChannelData(1);
      victr.process_audio(inL, inR, outL, outR);
    };
    audioProc.connect(audioCtx.destination);
    try {
      audioSource = audioCtx.createMediaElementSource(video);
      audioSource.connect(audioProc);
    } catch {}
  }
  if (audioCtx && audioCtx.state === "suspended") {
    audioCtx.resume().catch(() => {});
  }
  video.muted = false;
  audioUnlocked = true;
  soundPill.classList.add("hidden");
}

let shuttleSpeed = 0; // 0 = normal 1x, positive = FF (2/4/8), negative = RW (-2/-4/-8)
let shuttleTimer = null;
let seekDragging = false;

function formatTimecode(secs) {
  if (!Number.isFinite(secs) || secs < 0) return "00:00";
  const total = Math.floor(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

function getSeekBounds() {
  if (currentSource.type === "pattern" || currentSource.type === "mirror" || !video || video.readyState < 1) {
    return null;
  }
  if (Number.isFinite(video.duration) && video.duration > 1) {
    return { start: 0, end: video.duration, liveDvr: false };
  }
  if (video.seekable && video.seekable.length > 0) {
    const start = video.seekable.start(0);
    const end = video.seekable.end(video.seekable.length - 1);
    if (Number.isFinite(start) && Number.isFinite(end) && end - start > 10) {
      return { start, end, liveDvr: true };
    }
  }
  return null;
}

function isVideoSeekable() {
  return getSeekBounds() !== null;
}

function stopShuttle(resumePlay = false) {
  const wasShuttle = shuttleSpeed !== 0;
  shuttleSpeed = 0;
  if (shuttleTimer) {
    clearInterval(shuttleTimer);
    shuttleTimer = null;
  }
  if (video) {
    try { video.playbackRate = 1.0; } catch {}
    if (resumePlay && wasShuttle && video.paused && (video.src || video.srcObject)) {
      video.play().catch(() => {});
    }
  }
  syncTransportUi();
  return wasShuttle;
}

function seekRelative(deltaSecs) {
  const bounds = getSeekBounds();
  if (!bounds || !victr) return;
  stopShuttle(false);
  const next = Math.max(bounds.start, Math.min(bounds.end - 0.25, (video.currentTime || 0) + deltaSecs));
  try {
    video.currentTime = next;
  } catch {
    return;
  }
  const arrow = deltaSecs < 0 ? "<<" : ">>";
  const sign = deltaSecs < 0 ? "" : "+";
  const label = bounds.liveDvr
    ? `${arrow} ${sign}${Math.round(deltaSecs)}S`
    : `${arrow} ${sign}${Math.round(deltaSecs)}S  ${formatTimecode(next)}`;
  victr.show_osd_action(label);
  syncTransportUi();
}

function cycleShuttle(dir) {
  const bounds = getSeekBounds();
  if (!bounds || !victr) return;
  const steps = [2, 4, 8];
  const curDir = Math.sign(shuttleSpeed);
  let mag = steps[0];
  if (curDir === dir) {
    const idx = steps.indexOf(Math.abs(shuttleSpeed));
    mag = steps[(idx + 1) % steps.length];
  }
  stopShuttle(false);
  shuttleSpeed = dir * mag;
  if (dir > 0) {
    // Forward shuttle: use native playbackRate up to 4x, stepped jump for 8x so audio/video stays smooth
    if (mag <= 4) {
      try { video.playbackRate = mag; } catch {}
      if (video.paused) video.play().catch(() => {});
    } else {
      video.pause();
      shuttleTimer = setInterval(() => {
        const b = getSeekBounds();
        if (!b || shuttleSpeed <= 0) { stopShuttle(false); return; }
        const t = (video.currentTime || 0) + mag * 0.25;
        if (t >= b.end - 0.5) {
          video.currentTime = Math.max(b.start, b.end - 0.5);
          stopShuttle(true);
          victr.show_osd_action("PLAY >");
        } else {
          video.currentTime = t;
        }
        syncTransportUi();
      }, 250);
    }
    victr.show_osd_action(`>> FF ${mag}X`);
  } else {
    // Rewind shuttle: browsers don't support negative playbackRate, so step backwards smoothly
    video.pause();
    shuttleTimer = setInterval(() => {
      const b = getSeekBounds();
      if (!b || shuttleSpeed >= 0) { stopShuttle(false); return; }
      const t = (video.currentTime || 0) - mag * 0.25;
      if (t <= b.start + 0.1) {
        video.currentTime = b.start;
        stopShuttle(true);
        victr.show_osd_action("PLAY >");
      } else {
        video.currentTime = t;
      }
      syncTransportUi();
    }, 250);
    victr.show_osd_action(`<< RW ${mag}X`);
  }
  syncTransportUi();
}

function togglePlayPause() {
  if (!(video.src || video.srcObject)) return;
  if (stopShuttle(true)) {
    victr?.show_osd_action("PLAY >");
    return;
  }
  if (video.paused) {
    video.play().catch(() => {});
    victr?.show_osd_action("PLAY >");
  } else {
    video.pause();
    victr?.show_osd_action("PAUSE ||");
  }
  syncTransportUi();
}

function syncTransportUi() {
  const sec = $("transport-section");
  const rem = $("remote-transport");
  const bounds = getSeekBounds();
  const visible = bounds !== null;
  if (sec) sec.classList.toggle("hidden", !visible);
  if (rem) rem.classList.toggle("hidden", !visible);
  if (!visible) return;

  const slider = $("sl-seek");
  const timeEl = $("transport-time");
  const rwBtn = $("btn-rw");
  const ffBtn = $("btn-ff");
  const ppBtn = $("btn-playpause");
  const cur = Math.max(bounds.start, Math.min(bounds.end, video.currentTime || bounds.start));

  if (slider && !seekDragging) {
    slider.min = String(bounds.start);
    slider.max = String(bounds.end);
    slider.value = String(cur);
  }
  if (timeEl) {
    if (bounds.liveDvr) {
      const behind = Math.max(0, Math.round(bounds.end - cur));
      timeEl.textContent = behind <= 3 ? "LIVE" : `-${formatTimecode(behind)} LIVE`;
    } else {
      timeEl.textContent = `${formatTimecode(cur)} / ${formatTimecode(bounds.end)}`;
    }
  }
  if (rwBtn) {
    rwBtn.classList.toggle("active", shuttleSpeed < 0);
    rwBtn.textContent = shuttleSpeed < 0 ? `« ${Math.abs(shuttleSpeed)}x` : "« RW";
  }
  if (ffBtn) {
    ffBtn.classList.toggle("active", shuttleSpeed > 0);
    ffBtn.textContent = shuttleSpeed > 0 ? `${shuttleSpeed}x »` : "FF »";
  }
  if (ppBtn) {
    ppBtn.textContent = shuttleSpeed !== 0 ? "▶ 1x" : video.paused ? "▶ Play" : "❚❚ Pause";
  }
}

function stopCurrentStream() {
  stopShuttle(false);
  if (hls) {
    hls.destroy();
    hls = null;
  }
  if (mediaStream) {
    mediaStream.getTracks().forEach((t) => t.stop());
    mediaStream = null;
  }
  video.pause();
  video.srcObject = null;
  video.removeAttribute("src");
  video.load();
  syncTransportUi();
}

function isImageUrl(url) {
  return /\.(png|jpe?g|webp|gif|bmp)(\?.*)?$/i.test(url);
}

function isHlsUrl(url) {
  return /\.m3u8(\?.*)?$/i.test(url);
}

function isVideoFileUrl(url) {
  return /\.(mp4|webm|ogv|m4v|mov)(\?.*)?$/i.test(url);
}

function isJsonFeedUrl(url) {
  return /\.json(\?.*)?$/i.test(url);
}

function isM3uPlaylistUrl(url) {
  return /\.m3u(\?.*)?$/i.test(url);
}

// ---- M3U / M3U8 Multi-Channel Playlist Parser
function parseM3uPlaylist(text) {
  const lines = text.split(/\r?\n/);
  const out = [];
  let pending = null;
  for (const raw of lines) {
    const line = raw.trim();
    if (!line) continue;
    if (line.startsWith("#EXTINF:")) {
      const commaIdx = line.indexOf(",");
      const attrs = commaIdx >= 0 ? line.slice(8, commaIdx) : line.slice(8);
      const title = commaIdx >= 0 ? line.slice(commaIdx + 1).trim() : "";
      const attr = (key) => {
        const m = attrs.match(new RegExp(`${key}="([^"]*)"`, "i"));
        return m ? m[1].trim() : "";
      };
      pending = {
        name: title || attr("tvg-name") || "Live Channel",
        callsign: attr("tvg-id").replace(/[^A-Za-z0-9]/g, "").slice(0, 5),
        group: attr("group-title") || "Live",
        number: parseInt(attr("tvg-chno") || "0", 10) || undefined,
      };
    } else if (!line.startsWith("#")) {
      const meta = pending || { name: line.replace(/^https?:\/\//i, "").split("/")[0], group: "Live" };
      out.push({
        number: meta.number,
        name: meta.name,
        callsign: meta.callsign || "",
        kind: "live",
        group: meta.group || "Live",
        now_title: meta.name,
        stream_url: line,
      });
      pending = null;
    }
  }
  return out;
}

// ---- Indie Streamer Auto-Resolvers (PeerTube & Owncast)
async function resolveIndieUrl(rawUrl) {
  const url = rawUrl.trim();
  if (isHlsUrl(url) || isVideoFileUrl(url) || isImageUrl(url) || url.startsWith("blob:")) {
    return { streamUrl: url };
  }
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return { streamUrl: url };
  }

  // 1. PeerTube watch link (/w/<id> or /videos/watch/<id>)
  const ptMatch = parsed.pathname.match(/^\/(?:w|videos\/watch)\/([A-Za-z0-9_-]+)/);
  if (ptMatch) {
    try {
      const api = `${parsed.origin}/api/v1/videos/${ptMatch[1]}`;
      const resp = await fetch(proxiedUrl(api));
      if (resp.ok) {
        const data = await resp.json();
        const hlsUrl = data.streamingPlaylists?.[0]?.playlistUrl;
        const mp4Url = data.files?.[0]?.fileUrl || data.streamingPlaylists?.[0]?.files?.[0]?.fileUrl;
        const streamUrl = hlsUrl || mp4Url;
        if (streamUrl) {
          return {
            streamUrl,
            title: data.name || data.channel?.displayName || "PeerTube",
            callsign: (data.channel?.displayName || "PTUBE").replace(/[^A-Za-z0-9]/g, "").slice(0, 5),
            overview: data.description || "",
          };
        }
      }
    } catch {}
  }

  // 2. Owncast instance root URL (probes /api/status)
  if (parsed.pathname === "/" || parsed.pathname === "" || parsed.pathname === "/embed/video") {
    try {
      const resp = await fetch(proxiedUrl(`${parsed.origin}/api/status`));
      if (resp.ok) {
        const st = await resp.json();
        if (typeof st.online === "boolean") {
          return {
            streamUrl: `${parsed.origin}/hls/stream.m3u8`,
            title: st.streamTitle || st.name || parsed.hostname,
            callsign: (st.name || "CAST").replace(/[^A-Za-z0-9]/g, "").slice(0, 5),
            offline: !st.online,
            offlineDetail: st.offlineMessage || "OWNCAST STREAM CURRENTLY OFFLINE",
          };
        }
      }
    } catch {}
  }

  // 3. Wikimedia Commons File: page -> direct upload.wikimedia.org media URL (CORS *)
  if (parsed.hostname.endsWith("wikimedia.org") && /\/wiki\/File:/i.test(parsed.pathname)) {
    try {
      const fileTitle = decodeURIComponent(parsed.pathname.replace(/^.*\/wiki\//i, ""));
      const api = `https://commons.wikimedia.org/w/api.php?action=query&titles=${encodeURIComponent(fileTitle)}&prop=imageinfo&iiprop=url&format=json&origin=*`;
      const resp = await fetch(api);
      if (resp.ok) {
        const data = await resp.json();
        const pages = Object.values(data.query?.pages || {});
        const directUrl = pages[0]?.imageinfo?.[0]?.url;
        if (directUrl) {
          return {
            streamUrl: directUrl,
            title: fileTitle.replace(/^File:/i, "").replace(/_/g, " ").replace(/\.[^.]+$/, ""),
            callsign: "WIKI",
          };
        }
      }
    } catch {}
  }

  // 4. Friendly hint for major platforms that block cross-origin browser video capture
  const hostLow = parsed.hostname.toLowerCase();
  if (/(?:^|\.)(?:youtube\.com|youtu\.be|twitch\.tv|vimeo\.com|netflix\.com|disneyplus\.com|hulu\.com|primevideo\.com|kick\.com|tiktok\.com)$/.test(hostLow)) {
    return {
      streamUrl: url,
      offline: true,
      offlineDetail: "SITE BLOCKS DIRECT BROWSER CAPTURE — CLICK 'MIRROR TAB' OR USE VICTR DESKTOP",
      suggestMirror: true,
    };
  }

  return { streamUrl: url };
}

async function loadM3uFeed(url) {
  try {
    showToast("Loading M3U lineup…");
    const resp = await fetch(proxiedUrl(url));
    if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
    const text = await resp.text();
    const defs = parseM3uPlaylist(text);
    if (!defs.length) throw new Error("No channels found in M3U playlist");
    activeM3uUrl = url;
    activeFeedUrl = "";
    baseLineupDefs = defs;
    rebuildLineup();
    showToast(`Loaded ${defs.length} channels — press G for Guide!`);
    return true;
  } catch (err) {
    showToast(`M3U load failed: ${err.message || err}`);
    return false;
  }
}

async function loadJsonFeed(url) {
  try {
    showToast("Loading channel feed…");
    const resp = await fetch(proxiedUrl(url));
    if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
    const data = await resp.json();
    const rawList = Array.isArray(data) ? data : Array.isArray(data.channels) ? data.channels : [];
    if (!rawList.length) throw new Error("No channels in feed JSON");
    activeFeedUrl = url;
    activeM3uUrl = "";
    baseLineupDefs = rawList;
    rebuildLineup();
    showToast(`Loaded ${rawList.length} channels — press G for Guide!`);
    return true;
  } catch (err) {
    showToast(`Feed load failed: ${err.message || err}`);
    return false;
  }
}

async function tuneUrl(rawUrl, opts = {}) {
  const trimmed = (rawUrl || "").trim();
  if (!trimmed || !victr) return;

  // Allow pasting a .json feed or .m3u lineup directly into the Tune bar!
  if (!opts.skipFeedDetect) {
    if (isJsonFeedUrl(trimmed)) {
      if (await loadJsonFeed(trimmed)) {
        if (!victr.is_guide_active()) victr.toggle_guide();
        syncUiFromEngine();
      }
      return;
    }
    if (isM3uPlaylistUrl(trimmed)) {
      if (await loadM3uFeed(trimmed)) {
        if (!victr.is_guide_active()) victr.toggle_guide();
        syncUiFromEngine();
      }
      return;
    }
  }

  stopCurrentStream();
  victr.skip_splash();
  if (victr.is_guide_active()) victr.toggle_guide();
  victr.switch_channel_effect();

  const chNum = opts.ch || 80;
  let callsign = (opts.callsign || "LIVE").toUpperCase().slice(0, 5);
  let title = opts.title || trimmed.replace(/^https?:\/\//i, "").split("/")[0];
  let url = trimmed;

  // Show Teletext while probing Owncast/PeerTube or buffering
  victr.set_teletext(true, false, chNum, callsign, title, trimmed, "ACQUIRING CARRIER...");

  const resolved = await resolveIndieUrl(trimmed);
  url = resolved.streamUrl || trimmed;
  if (resolved.title && !opts.title) title = resolved.title;
  if (resolved.callsign && !opts.callsign) callsign = resolved.callsign.toUpperCase();

  currentSource = {
    type: "url",
    url: trimmed,
    title,
    ch: chNum,
    callsign,
    sourceKey: opts.sourceKey || "",
    itemId: opts.itemId || "",
    itemPlayed: Boolean(opts.itemPlayed),
    itemFavorite: Boolean(opts.itemFavorite),
    hasItems: Boolean(opts.hasItems),
  };
  $("stream-url").value = trimmed;
  victr.set_active_context(chNum, currentSource.sourceKey, currentSource.itemId, `CH ${String(chNum).padStart(2, "0")} ${callsign} · ${title}`);
  persistWatchState();
  victr.show_osd_channel(chNum, callsign, title);
  syncUiFromEngine();

  if (resolved.offline) {
    victr.set_teletext(true, true, chNum, callsign, title, trimmed, resolved.offlineDetail || "STREAM OFFLINE");
    if (resolved.suggestMirror) {
      showToast("Tip: Open Quick Menu -> Mirror Tab to watch YouTube/Twitch on the CRT, or use ViCTR Desktop!");
    }
    return;
  }

  if (isImageUrl(url)) {
    victr.set_teletext(true, false, chNum, callsign, title, url, "LOADING IMAGE...");
    const img = new Image();
    img.crossOrigin = "anonymous";
    img.onload = () => {
      victr.upload_image_element(img);
      victr.set_teletext(false, false, chNum, callsign, title, url, "");
    };
    img.onerror = () => {
      victr.set_teletext(true, true, chNum, callsign, title, url, "IMAGE LOAD OR CORS BLOCKED");
    };
    img.src = proxiedUrl(url);
    return;
  }

  const effectiveUrl = proxiedUrl(url);
  const startSecs = Number(opts.startSecs || 0);

  const onPlaying = () => {
    victr.set_teletext(false, false, chNum, callsign, title, url, "");
    if (!audioUnlocked) soundPill.classList.remove("hidden");
  };
  const onFail = (detail) => {
    victr.set_teletext(true, true, chNum, callsign, title, url, detail || "STREAM OFFLINE OR CORS BLOCKED");
  };

  video.onplaying = onPlaying;
  video.onerror = () => onFail("VIDEO DECODE OR CORS BLOCKED");
  video.onloadedmetadata = () => {
    if (startSecs > 1 && Number.isFinite(video.duration) && startSecs < video.duration - 5) {
      video.currentTime = startSecs;
    }
  };
  video.onended = () => {
    if (currentSource.ch > 0 && currentSource.itemId) {
      victr.toggle_item_watched(currentSource.itemId);
      persistWatchState();
      stepEpisode(1);
    }
  };

  if (isHlsUrl(url) && window.Hls && window.Hls.isSupported()) {
    hls = new window.Hls({
      lowLatencyMode: false,
      backBufferLength: 15,
      maxBufferLength: 12,
      capLevelToPlayerSize: false,
    });
    hls.on(window.Hls.Events.MANIFEST_PARSED, (_e, data) => {
      const levels = data.levels || [];
      let best = -1;
      for (let i = 0; i < levels.length; i++) {
        if ((levels[i].height || 0) <= 480) best = i;
      }
      if (best >= 0) hls.currentLevel = best;
      video.play().catch(() => {
        video.muted = true;
        video.play().catch(() => {});
        soundPill.classList.remove("hidden");
      });
    });
    hls.on(window.Hls.Events.ERROR, (_e, data) => {
      if (data.fatal) {
        const code = data.response?.code;
        const suffix = code ? ` (HTTP ${code})` : data.type === "networkError" ? " (CORS / NETWORK)" : "";
        onFail(data.details ? `HLS: ${data.details.toUpperCase()}${suffix}` : "HLS STREAM INACTIVE");
      }
    });
    hls.loadSource(effectiveUrl);
    hls.attachMedia(video);
  } else {
    video.src = effectiveUrl;
    video.play().catch(() => {
      video.muted = true;
      video.play().catch(() => {});
      soundPill.classList.remove("hidden");
    });
  }
}

function applyTuneTarget(t) {
  if (!t || !t.stream_url) return;
  if (t.profile_override) {
    victr.set_preset_by_name(t.profile_override);
  }
  tuneUrl(t.stream_url, {
    ch: t.channel_number,
    callsign: t.callsign,
    title: t.item_title || t.channel_name,
    sourceKey: t.source_key,
    itemId: t.item_id,
    itemPlayed: t.item_played,
    itemFavorite: t.item_favorite,
    hasItems: t.has_items,
    startSecs: t.start_secs || 0,
    skipFeedDetect: true,
  });
}

function handleGuideActionJson(raw) {
  if (!raw || raw === "{}") return;
  const res = JSON.parse(raw);
  if (res.action === "tune" && res.target) {
    applyTuneTarget(res.target);
  }
  syncUiFromEngine();
}

function tuneChannelNumber(chNum) {
  if (!victr || chNum <= 0) return;
  handleGuideActionJson(victr.resolve_channel_json(chNum));
}

function surfChannel(delta) {
  const next = victr.surf_channel_num(delta);
  if (next > 0) tuneChannelNumber(next);
}

function stepEpisode(delta) {
  if (!currentSource.ch || !currentSource.itemId) return;
  const raw = victr.step_episode_json(currentSource.ch, currentSource.itemId, delta);
  if (raw && raw !== "{}") {
    applyTuneTarget(JSON.parse(raw));
  } else {
    victr.show_osd_action(delta >= 0 ? "LAST ITEM" : "FIRST ITEM");
  }
}

function tunePattern(key, label) {
  stopCurrentStream();
  currentSource = {
    type: "pattern",
    key,
    url: "",
    title: label,
    ch: 0,
    callsign: "TEST",
    sourceKey: "",
    itemId: "",
    itemPlayed: false,
    itemFavorite: false,
    hasItems: false,
  };
  victr.skip_splash();
  if (victr.is_guide_active()) victr.toggle_guide();
  victr.switch_channel_effect();
  victr.set_teletext(false, false, 0, "", "", "", "");
  victr.set_pattern(key);
  victr.show_osd_action(label.toUpperCase());
  syncUiFromEngine();
}

async function startTabMirror() {
  if (!navigator.mediaDevices || !navigator.mediaDevices.getDisplayMedia) {
    showToast("Tab/window mirroring is not supported in this browser.");
    return;
  }
  try {
    const displayOpts = {
      video: { frameRate: { ideal: 60 } },
      audio: true,
      selfBrowserSurface: "exclude",
    };
    let captureCtrl = null;
    if (typeof window.CaptureController === "function") {
      try {
        captureCtrl = new window.CaptureController();
        displayOpts.controller = captureCtrl;
      } catch {}
    }
    const stream = await navigator.mediaDevices.getDisplayMedia(displayOpts);
    try {
      captureCtrl?.setFocusBehavior?.("no-focus-change");
    } catch {}
    stopCurrentStream();
    victr.skip_splash();
    if (victr.is_guide_active()) victr.toggle_guide();
    mediaStream = stream;
    video.srcObject = stream;
    try {
      await video.play();
    } catch {
      video.muted = true;
      await video.play().catch(() => {});
      soundPill.classList.remove("hidden");
    }
    currentSource = {
      type: "mirror",
      url: "",
      title: "AV 1 · Live Mirror",
      ch: 0,
      callsign: "AV1",
      sourceKey: "",
      itemId: "",
      itemPlayed: false,
      itemFavorite: false,
      hasItems: false,
    };
    victr.set_active_context(0, "", "", "AV 1 · Live Mirror");
    victr.switch_channel_effect();
    victr.set_teletext(false, false, 0, "AV1", "Live Mirror", "", "");
    victr.show_osd_channel(0, "AV1", "LIVE CAPTURE");
    document.body.classList.remove("drawer-open");
    stream.getVideoTracks()[0]?.addEventListener("ended", () => {
      victr.show_osd_action("AV1 DISCONNECTED");
      tunePattern("demo_scene", "Demo Scene");
    });
    syncUiFromEngine();
    showToast("Mirroring live tab/window onto CRT!");
  } catch (err) {
    if (err?.name !== "AbortError" && err?.name !== "NotAllowedError") {
      showToast(`Mirror error: ${err}`);
    }
  }
}

async function loadLocalFile(file) {
  if (!file || !victr) return;
  if (file.type.startsWith("image/")) {
    stopCurrentStream();
    victr.skip_splash();
    if (victr.is_guide_active()) victr.toggle_guide();
    const bmp = await createImageBitmap(file);
    victr.switch_channel_effect();
    victr.upload_image_bitmap(bmp);
    bmp.close();
    victr.show_osd_action(file.name.slice(0, 22).toUpperCase());
    currentSource = { type: "file", url: "", title: file.name, ch: 0, callsign: "IMG", sourceKey: "", itemId: "", itemPlayed: false, itemFavorite: false, hasItems: false };
    syncUiFromEngine();
  } else if (file.type.startsWith("video/")) {
    const blobUrl = URL.createObjectURL(file);
    tuneUrl(blobUrl, { ch: 0, callsign: "VCR", title: file.name, skipFeedDetect: true });
    currentSource.type = "file";
  } else if (/\.m3u8?$/i.test(file.name)) {
    const text = await file.text();
    const defs = parseM3uPlaylist(text);
    if (defs.length) {
      baseLineupDefs = defs;
      rebuildLineup();
      if (!victr.is_guide_active()) victr.toggle_guide();
      showToast(`Loaded ${defs.length} channels from ${file.name}`);
      syncUiFromEngine();
    }
  } else if (/\.json$/i.test(file.name)) {
    const data = JSON.parse(await file.text());
    const rawList = Array.isArray(data) ? data : Array.isArray(data.channels) ? data.channels : [];
    if (rawList.length) {
      baseLineupDefs = rawList;
      rebuildLineup();
      if (!victr.is_guide_active()) victr.toggle_guide();
      showToast(`Loaded ${rawList.length} channels from ${file.name}`);
      syncUiFromEngine();
    }
  } else {
    showToast("Drop an MP4/WebM video, image, .m3u playlist, or channels.json.");
  }
}

function buildShareUrl() {
  const s = JSON.parse(victr.get_settings_json());
  const out = new URL(window.location.origin + "/");
  if (activeFeedUrl) {
    out.searchParams.set("feed", activeFeedUrl);
    if (currentSource.ch > 1) out.searchParams.set("ch", String(currentSource.ch));
  } else if (activeM3uUrl) {
    out.searchParams.set("m3u", activeM3uUrl);
    if (currentSource.ch > 1) out.searchParams.set("ch", String(currentSource.ch));
  } else {
    const sharedAdded = [...urlAddedChannels, ...customChannels];
    if (sharedAdded.length > 1) {
      for (const ch of sharedAdded) {
        out.searchParams.append("add", `${ch.name}|${ch.stream_url}`);
      }
      if (currentSource.ch > 1) out.searchParams.set("ch", String(currentSource.ch));
    } else if (currentSource.type === "url" && currentSource.url) {
      out.searchParams.set("url", currentSource.url);
      if (currentSource.title) out.searchParams.set("title", currentSource.title);
      if (currentSource.ch) out.searchParams.set("ch", String(currentSource.ch));
      if (currentSource.callsign) out.searchParams.set("tag", currentSource.callsign);
    } else if (currentSource.type === "pattern") {
      out.searchParams.set("pattern", currentSource.key);
    }
  }
  out.searchParams.set("preset", String(s.preset_index));
  if (s.crop_43) out.searchParams.set("crop", "1");
  if (s.vcr) out.searchParams.set("vcr", "1");
  if (s.input !== "composite") out.searchParams.set("input", s.input);
  if (!s.show_bezel) out.searchParams.set("bezel", "0");
  if (s.bezel_theme) out.searchParams.set("bezel_theme", s.bezel_theme);
  return out.toString();
}

function syncUiFromEngine() {
  if (!victr) return;
  const s = JSON.parse(victr.get_settings_json());
  $("sel-preset").value = String(s.preset_index);
  $("sel-input").value = s.input;
  $("sel-mask").value = s.mask;
  $("chk-vcr").checked = s.vcr;
  $("chk-bezel").checked = s.show_bezel;
  $("chk-chaos").checked = s.chaos;
  chaosEnabled = Boolean(s.chaos);
  $("chk-speaker").checked = s.tv_speaker;
  $("chk-mono").checked = s.mono;
  $("sl-bright").value = String(s.brightness);
  $("sl-contrast").value = String(s.contrast);
  $("sl-color").value = String(s.color);
  $("sl-curv").value = String(s.curvature);
  $("sl-snr").value = String(s.signal_db);
  const isRf = s.input === "rf";
  $("sl-snr").disabled = !isRf;
  $("row-snr").classList.toggle("disabled", !isRf);
  $("sl-vol").value = String(s.volume);
  $("btn-power").classList.toggle("active", s.power_on);
  $("btn-crop").classList.toggle("active", s.crop_43);
  $("btn-guide").classList.toggle("active", s.guide_active);
  $("btn-guide").textContent = s.guide_active ? "Exit Guide (G)" : "Cable Guide (G)";
  $("btn-mute").textContent = s.muted ? "Unmute" : "Mute";
  $("btn-whack").classList.toggle("hidden", !s.chaos);
  $("gpu-badge").textContent = `${s.backend} · ${s.hdr_active ? "HDR" : "SDR"} · ${s.screen_inches.toFixed(1)}"`;

  const itemBar = $("active-item-bar");
  itemBar.classList.toggle("hidden", !currentSource.hasItems || !currentSource.itemId);
  if (currentSource.hasItems && currentSource.itemId) {
    $("btn-watched").textContent = currentSource.itemPlayed ? "Watched" : "Mark Watched";
    $("btn-watched").classList.toggle("active", currentSource.itemPlayed);
    $("btn-fav").classList.toggle("active", currentSource.itemFavorite);
  }
  renderChannelChips();
}

async function applyUrlParamsOnBoot() {
  const params = new URLSearchParams(window.location.search);
  proxyBase = params.get("proxy") || "";
  if (params.get("embed") === "1" || params.get("embed") === "true") {
    document.body.classList.add("embed-mode");
  }

  loadPersistedWatchState();
  loadCustomChannels();

  // Support adding any channels directly via repeated ?add=URL or ?add=Name|URL or ?add=Ch|Name|URL
  const addedFromParams = [];
  for (const rawSpec of params.getAll("add")) {
    const spec = parseChannelSpec(rawSpec);
    if (spec) {
      const ch = addChannelToLineup(spec.url, spec.name, spec.number, { fromUrl: true });
      if (ch) addedFromParams.push(ch);
    }
  }
  rebuildLineup();

  const presetParam = params.get("preset");
  if (presetParam && presetParam !== "8" && !/slow/i.test(presetParam)) {
    victr.set_preset_by_name(presetParam);
  }

  const patch = {};
  if (params.has("input")) patch.input = params.get("input");
  if (params.has("vcr")) patch.vcr = params.get("vcr") === "1" || params.get("vcr") === "true";
  if (params.has("bezel")) patch.show_bezel = !(params.get("bezel") === "0" || params.get("bezel") === "false");
  if (params.has("bezel_theme")) {
    const bt = params.get("bezel_theme");
    patch.bezel_theme = bt;
    if ($("sel-bezel-theme")) $("sel-bezel-theme").value = bt;
  }
  if (params.has("chaos")) patch.chaos = params.get("chaos") === "1" || params.get("chaos") === "true";
  if (Object.keys(patch).length > 0) victr.apply_settings_patch(JSON.stringify(patch));

  if (params.get("crop") === "1" || params.get("crop") === "true") {
    victr.set_crop_43(true);
  }

  // Snap to 1:1 pixel-perfect phosphor triad pitch automatically on load
  victr.snap_pixel_perfect();

  // Load multi-channel ?feed= or ?m3u= if provided
  if (params.get("feed")) {
    const ok = await loadJsonFeed(params.get("feed"));
    if (ok) {
      const wantCh = parseInt(params.get("ch") || "0", 10);
      if (wantCh > 1) tuneChannelNumber(wantCh);
      else victr.toggle_guide();
      syncUiFromEngine();
      return;
    }
  } else if (params.get("m3u")) {
    const ok = await loadM3uFeed(params.get("m3u"));
    if (ok) {
      const wantCh = parseInt(params.get("ch") || "0", 10);
      if (wantCh > 1) tuneChannelNumber(wantCh);
      else victr.toggle_guide();
      syncUiFromEngine();
      return;
    }
  }

  const rawPath = window.location.pathname.replace(/^\/+/, "");
  const slug = rawPath.replace(/\/+$/, "").toLowerCase();
  const pathUrl = /^https?:\/\//i.test(rawPath) ? rawPath + window.location.search : "";
  const explicitUrl = params.get("url") || params.get("src") || pathUrl;
  const wantCh = parseInt(params.get("ch") || "0", 10);

  if (explicitUrl) {
    const targetCh = wantCh > 1 ? wantCh : 80;
    await tuneUrl(explicitUrl, {
      ch: targetCh,
      callsign: params.get("tag") || "LIVE",
      title: params.get("title") || "",
    });
  } else if (params.get("guide") === "1" || slug === "guide") {
    victr.toggle_guide();
  } else if (wantCh > 1) {
    tuneChannelNumber(wantCh);
  } else if (addedFromParams.length > 0) {
    tuneChannelNumber(addedFromParams[0].number);
  } else if (slug === "cbs" || slug === "cbsn") {
    tuneChannelNumber(4);
  } else if (slug === "bloomberg" || slug === "blmbg") {
    tuneChannelNumber(7);
  } else if (slug === "cinema" || slug === "open") {
    tuneChannelNumber(12);
  } else if (slug === "vhs" || slug === "scifi") {
    tuneChannelNumber(24);
  } else if (slug === "horror" || slug === "notld") {
    tuneChannelNumber(31);
  } else if (slug === "redbull" || slug === "rbtv") {
    tuneChannelNumber(44);
  } else if (slug === "nhk") {
    tuneChannelNumber(80);
  } else if (slug === "dw") {
    tuneChannelNumber(81);
  } else if (slug === "fr24" || slug === "france24") {
    tuneChannelNumber(82);
  } else if (slug === "aje" || slug === "aljazeera") {
    tuneChannelNumber(83);
  } else if (slug === "test" || slug === "bipbop") {
    tuneChannelNumber(99);
  } else if (slug === "bars" || params.get("pattern") === "color_bars") {
    tunePattern("color_bars", "Color Bars");
  } else if (slug === "demo" || params.get("pattern") === "demo_scene") {
    tunePattern("demo_scene", "Demo Scene");
  } else if (params.has("pattern")) {
    tunePattern(params.get("pattern"), params.get("pattern"));
  } else {
    // No URL channel provided: play the desktop-identical RF static -> VIDEO 1 cobalt blue splash,
    // then hand off into the 90s Prevue Cable Guide.
    victr.start_splash();
  }
  syncUiFromEngine();
}

function wireControls() {
  const presets = JSON.parse(VictrWeb.preset_names_json());
  const selPreset = $("sel-preset");
  presets.forEach((name, idx) => {
    if (/slow-motion beam/i.test(name)) return;
    const opt = document.createElement("option");
    opt.value = String(idx);
    opt.textContent = name;
    selPreset.appendChild(opt);
  });

  const unlockOnce = () => ensureAudioGraph();
  window.addEventListener("pointerdown", unlockOnce, { once: true });
  window.addEventListener("keydown", unlockOnce, { once: true });
  soundPill.addEventListener("click", () => {
    ensureAudioGraph();
    victr?.show_osd_action("TV SOUND ON");
  });

  drawerTab.addEventListener("click", () => document.body.classList.toggle("drawer-open"));
  $("btn-drawer-close").addEventListener("click", () => document.body.classList.remove("drawer-open"));
  $("btn-remote-hdr").addEventListener("click", () => remoteEl.classList.toggle("hidden"));
  $("btn-remote-close").addEventListener("click", () => remoteEl.classList.add("hidden"));

  $("stream-form").addEventListener("submit", (e) => {
    e.preventDefault();
    ensureAudioGraph();
    tuneUrl($("stream-url").value, { title: $("channel-name").value.trim() });
  });

  $("btn-add-channel").addEventListener("click", () => {
    ensureAudioGraph();
    const rawUrl = $("stream-url").value.trim();
    if (!rawUrl) {
      showToast("Paste a stream URL first");
      $("stream-url").focus();
      return;
    }
    if (isJsonFeedUrl(rawUrl) || isM3uPlaylistUrl(rawUrl)) {
      tuneUrl(rawUrl);
      return;
    }
    const ch = addChannelToLineup(rawUrl, $("channel-name").value.trim(), 0, { fromUrl: false });
    if (ch) {
      $("channel-name").value = "";
      showToast(`Saved CH ${String(ch.number).padStart(2, "0")} · ${ch.name} to Guide`);
      tuneChannelNumber(ch.number);
    }
  });

  const openLegal = () => legalModal.classList.remove("hidden");
  const closeLegal = () => legalModal.classList.add("hidden");
  $("legal-badge").addEventListener("click", openLegal);
  $("btn-legal-open").addEventListener("click", openLegal);
  $("btn-legal-close").addEventListener("click", closeLegal);
  $("btn-legal-ok").addEventListener("click", closeLegal);
  legalModal.addEventListener("click", (e) => {
    if (e.target === legalModal) closeLegal();
  });
  $("btn-clear-storage").addEventListener("click", () => {
    try {
      localStorage.removeItem(WATCH_STORAGE_KEY);
      localStorage.removeItem(CUSTOM_CHANNELS_KEY);
    } catch {}
    customChannels = [];
    urlAddedChannels = [];
    activeFeedUrl = "";
    activeM3uUrl = "";
    baseLineupDefs = [...DEFAULT_LINEUP];
    victr.import_watch_state_json("{}");
    rebuildLineup();
    syncUiFromEngine();
    closeLegal();
    showToast("Cleared saved channels, watched state & favorites");
  });

  $("btn-guide").addEventListener("click", () => {
    ensureAudioGraph();
    victr.toggle_guide();
    syncUiFromEngine();
  });

  $("btn-list").addEventListener("click", () => {
    victr.guide_open_picker();
    syncUiFromEngine();
  });
  $("btn-watched").addEventListener("click", () => {
    if (!currentSource.itemId) return;
    currentSource.itemPlayed = victr.toggle_item_watched(currentSource.itemId);
    persistWatchState();
    syncUiFromEngine();
  });
  $("btn-fav").addEventListener("click", () => {
    if (!currentSource.itemId) return;
    currentSource.itemFavorite = victr.toggle_item_favorite(currentSource.itemId, currentSource.title);
    persistWatchState();
    syncUiFromEngine();
  });
  $("btn-next").addEventListener("click", () => stepEpisode(1));

  document.querySelectorAll("[data-pattern]").forEach((el) => {
    el.addEventListener("click", () => {
      ensureAudioGraph();
      const p = el.dataset.pattern;
      if (p === "demo_scene") tunePattern("demo_scene", "Demo Scene");
      else if (p === "color_bars") tunePattern("color_bars", "Color Bars");
    });
  });

  const copyShare = async () => {
    const link = buildShareUrl();
    try {
      await navigator.clipboard.writeText(link);
      showToast("Shareable onvic.tr link copied!");
      victr.show_osd_action("LINK COPIED");
    } catch {
      window.prompt("Copy your shareable CRT link:", link);
    }
  };
  $("btn-share").addEventListener("click", copyShare);
  $("btn-mirror").addEventListener("click", () => {
    ensureAudioGraph();
    startTabMirror();
  });
  $("file-input").addEventListener("change", (e) => {
    ensureAudioGraph();
    const file = e.target.files?.[0];
    if (file) loadLocalFile(file);
  });

  $("btn-power").addEventListener("click", () => { victr.toggle_power(); syncUiFromEngine(); });
  $("btn-degauss").addEventListener("click", () => victr.degauss());
  $("btn-crop").addEventListener("click", () => { victr.toggle_crop_43(); syncUiFromEngine(); });
  $("btn-pp").addEventListener("click", () => {
    const inches = victr.snap_pixel_perfect();
    syncUiFromEngine();
    showToast(`1:1 pixel-perfect phosphors (${inches.toFixed(1)}")`);
  });
  $("btn-reset-view").addEventListener("click", () => victr.reset_view());
  $("btn-fs").addEventListener("click", toggleFullscreen);
  $("btn-whack").addEventListener("click", () => victr.whack());

  selPreset.addEventListener("change", () => {
    victr.set_preset(parseInt(selPreset.value, 10));
    syncUiFromEngine();
  });
  const bindPatch = (id, key, transform = (el) => el.value) => {
    $(id).addEventListener("input", (e) => {
      victr.apply_settings_patch(JSON.stringify({ [key]: transform(e.target) }));
      syncUiFromEngine();
    });
  };
  bindPatch("sel-input", "input");
  bindPatch("sel-mask", "mask");
  bindPatch("chk-vcr", "vcr", (el) => el.checked);
  bindPatch("chk-bezel", "show_bezel", (el) => el.checked);
  bindPatch("chk-chaos", "chaos", (el) => el.checked);
  bindPatch("chk-speaker", "tv_speaker", (el) => el.checked);
  bindPatch("chk-mono", "mono", (el) => el.checked);
  bindPatch("sl-bright", "brightness", (el) => parseFloat(el.value));
  bindPatch("sl-contrast", "contrast", (el) => parseFloat(el.value));
  bindPatch("sl-color", "color", (el) => parseFloat(el.value));
  bindPatch("sl-curv", "curvature", (el) => parseFloat(el.value));
  bindPatch("sl-snr", "signal_db", (el) => parseFloat(el.value));

  $("btn-mute").addEventListener("click", () => { ensureAudioGraph(); victr.toggle_mute(); syncUiFromEngine(); });
  $("sl-vol").addEventListener("input", (e) => { ensureAudioGraph(); victr.set_volume(parseFloat(e.target.value)); syncUiFromEngine(); });

  $("btn-rw")?.addEventListener("click", () => { ensureAudioGraph(); cycleShuttle(-1); });
  $("btn-back10")?.addEventListener("click", () => { ensureAudioGraph(); seekRelative(-10); });
  $("btn-playpause")?.addEventListener("click", () => { ensureAudioGraph(); togglePlayPause(); });
  $("btn-fwd10")?.addEventListener("click", () => { ensureAudioGraph(); seekRelative(10); });
  $("btn-ff")?.addEventListener("click", () => { ensureAudioGraph(); cycleShuttle(1); });

  const seekSlider = $("sl-seek");
  if (seekSlider) {
    seekSlider.addEventListener("pointerdown", () => { seekDragging = true; });
    seekSlider.addEventListener("input", () => {
      seekDragging = true;
      const bounds = getSeekBounds();
      const timeEl = $("transport-time");
      if (bounds && timeEl) {
        const v = parseFloat(seekSlider.value);
        timeEl.textContent = bounds.liveDvr
          ? `-${formatTimecode(Math.max(0, bounds.end - v))} LIVE`
          : `${formatTimecode(v)} / ${formatTimecode(bounds.end)}`;
      }
    });
    const commitSeek = () => {
      if (!seekDragging) return;
      seekDragging = false;
      const bounds = getSeekBounds();
      if (!bounds) return;
      stopShuttle(false);
      const target = Math.max(bounds.start, Math.min(bounds.end - 0.25, parseFloat(seekSlider.value)));
      try { video.currentTime = target; } catch {}
      victr.show_osd_action(`SEEK ${formatTimecode(target)}`);
      syncTransportUi();
    };
    seekSlider.addEventListener("change", commitSeek);
    seekSlider.addEventListener("pointerup", commitSeek);
  }
  video.addEventListener("loadedmetadata", syncTransportUi);
  video.addEventListener("durationchange", syncTransportUi);
  video.addEventListener("play", syncTransportUi);
  video.addEventListener("pause", syncTransportUi);

  const REMOTE_THEMES = [
    { id: "sorry", bezel: "sorry_90s", label: "Sorry '90s", wordmark: "S O R R Y", model: "RM-Y95 REMOTE COMMANDER" },
    { id: "woodgrain", bezel: "woodgrain_70s", label: "70s Woodgrain", wordmark: "Z E R O T H", model: "SPACE COMMAND 74" },
    { id: "silver", bezel: "silver_2000s", label: "2000s Silver", wordmark: "Panic", model: "TAU-02 INFRARED" },
    { id: "pvm", bezel: "studio_pvm", label: "Studio PVM", wordmark: "ViCTR", model: "BKM-90 CONTROLLER" },
    { id: "atomic", bezel: "atomic_98", label: "Atomic '98", wordmark: "R U OK", model: "ATOMIC '98 EDITION" },
    { id: "basic", bezel: "woodgrain_70s", label: "Basic", wordmark: "ViCTR", model: "" },
  ];
  const REMOTE_THEME_KEY = "victr_web_remote_theme_v1";
  const BEZEL_THEME_KEY = "victr_web_bezel_theme_v1";
  let remoteThemeIdx = 0;
  try {
    const saved = localStorage.getItem(REMOTE_THEME_KEY);
    const found = REMOTE_THEMES.findIndex((t) => t.id === saved);
    if (found >= 0) remoteThemeIdx = found;
  } catch {}

  const selBezelTheme = $("sel-bezel-theme");
  let bezelThemeMode = "match";
  try {
    const savedBezel = localStorage.getItem(BEZEL_THEME_KEY);
    if (savedBezel && selBezelTheme && Array.from(selBezelTheme.options).some((o) => o.value === savedBezel)) {
      bezelThemeMode = savedBezel;
    }
  } catch {}
  if (selBezelTheme && !new URLSearchParams(window.location.search).has("bezel_theme")) {
    selBezelTheme.value = bezelThemeMode;
  } else if (selBezelTheme) {
    bezelThemeMode = selBezelTheme.value || "match";
  }

  function syncBezelThemeToEngine() {
    if (!victr) return;
    const t = REMOTE_THEMES[remoteThemeIdx] || REMOTE_THEMES[0];
    const resolved = bezelThemeMode === "match" ? t.bezel : bezelThemeMode;
    victr.apply_settings_patch(JSON.stringify({ bezel_theme: resolved }));
  }

  if (selBezelTheme) {
    selBezelTheme.addEventListener("change", () => {
      bezelThemeMode = selBezelTheme.value || "match";
      try { localStorage.setItem(BEZEL_THEME_KEY, bezelThemeMode); } catch {}
      syncBezelThemeToEngine();
    });
  }

  const remoteThemeBtn = $("btn-remote-theme");
  const remoteIrLed = $("remote-ir-led");
  const remoteWordmark = $("remote-wordmark");
  const remoteModel = $("remote-model");
  let irLedTimer = 0;

  function applyRemoteTheme(idx) {
    remoteThemeIdx = ((idx % REMOTE_THEMES.length) + REMOTE_THEMES.length) % REMOTE_THEMES.length;
    const t = REMOTE_THEMES[remoteThemeIdx];
    remoteEl.dataset.theme = t.id;
    if (remoteThemeBtn) remoteThemeBtn.textContent = `${t.label} ▾`;
    if (remoteWordmark) remoteWordmark.textContent = t.wordmark;
    if (remoteModel) remoteModel.textContent = t.model;
    try { localStorage.setItem(REMOTE_THEME_KEY, t.id); } catch {}
    syncBezelThemeToEngine();
  }

  function flashRemoteIr() {
    if (!remoteIrLed) return;
    remoteIrLed.classList.remove("flash");
    void remoteIrLed.offsetWidth;
    remoteIrLed.classList.add("flash");
    clearTimeout(irLedTimer);
    irLedTimer = setTimeout(() => remoteIrLed.classList.remove("flash"), 160);
  }

  applyRemoteTheme(remoteThemeIdx);

  if (remoteThemeBtn) {
    remoteThemeBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      applyRemoteTheme(remoteThemeIdx + 1);
    });
    remoteThemeBtn.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation();
      applyRemoteTheme(remoteThemeIdx - 1);
    });
  }

  // Drag-to-move floating web remote via its header bar
  const remoteDragHdr = $("remote-drag-hdr");
  if (remoteDragHdr) {
    let remDragging = false;
    let remStartX = 0;
    let remStartY = 0;
    let remOrigLeft = 22;
    let remOrigTop = 64;
    remoteDragHdr.addEventListener("pointerdown", (e) => {
      if (e.target.closest("button")) return;
      remDragging = true;
      const rect = remoteEl.getBoundingClientRect();
      remStartX = e.clientX;
      remStartY = e.clientY;
      remOrigLeft = rect.left;
      remOrigTop = rect.top;
      remoteDragHdr.setPointerCapture(e.pointerId);
    });
    remoteDragHdr.addEventListener("pointermove", (e) => {
      if (!remDragging) return;
      const maxX = Math.max(8, window.innerWidth - remoteEl.offsetWidth - 8);
      const maxY = Math.max(8, window.innerHeight - remoteEl.offsetHeight - 8);
      const nx = Math.min(maxX, Math.max(8, remOrigLeft + (e.clientX - remStartX)));
      const ny = Math.min(maxY, Math.max(8, remOrigTop + (e.clientY - remStartY)));
      remoteEl.style.left = `${Math.round(nx)}px`;
      remoteEl.style.top = `${Math.round(ny)}px`;
    });
    const endRemDrag = () => { remDragging = false; };
    remoteDragHdr.addEventListener("pointerup", endRemDrag);
    remoteDragHdr.addEventListener("pointercancel", endRemDrag);
  }

  const hapticLbl = $("haptic-lbl");
  const hasVibrate = typeof navigator.vibrate === "function";
  function remoteHapticDown(act) {
    if (!hasVibrate) return;
    const pat = (act === "power" || act === "degauss") ? [18, 24, 12]
      : (act === "vol-up" || act === "vol-down" || act === "ch-next" || act === "ch-prev") ? 10 : 13;
    try { navigator.vibrate(pat); } catch {}
  }
  function remoteHapticClick() {
    if (!hasVibrate && hapticLbl) {
      try { hapticLbl.click(); } catch {}
    }
  }

  remoteEl.querySelectorAll("[data-act]").forEach((btn) => {
    btn.addEventListener("pointerdown", () => remoteHapticDown(btn.dataset.act), { passive: true });
    btn.addEventListener("click", () => {
      remoteHapticClick();
      ensureAudioGraph();
      flashRemoteIr();
      switch (btn.dataset.act) {
        case "power": victr.toggle_power(); syncUiFromEngine(); break;
        case "mute": victr.toggle_mute(); syncUiFromEngine(); break;
        case "info": victr.show_osd_channel(currentSource.ch, currentSource.callsign, currentSource.title); break;
        case "guide": victr.toggle_guide(); syncUiFromEngine(); break;
        case "list": victr.guide_open_picker(); syncUiFromEngine(); break;
        case "watched":
          if (victr.is_guide_active()) {
            victr.guide_toggle_selected_watched();
          } else if (currentSource.itemId) {
            currentSource.itemPlayed = victr.toggle_item_watched(currentSource.itemId);
          }
          persistWatchState();
          syncUiFromEngine();
          break;
        case "ch-prev": surfChannel(-1); break;
        case "ch-next": surfChannel(1); break;
        case "vol-down": victr.adjust_volume(-0.05); syncUiFromEngine(); break;
        case "vol-up": victr.adjust_volume(0.05); syncUiFromEngine(); break;
        case "play":
          togglePlayPause();
          break;
        case "rw":
          cycleShuttle(-1);
          break;
        case "seek-back":
          seekRelative(-10);
          break;
        case "seek-fwd":
          seekRelative(10);
          break;
        case "ff":
          cycleShuttle(1);
          break;
        case "retry":
          if (currentSource.type === "url") tuneUrl(currentSource.url, currentSource);
          break;
        case "crop": victr.toggle_crop_43(); syncUiFromEngine(); break;
        case "pp": victr.snap_pixel_perfect(); syncUiFromEngine(); break;
        case "degauss": victr.degauss(); break;
        case "fs":
          toggleFullscreen();
          break;
        case "share": copyShare(); break;
      }
    });
  });

  // Canvas zoom / pan / click-to-tune inside 90s Prevue Cable Guide
  let dragging = false;
  let moved = false;
  let lastX = 0;
  let lastY = 0;
  canvas.addEventListener("wheel", (e) => {
    e.preventDefault();
    if (victr.is_guide_active()) {
      victr.guide_move(e.deltaY > 0 ? 1 : -1);
      return;
    }
    const factor = e.deltaY < 0 ? 1.12 : 1 / 1.12;
    victr.zoom_by(factor);
  }, { passive: false });
  canvas.addEventListener("pointerdown", (e) => {
    dragging = true;
    moved = false;
    lastX = e.clientX;
    lastY = e.clientY;
    canvas.setPointerCapture(e.pointerId);
  });
  canvas.addEventListener("pointermove", (e) => {
    if (!dragging) return;
    if (Math.hypot(e.clientX - lastX, e.clientY - lastY) > 4) moved = true;
    if (victr.is_guide_active()) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    victr.pan_by((e.clientX - lastX) * dpr, (e.clientY - lastY) * dpr);
    lastX = e.clientX;
    lastY = e.clientY;
  });
  canvas.addEventListener("pointerup", (e) => {
    if (!moved && document.body.classList.contains("drawer-open")) {
      document.body.classList.remove("drawer-open");
      dragging = false;
      return;
    }
    if (!moved && victr.is_splash_active()) {
      victr.skip_splash();
      victr.toggle_guide();
      syncUiFromEngine();
      dragging = false;
      return;
    }
    if (!moved && victr.is_guide_active()) {
      const rect = canvas.getBoundingClientRect();
      const nx = (e.clientX - rect.left) / Math.max(1, rect.width);
      const ny = (e.clientY - rect.top) / Math.max(1, rect.height);
      handleGuideActionJson(victr.guide_click_json(nx, ny));
    } else if (!moved && chaosEnabled) {
      ensureAudioGraph();
      victr.whack();
      navigator.vibrate?.(35);
    }
    dragging = false;
  });
  canvas.addEventListener("dblclick", () => {
    if (!victr.is_guide_active()) victr.reset_view();
  });

  // Drag & drop files anywhere on window
  const dropEl = $("drop-overlay");
  let dragDepth = 0;
  window.addEventListener("dragenter", (e) => { e.preventDefault(); dragDepth++; dropEl.classList.remove("hidden"); });
  window.addEventListener("dragover", (e) => e.preventDefault());
  window.addEventListener("dragleave", () => { dragDepth = Math.max(0, dragDepth - 1); if (dragDepth === 0) dropEl.classList.add("hidden"); });
  window.addEventListener("drop", (e) => {
    e.preventDefault();
    dragDepth = 0;
    dropEl.classList.add("hidden");
    const file = e.dataTransfer?.files?.[0];
    if (file) { ensureAudioGraph(); loadLocalFile(file); }
  });

  // Keyboard TV remote + Guide controls
  window.addEventListener("keydown", (e) => {
    const tag = document.activeElement?.tagName;
    if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;

    if (victr.is_splash_active() && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      victr.skip_splash();
      victr.toggle_guide();
      syncUiFromEngine();
      return;
    }

    // Live `/` search typing inside Guide
    if (victr.is_guide_searching()) {
      if (e.key === "Escape") { victr.guide_close_or_back(); return; }
      if (e.key === "Backspace") { e.preventDefault(); victr.guide_search_pop(); return; }
      if (e.key === "Enter") { e.preventDefault(); handleGuideActionJson(victr.guide_confirm_json()); return; }
      if (e.key === "ArrowUp") { e.preventDefault(); victr.guide_move(-1); return; }
      if (e.key === "ArrowDown") { e.preventDefault(); victr.guide_move(1); return; }
      if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
        e.preventDefault();
        victr.guide_search_push(e.key);
        return;
      }
      return;
    }

    if (e.key === "Escape") {
      if (!legalModal.classList.contains("hidden")) { legalModal.classList.add("hidden"); return; }
      if (!remoteEl.classList.contains("hidden")) { remoteEl.classList.add("hidden"); return; }
      if (victr.guide_close_or_back()) { syncUiFromEngine(); return; }
      document.body.classList.remove("drawer-open");
      return;
    }
    if (e.key === "?") { e.preventDefault(); remoteEl.classList.toggle("hidden"); return; }
    if ((e.ctrlKey || e.metaKey) && e.key === "1") { e.preventDefault(); victr.snap_pixel_perfect(); syncUiFromEngine(); return; }
    if (e.shiftKey && (e.key === "Z" || e.key === "z")) { e.preventDefault(); victr.toggle_crop_43(); syncUiFromEngine(); return; }
    if (e.ctrlKey || e.metaKey || e.altKey) return;

    if (e.key === "/" && victr.is_guide_active()) { e.preventDefault(); victr.guide_search_start(); return; }
    if (e.key === "*") {
      e.preventDefault();
      if (victr.is_guide_active()) {
        victr.guide_toggle_selected_favorite();
      } else if (currentSource.itemId) {
        currentSource.itemFavorite = victr.toggle_item_favorite(currentSource.itemId, currentSource.title);
      }
      persistWatchState();
      syncUiFromEngine();
      return;
    }
    if (/^[0-9]$/.test(e.key)) {
      const ch = victr.push_digit(e.key);
      if (ch > 0) tuneChannelNumber(ch);
      return;
    }

    if (victr.is_guide_active()) {
      if (e.key === "ArrowUp") { e.preventDefault(); victr.guide_move(-1); return; }
      if (e.key === "ArrowDown") { e.preventDefault(); victr.guide_move(1); return; }
      if (e.key === "ArrowLeft") { e.preventDefault(); victr.guide_shift_h(-1); return; }
      if (e.key === "ArrowRight") { e.preventDefault(); victr.guide_shift_h(1); return; }
      if (e.key === "Backspace") { e.preventDefault(); victr.guide_close_or_back(); return; }
      if (e.key === "Enter") {
        e.preventDefault();
        const dialed = victr.commit_digits();
        if (dialed > 0) tuneChannelNumber(dialed);
        else handleGuideActionJson(victr.guide_confirm_json());
        return;
      }
    } else if (e.key === "Enter") {
      const dialed = victr.commit_digits();
      if (dialed > 0) { tuneChannelNumber(dialed); return; }
    }

    switch (e.key) {
      case "g": case "G": victr.toggle_guide(); syncUiFromEngine(); break;
      case "e": case "E": victr.guide_open_picker(); syncUiFromEngine(); break;
      case "w": case "W":
        if (victr.is_guide_active()) {
          victr.guide_toggle_selected_watched();
        } else if (currentSource.itemId) {
          currentSource.itemPlayed = victr.toggle_item_watched(currentSource.itemId);
        }
        persistWatchState();
        syncUiFromEngine();
        break;
      case "n": case "N": stepEpisode(1); break;
      case "p": case "P": stepEpisode(-1); break;
      case "m": case "M": victr.toggle_mute(); syncUiFromEngine(); break;
      case "-": victr.adjust_volume(-0.05); syncUiFromEngine(); break;
      case "=": case "+": victr.adjust_volume(0.05); syncUiFromEngine(); break;
      case "[": case "PageDown": surfChannel(-1); break;
      case "]": case "PageUp": surfChannel(1); break;
      case "d": case "D": victr.degauss(); break;
      case "k": case "K": victr.whack(); break;
      case "i": case "I": victr.show_osd_channel(currentSource.ch, currentSource.callsign, currentSource.title); break;
      case "r": case "R":
        if (currentSource.type === "url") tuneUrl(currentSource.url, currentSource);
        break;
      case "f": case "F":
        toggleFullscreen();
        break;
      case "ArrowLeft":
        if (isVideoSeekable()) { e.preventDefault(); seekRelative(e.shiftKey ? -30 : -10); }
        break;
      case "ArrowRight":
        if (isVideoSeekable()) { e.preventDefault(); seekRelative(e.shiftKey ? 30 : 10); }
        break;
      case "j": case "J":
        if (isVideoSeekable()) { e.preventDefault(); seekRelative(-10); }
        break;
      case "l": case "L":
        if (isVideoSeekable()) { e.preventDefault(); seekRelative(10); }
        break;
      case ",": case "<":
        if (isVideoSeekable()) { e.preventDefault(); cycleShuttle(-1); }
        break;
      case ".": case ">":
        if (isVideoSeekable()) { e.preventDefault(); cycleShuttle(1); }
        break;
      case " ":
        e.preventDefault();
        togglePlayPause();
        break;
    }
  });
}

// ---- OS-aware Desktop Download CTA (resolves exact latest GitHub Release asset URI)
async function detectDesktopTarget() {
  const ua = navigator.userAgent || "";
  const plat = (navigator.userAgentData?.platform || navigator.platform || "").toLowerCase();
  const isMobile = /iphone|ipad|ipod|android|mobile/i.test(ua);
  if (isMobile) {
    return { suffix: null, label: "Get ViCTR Desktop", ext: "" };
  }
  if (plat.includes("win") || /windows/i.test(ua)) {
    return { suffix: "windows-x86_64", label: "Download for Windows", ext: ".zip" };
  }
  if (plat.includes("mac") || /mac os x|macintosh/i.test(ua)) {
    let isArm = true;
    try {
      if (navigator.userAgentData?.getHighEntropyValues) {
        const hi = await navigator.userAgentData.getHighEntropyValues(["architecture"]);
        if (hi.architecture === "x86") isArm = false;
      } else {
        // Probe WebGL renderer string on Safari/Firefox macOS for Apple Silicon vs Intel
        const c = document.createElement("canvas");
        const gl = c.getContext("webgl2") || c.getContext("webgl");
        const dbg = gl?.getExtension("WEBGL_debug_renderer_info");
        const ren = dbg ? String(gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) || "") : "";
        if (/intel/i.test(ren) && !/apple/i.test(ren)) isArm = false;
      }
    } catch {}
    return isArm
      ? { suffix: "macos-arm64", label: "Download for macOS (Apple Silicon)", ext: ".tar.gz" }
      : { suffix: "macos-x86_64", label: "Download for macOS (Intel)", ext: ".tar.gz" };
  }
  if (plat.includes("linux") || /linux/i.test(ua)) {
    return { suffix: "linux-x86_64", label: "Download for Linux", ext: ".tar.gz" };
  }
  return { suffix: null, label: "Download ViCTR Desktop", ext: "" };
}

async function initDesktopCta() {
  const btn = $("cta-download");
  const errBtn = $("err-cta-download");
  const uriEl = $("cta-uri");
  const target = await detectDesktopTarget();
  const apply = (href, label, uriNote) => {
    if (btn) { btn.href = href; btn.textContent = label; }
    if (errBtn) { errBtn.href = href; errBtn.textContent = label; }
    if (uriEl) uriEl.textContent = uriNote || "";
  };
  apply(RELEASES_LATEST_URL, target.label, RELEASES_LATEST_URL);
  if (!target.suffix) return;
  try {
    const resp = await fetch(`https://api.github.com/repos/${GITHUB_REPO}/releases/latest`, {
      headers: { Accept: "application/vnd.github+json" },
    });
    if (!resp.ok) return;
    const rel = await resp.json();
    const tag = rel.tag_name || "";
    const assets = Array.isArray(rel.assets) ? rel.assets : [];
    const match = assets.find((a) => {
      if (typeof a.name !== "string") return false;
      const low = a.name.toLowerCase();
      return !low.startsWith("victr-libmpv-") && low.includes(target.suffix) && (!target.ext || low.endsWith(target.ext));
    });
    if (match?.browser_download_url) {
      const ver = tag ? ` (${tag})` : "";
      apply(match.browser_download_url, `${target.label}${ver}`, match.browser_download_url);
    } else if (rel.html_url) {
      const ver = tag ? ` (${tag})` : "";
      apply(rel.html_url, `${target.label}${ver}`, rel.html_url);
    }
  } catch {
    // Keep releases/latest fallback on network/rate-limit error
  }
}

function buildBookmarkletHref() {
  const base = window.location.protocol === "https:" ? window.location.origin : "https://onvic.tr";
  const body = `(async()=>{const B=${JSON.stringify(base)};const r=/\\.(?:m3u8|mp4|webm|ogv|mov|m4v)(?:[?#]|$)/i;const ok=u=>u&&/^https?:\\/\\//i.test(u);let s="",t=document.title.slice(0,80);try{const jf=JSON.parse(localStorage.getItem("jellyfin_credentials")||"{}");const srv=jf?.Servers?.[0];const tok=window.ApiClient?.accessToken?.()||srv?.AccessToken,uid=window.ApiClient?.getCurrentUserId?.()||srv?.UserId,did=window.ApiClient?.deviceId?.()||"victr-web-crt";const hm=(location.hash+location.search).match(/[?&]id=([0-9a-f]{32})/i);if(tok&&hm){const id=hm[1];t=(document.querySelector(".itemName")?.textContent||t).trim().slice(0,80);const q=uid?"?UserId="+encodeURIComponent(uid):"";const auth='MediaBrowser Client="ViCTR", Device="ViCTR Web", DeviceId="'+did+'", Version="0.5.0", Token="'+tok+'"';const resp=await fetch(location.origin+"/Items/"+id+"/PlaybackInfo"+q,{method:"POST",headers:{"Content-Type":"application/json","X-Emby-Token":tok,Authorization:auth},body:JSON.stringify({UserId:uid||undefined,DeviceProfile:{MaxStreamingBitrate:3000000,DirectPlayProfiles:[{Container:"mp4,m4v,webm",Type:"Video",VideoCodec:"h264,vp8,vp9",AudioCodec:"aac,mp3,opus"}],TranscodingProfiles:[{Container:"ts",Type:"Video",VideoCodec:"h264",AudioCodec:"aac",Protocol:"hls",MaxAudioChannels:"2",CopyTimestamps:true,BreakOnNonKeyFrames:true,Context:"Streaming"}]}})});if(resp.ok){const d=await resp.json();const ms=d?.MediaSources?.[0];if(ms?.TranscodingUrl){s=location.origin+ms.TranscodingUrl+(/[?&]api_?key=/i.test(ms.TranscodingUrl)?"":"&api_key="+encodeURIComponent(tok))}else if(ms?.Id){s=location.origin+"/Videos/"+id+"/stream?Static=true&MediaSourceId="+encodeURIComponent(ms.Id)+"&api_key="+encodeURIComponent(tok)}}}}catch{}if(!s){for(const v of document.querySelectorAll("video")){const c=v.currentSrc||v.src||v.querySelector("source[src]")?.src;if(ok(c)){s=c;break}}}if(!s){const m=document.querySelector('meta[property="og:video:secure_url"],meta[property="og:video:url"],meta[property="og:video"]');if(m&&ok(m.content)&&r.test(m.content))s=m.content}if(!s)s=location.href;window.open(B+"/?src="+encodeURIComponent(s)+"&title="+encodeURIComponent(t),"_blank","noopener")})();`;
  return `javascript:${body}`;
}

function initBookmarklet() {
  const link = $("bookmarklet-link");
  const copyBtn = $("btn-copy-bookmarklet");
  const href = buildBookmarkletHref();
  if (link) {
    link.href = href;
    link.addEventListener("click", (e) => {
      e.preventDefault();
      showToast("Drag 'Watch on ViCTR' onto your bookmarks bar (or click Copy Code)!");
    });
  }
  if (copyBtn) {
    copyBtn.addEventListener("click", () => {
      navigator.clipboard?.writeText(href).then(
        () => showToast("Bookmarklet copied! Create a new bookmark and paste it as the URL."),
        () => showToast("Right-click 'Watch on ViCTR' and choose Copy Link Address.")
      );
    });
  }
}

async function boot() {
  initDesktopCta();
  initBookmarklet();
  try {
    await init();
    resizeCanvas();
    victr = await VictrWeb.create(canvas);
  } catch (err) {
    showWebGpuError(String(err));
    return;
  }

  window.addEventListener("resize", resizeCanvas);
  window.visualViewport?.addEventListener("resize", resizeCanvas);
  window.addEventListener("orientationchange", () => {
    resizeCanvas();
    setTimeout(resizeCanvas, 120);
    setTimeout(resizeCanvas, 350);
  });
  if (typeof ResizeObserver !== "undefined") {
    new ResizeObserver(() => resizeCanvas()).observe(canvas);
  }
  document.addEventListener("fullscreenchange", () => {
    $("btn-fs")?.classList.toggle("active", Boolean(document.fullscreenElement));
    resizeCanvas();
  });
  wireControls();
  await applyUrlParamsOnBoot();

  let lastTs = performance.now();
  let lastResumeSave = performance.now();

  // Standard Gamepad API polling for couch-TV Guide/Picker navigation
  let gpPrev = 0;
  let gpRepeatDir = 0;
  let gpRepeatNext = 0;
  let gpChordFired = false;
  function pollBrowserGamepad(now) {
    if (!navigator.getGamepads) return;
    const pads = navigator.getGamepads();
    let mask = 0;
    for (const p of pads) {
      if (!p || !p.connected) continue;
      const b = p.buttons || [];
      const down = (i) => Boolean(b[i] && (b[i].pressed || b[i].value > 0.5));
      if (down(0)) mask |= 1 << 0;  // A / Cross (Confirm)
      if (down(1)) mask |= 1 << 1;  // B / Circle (Back)
      if (down(2)) mask |= 1 << 2;  // X / Square (List / Watched)
      if (down(3)) mask |= 1 << 3;  // Y / Triangle (Favorite)
      if (down(4)) mask |= 1 << 4;  // LB
      if (down(5)) mask |= 1 << 5;  // RB
      if (down(8)) mask |= 1 << 6;  // Select / Back
      if (down(9)) mask |= 1 << 7;  // Start
      if (down(12) || (p.axes?.[1] ?? 0) < -0.5) mask |= 1 << 8;  // Up
      if (down(13) || (p.axes?.[1] ?? 0) > 0.5)  mask |= 1 << 9;  // Down
      if (down(14) || (p.axes?.[0] ?? 0) < -0.5) mask |= 1 << 10; // Left
      if (down(15) || (p.axes?.[0] ?? 0) > 0.5)  mask |= 1 << 11; // Right
      if (down(16)) mask |= 1 << 12; // Home / Guide
    }
    const pressed = mask & ~gpPrev;
    gpPrev = mask;
    const DIR_MASK = (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11);
    const dirBits = mask & DIR_MASK;
    let dirFire = pressed & DIR_MASK;
    if (dirBits === 0) {
      gpRepeatDir = 0;
    } else if (dirFire !== 0) {
      gpRepeatDir = dirBits;
      gpRepeatNext = now + 300;
    } else if (dirBits === gpRepeatDir && now >= gpRepeatNext) {
      dirFire = dirBits;
      gpRepeatNext = now + 85;
    }

    const chord = (mask & ((1 << 6) | (1 << 7))) === ((1 << 6) | (1 << 7));
    if (!chord) gpChordFired = false;
    const chordFire = chord && !gpChordFired;
    if (chordFire) gpChordFired = true;

    if ((pressed & (1 << 12)) || chordFire) {
      ensureAudioGraph();
      victr.toggle_guide();
      syncUiFromEngine();
      return;
    }

    if (victr.is_guide_active()) {
      if (pressed & (1 << 1)) { victr.guide_close_or_back(); syncUiFromEngine(); return; }
      if (dirFire & (1 << 8)) victr.guide_move(-1);
      else if (dirFire & (1 << 9)) victr.guide_move(1);
      else if (pressed & (1 << 4)) victr.guide_move(-6);
      else if (pressed & (1 << 5)) victr.guide_move(6);
      if (dirFire & (1 << 10)) victr.guide_shift_h(-1);
      else if (dirFire & (1 << 11)) victr.guide_shift_h(1);
      if (pressed & (1 << 3)) { victr.guide_toggle_selected_favorite(); persistWatchState(); }
      if (pressed & (1 << 2)) {
        if (!victr.guide_toggle_selected_watched()) victr.guide_open_picker();
        persistWatchState();
      }
      if (pressed & ((1 << 0) | (1 << 7))) {
        handleGuideActionJson(victr.guide_confirm_json());
      }
    } else {
      if (pressed & ((1 << 6) | (1 << 7))) { ensureAudioGraph(); victr.toggle_guide(); syncUiFromEngine(); return; }
      if (pressed & (1 << 4)) surfChannel(-1);
      if (pressed & (1 << 5)) surfChannel(1);
      if (pressed & (1 << 3)) { victr.guide_open_picker(); syncUiFromEngine(); }
      if (pressed & (1 << 2)) victr.show_osd_channel(currentSource.ch, currentSource.callsign, currentSource.title);
      if (pressed & (1 << 1)) { victr.toggle_mute(); syncUiFromEngine(); }
      if (pressed & (1 << 0)) {
        if (video.src || video.srcObject) {
          if (video.paused) { video.play().catch(() => {}); victr.show_osd_action("PLAY >"); }
          else { video.pause(); victr.show_osd_action("PAUSE ||"); }
        }
      }
      if (dirFire & (1 << 8)) { victr.adjust_volume(0.05); syncUiFromEngine(); }
      else if (dirFire & (1 << 9)) { victr.adjust_volume(-0.05); syncUiFromEngine(); }
    }
  }

  let lastTransportSync = 0;
  function frame(now) {
    const dt = (now - lastTs) / 1000;
    lastTs = now;
    resizeCanvas();
    pollBrowserGamepad(now);
    const dialed = victr.poll_digit_commit();
    if (dialed > 0) tuneChannelNumber(dialed);

    if (!victr.is_guide_active() && video.readyState >= 2 && video.videoWidth > 0 && video.videoHeight > 0 && !video.ended) {
      victr.upload_video_frame(video);
    }
    if (now - lastTransportSync > 250) {
      lastTransportSync = now;
      syncTransportUi();
    }
    if (currentSource.hasItems && currentSource.itemId && !video.paused && Number.isFinite(video.duration) && now - lastResumeSave > 15000) {
      lastResumeSave = now;
      victr.save_item_resume(currentSource.itemId, video.currentTime, video.duration);
      persistWatchState();
    }
    try {
      victr.tick_and_render(dt);
    } catch (err) {
      console.error("ViCTR frame error:", err);
    }
    if (victr.take_splash_finished()) {
      if (!victr.is_guide_active()) victr.toggle_guide();
      syncUiFromEngine();
    }
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
}

boot();
