//! Minimal Discord Rich Presence client over Discord's local IPC protocol.
//!
//! No webhooks or bot tokens: it connects to the running Discord desktop client's
//! `discord-ipc-*` named pipe (Windows) or Unix socket (macOS), performs the
//! `HANDSHAKE` with a Discord application id, and pushes `SET_ACTIVITY` frames.
//! The worker thread keeps retrying while Discord is closed and reconnects when
//! the pipe drops.

use serde_json::json;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RETRY_EVERY: Duration = Duration::from_secs(4);
const REFRESH_EVERY: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presence {
    pub details: String,
    pub state: String,
}

enum Cmd {
    Config { enabled: bool, client_id: String },
    Presence(Option<Presence>),
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

pub struct DiscordRpc {
    tx: Sender<Cmd>,
}

impl DiscordRpc {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || worker(rx));
        Self { tx }
    }

    pub fn configure(&self, enabled: bool, client_id: &str) {
        let _ = self.tx.send(Cmd::Config {
            enabled,
            client_id: client_id.trim().to_string(),
        });
    }

    pub fn set_presence(&self, presence: Option<Presence>) {
        let _ = self.tx.send(Cmd::Presence(presence));
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn next_nonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// One Discord IPC frame: opcode (LE u32), payload length (LE u32), payload bytes.
fn encode_frame(op: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn write_raw_frame(conn: &mut dyn ReadWrite, op: u32, payload: &[u8]) -> std::io::Result<()> {
    conn.write_all(&encode_frame(op, payload))?;
    conn.flush()
}

fn write_frame(conn: &mut dyn ReadWrite, op: u32, value: &serde_json::Value) -> std::io::Result<()> {
    write_raw_frame(conn, op, value.to_string().as_bytes())
}

fn read_frame(conn: &mut dyn ReadWrite) -> std::io::Result<(u32, Vec<u8>)> {
    let mut head = [0u8; 8];
    conn.read_exact(&mut head)?;
    let op = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if len > 8 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "bad Discord IPC frame length",
        ));
    }
    let mut payload = vec![0u8; len];
    conn.read_exact(&mut payload)?;
    Ok((op, payload))
}

/// Reads the reply to a command, answering any PING frames Discord sends first.
/// A CLOSE frame or an ERROR dispatch becomes an error so the worker reconnects.
fn read_reply(conn: &mut dyn ReadWrite) -> std::io::Result<()> {
    for _ in 0..8 {
        let (op, payload) = read_frame(conn)?;
        match op {
            3 => write_raw_frame(conn, 4, &payload)?,
            1 => {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload) {
                    if v["evt"].as_str() == Some("ERROR") {
                        let msg = v["data"]["message"]
                            .as_str()
                            .unwrap_or("Discord rejected the IPC command");
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            msg.to_string(),
                        ));
                    }
                }
                return Ok(());
            }
            2 => {
                let detail = serde_json::from_slice::<serde_json::Value>(&payload)
                    .ok()
                    .and_then(|v| v["message"].as_str().map(str::to_string))
                    .unwrap_or_else(|| "Discord closed the IPC connection".to_string());
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    detail,
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn clip(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn activity_payload(presence: Option<&Presence>, started: u64) -> serde_json::Value {
    match presence {
        Some(p) => json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": std::process::id(),
                "activity": {
                    "name": "Pyre",
                    "type": 0,
                    "status_display_type": 0,
                    "details": clip(&p.details, 128),
                    "state": clip(&p.state, 128),
                    "timestamps": { "start": started },
                    "instance": false
                }
            },
            "nonce": next_nonce()
        }),
        None => json!({
            "cmd": "SET_ACTIVITY",
            "args": { "pid": std::process::id(), "activity": null },
            "nonce": next_nonce()
        }),
    }
}

fn connect() -> Option<Box<dyn ReadWrite>> {
    for i in 0..10 {
        if let Some(conn) = connect_slot(i) {
            return Some(conn);
        }
    }
    None
}

#[cfg(windows)]
fn connect_slot(i: u8) -> Option<Box<dyn ReadWrite>> {
    let path = format!(r"\\.\pipe\discord-ipc-{i}");
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .ok()
        .map(|f| Box::new(f) as Box<dyn ReadWrite>)
}

#[cfg(unix)]
fn connect_slot(i: u8) -> Option<Box<dyn ReadWrite>> {
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR") {
        bases.push(PathBuf::from(d));
    }
    if let Some(d) = std::env::var_os("TMPDIR") {
        bases.push(PathBuf::from(d));
    }
    bases.push(PathBuf::from("/tmp"));
    let mut dirs: Vec<PathBuf> = Vec::new();
    for base in bases {
        dirs.push(base.clone());
        dirs.push(base.join("app").join("com.discordapp.Discord"));
    }
    for dir in dirs {
        let path = dir.join(format!("discord-ipc-{i}"));
        if let Ok(stream) = UnixStream::connect(&path) {
            return Some(Box::new(stream) as Box<dyn ReadWrite>);
        }
    }
    None
}

fn worker(rx: mpsc::Receiver<Cmd>) {
    let mut enabled = false;
    let mut client_id = String::new();
    let mut presence: Option<Presence> = None;
    let mut conn: Option<Box<dyn ReadWrite>> = None;
    let mut sent_presence: Option<Option<Presence>> = None;
    let mut sent_client = String::new();
    let mut last_attempt: Option<Instant> = None;
    let mut last_send = Instant::now();
    let started = unix_now();

    loop {
        match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(Cmd::Config {
                enabled: e,
                client_id: c,
            }) => {
                if c != client_id || !e {
                    conn = None;
                    sent_presence = None;
                }
                enabled = e;
                client_id = c;
                last_attempt = None;
                last_send = Instant::now();
            }
            Ok(Cmd::Presence(p)) => {
                if p != presence {
                    presence = p;
                    sent_presence = None;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if !enabled || client_id.is_empty() {
            conn = None;
            sent_presence = None;
            continue;
        }

        if conn.is_none() {
            if let Some(t) = last_attempt {
                if t.elapsed() < RETRY_EVERY {
                    continue;
                }
            }
            last_attempt = Some(Instant::now());
            if let Some(mut c) = connect() {
                let handshake = json!({ "v": 1, "client_id": client_id });
                if write_frame(c.as_mut(), 0, &handshake).is_ok() && read_reply(c.as_mut()).is_ok() {
                    conn = Some(c);
                    sent_presence = None;
                    sent_client.clear();
                }
            }
            let Some(c) = conn.as_mut() else {
                continue;
            };
            if send_activity(c, presence.as_ref(), started).is_err() {
                conn = None;
                continue;
            }
            sent_presence = Some(presence.clone());
            sent_client = client_id.clone();
            last_send = Instant::now();
            continue;
        }

        let changed = sent_presence.as_ref() != Some(&presence) || sent_client != client_id;
        if !changed && last_send.elapsed() < REFRESH_EVERY {
            continue;
        }
        if let Some(c) = conn.as_mut() {
            if send_activity(c, presence.as_ref(), started).is_ok() {
                sent_presence = Some(presence.clone());
                sent_client = client_id.clone();
                last_send = Instant::now();
            } else {
                conn = None;
                sent_presence = None;
                last_attempt = Some(Instant::now());
            }
        }
    }
}

fn send_activity(
    conn: &mut dyn ReadWrite,
    presence: Option<&Presence>,
    started: u64,
) -> std::io::Result<()> {
    write_frame(conn, 1, &activity_payload(presence, started))?;
    read_reply(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_have_little_endian_opcode_then_length() {
        let frame = encode_frame(1, br#"{"v":1}"#);
        assert_eq!(&frame[..4], &[1, 0, 0, 0]);
        assert_eq!(&frame[4..8], &[7, 0, 0, 0]);
        assert_eq!(&frame[8..], br#"{"v":1}"#);
    }

    #[test]
    fn reads_frames_written_with_leading_opcode() {
        let bytes = encode_frame(1, br#"{"cmd":"SET_ACTIVITY"}"#);
        let mut cursor = std::io::Cursor::new(bytes);
        let (op, payload) = read_frame(&mut cursor).unwrap();
        assert_eq!(op, 1);
        assert_eq!(payload, br#"{"cmd":"SET_ACTIVITY"}"#);
    }

    #[test]
    fn close_frame_with_invalid_client_id_is_an_error() {
        let bytes = encode_frame(2, br#"{"code":4000,"message":"Invalid Client ID"}"#);
        let mut cursor = std::io::Cursor::new(bytes);
        let err = read_reply(&mut cursor).unwrap_err();
        assert!(err.to_string().contains("Invalid Client ID"));
    }

    #[test]
    fn activity_payload_carries_pyre_name_details_and_timestamp() {
        let p = Presence {
            details: "Minecraft Java Edition".into(),
            state: "Ready to launch".into(),
        };
        let v = activity_payload(Some(&p), 1_700_000_000);
        assert_eq!(v["cmd"], "SET_ACTIVITY");
        assert_eq!(v["args"]["activity"]["name"], "Pyre");
        assert_eq!(v["args"]["activity"]["type"], 0);
        assert_eq!(v["args"]["activity"]["status_display_type"], 0);
        assert_eq!(v["args"]["activity"]["details"], "Minecraft Java Edition");
        assert_eq!(v["args"]["activity"]["state"], "Ready to launch");
        assert_eq!(v["args"]["activity"]["timestamps"]["start"], 1_700_000_000u64);
        let none = activity_payload(None, 1);
        assert!(none["args"]["activity"].is_null());
    }

    #[test]
    fn clips_long_strings() {
        let long = "x".repeat(300);
        assert_eq!(clip(&long, 20).chars().count(), 20);
    }
}
