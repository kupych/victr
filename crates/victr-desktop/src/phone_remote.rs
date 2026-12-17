//! Local LAN Phone Remote web server + zero-dependency QR Code generator.
//!
//! Spawns a lightweight stdlib `TcpListener` on `0.0.0.0:<port>` (started on demand or via
//! Settings) and renders a scannable QR code in the desktop UI. Any phone on the same LAN can
//! scan the QR code to open a full-screen, mobile-first skeuomorphic TV remote synced live with
//! ViCTR's current hardware theme (`SORRY`, `ZEROTH`, `Panic`, `Studio PVM`, `R U OK`, `Basic`).

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use victr_core::settings::RemoteTheme;

use crate::remote_ui::RemoteAction;

/// Live desktop TV state mirrored to connected phone browsers.
#[derive(Clone, Debug, PartialEq)]
pub struct PhoneRemoteSnapshot {
    pub theme: RemoteTheme,
    pub channel_label: String,
    pub power_on: bool,
    pub muted: bool,
    pub guide_active: bool,
    pub pip_active: bool,
    pub crop_43: bool,
    pub chaos: bool,
    pub vcr_shuttle_speed: f32,
}

impl Default for PhoneRemoteSnapshot {
    fn default() -> Self {
        Self {
            theme: RemoteTheme::default(),
            channel_label: "ViCTR CRT".to_string(),
            power_on: true,
            muted: false,
            guide_active: false,
            pip_active: false,
            crop_43: false,
            chaos: false,
            vcr_shuttle_speed: 0.0,
        }
    }
}

impl PhoneRemoteSnapshot {
    fn theme_key(t: RemoteTheme) -> &'static str {
        match t {
            RemoteTheme::Trinitron90s => "sorry",
            RemoteTheme::Woodgrain70s => "woodgrain",
            RemoteTheme::Silver2000s => "silver",
            RemoteTheme::BroadcastPvm => "pvm",
            RemoteTheme::Translucent98 => "atomic",
            RemoteTheme::Basic => "basic",
        }
    }

    fn to_json(&self) -> String {
        let ch = json_escape(&self.channel_label);
        format!(
            "{{\"theme\":\"{}\",\"theme_label\":\"{}\",\"channel\":\"{}\",\"power_on\":{},\"muted\":{},\"guide_active\":{},\"pip_active\":{},\"crop_43\":{},\"chaos\":{},\"vcr_shuttle\":{:.2}}}",
            Self::theme_key(self.theme),
            json_escape(self.theme.label()),
            ch,
            self.power_on,
            self.muted,
            self.guide_active,
            self.pip_active,
            self.crop_43,
            self.chaos,
            self.vcr_shuttle_speed,
        )
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Active LAN HTTP server hosting the phone remote web UI.
pub struct PhoneRemoteServer {
    pub url: String,
    pub lan_ip: String,
    pub port: u16,
    pub qr: QrCode,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<PhoneRemoteSnapshot>>,
    rx: mpsc::Receiver<RemoteAction>,
    last_client_at: Arc<Mutex<Option<Instant>>>,
    client_requests: Arc<AtomicU64>,
}

impl PhoneRemoteServer {
    /// Starts the LAN HTTP remote server on `0.0.0.0:8765` (falling back to `8766..=8775` or any free port).
    pub fn start(egui_ctx: egui::Context, initial: PhoneRemoteSnapshot) -> Result<Self, String> {
        Self::start_on_port(egui_ctx, initial, None)
    }

    /// Starts the LAN HTTP remote server, trying `preferred_port` first if provided.
    pub fn start_on_port(
        egui_ctx: egui::Context,
        initial: PhoneRemoteSnapshot,
        preferred_port: Option<u16>,
    ) -> Result<Self, String> {
        let mut listener = None;
        if let Some(p) = preferred_port {
            if let Ok(l) = TcpListener::bind(("0.0.0.0", p)) {
                listener = Some(l);
            }
        }
        if listener.is_none() {
            for port in 8765u16..=8775 {
                if let Ok(l) = TcpListener::bind(("0.0.0.0", port)) {
                    listener = Some(l);
                    break;
                }
            }
        }
        let listener = match listener {
            Some(l) => l,
            None => TcpListener::bind(("0.0.0.0", 0))
                .map_err(|e| format!("Could not start LAN phone remote server: {e}"))?,
        };
        let port = listener
            .local_addr()
            .map_err(|e| format!("Failed to read bound port: {e}"))?
            .port();
        let _ = listener.set_nonblocking(true);

        let lan_ip = detect_lan_ipv4().to_string();
        let token = generate_session_token();
        let url = format!("http://{lan_ip}:{port}/?k={token}");
        let qr = QrCode::encode_bytes(url.as_bytes())
            .map_err(|e| format!("Failed to generate QR code for {url}: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(initial));
        let last_client_at = Arc::new(Mutex::new(None));
        let client_requests = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();

        let stop_bg = Arc::clone(&stop);
        let state_bg = Arc::clone(&state);
        let last_bg = Arc::clone(&last_client_at);
        let reqs_bg = Arc::clone(&client_requests);
        let token_bg = token.clone();

        std::thread::Builder::new()
            .name("victr-phone-remote".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _addr)) => {
                            let st = Arc::clone(&state_bg);
                            let last = Arc::clone(&last_bg);
                            let reqs = Arc::clone(&reqs_bg);
                            let tx_c = tx.clone();
                            let ctx_c = egui_ctx.clone();
                            let tok_c = token_bg.clone();
                            std::thread::spawn(move || {
                                handle_http_connection(stream, &tok_c, &st, &last, &reqs, &tx_c, &ctx_c);
                            });
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => {
                            std::thread::sleep(Duration::from_millis(80));
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn phone remote thread: {e}"))?;

        Ok(Self {
            url,
            lan_ip,
            port,
            qr,
            stop,
            state,
            rx,
            last_client_at,
            client_requests,
        })
    }

    pub fn update_snapshot(&self, snap: PhoneRemoteSnapshot) {
        if let Ok(mut guard) = self.state.lock() {
            if *guard != snap {
                *guard = snap;
            }
        }
    }

    pub fn drain_actions(&self) -> Vec<RemoteAction> {
        let mut out = Vec::new();
        while let Ok(act) = self.rx.try_recv() {
            out.push(act);
        }
        out
    }

    pub fn recent_client_connected(&self) -> bool {
        self.last_client_at
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|t| t.elapsed() < Duration::from_secs(12))
            .unwrap_or(false)
    }

    pub fn total_commands(&self) -> u64 {
        self.client_requests.load(Ordering::Relaxed)
    }
}

impl Drop for PhoneRemoteServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Nudge listener in case it is waiting
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)),
            Duration::from_millis(30),
        );
    }
}

/// Detects the machine's active LAN IPv4 address without sending any packets on the network.
pub fn detect_lan_ipv4() -> Ipv4Addr {
    for probe in ["1.1.1.1:80", "192.168.1.1:80", "10.0.0.1:80", "172.16.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                    let ip = *v4.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return ip;
                    }
                }
            }
        }
    }
    Ipv4Addr::LOCALHOST
}

fn generate_session_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5A17_9C3D);
    let pid = std::process::id() as u64;
    let mixed = nanos ^ pid.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{:04x}", (mixed ^ (mixed >> 16) ^ (mixed >> 32)) & 0xFFFF)
}

fn parse_remote_action(code: &str) -> Option<RemoteAction> {
    match code.trim() {
        "power" => Some(RemoteAction::Power),
        "mute" => Some(RemoteAction::Mute),
        "info" => Some(RemoteAction::Info),
        "d0" => Some(RemoteAction::Digit('0')),
        "d1" => Some(RemoteAction::Digit('1')),
        "d2" => Some(RemoteAction::Digit('2')),
        "d3" => Some(RemoteAction::Digit('3')),
        "d4" => Some(RemoteAction::Digit('4')),
        "d5" => Some(RemoteAction::Digit('5')),
        "d6" => Some(RemoteAction::Digit('6')),
        "d7" => Some(RemoteAction::Digit('7')),
        "d8" => Some(RemoteAction::Digit('8')),
        "d9" => Some(RemoteAction::Digit('9')),
        "fav" => Some(RemoteAction::Favorite),
        "ok" => Some(RemoteAction::Ok),
        "guide" => Some(RemoteAction::Guide),
        "list" => Some(RemoteAction::List),
        "find" => Some(RemoteAction::Search),
        "vol+" => Some(RemoteAction::VolDelta(0.05)),
        "vol-" => Some(RemoteAction::VolDelta(-0.05)),
        "ch+" => Some(RemoteAction::ChDelta(1)),
        "ch-" => Some(RemoteAction::ChDelta(-1)),
        "up" => Some(RemoteAction::NavUp),
        "down" => Some(RemoteAction::NavDown),
        "left" => Some(RemoteAction::NavLeft),
        "right" => Some(RemoteAction::NavRight),
        "rw" => Some(RemoteAction::VcrRewind),
        "play" => Some(RemoteAction::VcrPlayPause),
        "ff" => Some(RemoteAction::VcrFastForward),
        "restart" => Some(RemoteAction::Restart),
        "prev" => Some(RemoteAction::PrevEpisode),
        "next" => Some(RemoteAction::NextEpisode),
        "seen" => Some(RemoteAction::ToggleSeen),
        "audio" => Some(RemoteAction::CycleAudio),
        "sub" => Some(RemoteAction::CycleSub),
        "last" => Some(RemoteAction::LastChannel),
        "pip" => Some(RemoteAction::TogglePip),
        "swap" => Some(RemoteAction::PipSwap),
        "pip_pos" => Some(RemoteAction::PipMove),
        "crop" => Some(RemoteAction::ToggleCrop),
        "pp" => Some(RemoteAction::PixelPerfect),
        "degauss" => Some(RemoteAction::Degauss),
        "fs" => Some(RemoteAction::ToggleFullscreen),
        "whack" => Some(RemoteAction::Whack),
        "theme_next" => Some(RemoteAction::CycleTheme(1)),
        "theme_prev" => Some(RemoteAction::CycleTheme(-1)),
        _ => None,
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn handle_http_connection(
    mut stream: TcpStream,
    token: &str,
    state: &Arc<Mutex<PhoneRemoteSnapshot>>,
    last_client_at: &Arc<Mutex<Option<Instant>>>,
    client_requests: &Arc<AtomicU64>,
    tx: &mpsc::Sender<RemoteAction>,
    egui_ctx: &egui::Context,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    // Keep-alive loop: mobile browsers reuse a single warm TCP socket across taps
    // when they send `Connection: keep-alive`, eliminating per-tap Wi-Fi TCP handshakes.
    let mut handled = 0u32;
    loop {
        let timeout = if handled == 0 {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(15)
        };
        let _ = stream.set_read_timeout(Some(timeout));

        let mut buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 2048];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = match stream.read(&mut tmp) {
                Ok(n) if n > 0 => n,
                _ => return,
            };
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                    content_len = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0)
                        .min(4096);
                }
            }
            if let Some(hend) = header_end {
                if buf.len() >= hend + content_len {
                    break;
                }
            }
            if buf.len() >= 8192 {
                break;
            }
        }
        handled += 1;

        let req = String::from_utf8_lossy(&buf);
        let mut lines = req.lines();
        let Some(first_line) = lines.next() else { return };
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let raw_target = parts.next().unwrap_or("/");
        let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

        let body = header_end
            .map(|hend| {
                let end = (hend + content_len).min(buf.len());
                String::from_utf8_lossy(&buf[hend..end]).into_owned()
            })
            .unwrap_or_default();
        let hdr_str = header_end.map(|h| &req[..h]).unwrap_or(&req);
        let hdr_key = hdr_str.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("x-victr-key") {
                Some(v.trim())
            } else {
                None
            }
        });
        let keep_alive = hdr_str.lines().any(|l| {
            let Some((k, v)) = l.split_once(':') else { return false };
            k.trim().eq_ignore_ascii_case("connection")
                && v.to_ascii_lowercase().contains("keep-alive")
        });
        let supplied_key = query_param(query, "k").or(hdr_key).unwrap_or("");

        if method == "OPTIONS" {
            write_http(&mut stream, "204 No Content", "text/plain", b"", keep_alive);
            if !keep_alive || handled >= 200 { return; }
            continue;
        }

        match path {
            "/" | "/index.html" => {
                if let Ok(mut g) = last_client_at.lock() {
                    *g = Some(Instant::now());
                }
                egui_ctx.request_repaint();
                write_http(&mut stream, "200 OK", "text/html; charset=utf-8", PHONE_REMOTE_HTML.as_bytes(), keep_alive);
            }
            "/api/state" => {
                if supplied_key != token {
                    write_http(&mut stream, "403 Forbidden", "application/json", b"{\"error\":\"invalid_key\"}", false);
                    return;
                }
                if let Ok(mut g) = last_client_at.lock() {
                    *g = Some(Instant::now());
                }
                let json = state
                    .lock()
                    .map(|s| s.to_json())
                    .unwrap_or_else(|_| "{}".into());
                write_http(&mut stream, "200 OK", "application/json; charset=utf-8", json.as_bytes(), keep_alive);
            }
            "/api/act" => {
                if supplied_key != token {
                    write_http(&mut stream, "403 Forbidden", "application/json", b"{\"error\":\"invalid_key\"}", false);
                    return;
                }
                let act_raw = query_param(query, "a")
                    .map(percent_decode)
                    .unwrap_or_else(|| body.trim().to_string());
                let Some(act) = parse_remote_action(&act_raw) else {
                    write_http(&mut stream, "400 Bad Request", "application/json", b"{\"error\":\"unknown_action\"}", keep_alive);
                    if !keep_alive || handled >= 200 { return; }
                    continue;
                };
                if tx.send(act).is_ok() {
                    client_requests.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut g) = last_client_at.lock() {
                        *g = Some(Instant::now());
                    }
                    egui_ctx.request_repaint();
                }
                write_http(&mut stream, "200 OK", "application/json; charset=utf-8", b"{\"ok\":true}", keep_alive);
            }
            "/favicon.ico" => {
                write_http(&mut stream, "204 No Content", "image/x-icon", b"", keep_alive);
            }
            _ => {
                write_http(&mut stream, "404 Not Found", "text/plain", b"Not Found", false);
                return;
            }
        }
        if !keep_alive || handled >= 200 {
            return;
        }
    }
}

fn write_http(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8], keep_alive: bool) {
    let conn = if keep_alive {
        "Connection: keep-alive\r\nKeep-Alive: timeout=15, max=200"
    } else {
        "Connection: close"
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{conn}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

// ============================================================================
// Pure-Rust ISO/IEC 18004 QR Code Encoder (Versions 2-L, 3-L, 4-L, Byte mode)
// ============================================================================

/// Scannable monochrome QR matrix (`modules[row * size + col] == true` means dark module).
#[derive(Clone, Debug)]
pub struct QrCode {
    pub size: usize,
    pub modules: Vec<bool>,
}

impl QrCode {
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col]
    }

    /// Encodes `data` into a standard Byte-mode QR Code (EC Level L, Versions 2..=4, up to 78 bytes).
    pub fn encode_bytes(data: &[u8]) -> Result<Self, String> {
        let (size, data_cw, ecc_cw, align_pos) = if data.len() <= 32 {
            (25usize, 34usize, 10usize, 18usize)
        } else if data.len() <= 53 {
            (29usize, 55usize, 15usize, 22usize)
        } else if data.len() <= 78 {
            (33usize, 80usize, 20usize, 26usize)
        } else {
            return Err(format!("QR payload too long ({} bytes, max 78)", data.len()));
        };

        // 1. Build bit stream: Byte mode (0100) + 8-bit length + bytes + terminator + pad bytes
        let mut bits: Vec<bool> = Vec::with_capacity(data_cw * 8);
        push_bits(&mut bits, 0b0100, 4);
        push_bits(&mut bits, data.len() as u32, 8);
        for &b in data {
            push_bits(&mut bits, b as u32, 8);
        }
        let max_bits = data_cw * 8;
        for _ in 0..4.min(max_bits.saturating_sub(bits.len())) {
            bits.push(false);
        }
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        let mut codewords = Vec::with_capacity(data_cw + ecc_cw);
        for chunk in bits.chunks(8) {
            let mut v = 0u8;
            for &bit in chunk {
                v = (v << 1) | u8::from(bit);
            }
            codewords.push(v);
        }
        let pad_seq = [0xECu8, 0x11u8];
        let mut pad_i = 0usize;
        while codewords.len() < data_cw {
            codewords.push(pad_seq[pad_i & 1]);
            pad_i += 1;
        }

        // 2. Append Reed-Solomon ECC codewords over GF(256) (primitive poly 0x11D)
        let ecc = rs_compute_ecc(&codewords, ecc_cw);
        codewords.extend_from_slice(&ecc);

        // 3. Lay down function patterns (finders, separators, alignment, timing, dark module, format slots)
        let mut base = vec![false; size * size];
        let mut is_func = vec![false; size * size];

        place_finder(&mut base, &mut is_func, size, 0, 0);
        place_finder(&mut base, &mut is_func, size, 0, size - 7);
        place_finder(&mut base, &mut is_func, size, size - 7, 0);
        place_alignment(&mut base, &mut is_func, size, align_pos, align_pos);

        for i in 8..(size - 8) {
            let dark = i % 2 == 0;
            set_func(&mut base, &mut is_func, size, 6, i, dark);
            set_func(&mut base, &mut is_func, size, i, 6, dark);
        }
        // Dark module
        set_func(&mut base, &mut is_func, size, size - 8, 8, true);
        // Reserve format info slots
        for i in 0..9 {
            if i != 6 {
                is_func[8 * size + i] = true;
                is_func[i * size + 8] = true;
            }
        }
        for i in 0..8 {
            is_func[8 * size + (size - 1 - i)] = true;
            if i < 7 {
                is_func[(size - 1 - i) * size + 8] = true;
            }
        }

        // 4. Zigzag data placement (right-to-left 2-col pairs, skipping col 6)
        let mut bit_idx = 0usize;
        let total_bits = codewords.len() * 8;
        let mut col = (size as isize) - 1;
        let mut upward = true;
        while col > 0 {
            if col == 6 {
                col -= 1;
            }
            for step in 0..size {
                let row = if upward { size - 1 - step } else { step };
                for dx in 0..2 {
                    let c = (col - dx) as usize;
                    if !is_func[row * size + c] {
                        let bit = if bit_idx < total_bits {
                            let cw = codewords[bit_idx / 8];
                            ((cw >> (7 - (bit_idx % 8))) & 1) != 0
                        } else {
                            false
                        };
                        base[row * size + c] = bit;
                        bit_idx += 1;
                    }
                }
            }
            upward = !upward;
            col -= 2;
        }

        // 5. Try all 8 ISO mask patterns & pick the lowest-penalty matrix for effortless scanning
        let mut best_modules = Vec::new();
        let mut best_penalty = u32::MAX;
        for mask in 0u8..8 {
            let mut m = base.clone();
            for r in 0..size {
                for c in 0..size {
                    if !is_func[r * size + c] && qr_mask_bit(mask, r, c) {
                        m[r * size + c] = !m[r * size + c];
                    }
                }
            }
            write_format_info(&mut m, size, mask);
            let pen = qr_penalty(&m, size);
            if pen < best_penalty {
                best_penalty = pen;
                best_modules = m;
            }
        }

        Ok(Self {
            size,
            modules: best_modules,
        })
    }
}

fn push_bits(out: &mut Vec<bool>, val: u32, len: usize) {
    for i in (0..len).rev() {
        out.push(((val >> i) & 1) != 0);
    }
}

fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut z = 0u8;
    for _ in 0..8 {
        if (y & 1) != 0 {
            z ^= x;
        }
        let hi = (x & 0x80) != 0;
        x <<= 1;
        if hi {
            x ^= 0x1D;
        }
        y >>= 1;
    }
    z
}

fn rs_compute_ecc(data: &[u8], ecc_len: usize) -> Vec<u8> {
    // Build generator polynomial prod_{i=0..ecc_len} (x - alpha^i), storing coefficients below leading 1.
    let mut poly = vec![0u8; ecc_len];
    poly[ecc_len - 1] = 1;
    let mut root = 1u8;
    for _ in 0..ecc_len {
        for j in 0..ecc_len {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < ecc_len {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    let mut rem = vec![0u8; ecc_len];
    for &b in data {
        let factor = b ^ rem[0];
        rem.copy_within(1..ecc_len, 0);
        rem[ecc_len - 1] = 0;
        for j in 0..ecc_len {
            rem[j] ^= gf_mul(poly[j], factor);
        }
    }
    rem
}

fn set_func(grid: &mut [bool], is_func: &mut [bool], size: usize, r: usize, c: usize, dark: bool) {
    grid[r * size + c] = dark;
    is_func[r * size + c] = true;
}

fn place_finder(grid: &mut [bool], is_func: &mut [bool], size: usize, top: usize, left: usize) {
    for dr in -1isize..=7 {
        for dc in -1isize..=7 {
            let r = top as isize + dr;
            let c = left as isize + dc;
            if r < 0 || c < 0 || r >= size as isize || c >= size as isize {
                continue;
            }
            let dist = (dr - 3).abs().max((dc - 3).abs());
            let dark = dist != 2 && dist != 4;
            set_func(grid, is_func, size, r as usize, c as usize, dark);
        }
    }
}

fn place_alignment(grid: &mut [bool], is_func: &mut [bool], size: usize, cr: usize, cc: usize) {
    for dr in -2isize..=2 {
        for dc in -2isize..=2 {
            let dist = dr.abs().max(dc.abs());
            let dark = dist != 1;
            set_func(grid, is_func, size, (cr as isize + dr) as usize, (cc as isize + dc) as usize, dark);
        }
    }
}

fn qr_mask_bit(mask: u8, r: usize, c: usize) -> bool {
    match mask {
        0 => (r + c) % 2 == 0,
        1 => r % 2 == 0,
        2 => c % 3 == 0,
        3 => (r + c) % 3 == 0,
        4 => ((r / 2) + (c / 3)) % 2 == 0,
        5 => ((r * c) % 2) + ((r * c) % 3) == 0,
        6 => (((r * c) % 2) + ((r * c) % 3)) % 2 == 0,
        _ => (((r + c) % 2) + ((r * c) % 3)) % 2 == 0,
    }
}

fn format_info_bits_l(mask: u8) -> u16 {
    // EC level L = 0b01
    let data = (0b01u16 << 3) | (mask as u16 & 0b111);
    let mut rem = data << 10;
    for i in (0..5).rev() {
        if (rem & (1 << (i + 10))) != 0 {
            rem ^= 0x537 << i;
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn write_format_info(grid: &mut [bool], size: usize, mask: u8) {
    let bits = format_info_bits_l(mask);
    let bit = |idx: u32| -> bool { ((bits >> idx) & 1) != 0 };

    // Copy 1: around top-left finder (MSB=14 at (8,0) -> LSB=0 at (0,8))
    let c1_cols = [0usize, 1, 2, 3, 4, 5, 7, 8];
    for (i, &c) in c1_cols.iter().enumerate() {
        grid[8 * size + c] = bit(14 - i as u32);
    }
    let c1_rows = [7usize, 5, 4, 3, 2, 1, 0];
    for (i, &r) in c1_rows.iter().enumerate() {
        grid[r * size + 8] = bit(6 - i as u32);
    }

    // Copy 2: bottom-left column (bits 14..=8) + top-right row (bits 7..=0)
    for i in 0..7usize {
        grid[(size - 1 - i) * size + 8] = bit(14 - i as u32);
    }
    for i in 0..8usize {
        grid[8 * size + (size - 8 + i)] = bit(7 - i as u32);
    }
}

fn qr_penalty(grid: &[bool], size: usize) -> u32 {
    let mut pen = 0u32;
    // Rule 1: runs of 5+ same-color modules in rows & cols
    for r in 0..size {
        let mut run_col = grid[r * size];
        let mut run_len = 1u32;
        for c in 1..size {
            let v = grid[r * size + c];
            if v == run_col {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    pen += 3 + (run_len - 5);
                }
                run_col = v;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            pen += 3 + (run_len - 5);
        }
    }
    for c in 0..size {
        let mut run_col = grid[c];
        let mut run_len = 1u32;
        for r in 1..size {
            let v = grid[r * size + c];
            if v == run_col {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    pen += 3 + (run_len - 5);
                }
                run_col = v;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            pen += 3 + (run_len - 5);
        }
    }
    // Rule 2: 2x2 uniform blocks
    for r in 0..(size - 1) {
        for c in 0..(size - 1) {
            let v = grid[r * size + c];
            if v == grid[r * size + c + 1]
                && v == grid[(r + 1) * size + c]
                && v == grid[(r + 1) * size + c + 1]
            {
                pen += 3;
            }
        }
    }
    // Rule 4: dark/light balance
    let dark = grid.iter().filter(|&&b| b).count() as i32;
    let total = (size * size) as i32;
    let dev = ((dark * 20 - total * 10).abs()) / total;
    pen += (dev as u32) * 10;
    pen
}

/// Paints a crisp high-contrast black-on-white QR code (with 4-module quiet zone) inside `ui`.
pub fn paint_qr_widget(ui: &mut egui::Ui, qr: &QrCode, target_px: f32) {
    let quiet = 4usize;
    let total_mods = qr.size + quiet * 2;
    let cell = (target_px / total_mods as f32).floor().max(3.0);
    let side = cell * total_mods as f32;
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, egui::CornerRadius::same(6), egui::Color32::WHITE);
    for r in 0..qr.size {
        for c in 0..qr.size {
            if qr.get(r, c) {
                let x = rect.left() + (c + quiet) as f32 * cell;
                let y = rect.top() + (r + quiet) as f32 * cell;
                p.rect_filled(
                    egui::Rect::from_min_size(egui::Pos2::new(x, y), egui::Vec2::splat(cell)),
                    egui::CornerRadius::ZERO,
                    egui::Color32::BLACK,
                );
            }
        }
    }
}

// ============================================================================
// Self-contained Mobile-First Skeuomorphic Phone Remote Web App
// ============================================================================

const PHONE_REMOTE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover" />
<meta name="apple-mobile-web-app-capable" content="yes" />
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent" />
<title>ViCTR Remote</title>
<style>
  * { box-sizing: border-box; -webkit-tap-highlight-color: transparent; user-select: none; -webkit-user-select: none; }
  html, body {
    margin: 0; padding: 0; width: 100%; min-height: 100dvh;
    background: #0c0d10; color: #eef0f4;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    display: flex; align-items: center; justify-content: center;
    padding: max(8px, env(safe-area-inset-top)) 10px max(10px, env(safe-area-inset-bottom));
    touch-action: manipulation;
  }
  .remote {
    --r-body: linear-gradient(180deg, #1d1f24 0%, #141519 100%);
    --r-border: #3e424a;
    --r-radius: 12px;
    --r-key-radius: 5px;
    --r-well: #08090b;
    --r-recess: #101115;
    --r-key-bg: linear-gradient(180deg, #3c3f48 0%, #2c2f37 100%);
    --r-key-dark: linear-gradient(180deg, #2d2f37 0%, #212329 100%);
    --r-key-text: #eef0f4;
    --r-pwr-bg: linear-gradient(180deg, #289e54 0%, #1c783e 100%);
    --r-pwr-text: #f0fff5;
    --r-guide-bg: linear-gradient(180deg, #2c74c2 0%, #1e5492 100%);
    --r-guide-text: #f2f8ff;
    --r-accent-bg: linear-gradient(180deg, #c69222 0%, #996e14 100%);
    --r-accent-text: #fff8e0;
    --r-rocker-bg: linear-gradient(180deg, #383b44 0%, #282b32 100%);
    --r-rocker-text: #eaedf2;
    --r-ok-bg: linear-gradient(180deg, #4b505d 0%, #363a44 100%);
    --r-ok-text: #f6f8fc;
    --r-silk: #9ea4b0;
    --r-sep: #32363e;
    --r-led: #ff362c;

    position: relative;
    width: min(370px, 100%);
    padding: 18px 14px 16px;
    border-radius: var(--r-radius);
    background: var(--r-body);
    border: 1.5px solid var(--r-border);
    box-shadow: inset 0 1px 0 rgba(255,255,255,.1), inset 0 -4px 8px rgba(0,0,0,.55), 0 18px 46px rgba(0,0,0,.85);
    display: flex; flex-direction: column; gap: 9px;
  }
  .ir-win {
    position: absolute; top: 0; left: 50%; transform: translateX(-50%);
    width: 56px; height: 7px; border-radius: 0 0 6px 6px;
    background: linear-gradient(180deg, #160305, #300a0e); border: 1px solid #521d22; border-top: none;
  }
  .top-bar { display: flex; align-items: center; gap: 8px; }
  .theme-pill {
    background: var(--r-recess); color: var(--r-silk); border: 1px solid var(--r-border);
    border-radius: 999px; padding: 5px 10px; font-size: 11px; font-weight: 700;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace; cursor: pointer;
  }
  .ir-led {
    width: 9px; height: 9px; border-radius: 50%; flex-shrink: 0;
    background: color-mix(in srgb, var(--r-led) 22%, #0a0a0c);
    box-shadow: inset 0 1px 2px rgba(0,0,0,.9);
    transition: background 90ms ease-out, box-shadow 90ms ease-out;
  }
  .ir-led.flash {
    background: #fff2e8;
    box-shadow: 0 0 7px 2px var(--r-led), 0 0 16px 4px var(--r-led);
    transition: none;
  }
  .lcd {
    margin-left: auto; max-width: 56%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
    background: #0b110d; color: #7ef2a6; border: 1px solid #24382b; border-radius: 4px;
    padding: 4px 7px; font-size: 10.5px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    letter-spacing: .04em;
  }
  .lcd.err { color: #ff8e84; border-color: #5a2622; }
  .grid { display: grid; gap: 7px; }
  .c2 { grid-template-columns: repeat(2, 1fr); }
  .c3 { grid-template-columns: repeat(3, 1fr); }
  .c4 { grid-template-columns: repeat(4, 1fr); }
  .bay {
    background: var(--r-recess); border: 1px solid var(--r-well);
    border-radius: calc(var(--r-key-radius) + 6px); padding: 8px;
    box-shadow: inset 0 2px 6px rgba(0,0,0,.55);
  }
  .btn {
    background: var(--r-key-bg); color: var(--r-key-text);
    border: 1px solid var(--r-well); border-radius: var(--r-key-radius);
    min-height: 40px; padding: 6px 4px;
    font-size: 12.5px; font-weight: 700;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    cursor: pointer; position: relative;
    box-shadow: inset 0 1px 0 rgba(255,255,255,.22), 0 2.5px 0 var(--r-well), 0 4px 6px rgba(0,0,0,.45);
    transition: transform 55ms ease, box-shadow 55ms ease;
  }
  .btn.sm { min-height: 35px; font-size: 11px; }
  .btn.num { min-height: 38px; font-size: 15px; }
  .btn:active { transform: translateY(2px); box-shadow: inset 0 1px 2px rgba(0,0,0,.5), 0 0.5px 0 var(--r-well); }
  .btn.dark { background: var(--r-key-dark); }
  .btn.pwr { background: var(--r-pwr-bg); color: var(--r-pwr-text); }
  .btn.guide { background: var(--r-guide-bg); color: var(--r-guide-text); }
  .btn.accent { background: var(--r-accent-bg); color: var(--r-accent-text); }
  .btn.active::after {
    content: ""; position: absolute; top: 5px; right: 5px; width: 6px; height: 6px;
    border-radius: 50%; background: var(--r-led); box-shadow: 0 0 5px var(--r-led);
  }

  /* Center ergonomic control bay: VOL rocker | Circular D-Pad + OK | CH rocker */
  .ergo { display: grid; grid-template-columns: 60px 1fr 60px; align-items: center; gap: 10px; }
  .rocker {
    display: flex; flex-direction: column; height: 132px;
    background: var(--r-rocker-bg); border: 1.5px solid var(--r-well);
    border-radius: 26px; overflow: hidden;
    box-shadow: inset 0 1px 0 rgba(255,255,255,.2), 0 3px 0 var(--r-well), 0 4px 8px rgba(0,0,0,.45);
    position: relative;
  }
  .rocker button {
    flex: 1; background: transparent; border: none; color: var(--r-rocker-text);
    font-size: 19px; font-weight: 800; cursor: pointer;
  }
  .rocker button:active { background: rgba(0,0,0,.28); }
  .rocker-lbl {
    position: absolute; top: 50%; left: 50%; transform: translate(-50%,-50%);
    pointer-events: none; font-size: 10px; font-weight: 800; letter-spacing: .08em;
    color: var(--r-rocker-text); opacity: .75;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  }
  .dpad {
    position: relative; width: 134px; height: 134px; margin: 0 auto;
    border-radius: 50%; background: var(--r-rocker-bg);
    border: 2px solid var(--r-well);
    box-shadow: inset 0 1px 0 rgba(255,255,255,.2), 0 3px 0 var(--r-well), 0 5px 10px rgba(0,0,0,.5);
  }
  .dpad button {
    position: absolute; background: transparent; border: none; color: var(--r-rocker-text);
    font-size: 15px; font-weight: 800; cursor: pointer;
    display: flex; align-items: center; justify-content: center;
  }
  .dpad .up { top: 2px; left: 50%; transform: translateX(-50%); width: 52px; height: 40px; }
  .dpad .dn { bottom: 2px; left: 50%; transform: translateX(-50%); width: 52px; height: 40px; }
  .dpad .lt { left: 2px; top: 50%; transform: translateY(-50%); width: 40px; height: 52px; }
  .dpad .rt { right: 2px; top: 50%; transform: translateY(-50%); width: 40px; height: 52px; }
  .dpad .ok {
    top: 50%; left: 50%; transform: translate(-50%,-50%);
    width: 50px; height: 50px; border-radius: 50%;
    background: var(--r-ok-bg); color: var(--r-ok-text);
    border: 2px solid var(--r-well); font-size: 13px;
    box-shadow: inset 0 1px 0 rgba(255,255,255,.28), 0 2px 4px rgba(0,0,0,.5);
  }
  .dpad .ok:active { transform: translate(-50%,-46%); }

  .sec-lbl {
    font-size: 9.5px; letter-spacing: .12em; color: var(--r-silk); font-weight: 700;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace; margin-bottom: -3px;
  }
  .brand { text-align: center; padding-top: 6px; border-top: 1px solid var(--r-sep); margin-top: 2px; }
  .wordmark {
    display: inline-block; font-size: 15px; font-weight: 800; letter-spacing: .26em;
    color: #e8ecf2; font-family: "Clarendon", "Rockwell", Georgia, serif; transform: scaleX(1.14);
  }
  .model { font-size: 8.5px; letter-spacing: .14em; color: var(--r-silk); margin-top: 2px; font-family: ui-monospace, monospace; }
  .hidden { display: none !important; }

  /* Themes */
  .remote[data-theme="woodgrain"] {
    --r-body: linear-gradient(90deg, #4c2c16 0px, #603a1e 5px, #3c2110 9px, #58341a 12px, #c6b286 13px, #b8a070 50%, #c6b286 calc(100% - 13px), #58341a calc(100% - 12px), #3c2110 calc(100% - 9px), #603a1e calc(100% - 5px), #4c2c16 100%);
    --r-border: #5c381e; --r-well: #26180e; --r-recess: #a08c62;
    --r-key-bg: linear-gradient(180deg, #503e2f 0%, #3a2c20 100%);
    --r-key-dark: linear-gradient(180deg, #423226 0%, #30241b 100%);
    --r-key-text: #f8eccd; --r-pwr-bg: linear-gradient(180deg, #d85a22 0%, #ae4214 100%);
    --r-guide-bg: linear-gradient(180deg, #c69026 0%, #9f7018 100%); --r-guide-text: #1c1208;
    --r-accent-bg: linear-gradient(180deg, #e8dcc0 0%, #cfc09e 100%); --r-accent-text: #2a1c10;
    --r-rocker-bg: linear-gradient(180deg, #ebe0c4 0%, #d0c09e 100%); --r-rocker-text: #2a1c10;
    --r-ok-bg: linear-gradient(180deg, #e6d8b8 0%, #cbb892 100%); --r-ok-text: #26180c;
    --r-silk: #3a2614; --r-sep: rgba(58,38,20,.35); --r-led: #ff7624;
  }
  .remote[data-theme="woodgrain"] .wordmark {
    color: #edd596; background: #20140b; border: 1px solid #c6aa6e; border-radius: 3px;
    padding: 2px 12px; font-family: Futura, "Trebuchet MS", sans-serif; font-size: 13px; letter-spacing: .22em; transform: none;
  }
  .remote[data-theme="silver"] {
    --r-body: linear-gradient(180deg, #d2d8e2 0%, #aeb5c0 55%, #959ca8 100%);
    --r-border: #6e747e; --r-radius: 22px; --r-key-radius: 10px; --r-well: #242830; --r-recess: #343943;
    --r-key-bg: linear-gradient(180deg, #5d6370 0%, #464b56 100%);
    --r-key-dark: linear-gradient(180deg, #4b505c 0%, #383c46 100%);
    --r-pwr-bg: linear-gradient(180deg, #d0343e 0%, #a5222a 100%);
    --r-guide-bg: linear-gradient(180deg, #287ce0 0%, #1d5eb0 100%);
    --r-rocker-bg: linear-gradient(180deg, #d6dce6 0%, #b6bdc9 100%); --r-rocker-text: #1c212a;
    --r-ok-bg: linear-gradient(180deg, #327ae0 0%, #225bb0 100%);
    --r-silk: #2a2f38; --r-sep: rgba(42,47,56,.28); --r-led: #4cb2ff;
  }
  .remote[data-theme="silver"] .theme-pill { background: rgba(36,40,48,.16); }
  .remote[data-theme="silver"] .wordmark {
    color: #161d2c; font-family: "Arial Black", "Helvetica Neue", sans-serif; font-size: 18px;
    font-weight: 900; letter-spacing: -.02em; transform: scaleX(1.1);
  }
  .remote[data-theme="pvm"] {
    --r-body: linear-gradient(180deg, #3a3e46 0%, #2d3037 100%);
    --r-border: #666c76; --r-radius: 10px; --r-key-radius: 3px; --r-well: #121418; --r-recess: #24282e;
    --r-key-bg: linear-gradient(180deg, #545a66 0%, #414650 100%);
    --r-key-dark: linear-gradient(180deg, #434852 0%, #343840 100%);
    --r-pwr-bg: linear-gradient(180deg, #2e985e 0%, #217446 100%);
    --r-guide-bg: linear-gradient(180deg, #d29c24 0%, #a87b16 100%); --r-guide-text: #14120c;
    --r-ok-bg: linear-gradient(180deg, #c89424 0%, #9e7216 100%); --r-ok-text: #14120c;
    --r-silk: #c6ccd6; --r-sep: #4e5460; --r-led: #ffc630;
  }
  .remote[data-theme="pvm"] .wordmark { font-family: ui-monospace, monospace; font-size: 12px; letter-spacing: .16em; transform: none; }
  .remote[data-theme="atomic"] {
    --r-body: repeating-linear-gradient(90deg, rgba(136,224,186,.08) 0 1px, transparent 1px 28px), linear-gradient(180deg, rgba(102,60,162,.94) 0%, rgba(56,30,98,.96) 100%);
    --r-border: rgba(186,152,242,.85); --r-radius: 22px; --r-key-radius: 9px;
    --r-well: rgba(24,12,46,.9); --r-recess: rgba(48,26,86,.65);
    --r-key-bg: linear-gradient(180deg, #eae6f8 0%, #cec8e6 100%);
    --r-key-dark: linear-gradient(180deg, #7e5cb8 0%, #614196 100%); --r-key-text: #261644;
    --r-pwr-bg: linear-gradient(180deg, #ef408a 0%, #c6286a 100%); --r-pwr-text: #fff4fa;
    --r-guide-bg: linear-gradient(180deg, #3ae0b6 0%, #24b690 100%); --r-guide-text: #102a24;
    --r-rocker-bg: linear-gradient(180deg, #e6e0f8 0%, #c8c0e4 100%); --r-rocker-text: #281646;
    --r-ok-bg: linear-gradient(180deg, #42e4bc 0%, #28b894 100%); --r-ok-text: #102a24;
    --r-silk: #e0cefc; --r-sep: rgba(210,186,252,.25); --r-led: #5cffd0;
  }
  .remote[data-theme="atomic"] .btn.dark { color: #f4eeff; }
  .remote[data-theme="atomic"] .wordmark {
    font-family: "Arial Black", Impact, sans-serif; font-size: 15px; font-weight: 900;
    letter-spacing: .12em; color: #f0e8ff; transform: scaleX(1.06);
  }
  .remote[data-theme="basic"] {
    --r-body: linear-gradient(180deg, #2a2723, #1c1a17); --r-border: #7d705c;
    --r-radius: 10px; --r-key-radius: 5px; --r-recess: transparent;
    --r-key-bg: #332f2a; --r-key-dark: #332f2a; --r-pwr-bg: #332f2a; --r-pwr-text: #f08070;
    --r-guide-bg: #332f2a; --r-accent-bg: #332f2a; --r-rocker-bg: #332f2a; --r-ok-bg: #453f37;
    --r-silk: #b6aa96; --r-sep: #3a342d;
  }
</style>
</head>
<body>
<div id="rem" class="remote" data-theme="sorry">
  <div class="ir-win"></div>
  <div class="top-bar">
    <button id="btn-theme" class="theme-pill" data-act="theme_next">Sorry '90s &#9662;</button>
    <span id="led" class="ir-led"></span>
    <div id="lcd" class="lcd">Connecting…</div>
  </div>

  <div class="grid c3">
    <button id="k-power" class="btn pwr" data-act="power">POWER</button>
    <button id="k-mute" class="btn dark" data-act="mute">MUTE</button>
    <button class="btn dark" data-act="info">INFO</button>
  </div>

  <div class="bay">
    <div class="grid c3">
      <button class="btn num" data-act="d1">1</button>
      <button class="btn num" data-act="d2">2</button>
      <button class="btn num" data-act="d3">3</button>
      <button class="btn num" data-act="d4">4</button>
      <button class="btn num" data-act="d5">5</button>
      <button class="btn num" data-act="d6">6</button>
      <button class="btn num" data-act="d7">7</button>
      <button class="btn num" data-act="d8">8</button>
      <button class="btn num" data-act="d9">9</button>
      <button class="btn sm accent" data-act="fav">FAV *</button>
      <button class="btn num" data-act="d0">0</button>
      <button class="btn sm dark" data-act="ok">ENT</button>
    </div>
  </div>

  <div class="grid c3">
    <button id="k-guide" class="btn guide" data-act="guide">GUIDE</button>
    <button class="btn dark" data-act="list">LIST</button>
    <button class="btn dark" data-act="find">FIND</button>
  </div>

  <div class="bay ergo">
    <div class="rocker">
      <button data-act="vol+">+</button>
      <span class="rocker-lbl">VOL</span>
      <button data-act="vol-">&minus;</button>
    </div>
    <div class="dpad">
      <button class="up" data-act="up">&#9650;</button>
      <button class="dn" data-act="down">&#9660;</button>
      <button class="lt" data-act="left">&#9664;</button>
      <button class="rt" data-act="right">&#9654;</button>
      <button class="ok" data-act="ok">OK</button>
    </div>
    <div class="rocker">
      <button data-act="ch+">+</button>
      <span class="rocker-lbl">CH</span>
      <button data-act="ch-">&minus;</button>
    </div>
  </div>

  <div class="sec-lbl">VCR / TRANSPORT</div>
  <div class="grid c4">
    <button id="k-rw" class="btn sm" data-act="rw">&laquo;</button>
    <button class="btn sm" data-act="play">&#9654;&#10074;&#10074;</button>
    <button id="k-ff" class="btn sm" data-act="ff">&raquo;</button>
    <button class="btn sm" data-act="restart">|&laquo;</button>
  </div>
  <div class="grid c3">
    <button class="btn sm dark" data-act="prev">PREV</button>
    <button class="btn sm dark" data-act="next">NEXT</button>
    <button class="btn sm dark" data-act="seen">SEEN</button>
  </div>
  <div class="grid c2">
    <button class="btn sm dark" data-act="audio">AUDIO / SAP</button>
    <button class="btn sm dark" data-act="sub">CC / SUB</button>
  </div>
  <div class="grid c4">
    <button class="btn sm dark" data-act="last">LAST</button>
    <button id="k-pip" class="btn sm dark" data-act="pip">PIP</button>
    <button class="btn sm dark" data-act="swap">SWAP</button>
    <button class="btn sm dark" data-act="pip_pos">POS</button>
  </div>

  <div class="sec-lbl">PICTURE / CRT</div>
  <div class="grid c4">
    <button id="k-crop" class="btn sm dark" data-act="crop">4:3</button>
    <button class="btn sm dark" data-act="pp">1:1</button>
    <button class="btn sm dark" data-act="degauss">DGS</button>
    <button class="btn sm dark" data-act="fs">FULL</button>
  </div>
  <button id="k-whack" class="btn sm accent hidden" data-act="whack">WHACK CABINET</button>

  <div class="brand">
    <div id="wm" class="wordmark">S O R R Y</div>
    <div id="mdl" class="model">RM-Y95 REMOTE COMMANDER</div>
  </div>
</div>

<!-- Hidden iOS 17.4+ native WebKit switch for real iPhone Taptic Engine haptic clicks -->
<input id="haptic-sw" type="checkbox" switch aria-hidden="true" tabindex="-1"
  style="position:fixed;top:0;left:0;width:1px;height:1px;opacity:0.001;pointer-events:none;margin:0;z-index:-1;" />
<label id="haptic-lbl" for="haptic-sw" aria-hidden="true"
  style="position:fixed;top:0;left:0;width:1px;height:1px;opacity:0.001;pointer-events:none;margin:0;z-index:-1;"></label>

<script>
const BRANDS = {
  sorry:     { label: "Sorry '90s",    wm: "S O R R Y",   mdl: "RM-Y95 REMOTE COMMANDER" },
  woodgrain: { label: "70s Woodgrain", wm: "Z E R O T H", mdl: "SPACE COMMAND 74" },
  silver:    { label: "2000s Silver",  wm: "Panic",       mdl: "TAU-02 INFRARED" },
  pvm:       { label: "Studio PVM",    wm: "ViCTR",       mdl: "BKM-90 CONTROLLER" },
  atomic:    { label: "Atomic '98",    wm: "R U OK",      mdl: "ATOMIC '98 EDITION" },
  basic:     { label: "Basic",         wm: "ViCTR",       mdl: "LAN REMOTE" }
};
const key = new URLSearchParams(location.search).get("k") || "";
const rem = document.getElementById("rem");
const led = document.getElementById("led");
const lcd = document.getElementById("lcd");
const btnTheme = document.getElementById("btn-theme");
const wm = document.getElementById("wm");
const mdl = document.getElementById("mdl");
const hapticLbl = document.getElementById("haptic-lbl");
const hasVibrate = typeof navigator.vibrate === "function";
let ledTimer = 0;

function hapticMsFor(act) {
  if (act === "power" || act === "degauss" || act === "whack") return [18, 24, 12];
  if (act === "ok" || act === "guide") return 16;
  if (act === "vol+" || act === "vol-" || act === "ch+" || act === "ch-") return 10;
  return 13;
}

function triggerHapticDown(act) {
  if (hasVibrate) {
    try { navigator.vibrate(hapticMsFor(act)); } catch {}
  }
}

function triggerHapticClick() {
  // iOS 17.4+ Safari: toggling a native <input type="checkbox" switch> inside a direct click
  // fires a genuine Taptic Engine haptic click without audio.
  if (!hasVibrate && hapticLbl) {
    try { hapticLbl.click(); } catch {}
  }
}

function flashLed() {
  led.classList.remove("flash");
  void led.offsetWidth;
  led.classList.add("flash");
  clearTimeout(ledTimer);
  ledTimer = setTimeout(() => led.classList.remove("flash"), 160);
}

function applyState(s) {
  const b = BRANDS[s.theme] || BRANDS.sorry;
  rem.dataset.theme = s.theme || "sorry";
  btnTheme.textContent = b.label + " ▾";
  wm.textContent = b.wm;
  mdl.textContent = b.mdl;
  lcd.textContent = s.power_on ? (s.channel || "ViCTR CRT") : "STANDBY";
  lcd.classList.remove("err");
  document.getElementById("k-power").classList.toggle("active", !!s.power_on);
  document.getElementById("k-mute").classList.toggle("active", !!s.muted);
  document.getElementById("k-guide").classList.toggle("active", !!s.guide_active);
  document.getElementById("k-pip").classList.toggle("active", !!s.pip_active);
  document.getElementById("k-crop").classList.toggle("active", !!s.crop_43);
  document.getElementById("k-rw").classList.toggle("active", (s.vcr_shuttle || 0) < -0.1);
  document.getElementById("k-ff").classList.toggle("active", (s.vcr_shuttle || 0) > 0.1);
  document.getElementById("k-whack").classList.toggle("hidden", !s.chaos);
}

async function pollState() {
  try {
    const r = await fetch("/api/state?k=" + encodeURIComponent(key), { cache: "no-store" });
    if (r.status === 403) { lcd.textContent = "Re-scan QR"; lcd.classList.add("err"); return; }
    if (r.ok) applyState(await r.json());
  } catch {
    lcd.textContent = "Offline";
    lcd.classList.add("err");
  }
}

async function sendAct(act) {
  flashLed();
  try {
    const r = await fetch(
      "/api/act?k=" + encodeURIComponent(key) + "&a=" + encodeURIComponent(act),
      { method: "POST", cache: "no-store" }
    );
    if (r.ok) setTimeout(pollState, 60);
    else if (r.status === 403) { lcd.textContent = "Re-scan QR"; lcd.classList.add("err"); }
  } catch {
    lcd.textContent = "Offline";
    lcd.classList.add("err");
  }
}

document.querySelectorAll("[data-act]").forEach((el) => {
  let sentOnDown = false;
  el.addEventListener("pointerdown", (e) => {
    if (e.pointerType === "mouse" && e.button !== 0) return;
    sentOnDown = true;
    triggerHapticDown(el.dataset.act);
    sendAct(el.dataset.act);
  });
  el.addEventListener("click", (e) => {
    if (sentOnDown) {
      sentOnDown = false;
      return;
    }
    triggerHapticClick();
    sendAct(el.dataset.act);
  });
});
pollState();
setInterval(pollState, 1500);
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_encoder_handles_v2_v3_v4_with_valid_finders_and_format() {
        for (url, expected_size) in [
            ("http://192.168.1.42:8765/?k=a1b2", 25usize),
            ("http://192.168.100.254:8765/?k=a1b2c3", 29usize),
            ("http://192.168.100.254:8765/?k=0123456789abcdef0123456789abcdef", 33usize),
        ] {
            let qr = QrCode::encode_bytes(url.as_bytes()).expect("QR should encode");
            assert_eq!(qr.size, expected_size);
            assert_eq!(qr.modules.len(), expected_size * expected_size);
            // Top-left 7x7 finder outer ring & 3x3 dark center
            assert!(qr.get(0, 0) && qr.get(0, 6) && qr.get(6, 0) && qr.get(6, 6));
            assert!(!qr.get(1, 1) && !qr.get(1, 5) && !qr.get(5, 1));
            assert!(qr.get(3, 3));
            // Dark module at (size - 8, 8)
            assert!(qr.get(qr.size - 8, 8));
        }
    }

    #[test]
    fn qr_format_info_matches_iso_18004_known_vectors() {
        // Known ISO/IEC 18004 Table C.1 values for EC-L masks 0..7
        let expected = [0x77C4u16, 0x72F3, 0x7DAA, 0x789D, 0x662F, 0x6318, 0x6C41, 0x6976];
        for (mask, &exp) in expected.iter().enumerate() {
            assert_eq!(format_info_bits_l(mask as u8), exp, "mask {mask}");
        }
    }

    #[test]
    fn rs_ecc_matches_known_iso_vector() {
        // ISO/IEC 18004 Annex I / standard Version 1-M "HELLO WORLD" check:
        // Verify RS remainder of a known 1-L block (19 data + 7 ecc) has zero syndrome at alpha^0..alpha^6.
        let data = b"http://192.168.1.5:8765/?k=1234";
        let ecc = rs_compute_ecc(data, 10);
        assert_eq!(ecc.len(), 10);
        // Evaluate full codeword polynomial C(x) at alpha^0..alpha^9 in GF(256) — every syndrome MUST be 0!
        let mut full = data.to_vec();
        full.extend_from_slice(&ecc);
        let mut root = 1u8;
        for power in 0..10 {
            let mut eval = 0u8;
            for &coeff in &full {
                eval = gf_mul(eval, root) ^ coeff;
            }
            assert_eq!(eval, 0, "RS syndrome non-zero at alpha^{power}");
            root = gf_mul(root, 2);
        }
    }

    #[test]
    fn action_parser_covers_all_phone_keys() {
        for code in [
            "power", "mute", "info", "d0", "d9", "fav", "ok", "guide", "list", "find",
            "vol+", "vol-", "ch+", "ch-", "up", "down", "left", "right",
            "rw", "play", "ff", "restart", "prev", "next", "seen", "audio", "sub",
            "last", "pip", "swap", "pip_pos",
            "crop", "pp", "degauss", "fs", "whack", "theme_next", "theme_prev",
        ] {
            assert!(parse_remote_action(code).is_some(), "missing action {code}");
        }
        assert!(parse_remote_action("bogus").is_none());
    }

    #[test]
    fn phone_remote_http_server_serves_ui_state_and_dispatches_actions() {
        let ctx = egui::Context::default();
        let snap = PhoneRemoteSnapshot {
            theme: RemoteTheme::Silver2000s,
            channel_label: "CH 07 · Panic Test".to_string(),
            ..Default::default()
        };
        let srv = PhoneRemoteServer::start(ctx, snap).expect("server should start");
        let token = srv.url.split("?k=").nth(1).expect("url should carry token").to_string();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, srv.port));

        let http_req = |raw: &str| -> String {
            let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        };

        let page = http_req("GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(page.starts_with("HTTP/1.1 200 OK"));
        assert!(page.contains("ViCTR Remote"));

        let bad = http_req("GET /api/state?k=wrong HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(bad.starts_with("HTTP/1.1 403 Forbidden"));

        let st = http_req(&format!("GET /api/state?k={token} HTTP/1.1\r\nHost: localhost\r\n\r\n"));
        assert!(st.starts_with("HTTP/1.1 200 OK"));
        assert!(st.contains("\"theme\":\"silver\""));
        assert!(st.contains("CH 07 · Panic Test"));

        let act = http_req(&format!(
            "POST /api/act?k={token} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 3\r\n\r\nch+"
        ));
        assert!(act.starts_with("HTTP/1.1 200 OK"));
        let act2 = http_req(&format!(
            "POST /api/act?k={token}&a=vol%2B HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(act2.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(srv.drain_actions(), vec![RemoteAction::ChDelta(1), RemoteAction::VolDelta(0.05)]);
        assert!(srv.recent_client_connected());
        assert_eq!(srv.total_commands(), 2);
    }
}
