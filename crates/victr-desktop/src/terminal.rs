//! Native high-resolution Sitron RI200c / DEC VT-style color PTY terminal for ViCTR.
//!
//! Spawns any interactive CLI/TUI command (e.g. `$SHELL`, `nethack`, `frotz`, `nvim`,
//! `tmux`, `htop`) inside a real POSIX pseudo-terminal (`openpty`/`fork`),
//! parses VT100/xterm-256color/truecolor ANSI sequences into a `92x29` cell grid, and
//! rasterizes it directly into a pixel-perfect `753x480` RGBA framebuffer for ViCTR's CRT physics.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};

pub const TERM_COLS: usize = 92;
pub const TERM_ROWS: usize = 29;
pub const CELL_W: usize = 8;
pub const CELL_H: usize = 16;
pub const PAD_X: usize = 8;
pub const PAD_Y: usize = 8;
pub const FB_W: usize = TERM_COLS * CELL_W + PAD_X * 2 + 1; // 753 (exact 1:1 with CRT ACT1-ACT0)
pub const FB_H: usize = TERM_ROWS * CELL_H + PAD_Y * 2;     // 480 (exact 1:1 with 480 CRT scanlines)

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TerminalPhosphor {
    #[default]
    Color,
    GreenP39,
    AmberP3,
}

impl TerminalPhosphor {
    pub const ALL: [TerminalPhosphor; 3] = [
        TerminalPhosphor::Color,
        TerminalPhosphor::GreenP39,
        TerminalPhosphor::AmberP3,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TerminalPhosphor::Color => "Color RGB (VT100+)",
            TerminalPhosphor::GreenP39 => "P39 Green Phosphor",
            TerminalPhosphor::AmberP3 => "P3 Amber Phosphor",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cell {
    ch: char,
    fg: [u8; 3],
    bg: [u8; 3],
    bold: bool,
    dim: bool,
    underline: bool,
    reverse: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            bold: false,
            dim: false,
            underline: false,
            reverse: false,
        }
    }
}

const DEFAULT_FG: [u8; 3] = [214, 232, 224];
const DEFAULT_BG: [u8; 3] = [10, 14, 18];

const ANSI16: [[u8; 3]; 16] = [
    [18, 22, 28],    // 0 black
    [224, 82, 99],   // 1 red
    [118, 224, 148], // 2 green
    [240, 198, 92],  // 3 yellow
    [102, 178, 248], // 4 blue
    [206, 134, 245], // 5 magenta
    [98, 222, 224],  // 6 cyan
    [214, 224, 230], // 7 white
    [96, 108, 122],  // 8 bright black
    [255, 110, 132], // 9 bright red
    [148, 248, 174], // 10 bright green
    [255, 224, 128], // 11 bright yellow
    [138, 204, 255], // 12 bright blue
    [232, 168, 255], // 13 bright magenta
    [134, 246, 248], // 14 bright cyan
    [244, 250, 255], // 15 bright white
];

fn color_256(idx: u16) -> [u8; 3] {
    if idx < 16 {
        return ANSI16[idx as usize];
    }
    if idx < 232 {
        let n = (idx - 16) as usize;
        let r = n / 36;
        let g = (n / 6) % 6;
        let b = n % 6;
        let lvl = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
        return [lvl(r), lvl(g), lvl(b)];
    }
    let g = (8 + (idx.saturating_sub(232) as u8).saturating_mul(10)).min(248);
    [g, g, g]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseState {
    Ground,
    Esc,
    EscCharset,
    Csi,
    Osc,
    OscEsc,
    Dcs,
    DcsEsc,
}

pub struct VtScreen {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    alt_cells: Vec<Cell>,
    in_alt: bool,
    cx: usize,
    cy: usize,
    saved_cx: usize,
    saved_cy: usize,
    saved_main_cx: usize,
    saved_main_cy: usize,
    scroll_top: usize,
    scroll_bot: usize,
    cur_fg: [u8; 3],
    cur_bg: [u8; 3],
    bold: bool,
    dim: bool,
    underline: bool,
    reverse: bool,
    cursor_visible: bool,
    cursor_bar: bool,
    app_cursor_keys: bool,
    wrap_pending: bool,
    dec_graphics: bool,
    pstate: ParseState,
    csi_buf: Vec<u8>,
    osc_buf: Vec<u8>,
    utf8_buf: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
    pub dirty: bool,
    pub replies: Vec<Vec<u8>>,
}

impl VtScreen {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            cells: vec![Cell::default(); cols * rows],
            alt_cells: vec![Cell::default(); cols * rows],
            in_alt: false,
            cx: 0,
            cy: 0,
            saved_cx: 0,
            saved_cy: 0,
            saved_main_cx: 0,
            saved_main_cy: 0,
            scroll_top: 0,
            scroll_bot: rows.saturating_sub(1),
            cur_fg: DEFAULT_FG,
            cur_bg: DEFAULT_BG,
            bold: false,
            dim: false,
            underline: false,
            reverse: false,
            cursor_visible: true,
            cursor_bar: false,
            app_cursor_keys: false,
            wrap_pending: false,
            dec_graphics: false,
            pstate: ParseState::Ground,
            csi_buf: Vec::with_capacity(64),
            osc_buf: Vec::with_capacity(128),
            utf8_buf: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
            dirty: true,
            replies: Vec::new(),
        }
    }

    fn blank_cell(&self) -> Cell {
        Cell {
            ch: ' ',
            fg: self.cur_fg,
            bg: self.cur_bg,
            bold: false,
            dim: false,
            underline: false,
            reverse: false,
        }
    }

    fn idx(&self, x: usize, y: usize) -> usize {
        y.min(self.rows - 1) * self.cols + x.min(self.cols - 1)
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.feed_byte(b);
        }
        self.dirty = true;
    }

    fn feed_byte(&mut self, b: u8) {
        match self.pstate {
            ParseState::Ground => {
                if self.utf8_need > 0 {
                    if (b & 0xC0) == 0x80 {
                        self.utf8_buf[self.utf8_len] = b;
                        self.utf8_len += 1;
                        if self.utf8_len == self.utf8_need {
                            let s = std::str::from_utf8(&self.utf8_buf[..self.utf8_len])
                                .ok()
                                .and_then(|s| s.chars().next())
                                .unwrap_or('?');
                            self.utf8_len = 0;
                            self.utf8_need = 0;
                            self.put_char(s);
                        }
                        return;
                    } else {
                        self.utf8_len = 0;
                        self.utf8_need = 0;
                    }
                }
                match b {
                    0x1B => self.pstate = ParseState::Esc,
                    b'\r' => {
                        self.cx = 0;
                        self.wrap_pending = false;
                    }
                    b'\n' | 0x0B | 0x0C => self.line_feed(),
                    0x08 => {
                        self.wrap_pending = false;
                        self.cx = self.cx.saturating_sub(1);
                    }
                    b'\t' => {
                        self.wrap_pending = false;
                        let next = ((self.cx / 8) + 1) * 8;
                        self.cx = next.min(self.cols - 1);
                    }
                    0x07 | 0x00 | 0x0E | 0x0F => {}
                    0x20..=0x7E => self.put_char(b as char),
                    0xC2..=0xDF => {
                        self.utf8_buf[0] = b;
                        self.utf8_len = 1;
                        self.utf8_need = 2;
                    }
                    0xE0..=0xEF => {
                        self.utf8_buf[0] = b;
                        self.utf8_len = 1;
                        self.utf8_need = 3;
                    }
                    0xF0..=0xF4 => {
                        self.utf8_buf[0] = b;
                        self.utf8_len = 1;
                        self.utf8_need = 4;
                    }
                    _ => {}
                }
            }
            ParseState::Esc => {
                self.pstate = ParseState::Ground;
                match b {
                    b'[' => {
                        self.csi_buf.clear();
                        self.pstate = ParseState::Csi;
                    }
                    b']' => {
                        self.osc_buf.clear();
                        self.pstate = ParseState::Osc;
                    }
                    b'P' | b'_' | b'^' => self.pstate = ParseState::Dcs,
                    b'(' | b')' | b'*' | b'+' => self.pstate = ParseState::EscCharset,
                    b'7' => {
                        self.saved_cx = self.cx;
                        self.saved_cy = self.cy;
                    }
                    b'8' => {
                        self.cx = self.saved_cx.min(self.cols - 1);
                        self.cy = self.saved_cy.min(self.rows - 1);
                        self.wrap_pending = false;
                    }
                    b'D' => self.line_feed(),
                    b'E' => {
                        self.cx = 0;
                        self.line_feed();
                    }
                    b'M' => self.reverse_index(),
                    b'c' => self.reset(),
                    _ => {}
                }
            }
            ParseState::EscCharset => {
                self.dec_graphics = b == b'0';
                self.pstate = ParseState::Ground;
            }
            ParseState::Csi => {
                if (0x40..=0x7E).contains(&b) {
                    let cmd = b;
                    let buf = std::mem::take(&mut self.csi_buf);
                    self.pstate = ParseState::Ground;
                    self.handle_csi(&buf, cmd);
                } else if self.csi_buf.len() < 96 {
                    self.csi_buf.push(b);
                }
            }
            ParseState::Osc => match b {
                0x07 => {
                    let buf = std::mem::take(&mut self.osc_buf);
                    self.pstate = ParseState::Ground;
                    self.handle_osc(&buf);
                }
                0x1B => self.pstate = ParseState::OscEsc,
                _ => {
                    if self.osc_buf.len() < 256 {
                        self.osc_buf.push(b);
                    }
                }
            },
            ParseState::OscEsc => {
                if b == b'\\' {
                    let buf = std::mem::take(&mut self.osc_buf);
                    self.pstate = ParseState::Ground;
                    self.handle_osc(&buf);
                } else {
                    self.pstate = ParseState::Ground;
                }
            }
            ParseState::Dcs => {
                if b == 0x1B {
                    self.pstate = ParseState::DcsEsc;
                } else if b == 0x07 {
                    self.pstate = ParseState::Ground;
                }
            }
            ParseState::DcsEsc => {
                self.pstate = if b == b'\\' {
                    ParseState::Ground
                } else {
                    ParseState::Dcs
                };
            }
        }
    }

    fn reset(&mut self) {
        self.cells.fill(Cell::default());
        self.cx = 0;
        self.cy = 0;
        self.scroll_top = 0;
        self.scroll_bot = self.rows - 1;
        self.cur_fg = DEFAULT_FG;
        self.cur_bg = DEFAULT_BG;
        self.bold = false;
        self.dim = false;
        self.underline = false;
        self.reverse = false;
        self.cursor_visible = true;
        self.cursor_bar = false;
        self.wrap_pending = false;
    }

    fn put_char(&mut self, mut ch: char) {
        if self.dec_graphics {
            ch = match ch {
                'j' => '┘',
                'k' => '┐',
                'l' => '┌',
                'm' => '└',
                'n' => '┼',
                'q' => '─',
                't' => '├',
                'u' => '┤',
                'v' => '┴',
                'w' => '┬',
                'x' => '│',
                'a' => '▒',
                _ => ch,
            };
        }
        // Ignore zero-width variation selectors / combining marks cleanly
        if matches!(ch as u32, 0xFE00..=0xFE0F | 0x200B..=0x200D) {
            return;
        }
        if self.wrap_pending {
            self.wrap_pending = false;
            self.cx = 0;
            self.line_feed();
        }
        let i = self.idx(self.cx, self.cy);
        self.cells[i] = Cell {
            ch,
            fg: self.cur_fg,
            bg: self.cur_bg,
            bold: self.bold,
            dim: self.dim,
            underline: self.underline,
            reverse: self.reverse,
        };
        if self.cx + 1 >= self.cols {
            self.wrap_pending = true;
        } else {
            self.cx += 1;
        }
    }

    fn line_feed(&mut self) {
        self.wrap_pending = false;
        if self.cy == self.scroll_bot {
            self.scroll_up(1);
        } else if self.cy + 1 < self.rows {
            self.cy += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.wrap_pending = false;
        if self.cy == self.scroll_top {
            self.scroll_down(1);
        } else if self.cy > 0 {
            self.cy -= 1;
        }
    }

    fn scroll_up(&mut self, n: usize) {
        let top = self.scroll_top.min(self.rows - 1);
        let bot = self.scroll_bot.min(self.rows - 1);
        if top > bot || n == 0 {
            return;
        }
        let region_h = bot - top + 1;
        let shift = n.min(region_h);
        let blank = self.blank_cell();
        for r in top..=(bot - shift) {
            let dst = r * self.cols;
            let src = (r + shift) * self.cols;
            self.cells.copy_within(src..src + self.cols, dst);
        }
        for r in (bot + 1 - shift)..=bot {
            let start = r * self.cols;
            self.cells[start..start + self.cols].fill(blank);
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let top = self.scroll_top.min(self.rows - 1);
        let bot = self.scroll_bot.min(self.rows - 1);
        if top > bot || n == 0 {
            return;
        }
        let region_h = bot - top + 1;
        let shift = n.min(region_h);
        let blank = self.blank_cell();
        for r in ((top + shift)..=bot).rev() {
            let dst = r * self.cols;
            let src = (r - shift) * self.cols;
            self.cells.copy_within(src..src + self.cols, dst);
        }
        for r in top..(top + shift) {
            let start = r * self.cols;
            self.cells[start..start + self.cols].fill(blank);
        }
    }

    fn handle_osc(&mut self, raw: &[u8]) {
        let s = String::from_utf8_lossy(raw);
        if s == "11;?" {
            // Answer Neovim's background color probe so it detects dark mode immediately
            self.replies.push(b"\x1b]11;rgb:0a0a/0e0e/1212\x1b\\".to_vec());
        } else if s == "10;?" {
            self.replies.push(b"\x1b]10;rgb:d6d6/e8e8/e0e0\x1b\\".to_vec());
        }
    }

    fn handle_csi(&mut self, raw: &[u8], cmd: u8) {
        let s = String::from_utf8_lossy(raw);
        let (private, body) = if let Some(rest) = s.strip_prefix('?') {
            (Some('?'), rest)
        } else if let Some(rest) = s.strip_prefix('>') {
            (Some('>'), rest)
        } else if let Some(rest) = s.strip_prefix('<') {
            (Some('<'), rest)
        } else {
            (None, s.as_ref())
        };

        // Strip trailing intermediate space (e.g. DECSCUSR `CSI 6 SP q`)
        let (body_clean, has_sp) = match body.strip_suffix(' ') {
            Some(b) => (b, true),
            None => (body, false),
        };

        let params: Vec<u16> = if body_clean.is_empty() {
            Vec::new()
        } else {
            body_clean
                .split(';')
                .map(|p| p.split(':').next().unwrap_or("").parse::<u16>().unwrap_or(0))
                .collect()
        };
        let p0 = |def: u16| -> usize {
            let v = params.first().copied().unwrap_or(0);
            (if v == 0 { def } else { v }) as usize
        };
        let p_at = |i: usize, def: u16| -> usize {
            let v = params.get(i).copied().unwrap_or(0);
            (if v == 0 { def } else { v }) as usize
        };

        if private == Some('?') {
            let enable = cmd == b'h';
            if cmd == b'h' || cmd == b'l' {
                for &p in &params {
                    match p {
                        1 => self.app_cursor_keys = enable,
                        25 => self.cursor_visible = enable,
                        47 | 1047 | 1049 => {
                            if enable && !self.in_alt {
                                self.saved_main_cx = self.cx;
                                self.saved_main_cy = self.cy;
                                std::mem::swap(&mut self.cells, &mut self.alt_cells);
                                self.cells.fill(Cell::default());
                                self.in_alt = true;
                                self.cx = 0;
                                self.cy = 0;
                                self.scroll_top = 0;
                                self.scroll_bot = self.rows - 1;
                                self.wrap_pending = false;
                            } else if !enable && self.in_alt {
                                std::mem::swap(&mut self.cells, &mut self.alt_cells);
                                self.in_alt = false;
                                self.cx = self.saved_main_cx.min(self.cols - 1);
                                self.cy = self.saved_main_cy.min(self.rows - 1);
                                self.scroll_top = 0;
                                self.scroll_bot = self.rows - 1;
                                self.wrap_pending = false;
                            }
                        }
                        _ => {}
                    }
                }
            }
            return;
        }

        if has_sp && cmd == b'q' {
            let shape = params.first().copied().unwrap_or(0);
            self.cursor_bar = matches!(shape, 3 | 4 | 5 | 6);
            return;
        }

        if private == Some('>') && cmd == b'c' {
            self.replies.push(b"\x1b[>0;10;1c".to_vec());
            return;
        }

        match cmd {
            b'A' => {
                self.wrap_pending = false;
                self.cy = self.cy.saturating_sub(p0(1));
            }
            b'B' | b'e' => {
                self.wrap_pending = false;
                self.cy = (self.cy + p0(1)).min(self.rows - 1);
            }
            b'C' | b'a' => {
                self.wrap_pending = false;
                self.cx = (self.cx + p0(1)).min(self.cols - 1);
            }
            b'D' => {
                self.wrap_pending = false;
                self.cx = self.cx.saturating_sub(p0(1));
            }
            b'E' => {
                self.wrap_pending = false;
                self.cx = 0;
                self.cy = (self.cy + p0(1)).min(self.rows - 1);
            }
            b'F' => {
                self.wrap_pending = false;
                self.cx = 0;
                self.cy = self.cy.saturating_sub(p0(1));
            }
            b'G' | b'`' => {
                self.wrap_pending = false;
                self.cx = p0(1).saturating_sub(1).min(self.cols - 1);
            }
            b'd' => {
                self.wrap_pending = false;
                self.cy = p0(1).saturating_sub(1).min(self.rows - 1);
            }
            b'H' | b'f' => {
                self.wrap_pending = false;
                self.cy = p_at(0, 1).saturating_sub(1).min(self.rows - 1);
                self.cx = p_at(1, 1).saturating_sub(1).min(self.cols - 1);
            }
            b'J' => {
                let mode = params.first().copied().unwrap_or(0);
                let blank = self.blank_cell();
                let cur = self.idx(self.cx, self.cy);
                match mode {
                    0 => self.cells[cur..].fill(blank),
                    1 => self.cells[..=cur].fill(blank),
                    2 | 3 => self.cells.fill(blank),
                    _ => {}
                }
            }
            b'K' => {
                let mode = params.first().copied().unwrap_or(0);
                let blank = self.blank_cell();
                let row_start = self.cy * self.cols;
                let row_end = row_start + self.cols;
                let cur = row_start + self.cx.min(self.cols - 1);
                match mode {
                    0 => self.cells[cur..row_end].fill(blank),
                    1 => self.cells[row_start..=cur].fill(blank),
                    2 => self.cells[row_start..row_end].fill(blank),
                    _ => {}
                }
            }
            b'X' => {
                let n = p0(1);
                let blank = self.blank_cell();
                let start = self.idx(self.cx, self.cy);
                let end = (start + n).min((self.cy + 1) * self.cols);
                self.cells[start..end].fill(blank);
            }
            b'L' => {
                let n = p0(1);
                if self.cy >= self.scroll_top && self.cy <= self.scroll_bot {
                    let prev_top = self.scroll_top;
                    self.scroll_top = self.cy;
                    self.scroll_down(n);
                    self.scroll_top = prev_top;
                }
            }
            b'M' => {
                let n = p0(1);
                if self.cy >= self.scroll_top && self.cy <= self.scroll_bot {
                    let prev_top = self.scroll_top;
                    self.scroll_top = self.cy;
                    self.scroll_up(n);
                    self.scroll_top = prev_top;
                }
            }
            b'@' => {
                let n = p0(1).min(self.cols - self.cx);
                let blank = self.blank_cell();
                let row_start = self.cy * self.cols;
                let row_end = row_start + self.cols;
                if self.cx + n < self.cols {
                    self.cells
                        .copy_within(row_start + self.cx..row_end - n, row_start + self.cx + n);
                }
                self.cells[row_start + self.cx..row_start + self.cx + n].fill(blank);
            }
            b'P' => {
                let n = p0(1).min(self.cols - self.cx);
                let blank = self.blank_cell();
                let row_start = self.cy * self.cols;
                let row_end = row_start + self.cols;
                if self.cx + n < self.cols {
                    self.cells
                        .copy_within(row_start + self.cx + n..row_end, row_start + self.cx);
                }
                self.cells[row_end - n..row_end].fill(blank);
            }
            b'S' => self.scroll_up(p0(1)),
            b'T' => self.scroll_down(p0(1)),
            b'r' => {
                let top = p_at(0, 1).saturating_sub(1).min(self.rows - 1);
                let bot = p_at(1, self.rows as u16).saturating_sub(1).min(self.rows - 1);
                if top < bot {
                    self.scroll_top = top;
                    self.scroll_bot = bot;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bot = self.rows - 1;
                }
                self.cx = 0;
                self.cy = 0;
                self.wrap_pending = false;
            }
            b's' => {
                self.saved_cx = self.cx;
                self.saved_cy = self.cy;
            }
            b'u' => {
                self.cx = self.saved_cx.min(self.cols - 1);
                self.cy = self.saved_cy.min(self.rows - 1);
                self.wrap_pending = false;
            }
            b'n' => {
                if params.first().copied() == Some(6) {
                    let resp = format!("\x1b[{};{}R", self.cy + 1, self.cx + 1);
                    self.replies.push(resp.into_bytes());
                } else if params.first().copied() == Some(5) {
                    self.replies.push(b"\x1b[0n".to_vec());
                }
            }
            b'c' => {
                self.replies.push(b"\x1b[?62;c".to_vec());
            }
            b'm' => self.apply_sgr(&params),
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &[u16]) {
        if params.is_empty() {
            self.reset_sgr();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => self.reset_sgr(),
                1 => self.bold = true,
                2 => self.dim = true,
                4 => self.underline = true,
                7 => self.reverse = true,
                22 => {
                    self.bold = false;
                    self.dim = false;
                }
                24 => self.underline = false,
                27 => self.reverse = false,
                30..=37 => self.cur_fg = ANSI16[(params[i] - 30) as usize],
                39 => self.cur_fg = DEFAULT_FG,
                40..=47 => self.cur_bg = ANSI16[(params[i] - 40) as usize],
                49 => self.cur_bg = DEFAULT_BG,
                90..=97 => self.cur_fg = ANSI16[(params[i] - 90 + 8) as usize],
                100..=107 => self.cur_bg = ANSI16[(params[i] - 100 + 8) as usize],
                38 | 48 => {
                    let is_fg = params[i] == 38;
                    if i + 2 < params.len() && params[i + 1] == 5 {
                        let c = color_256(params[i + 2]);
                        if is_fg { self.cur_fg = c; } else { self.cur_bg = c; }
                        i += 2;
                    } else if i + 4 < params.len() && params[i + 1] == 2 {
                        let c = [
                            params[i + 2].min(255) as u8,
                            params[i + 3].min(255) as u8,
                            params[i + 4].min(255) as u8,
                        ];
                        if is_fg { self.cur_fg = c; } else { self.cur_bg = c; }
                        i += 4;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn reset_sgr(&mut self) {
        self.cur_fg = DEFAULT_FG;
        self.cur_bg = DEFAULT_BG;
        self.bold = false;
        self.dim = false;
        self.underline = false;
        self.reverse = false;
    }
}

// ------------------------------------------------------------------ Font & Framebuffer Rasterizer

struct GlyphRasterizer {
    font: Option<FontVec>,
    fallback: Option<FontVec>,
    cache: HashMap<char, Vec<u8>>, // CELL_W * CELL_H alpha mask
}

impl GlyphRasterizer {
    fn load() -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        let primary_candidates = [
            format!("{home}/.local/share/fonts/nostromo-trial/IBMPlexMono-SemiBold.ttf"),
            format!("{home}/.local/share/fonts/IBMPlexMono-SemiBold.ttf"),
            format!("{home}/.local/share/fonts/Berkeley Mono Variable.otf"),
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf".to_string(),
            "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf".to_string(),
            "/usr/share/fonts/liberation/LiberationMono-Regular.ttf".to_string(),
            "/usr/share/fonts/liberation/LiberationMono-Bold.ttf".to_string(),
            "/usr/share/fonts/Adwaita/AdwaitaMono-Regular.ttf".to_string(),
            "/usr/share/fonts/ubuntu/UbuntuMono-R.ttf".to_string(),
        ];
        let fallback_candidates = [
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
        ];

        let mut font = None;
        for p in &primary_candidates {
            if let Ok(bytes) = std::fs::read(p) {
                if let Ok(fv) = FontVec::try_from_vec(bytes) {
                    font = Some(fv);
                    break;
                }
            }
        }
        let mut fallback = None;
        for p in &fallback_candidates {
            if let Ok(bytes) = std::fs::read(p) {
                if let Ok(fv) = FontVec::try_from_vec(bytes) {
                    fallback = Some(fv);
                    break;
                }
            }
        }
        Self {
            font,
            fallback,
            cache: HashMap::with_capacity(256),
        }
    }

    fn glyph_mask(&mut self, ch: char) -> &[u8] {
        if !self.cache.contains_key(&ch) {
            let mask = self.rasterize_char(ch);
            self.cache.insert(ch, mask);
        }
        self.cache.get(&ch).unwrap()
    }

    fn rasterize_char(&self, ch: char) -> Vec<u8> {
        let mut mask = vec![0u8; CELL_W * CELL_H];
        if ch == ' ' {
            return mask;
        }
        // Pixel-perfect 8x16 hardware character-ROM bitmap for all printable ASCII (0x20..=0x7E)
        if let Some(rows) = crate::terminal_font::lookup_ascii_8x16(ch) {
            for (y, &bits) in rows.iter().enumerate() {
                let roff = y * CELL_W;
                for x in 0..8 {
                    if ((bits >> (7 - x)) & 1) != 0 {
                        mask[roff + x] = 255;
                    }
                }
            }
            return mask;
        }
        // Pixel-exact geometric glyphs for box drawing, shades, blocks, and GiL UI arrows
        if draw_geometric_glyph(ch, &mut mask) {
            return mask;
        }
        // Rasterize via TrueType monospace font (`ab_glyph`)
        let font_opt = self
            .font
            .as_ref()
            .filter(|f| f.glyph_id(ch).0 != 0)
            .or_else(|| self.fallback.as_ref().filter(|f| f.glyph_id(ch).0 != 0))
            .or(self.font.as_ref());

        let Some(font) = font_opt else {
            return mask;
        };
        let scale = PxScale { x: 13.5, y: 14.5 };
        let scaled = font.as_scaled(scale);
        let gid = font.glyph_id(ch);
        let h_adv = scaled.h_advance(gid);
        let x_off = ((CELL_W as f32 - h_adv) * 0.5).max(0.0);
        let baseline = (CELL_H as f32 - 3.5).min(scaled.ascent().max(11.0));
        let glyph = gid.with_scale_and_position(scale, ab_glyph::point(x_off, baseline));
        if let Some(outline) = font.outline_glyph(glyph) {
            let bb = outline.px_bounds();
            outline.draw(|gx, gy, cov| {
                let px = bb.min.x as i32 + gx as i32;
                let py = bb.min.y as i32 + gy as i32;
                if px >= 0 && px < CELL_W as i32 && py >= 0 && py < CELL_H as i32 {
                    // Crisp VT character-ROM contrast curve: trims soft AA fringe haze while keeping strokes solid
                    let c = ((cov - 0.14) / 0.72).clamp(0.0, 1.0);
                    let a = (c * c * (3.0 - 2.0 * c) * 255.0).round() as u8;
                    let idx = py as usize * CELL_W + px as usize;
                    mask[idx] = mask[idx].max(a);
                }
            });
        }
        mask
    }
}

fn fill_rect(mask: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, val: u8) {
    for y in y0..y1.min(CELL_H) {
        for x in x0..x1.min(CELL_W) {
            mask[y * CELL_W + x] = val;
        }
    }
}

fn draw_geometric_glyph(ch: char, mask: &mut [u8]) -> bool {
    let mid_x = CELL_W / 2;
    let mid_y = CELL_H / 2;
    match ch {
        '█' => {
            mask.fill(255);
            true
        }
        '▓' => {
            for y in 0..CELL_H {
                for x in 0..CELL_W {
                    mask[y * CELL_W + x] = if (x + y) % 2 == 0 || (x % 2 == 0) { 210 } else { 80 };
                }
            }
            true
        }
        '▒' => {
            for y in 0..CELL_H {
                for x in 0..CELL_W {
                    mask[y * CELL_W + x] = if (x + y) % 2 == 0 { 165 } else { 28 };
                }
            }
            true
        }
        '░' => {
            for y in 0..CELL_H {
                for x in 0..CELL_W {
                    mask[y * CELL_W + x] = if (x % 2 == 0) && (y % 2 == 0) { 125 } else { 0 };
                }
            }
            true
        }
        '▀' => {
            fill_rect(mask, 0, 0, CELL_W, mid_y, 255);
            true
        }
        '▄' => {
            fill_rect(mask, 0, mid_y, CELL_W, CELL_H, 255);
            true
        }
        '▌' => {
            fill_rect(mask, 0, 0, mid_x, CELL_H, 255);
            true
        }
        '▐' => {
            fill_rect(mask, mid_x, 0, CELL_W, CELL_H, 255);
            true
        }
        '─' | '━' => {
            fill_rect(mask, 0, mid_y - 1, CELL_W, mid_y + 1, 255);
            true
        }
        '│' | '┃' => {
            fill_rect(mask, mid_x - 1, 0, mid_x + 1, CELL_H, 255);
            true
        }
        '┌' | '┏' => {
            fill_rect(mask, mid_x - 1, mid_y - 1, CELL_W, mid_y + 1, 255);
            fill_rect(mask, mid_x - 1, mid_y - 1, mid_x + 1, CELL_H, 255);
            true
        }
        '┐' | '┓' => {
            fill_rect(mask, 0, mid_y - 1, mid_x + 1, mid_y + 1, 255);
            fill_rect(mask, mid_x - 1, mid_y - 1, mid_x + 1, CELL_H, 255);
            true
        }
        '└' | '┗' => {
            fill_rect(mask, mid_x - 1, mid_y - 1, CELL_W, mid_y + 1, 255);
            fill_rect(mask, mid_x - 1, 0, mid_x + 1, mid_y + 1, 255);
            true
        }
        '┘' | '┛' => {
            fill_rect(mask, 0, mid_y - 1, mid_x + 1, mid_y + 1, 255);
            fill_rect(mask, mid_x - 1, 0, mid_x + 1, mid_y + 1, 255);
            true
        }
        '├' | '┣' => {
            fill_rect(mask, mid_x - 1, 0, mid_x + 1, CELL_H, 255);
            fill_rect(mask, mid_x - 1, mid_y - 1, CELL_W, mid_y + 1, 255);
            true
        }
        '┤' | '┫' => {
            fill_rect(mask, mid_x - 1, 0, mid_x + 1, CELL_H, 255);
            fill_rect(mask, 0, mid_y - 1, mid_x + 1, mid_y + 1, 255);
            true
        }
        '┬' | '┳' => {
            fill_rect(mask, 0, mid_y - 1, CELL_W, mid_y + 1, 255);
            fill_rect(mask, mid_x - 1, mid_y - 1, mid_x + 1, CELL_H, 255);
            true
        }
        '┴' | '┻' => {
            fill_rect(mask, 0, mid_y - 1, CELL_W, mid_y + 1, 255);
            fill_rect(mask, mid_x - 1, 0, mid_x + 1, mid_y + 1, 255);
            true
        }
        '┼' | '╋' => {
            fill_rect(mask, 0, mid_y - 1, CELL_W, mid_y + 1, 255);
            fill_rect(mask, mid_x - 1, 0, mid_x + 1, CELL_H, 255);
            true
        }
        '▸' | '►' => {
            for row in 0..7usize {
                let half = if row <= 3 { row } else { 6 - row };
                fill_rect(mask, 2, 4 + row, 3 + half * 2, 5 + row, 255);
            }
            true
        }
        '◄' => {
            for row in 0..7usize {
                let half = if row <= 3 { row } else { 6 - row };
                fill_rect(mask, 6usize.saturating_sub(half * 2), 4 + row, 7, 5 + row, 255);
            }
            true
        }
        '●' | '🔴' => {
            for y in 4..12usize {
                for x in 1..7usize {
                    let dx = x as f32 - 3.5;
                    let dy = y as f32 - 7.5;
                    if dx * dx + dy * dy <= 9.0 {
                        mask[y * CELL_W + x] = 255;
                    }
                }
            }
            true
        }
        _ => false,
    }
}

fn is_anomaly_red_or_magenta(rgb: [u8; 3]) -> (bool, bool) {
    let (r, g, b) = (rgb[0] as i32, rgb[1] as i32, rgb[2] as i32);
    // Hot magenta anomaly (e.g. #ff1ee0, #d414a8, #48083c): both R and B strongly dominate G
    let is_magenta = (r - g) >= 38 && (b - g) >= 34 && (g as f32) <= (r.min(b) as f32) * 0.55;
    // Crimson/scarlet red anomaly (e.g. #ff4d6d, #ff8fa3, #d90429, #3b0a14): R strongly dominates G,
    // while keeping warm UI gold/amber (#ffb703, #ffd166, #5a1a00) safely tinted to monochrome!
    let is_red = !is_magenta
        && (r - g) >= 40
        && (g as f32) <= (r as f32) * 0.62
        && (b >= 10 || r >= 150);
    (is_red, is_magenta)
}

fn tint_phosphor(rgb: [u8; 3], mode: TerminalPhosphor) -> [u8; 3] {
    match mode {
        TerminalPhosphor::Color => rgb,
        TerminalPhosphor::GreenP39 => {
            let (is_red, is_magenta) = is_anomaly_red_or_magenta(rgb);
            if is_red || is_magenta {
                return rgb;
            }
            let y = (0.299 * rgb[0] as f32 + 0.587 * rgb[1] as f32 + 0.114 * rgb[2] as f32) / 255.0;
            [(y * 62.0) as u8, (y * 255.0) as u8, (y * 124.0) as u8]
        }
        TerminalPhosphor::AmberP3 => {
            let (is_red, is_magenta) = is_anomaly_red_or_magenta(rgb);
            if is_magenta {
                return rgb;
            }
            if is_red {
                // Deepen crimson slightly on P3 Amber so red anomalies pop unmistakably against golden-amber text
                return [
                    rgb[0],
                    (rgb[1] as f32 * 0.42) as u8,
                    (rgb[2] as f32 * 0.58) as u8,
                ];
            }
            let y = (0.299 * rgb[0] as f32 + 0.587 * rgb[1] as f32 + 0.114 * rgb[2] as f32) / 255.0;
            [(y * 255.0) as u8, (y * 176.0) as u8, (y * 32.0) as u8]
        }
    }
}

fn render_screen(
    vt: &VtScreen,
    rast: &mut GlyphRasterizer,
    phosphor: TerminalPhosphor,
    cursor_on: bool,
    rgba: &mut [u8],
) {
    let base_bg = tint_phosphor(DEFAULT_BG, phosphor);
    for px in rgba.chunks_exact_mut(4) {
        px[0] = base_bg[0];
        px[1] = base_bg[1];
        px[2] = base_bg[2];
        px[3] = 255;
    }

    for r in 0..vt.rows {
        let py0 = PAD_Y + r * CELL_H;
        for c in 0..vt.cols {
            let px0 = PAD_X + c * CELL_W;
            let cell = vt.cells[r * vt.cols + c];
            let is_cur = vt.cursor_visible && cursor_on && r == vt.cy && c == vt.cx;

            let (mut fg, mut bg) = if cell.reverse {
                (cell.bg, cell.fg)
            } else {
                (cell.fg, cell.bg)
            };
            if cell.bold {
                fg = [
                    fg[0].saturating_add(28),
                    fg[1].saturating_add(28),
                    fg[2].saturating_add(28),
                ];
            } else if cell.dim {
                fg = [fg[0] / 2, fg[1] / 2, fg[2] / 2];
            }
            if is_cur && !vt.cursor_bar {
                std::mem::swap(&mut fg, &mut bg);
                if fg == bg {
                    bg = [120, 240, 180];
                    fg = [10, 14, 18];
                }
            }
            let fg = tint_phosphor(fg, phosphor);
            let bg = tint_phosphor(bg, phosphor);

            // Fast path for space with default bg
            if cell.ch == ' ' && bg == base_bg && !cell.underline && !is_cur {
                continue;
            }
            let mask = rast.glyph_mask(cell.ch);
            for gy in 0..CELL_H {
                let row_off = (py0 + gy) * FB_W + px0;
                for gx in 0..CELL_W {
                    let a = mask[gy * CELL_W + gx] as u16;
                    let idx = (row_off + gx) * 4;
                    if a == 0 {
                        rgba[idx] = bg[0];
                        rgba[idx + 1] = bg[1];
                        rgba[idx + 2] = bg[2];
                        rgba[idx + 3] = 255;
                    } else if a == 255 {
                        rgba[idx] = fg[0];
                        rgba[idx + 1] = fg[1];
                        rgba[idx + 2] = fg[2];
                        rgba[idx + 3] = 255;
                    } else {
                        let inv = 255 - a;
                        rgba[idx] = ((fg[0] as u16 * a + bg[0] as u16 * inv) / 255) as u8;
                        rgba[idx + 1] = ((fg[1] as u16 * a + bg[1] as u16 * inv) / 255) as u8;
                        rgba[idx + 2] = ((fg[2] as u16 * a + bg[2] as u16 * inv) / 255) as u8;
                        rgba[idx + 3] = 255;
                    }
                }
            }
            if cell.underline {
                let u_row = (py0 + CELL_H - 2) * FB_W + px0;
                for gx in 0..CELL_W {
                    let idx = (u_row + gx) * 4;
                    rgba[idx] = fg[0];
                    rgba[idx + 1] = fg[1];
                    rgba[idx + 2] = fg[2];
                }
            }
            if is_cur && vt.cursor_bar {
                let cur_col = tint_phosphor([130, 250, 210], phosphor);
                for gy in 1..(CELL_H - 1) {
                    let idx = ((py0 + gy) * FB_W + px0) * 4;
                    rgba[idx] = cur_col[0];
                    rgba[idx + 1] = cur_col[1];
                    rgba[idx + 2] = cur_col[2];
                    rgba[idx + 4] = cur_col[0];
                    rgba[idx + 5] = cur_col[1];
                    rgba[idx + 6] = cur_col[2];
                }
            }
        }
    }
}

// ------------------------------------------------------------------ Live PTY Terminal Player

pub struct TerminalShared {
    pub frame: Option<Arc<(usize, usize, Vec<u8>)>>,
    pub frame_no: u64,
    pub status: String,
    pub running: bool,
    pub phosphor: TerminalPhosphor,
    pub app_cursor_keys: bool,
}

pub struct TerminalPlayer {
    pub shared: Arc<Mutex<TerminalShared>>,
    pub command_label: String,
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    master_fd: i32,
    #[cfg(unix)]
    child_pid: i32,
    last_input_at: Arc<Mutex<Instant>>,
}

impl TerminalPlayer {
    pub fn start(command: Option<&str>, osc_port: Option<u16>) -> Result<Self, String> {
        #[cfg(not(unix))]
        {
            let _ = (command, osc_port);
            return Err("Built-in CRT PTY terminal currently requires Linux/macOS.".into());
        }
        #[cfg(unix)]
        Self::start_unix(command, osc_port)
    }

    #[cfg(unix)]
    fn start_unix(command: Option<&str>, osc_port: Option<u16>) -> Result<Self, String> {
        use std::ffi::CString;

        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        let mut ws = libc::winsize {
            ws_row: TERM_ROWS as u16,
            ws_col: TERM_COLS as u16,
            ws_xpixel: (TERM_COLS * CELL_W) as u16,
            ws_ypixel: (TERM_ROWS * CELL_H) as u16,
        };
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut ws,
            )
        };
        if rc != 0 {
            return Err("openpty() failed while starting CRT terminal.".into());
        }

        let cmd_str = command
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into()));
        let command_label = cmd_str.clone();
        let sh_c = CString::new("/bin/sh").unwrap();
        let flag_c = CString::new("-c").unwrap();
        let exec_cmd = if command.is_some_and(|s| !s.trim().is_empty()) {
            CString::new(cmd_str).map_err(|_| "Command contains NUL byte")?
        } else {
            CString::new(format!("exec {cmd_str} -i")).map_err(|_| "Shell path contains NUL byte")?
        };
        let osc_port_env = osc_port.map(|p| CString::new(format!("VICTR_OSC_PORT={p}")).unwrap());

        let pid = unsafe { libc::fork() };
        if pid < 0 {
            unsafe {
                libc::close(master);
                libc::close(slave);
            }
            return Err("fork() failed while starting CRT terminal.".into());
        }
        if pid == 0 {
            // Child process: become session leader and attach PTY slave as controlling tty
            unsafe {
                libc::close(master);
                libc::setsid();
                libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
                libc::dup2(slave, 0);
                libc::dup2(slave, 1);
                libc::dup2(slave, 2);
                if slave > 2 {
                    libc::close(slave);
                }
                let term_k = CString::new("TERM").unwrap();
                let term_v = CString::new("xterm-256color").unwrap();
                let ct_k = CString::new("COLORTERM").unwrap();
                let ct_v = CString::new("truecolor").unwrap();
                libc::setenv(term_k.as_ptr(), term_v.as_ptr(), 1);
                libc::setenv(ct_k.as_ptr(), ct_v.as_ptr(), 1);
                if let Some(ref kv) = osc_port_env {
                    libc::putenv(kv.as_ptr() as *mut libc::c_char);
                }
                let argv = [sh_c.as_ptr(), flag_c.as_ptr(), exec_cmd.as_ptr(), std::ptr::null()];
                libc::execv(sh_c.as_ptr(), argv.as_ptr());
                libc::_exit(127);
            }
        }

        // Parent process: close slave, set master non-blocking
        unsafe {
            libc::close(slave);
            let flags = libc::fcntl(master, libc::F_GETFL);
            libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }

        let shared = Arc::new(Mutex::new(TerminalShared {
            frame: None,
            frame_no: 0,
            status: format!("CRT Terminal ({TERM_COLS}x{TERM_ROWS}) · {command_label}"),
            running: true,
            phosphor: TerminalPhosphor::Color,
            app_cursor_keys: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let last_input_at = Arc::new(Mutex::new(Instant::now()));

        let sh_bg = shared.clone();
        let stop_bg = stop.clone();
        let input_bg = last_input_at.clone();

        std::thread::Builder::new()
            .name("victr-pty-term".into())
            .spawn(move || {
                let mut vt = VtScreen::new(TERM_COLS, TERM_ROWS);
                let mut rast = GlyphRasterizer::load();
                let mut rgba = vec![0u8; FB_W * FB_H * 4];
                let mut buf = [0u8; 16384];
                let mut last_cursor_on = true;
                let mut last_phosphor = TerminalPhosphor::Color;
                let started = Instant::now();

                while !stop_bg.load(Ordering::Relaxed) {
                    let mut read_any = false;
                    let mut child_exited = false;
                    loop {
                        let n = unsafe {
                            libc::read(master, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                        };
                        if n > 0 {
                            vt.feed(&buf[..n as usize]);
                            read_any = true;
                            for reply in vt.replies.drain(..) {
                                unsafe {
                                    libc::write(
                                        master,
                                        reply.as_ptr() as *const libc::c_void,
                                        reply.len(),
                                    );
                                }
                            }
                        } else if n == 0 {
                            child_exited = true;
                            break;
                        } else {
                            let err = std::io::Error::last_os_error();
                            if err.raw_os_error() == Some(libc::EAGAIN)
                                || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                            {
                                break;
                            }
                            // EIO on Linux PTY master means the slave closed (child exited)
                            child_exited = true;
                            break;
                        }
                    }

                    let phosphor = sh_bg.lock().unwrap().phosphor;
                    let typed_recently = input_bg.lock().unwrap().elapsed() < Duration::from_millis(550);
                    let cursor_on = typed_recently || ((started.elapsed().as_millis() / 530) % 2 == 0);

                    if vt.dirty || cursor_on != last_cursor_on || phosphor != last_phosphor {
                        vt.dirty = false;
                        last_cursor_on = cursor_on;
                        last_phosphor = phosphor;
                        render_screen(&vt, &mut rast, phosphor, cursor_on, &mut rgba);
                        let mut g = sh_bg.lock().unwrap();
                        g.frame = Some(Arc::new((FB_W, FB_H, rgba.clone())));
                        g.frame_no = g.frame_no.wrapping_add(1);
                        g.app_cursor_keys = vt.app_cursor_keys;
                    }

                    if child_exited {
                        sh_bg.lock().unwrap().running = false;
                        return;
                    }

                    if !read_any {
                        std::thread::sleep(Duration::from_millis(8));
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn PTY terminal thread: {e}"))?;

        Ok(Self {
            shared,
            command_label,
            stop,
            master_fd: master,
            child_pid: pid,
            last_input_at,
        })
    }

    pub fn write_bytes(&self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        *self.last_input_at.lock().unwrap() = Instant::now();
        #[cfg(unix)]
        unsafe {
            let _ = libc::write(
                self.master_fd,
                data.as_ptr() as *const libc::c_void,
                data.len(),
            );
        }
    }

    pub fn app_cursor_keys(&self) -> bool {
        self.shared.lock().unwrap().app_cursor_keys
    }

    pub fn phosphor(&self) -> TerminalPhosphor {
        self.shared.lock().unwrap().phosphor
    }

    pub fn set_phosphor(&self, p: TerminalPhosphor) {
        self.shared.lock().unwrap().phosphor = p;
    }

    #[cfg(test)]
    pub fn latest_frame(&self) -> Option<(u64, Arc<(usize, usize, Vec<u8>)>)> {
        let g = self.shared.lock().unwrap();
        g.frame.as_ref().map(|f| (g.frame_no, f.clone()))
    }
}

impl Drop for TerminalPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        unsafe {
            // Terminate the entire foreground PTY session cleanly
            let _ = libc::kill(-self.child_pid, libc::SIGHUP);
            let _ = libc::kill(self.child_pid, libc::SIGTERM);
            let _ = libc::close(self.master_fd);
            let mut st: libc::c_int = 0;
            for _ in 0..10 {
                if libc::waitpid(self.child_pid, &mut st, libc::WNOHANG) != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = libc::kill(-self.child_pid, libc::SIGKILL);
            let _ = libc::waitpid(self.child_pid, &mut st, libc::WNOHANG);
        }
    }
}

/// Converts an `egui::Key` + modifiers into VT100/xterm escape bytes for the PTY.
pub fn egui_key_to_pty_bytes(
    key: egui::Key,
    mods: egui::Modifiers,
    app_cursor: bool,
) -> Option<Vec<u8>> {
    // Ctrl+A .. Ctrl+Z -> 0x01..0x1A
    if mods.ctrl && !mods.alt {
        let ctrl_byte = match key {
            egui::Key::A => Some(0x01),
            egui::Key::B => Some(0x02),
            egui::Key::C => Some(0x03),
            egui::Key::D => Some(0x04),
            egui::Key::E => Some(0x05),
            egui::Key::F => Some(0x06),
            egui::Key::G => Some(0x07),
            egui::Key::H => Some(0x08),
            egui::Key::I => Some(0x09),
            egui::Key::J => Some(0x0A),
            egui::Key::K => Some(0x0B),
            egui::Key::L => Some(0x0C),
            egui::Key::M => Some(0x0D),
            egui::Key::N => Some(0x0E),
            egui::Key::O => Some(0x0F),
            egui::Key::P => Some(0x10),
            egui::Key::Q => Some(0x11),
            egui::Key::R => Some(0x12),
            egui::Key::S => Some(0x13),
            egui::Key::T => Some(0x14),
            egui::Key::U => Some(0x15),
            egui::Key::V => Some(0x16),
            egui::Key::W => Some(0x17),
            egui::Key::X => Some(0x18),
            egui::Key::Y => Some(0x19),
            egui::Key::Z => Some(0x1A),
            egui::Key::OpenBracket => Some(0x1B),
            egui::Key::Backslash => Some(0x1C),
            egui::Key::CloseBracket => Some(0x1D),
            _ => None,
        };
        if let Some(b) = ctrl_byte {
            return Some(vec![b]);
        }
    }

    let seq: &[u8] = match key {
        egui::Key::Enter => b"\r",
        egui::Key::Backspace => b"\x7f",
        egui::Key::Tab => if mods.shift { b"\x1b[Z" } else { b"\t" },
        egui::Key::Escape => b"\x1b",
        egui::Key::ArrowUp => if app_cursor { b"\x1bOA" } else { b"\x1b[A" },
        egui::Key::ArrowDown => if app_cursor { b"\x1bOB" } else { b"\x1b[B" },
        egui::Key::ArrowRight => if app_cursor { b"\x1bOC" } else { b"\x1b[C" },
        egui::Key::ArrowLeft => if app_cursor { b"\x1bOD" } else { b"\x1b[D" },
        egui::Key::Home => b"\x1b[H",
        egui::Key::End => b"\x1b[F",
        egui::Key::Insert => b"\x1b[2~",
        egui::Key::Delete => b"\x1b[3~",
        egui::Key::PageUp => b"\x1b[5~",
        egui::Key::PageDown => b"\x1b[6~",
        egui::Key::F1 => b"\x1bOP",
        egui::Key::F2 => b"\x1bOQ",
        egui::Key::F3 => b"\x1bOR",
        egui::Key::F4 => b"\x1bOS",
        egui::Key::F5 => b"\x1b[15~",
        egui::Key::F6 => b"\x1b[17~",
        egui::Key::F7 => b"\x1b[18~",
        egui::Key::F8 => b"\x1b[19~",
        egui::Key::F9 => b"\x1b[20~",
        egui::Key::F10 => b"\x1b[21~",
        egui::Key::F12 => b"\x1b[24~",
        _ => return None,
    };
    Some(seq.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vt_screen_parses_truecolor_alt_screen_and_scrolling() {
        let mut vt = VtScreen::new(40, 10);
        vt.feed(b"\x1b[38;2;255;77;109mHELLO\x1b[0m\r\nWORLD");
        assert_eq!(vt.cells[0].ch, 'H');
        assert_eq!(vt.cells[0].fg, [255, 77, 109]);
        assert_eq!(vt.cells[40].ch, 'W');
        assert_eq!(vt.cells[40].fg, DEFAULT_FG);

        // Alternate screen buffer isolates TUI content and restores main screen on exit
        vt.feed(b"\x1b[?1049h\x1b[2;3HALT");
        assert!(vt.in_alt);
        assert_eq!(vt.cells[42].ch, 'A');
        vt.feed(b"\x1b[?1049l");
        assert!(!vt.in_alt);
        assert_eq!(vt.cells[0].ch, 'H');
        assert_eq!(vt.cells[40].ch, 'W');

        // DSR cursor query produces valid response
        vt.feed(b"\x1b[6n");
        assert!(!vt.replies.is_empty());
        assert!(vt.replies[0].starts_with(b"\x1b["));
    }

    #[cfg(unix)]
    #[test]
    fn terminal_player_spawns_pty_and_renders_non_empty_frame() {
        let tp = TerminalPlayer::start(Some("printf '\\033[1;32mGiL NODE-09\\033[0m\\r\\n'; sleep 1.5"), None)
            .expect("PTY should start");
        let mut got_bright = false;
        for _ in 0..150 {
            if let Some((_, f)) = tp.latest_frame() {
                assert_eq!(f.0, FB_W);
                assert_eq!(f.1, FB_H);
                if f.2.chunks_exact(4).any(|px| px[1] > 140) {
                    got_bright = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(got_bright, "expected green terminal text pixels in rendered RGBA frame");
    }

    #[test]
    fn monochrome_phosphors_preserve_red_and_magenta_anomalies() {
        let g_white = tint_phosphor([214, 232, 224], TerminalPhosphor::GreenP39);
        assert!(g_white[1] > g_white[0] * 2);
        let g_amber = tint_phosphor([255, 183, 3], TerminalPhosphor::GreenP39);
        assert!(g_amber[1] > g_amber[0] * 2, "gold sweep bar should stay monochrome green");

        assert_eq!(tint_phosphor([255, 77, 109], TerminalPhosphor::GreenP39), [255, 77, 109]);
        assert_eq!(tint_phosphor([255, 30, 224], TerminalPhosphor::GreenP39), [255, 30, 224]);
        assert_eq!(tint_phosphor([255, 30, 224], TerminalPhosphor::AmberP3), [255, 30, 224]);
        let a_red = tint_phosphor([255, 77, 109], TerminalPhosphor::AmberP3);
        assert!(a_red[0] == 255 && a_red[1] < 40, "red on amber should deepen to stark scarlet");
    }
}
