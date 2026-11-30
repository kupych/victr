# Watch on ViCTR (`onvic.tr`) Browser Extension

Click the toolbar icon on any page (or right-click any link, video, or image → **Watch on ViCTR (onvic.tr)**) to open it straight inside `https://onvic.tr`'s physics-based CRT simulator.

- Detects direct `<video>` / `<source>` / `og:video` `.m3u8`/`.mp4`/`.webm` streams automatically.
- Passes PeerTube, Owncast, and Wikimedia Commons pages through to `onvic.tr`'s auto-resolvers.
- Works 100% locally with zero tracking and zero host permissions (`activeTab` only).

## Install in Chrome, Brave, Edge, Arc, or Vivaldi
1. Unzip `onvictr-extension.zip` (or use `app/web/extension/` from the repo).
2. Open `chrome://extensions` (or `brave://extensions`, `edge://extensions`).
3. Enable **Developer mode** (top right) → click **Load unpacked** → select the extension folder.

## Install in Firefox
1. Open `about:debugging#/runtime/this-firefox`.
2. Click **Load Temporary Add-on…** and choose `manifest.json` inside the extension folder.
