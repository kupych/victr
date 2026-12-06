//! Zero-dependency pure-Rust OSC 1.0 UDP receiver for live show control.
//!
//! Lets external lighting consoles, show sequencers (Chataigne, ossia score, QLab,
//! TouchDesigner, Ableton Live, REAPER, Python scripts) drive ViCTR parameters and
//! actions in real time alongside DMX lights and cameras over UDP.
//!
//! Example messages:
//! - `/victr/zoom 1.45`
//! - `/victr/snow 0.35`
//! - `/victr/tracking 0.7`
//! - `/victr/action/degauss`
//! - `/victr/action/whack`
//! - `/victr/preset "1978 Zenith System 3"`
//! - `/victr/nes/cart_tilt`

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum OscArg {
    Float(f32),
    Int(i32),
    Bool(bool),
    String(String),
}

impl OscArg {
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            OscArg::Float(f) => Some(*f),
            OscArg::Int(i) => Some(*i as f32),
            OscArg::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            OscArg::String(s) => s.trim().parse::<f32>().ok(),
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            OscArg::Bool(b) => Some(*b),
            OscArg::Int(i) => Some(*i != 0),
            OscArg::Float(f) => Some(*f >= 0.5),
            OscArg::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Some(true),
                "0" | "false" | "off" | "no" => Some(false),
                _ => None,
            },
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            OscArg::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OscMessage {
    pub address: String,
    pub args: Vec<OscArg>,
}

/// Parses an OSC 1.0 packet (single message or `#bundle`) into zero or more messages.
pub fn parse_osc_packet(data: &[u8]) -> Vec<OscMessage> {
    let mut out = Vec::new();
    parse_into(data, &mut out);
    out
}

fn read_osc_string(data: &[u8], pos: &mut usize) -> Option<String> {
    if *pos >= data.len() {
        return None;
    }
    let nul = data[*pos..].iter().position(|&b| b == 0)?;
    let s = std::str::from_utf8(&data[*pos..*pos + nul]).ok()?.to_string();
    // Advance past NUL and pad to 4-byte boundary
    let end = *pos + nul + 1;
    *pos = (end + 3) & !3;
    Some(s)
}

fn parse_into(data: &[u8], out: &mut Vec<OscMessage>) {
    if data.starts_with(b"#bundle\0") {
        // 8-byte "#bundle\0" + 8-byte NTP timetag = 16 bytes header
        let mut pos = 16usize;
        while pos + 4 <= data.len() {
            let elem_len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
            pos += 4;
            if elem_len == 0 || pos + elem_len > data.len() {
                break;
            }
            parse_into(&data[pos..pos + elem_len], out);
            pos += (elem_len + 3) & !3;
        }
        return;
    }

    let mut pos = 0usize;
    let Some(address) = read_osc_string(data, &mut pos) else { return };
    if !address.starts_with('/') {
        return;
    }
    let mut args = Vec::new();
    if let Some(tags) = read_osc_string(data, &mut pos) {
        if let Some(tag_chars) = tags.strip_prefix(',') {
            for ch in tag_chars.chars() {
                match ch {
                    'f' => {
                        if pos + 4 > data.len() {
                            break;
                        }
                        let v = f32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
                        pos += 4;
                        args.push(OscArg::Float(v));
                    }
                    'd' => {
                        if pos + 8 > data.len() {
                            break;
                        }
                        let v = f64::from_be_bytes([
                            data[pos], data[pos + 1], data[pos + 2], data[pos + 3],
                            data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7],
                        ]);
                        pos += 8;
                        args.push(OscArg::Float(v as f32));
                    }
                    'i' => {
                        if pos + 4 > data.len() {
                            break;
                        }
                        let v = i32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
                        pos += 4;
                        args.push(OscArg::Int(v));
                    }
                    's' | 'S' => {
                        if let Some(s) = read_osc_string(data, &mut pos) {
                            args.push(OscArg::String(s));
                        } else {
                            break;
                        }
                    }
                    'T' => args.push(OscArg::Bool(true)),
                    'F' => args.push(OscArg::Bool(false)),
                    'N' | 'I' => {}
                    'b' => {
                        // Blob: 4-byte length + padded bytes (skip cleanly)
                        if pos + 4 > data.len() {
                            break;
                        }
                        let blen = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
                        pos += 4 + ((blen + 3) & !3);
                    }
                    _ => break,
                }
            }
        }
    }
    out.push(OscMessage { address, args });
}

/// Live background UDP OSC receiver handle.
pub struct OscServer {
    pub last_received: String,
    rx: Receiver<OscMessage>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl OscServer {
    pub fn start(port: u16) -> Result<Self, String> {
        let sock = UdpSocket::bind(("0.0.0.0", port))
            .map_err(|e| format!("Couldn't bind OSC UDP port {port}: {e}"))?;
        let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let join = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while !stop_bg.load(Ordering::Relaxed) {
                match sock.recv_from(&mut buf) {
                    Ok((n, _src)) if n > 0 => {
                        for msg in parse_osc_packet(&buf[..n]) {
                            let _ = tx.send(msg);
                        }
                    }
                    Ok(_) => {}
                    Err(ref e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut => {}
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        });
        Ok(Self {
            last_received: String::new(),
            rx,
            stop,
            join: Some(join),
        })
    }

    pub fn drain(&mut self) -> Vec<OscMessage> {
        let mut out = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            if let Some(first) = msg.args.first() {
                self.last_received = format!("{} {:?}", msg.address, first);
            } else {
                self.last_received = msg.address.clone();
            }
            out.push(msg);
        }
        out
    }
}

impl Drop for OscServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad4(v: &mut Vec<u8>) {
        while v.len() % 4 != 0 {
            v.push(0);
        }
    }

    fn encode_osc_msg(addr: &str, tags: &str, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(addr.as_bytes());
        out.push(0);
        pad4(&mut out);
        out.extend_from_slice(tags.as_bytes());
        out.push(0);
        pad4(&mut out);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn parses_osc_messages_and_bundles() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&0.42f32.to_be_bytes());
        payload.extend_from_slice(&7i32.to_be_bytes());
        payload.extend_from_slice(b"hello\0\0\0");
        let m1 = encode_osc_msg("/victr/snow", ",fisT", &payload);
        let parsed = parse_osc_packet(&m1);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].address, "/victr/snow");
        assert_eq!(
            parsed[0].args,
            vec![
                OscArg::Float(0.42),
                OscArg::Int(7),
                OscArg::String("hello".into()),
                OscArg::Bool(true),
            ]
        );

        let m2 = encode_osc_msg("/victr/action/degauss", ",", &[]);
        let mut bundle = Vec::new();
        bundle.extend_from_slice(b"#bundle\0");
        bundle.extend_from_slice(&[0u8; 8]); // timetag
        bundle.extend_from_slice(&(m1.len() as u32).to_be_bytes());
        bundle.extend_from_slice(&m1);
        bundle.extend_from_slice(&(m2.len() as u32).to_be_bytes());
        bundle.extend_from_slice(&m2);

        let bparsed = parse_osc_packet(&bundle);
        assert_eq!(bparsed.len(), 2);
        assert_eq!(bparsed[1].address, "/victr/action/degauss");
    }
}
