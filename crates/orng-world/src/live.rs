//! Live Tacview Real-Time Telemetry (`XtraLib.Stream.0` / `Tacview.RealTimeTelemetry.0`) client.
//!
//! Connects over TCP in a background worker thread, performs the Tacview handshake (with
//! CRC-64/WE UTF-16LE password hashing when a password is supplied), and streams parsed
//! [`OwnedRecord`]s through a lock-free ring buffer into a [`World`].

use std::{
    io::{self, BufReader, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use orng_acmi::{Lines, OwnedRecord, parse_line};
use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::{World, session::{QUEUE_CAPACITY, TickStats}};

pub const DEFAULT_TRTT_PORT: u16 = 42674;
pub const TRTT_PROTO_LOW: &str = "XtraLib.Stream.0";
pub const TRTT_PROTO_HIGH: &str = "Tacview.RealTimeTelemetry.0";
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

const HANDSHAKE_MAX_BYTES: usize = 4096;
const READ_POLL_TIMEOUT: Duration = Duration::from_millis(500);

/// Connection settings for a Tacview Real-Time Telemetry stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveConfig {
    pub host: String,
    pub port: u16,
    pub password: String,
    pub client_name: String,
    /// Number of retry attempts after an initial connection error (`0` = unlimited retries).
    pub max_retries: u32,
    pub retry_delay: Duration,
    pub connect_timeout: Duration,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: DEFAULT_TRTT_PORT,
            password: String::new(),
            client_name: "orng".into(),
            max_retries: 3,
            retry_delay: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(10),
        }
    }
}

/// Lifecycle state of the live telemetry connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveState {
    Connecting { attempt: u32, detail: String },
    Connected { host_name: String, connected_at: Instant },
    Disconnected(String),
    Failed(String),
}

impl LiveState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Connecting { .. } | Self::Connected { .. })
    }
}

/// Snapshot of live telemetry status for HUD/UI display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveStatus {
    pub state: LiveState,
    pub endpoint: String,
    pub lines_read: u64,
    pub parse_errors: u64,
    pub bytes_read: u64,
}

enum LiveEvent {
    ResetWorld,
    Record(OwnedRecord),
}

struct Shared {
    stop: AtomicBool,
    lines: AtomicU64,
    parse_errors: AtomicU64,
    bytes: AtomicU64,
    state: Mutex<LiveState>,
    /// Active TCP socket handle so `disconnect()` / `Drop` can shut it down immediately.
    socket: Mutex<Option<TcpStream>>,
}

impl Shared {
    fn set_state(&self, next: LiveState) {
        if let Ok(mut guard) = self.state.lock() {
            *guard = next;
        }
    }

    fn set_socket(&self, stream: Option<TcpStream>) {
        if let Ok(mut guard) = self.socket.lock() {
            *guard = stream;
        }
    }

    fn shutdown_socket(&self) {
        if let Ok(mut guard) = self.socket.lock()
            && let Some(sock) = guard.take()
        {
            let _ = sock.shutdown(Shutdown::Both);
        }
    }
}

/// Live Tacview Real-Time Telemetry session owning a [`World`] updated by a background reader.
pub struct LiveSession {
    endpoint: String,
    world: World,
    queue: Consumer<LiveEvent>,
    worker: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
}

impl LiveSession {
    /// Spawns a background TRTT client thread connecting to `config.host:config.port`.
    pub fn connect(config: LiveConfig) -> io::Result<Self> {
        let endpoint = format!("{}:{}", config.host, config.port);
        let (producer, queue) = RingBuffer::new(QUEUE_CAPACITY);
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            lines: AtomicU64::new(0),
            parse_errors: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            state: Mutex::new(LiveState::Connecting {
                attempt: 1,
                detail: format!("Connecting to {endpoint}..."),
            }),
            socket: Mutex::new(None),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("trtt-client".into())
            .spawn(move || run_worker(config, producer, &worker_shared))?;

        Ok(Self {
            endpoint,
            world: World::new(),
            queue,
            worker: Some(worker),
            shared,
        })
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    /// Applies every record received from the live stream since the last tick.
    pub fn tick(&mut self) -> TickStats {
        let start = Instant::now();
        let mut applied = 0;
        while let Ok(event) = self.queue.pop() {
            match event {
                LiveEvent::ResetWorld => self.world = World::new(),
                LiveEvent::Record(record) => {
                    self.world.apply_owned(&record);
                    applied += 1;
                }
            }
        }
        TickStats {
            applied,
            apply_time: start.elapsed(),
        }
    }

    pub fn status(&self) -> LiveStatus {
        let state = self
            .shared
            .state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| LiveState::Disconnected("Lock poisoned".into()));
        LiveStatus {
            state,
            endpoint: self.endpoint.clone(),
            lines_read: self.shared.lines.load(Ordering::Relaxed),
            parse_errors: self.shared.parse_errors.load(Ordering::Relaxed),
            bytes_read: self.shared.bytes.load(Ordering::Relaxed),
        }
    }

    /// Signals the worker thread to disconnect and stop immediately.
    pub fn disconnect(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.shutdown_socket();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.shared
            .set_state(LiveState::Disconnected("Disconnected by user".into()));
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.shutdown_socket();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Computes the Tacview Real-Time Telemetry password hash:
/// `"0"` for an empty password, otherwise lowercase hex CRC-64/WE over UTF-16LE bytes.
pub fn tacview_password_hash(password: &str) -> String {
    if password.is_empty() {
        return "0".to_owned();
    }
    let mut utf16le = Vec::with_capacity(password.len() * 2);
    for unit in password.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    format!("{:x}", crc64_we(&utf16le))
}

/// Standard CRC-64/WE (`poly = 0x42F0E1EBA9EA3693`, `init = !0`, `xorout = !0`, MSB-first).
fn crc64_we(bytes: &[u8]) -> u64 {
    const POLY: u64 = 0x42F0_E1EB_A9EA_3693;
    let mut crc = !0u64;
    for &byte in bytes {
        crc ^= (byte as u64) << 56;
        for _ in 0..8 {
            if crc & (1u64 << 63) != 0 {
                crc = (crc << 1) ^ POLY;
            } else {
                crc <<= 1;
            }
        }
    }
    !crc
}

/// Reads a `\0`-terminated TRTT handshake message (bounded to 4 KB) without consuming bytes
/// past the terminator.
pub fn read_null_terminated(reader: &mut impl Read) -> Result<String, String> {
    let mut raw = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return Err("peer closed connection during handshake".into()),
            Ok(_) => {
                if byte[0] == 0 {
                    return Ok(String::from_utf8_lossy(&raw).into_owned());
                }
                if raw.len() >= HANDSHAKE_MAX_BYTES {
                    return Err("handshake exceeded 4 KB without terminator".into());
                }
                raw.push(byte[0]);
            }
            Err(err) => return Err(format!("reading handshake: {err}")),
        }
    }
}

/// Validates the two-line TRTT protocol header and returns the remaining trimmed lines.
pub fn parse_handshake_header(raw: &str) -> Result<Vec<&str>, String> {
    let mut lines = raw.lines();
    let proto_low = lines.next().unwrap_or_default().trim();
    let proto_high = lines.next().unwrap_or_default().trim();
    if proto_low != TRTT_PROTO_LOW || proto_high != TRTT_PROTO_HIGH {
        return Err(format!(
            "unexpected handshake header: {proto_low:?} / {proto_high:?}"
        ));
    }
    Ok(lines.map(str::trim).collect())
}

fn build_client_handshake(client_name: &str, password: &str) -> Vec<u8> {
    let name = if client_name.trim().is_empty() {
        "orng"
    } else {
        client_name.trim()
    };
    let hash = tacview_password_hash(password);
    format!("{TRTT_PROTO_LOW}\n{TRTT_PROTO_HIGH}\n{name}\n{hash}\0").into_bytes()
}

/// Parses a `\0`-terminated server handshake, returning the host name line on success.
fn parse_server_handshake(raw: &str) -> Result<String, String> {
    let tail = parse_handshake_header(raw)?;
    let host_name = tail.first().copied().unwrap_or_default();
    Ok(if host_name.is_empty() {
        "Tacview Host".to_owned()
    } else {
        host_name.to_owned()
    })
}

fn run_worker(config: LiveConfig, mut queue: Producer<LiveEvent>, shared: &Shared) {
    let endpoint = format!("{}:{}", config.host, config.port);
    let mut attempt: u32 = 0;

    while !shared.stop.load(Ordering::Acquire) {
        attempt = attempt.saturating_add(1);
        let detail = if attempt == 1 {
            format!("Connecting to {endpoint}...")
        } else if config.max_retries == 0 {
            format!("Reconnecting (attempt {attempt})...")
        } else {
            format!("Retry {attempt}/{}...", config.max_retries + 1)
        };
        shared.set_state(LiveState::Connecting { attempt, detail });
        log::info!("TRTT connecting to {endpoint} (attempt {attempt})");

        let stream = match connect_tcp(&config.host, config.port, config.connect_timeout) {
            Ok(stream) => stream,
            Err(err) => {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                log::warn!("TRTT connect failed ({endpoint}): {err}");
                let retries_done = attempt.saturating_sub(1);
                if config.max_retries > 0 && retries_done >= config.max_retries {
                    shared.set_state(LiveState::Failed(format!(
                        "Failed after {attempt} attempts: {err}"
                    )));
                    return;
                }
                shared.set_state(LiveState::Connecting {
                    attempt,
                    detail: format!("Connect failed ({err}); retrying..."),
                });
                if !sleep_cancelable(config.retry_delay, &shared.stop) {
                    break;
                }
                continue;
            }
        };

        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(READ_POLL_TIMEOUT));
        let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
        if let Ok(handle) = stream.try_clone() {
            shared.set_socket(Some(handle));
        }

        let mut reader = BufReader::new(CancelableReader {
            stream,
            shared,
            deadline: Some(Instant::now() + HANDSHAKE_TIMEOUT),
        });

        let host_name = match perform_handshake(&mut reader, &config.client_name, &config.password) {
            Ok(host) => host,
            Err(err) => {
                shared.shutdown_socket();
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                log::error!("TRTT handshake failed ({endpoint}): {err}");
                shared.set_state(LiveState::Failed(format!("Handshake failed: {err}")));
                return;
            }
        };

        // Switch to short poll timeouts with no overall deadline (an idle/paused sim may stay
        // silent between frames) while keeping cancellation responsive without dropping bytes.
        reader.get_mut().deadline = None;
        let _ = reader.get_ref().stream.set_read_timeout(Some(READ_POLL_TIMEOUT));
        let _ = reader.get_ref().stream.set_write_timeout(None);

        log::info!("TRTT connected to {endpoint} ({host_name})");
        shared.set_state(LiveState::Connected {
            host_name: host_name.clone(),
            connected_at: Instant::now(),
        });

        if !push_event(&mut queue, LiveEvent::ResetWorld, shared) {
            shared.shutdown_socket();
            return;
        }

        // Stream ACMI lines until EOF, error, or user disconnect.
        let disconnect_reason = stream_acmi(reader, &mut queue, shared);
        shared.shutdown_socket();

        if shared.stop.load(Ordering::Acquire) {
            shared.set_state(LiveState::Disconnected("Disconnected".into()));
            return;
        }

        log::warn!("TRTT stream ended ({endpoint}): {disconnect_reason}");
        // Only auto-reconnect after an established stream when unlimited retries (`0`) is set;
        // otherwise surface a clean Disconnected state so the user sees the session ended.
        if config.max_retries == 0 {
            attempt = 0;
            shared.set_state(LiveState::Connecting {
                attempt: 1,
                detail: format!("Connection lost ({disconnect_reason}); reconnecting..."),
            });
            if !sleep_cancelable(config.retry_delay, &shared.stop) {
                break;
            }
            continue;
        }

        shared.set_state(LiveState::Disconnected(disconnect_reason));
        return;
    }

    shared.set_state(LiveState::Disconnected("Disconnected".into()));
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    let addrs: Vec<_> = (host, port).to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("no addresses resolved for {host}:{port}"),
        ));
    }
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("connection failed")))
}

fn perform_handshake(
    reader: &mut BufReader<CancelableReader<'_>>,
    client_name: &str,
    password: &str,
) -> Result<String, String> {
    let client_msg = build_client_handshake(client_name, password);
    reader
        .get_mut()
        .stream
        .write_all(&client_msg)
        .and_then(|()| reader.get_mut().stream.flush())
        .map_err(|e| format!("sending handshake: {e}"))?;

    // Read the `\0`-terminated server handshake into a bounded buffer.
    // Any ACMI bytes arriving in the same TCP packet remain safely inside `BufReader`!
    let text = read_null_terminated(reader)?;
    parse_server_handshake(&text)
}

fn stream_acmi(
    reader: BufReader<CancelableReader<'_>>,
    queue: &mut Producer<LiveEvent>,
    shared: &Shared,
) -> String {
    let mut lines = Lines::new(reader);
    loop {
        if shared.stop.load(Ordering::Acquire) {
            return "Disconnected".into();
        }
        match lines.next_line() {
            Ok(Some(line)) => {
                if line.is_empty() {
                    continue;
                }
                shared.lines.fetch_add(1, Ordering::Relaxed);
                match parse_line(line) {
                    Ok(Some(record)) => {
                        if !push_event(queue, LiveEvent::Record(record.to_owned()), shared) {
                            return "Disconnected".into();
                        }
                    }
                    Ok(None) => (),
                    Err(_) => {
                        shared.parse_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Ok(None) => return "Server closed connection".into(),
            Err(err) => return format!("Network error: {err}"),
        }
    }
}

fn push_event(queue: &mut Producer<LiveEvent>, mut event: LiveEvent, shared: &Shared) -> bool {
    loop {
        match queue.push(event) {
            Ok(()) => return true,
            Err(PushError::Full(back)) => {
                if shared.stop.load(Ordering::Acquire) || queue.is_abandoned() {
                    return false;
                }
                event = back;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn sleep_cancelable(duration: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(rem.min(Duration::from_millis(50)));
    }
    !stop.load(Ordering::Acquire)
}

/// Wraps a `TcpStream` so `TimedOut` / `WouldBlock` poll wakeups check the cancellation flag
/// without aborting `BufRead::read_until` halfway through a line.
struct CancelableReader<'a> {
    stream: TcpStream,
    shared: &'a Shared,
    deadline: Option<Instant>,
}

impl Read for CancelableReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.shared.stop.load(Ordering::Acquire) {
                return Ok(0);
            }
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for server response",
                ));
            }
            match self.stream.read(buf) {
                Ok(n) => {
                    self.shared.bytes.fetch_add(n as u64, Ordering::Relaxed);
                    return Ok(n);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    if self.shared.stop.load(Ordering::Acquire) {
                        return Ok(0);
                    }
                    if self.deadline.is_some_and(|d| Instant::now() >= d) {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "timed out waiting for server response",
                        ));
                    }
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn crc64_we_matches_standard_check_vector_and_empty_password() {
        assert_eq!(crc64_we(b"123456789"), 0x62EC_59E3_F1A4_F00A);
        assert_eq!(tacview_password_hash(""), "0");
        assert_ne!(tacview_password_hash("secret"), "0");
        // Verify UTF-16LE encoding differs from UTF-8 encoding.
        assert_ne!(
            tacview_password_hash("secret"),
            format!("{:x}", crc64_we(b"secret"))
        );
    }

    #[test]
    fn parses_server_handshake_and_rejects_invalid_headers() {
        let host = parse_server_handshake(
            "XtraLib.Stream.0\nTacview.RealTimeTelemetry.0\nHost Falcon BMS 4.38\n",
        )
        .unwrap();
        assert_eq!(host, "Host Falcon BMS 4.38");

        let crlf = parse_server_handshake(
            "XtraLib.Stream.0\r\nTacview.RealTimeTelemetry.0\r\nHost DCS\r\n",
        )
        .unwrap();
        assert_eq!(crlf, "Host DCS");

        assert!(parse_server_handshake("HTTP/1.1 200 OK\n").is_err());
    }

    #[test]
    fn streams_live_acmi_over_loopback_trtt_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            // Send server handshake (including trailing ACMI lines in the same write to verify
            // BufReader preserves bytes after the `\0` terminator!).
            let payload = concat!(
                "XtraLib.Stream.0\nTacview.RealTimeTelemetry.0\nHost TestBMS\n\0",
                "FileType=text/acmi/tacview\n",
                "FileVersion=2.2\n",
                "0,ReferenceTime=2026-01-01T12:00:00Z,ReferenceLongitude=0,ReferenceLatitude=0\n",
                "#1.0\n",
                "a1,T=0|0|7620|0|0|0|500000|500000|90,Type=Air+FixedWing,CallSign=Viper11,Coalition=U.S.\n",
                "#2.0\n",
                "a1,T=||||||501200|500000|90\n",
            );
            sock.write_all(payload.as_bytes()).unwrap();

            // Read client handshake terminated by `\0`.
            let mut client_hs = Vec::new();
            let mut b = [0u8; 1];
            while sock.read(&mut b).unwrap_or(0) == 1 && b[0] != 0 {
                client_hs.push(b[0]);
            }
            let text = String::from_utf8(client_hs).unwrap();
            assert!(text.starts_with("XtraLib.Stream.0\nTacview.RealTimeTelemetry.0\norng\n0"));
            // Keep socket open briefly so client observes Connected state, then close cleanly.
            std::thread::sleep(Duration::from_millis(120));
        });

        let mut session = LiveSession::connect(LiveConfig {
            host: "127.0.0.1".into(),
            port,
            password: String::new(),
            client_name: "orng".into(),
            max_retries: 1,
            retry_delay: Duration::from_millis(50),
            connect_timeout: Duration::from_secs(2),
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            session.tick();
            if session.world().entities().len() == 1
                && session.world().entities().kinematics()[0].pos[0] == 501_200.0
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(session.world().entities().len(), 1);
        assert_eq!(session.world().entities().kinematics()[0].pos, [501_200.0, 500_000.0]);
        assert_eq!(
            session.world().str(session.world().globals().reference_time),
            "2026-01-01T12:00:00Z"
        );
        assert!(session.status().lines_read >= 6);

        session.disconnect();
        server.join().unwrap();
    }
}
