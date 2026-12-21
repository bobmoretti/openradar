//! Live Tacview Real-Time Telemetry (`XtraLib.Stream.0` / `Tacview.RealTimeTelemetry.0`) client.
//!
//! Connects over TCP in a background worker thread, performs the Tacview handshake (with
//! CRC-64/WE UTF-16LE password hashing when a password is supplied), and streams parsed
//! [`OwnedRecord`]s through a lock-free ring buffer into a [`World`].

use std::{
    collections::VecDeque,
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

use crate::{
    MotionSmoother, World,
    session::{QUEUE_CAPACITY, TickStats},
};

/// Minimum adaptive jitter/interpolation buffer for live TRTT streams (seconds).
const LIVE_MIN_BUFFER_S: f64 = 0.18;
/// Maximum adaptive jitter/interpolation buffer for live TRTT streams (seconds).
const LIVE_MAX_BUFFER_S: f64 = 0.90;
/// Short capped extrapolation fallback (seconds) while awaiting a slightly late live packet.
const LIVE_MAX_EXTRAP_S: f32 = 0.40;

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

/// Adaptive live jitter-buffer and interpolation state (allocated only when smoothing is enabled).
struct LiveSmoothState {
    smoother: MotionSmoother,
    lookahead: VecDeque<(f64, OwnedRecord)>,
    stream_time: f64,
    latest_frame_t: Option<f64>,
    render_time: Option<f64>,
    last_tick: Instant,
    last_frame_wall: Instant,
    ewma_frame_dt: f64,
    rate_window_wall: Instant,
    rate_window_sim: Option<f64>,
    est_sim_rate: f64,
}

impl LiveSmoothState {
    fn new(now: Instant) -> Self {
        Self {
            smoother: MotionSmoother::new(),
            lookahead: VecDeque::new(),
            stream_time: f64::NEG_INFINITY,
            latest_frame_t: None,
            render_time: None,
            last_tick: now,
            last_frame_wall: now,
            ewma_frame_dt: 0.25,
            rate_window_wall: now,
            rate_window_sim: None,
            est_sim_rate: 1.0,
        }
    }

    fn reset(&mut self, world: &mut World, now: Instant) {
        self.lookahead.clear();
        self.stream_time = f64::NEG_INFINITY;
        self.latest_frame_t = None;
        self.render_time = None;
        self.last_tick = now;
        self.last_frame_wall = now;
        self.ewma_frame_dt = 0.25;
        self.rate_window_wall = now;
        self.rate_window_sim = None;
        self.est_sim_rate = 1.0;
        self.smoother.reset(world, 0.0);
    }
}

/// Live Tacview Real-Time Telemetry session owning a [`World`] updated by a background reader.
pub struct LiveSession {
    endpoint: String,
    world: World,
    queue: Consumer<LiveEvent>,
    smooth: Option<Box<LiveSmoothState>>,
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
            smooth: None,
            worker: Some(worker),
            shared,
        })
    }

    /// Enables adaptive lookahead interpolation (with short capped extrapolation fallback) so
    /// [`World::display_kinematics`] moves smoothly between discrete live TRTT updates.
    pub fn enable_smoothing(&mut self) {
        if self.smooth.is_none() {
            let now = Instant::now();
            let mut state = Box::new(LiveSmoothState::new(now));
            if !self.world.entities().is_empty() {
                let t = self.world.time();
                state.stream_time = t;
                state.latest_frame_t = Some(t);
                state.render_time = Some(t);
                state.smoother.reset(&mut self.world, t);
            }
            self.smooth = Some(state);
        }
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    /// Applies every record received from the live stream since the last tick (or advances the
    /// adaptive lookahead interpolation buffer when smoothing is enabled).
    pub fn tick(&mut self) -> TickStats {
        let now = Instant::now();
        let dt = self
            .smooth
            .as_ref()
            .map_or(Duration::ZERO, |s| now.saturating_duration_since(s.last_tick));
        self.tick_at(dt, now)
    }

    /// Advances the live session using an explicit wall-clock step (useful for deterministic tests).
    pub fn tick_at(&mut self, dt: Duration, now_wall: Instant) -> TickStats {
        let start = Instant::now();
        let Some(mut smooth) = self.smooth.take() else {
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
            return TickStats {
                applied,
                apply_time: start.elapsed(),
            };
        };

        smooth.last_tick = now_wall;

        // 1. Drain all newly received TCP events into the flat lookahead queue.
        let mut prev_lookahead_len = smooth.lookahead.len();
        let mut first_buffered_t: Option<f64> = None;
        while let Ok(event) = self.queue.pop() {
            match event {
                LiveEvent::ResetWorld => {
                    self.world = World::new();
                    smooth.reset(&mut self.world, now_wall);
                    prev_lookahead_len = 0;
                    first_buffered_t = None;
                }
                LiveEvent::Record(record) => {
                    if let OwnedRecord::Frame(t) = record {
                        if let Some(prev) = smooth.latest_frame_t {
                            let frame_dt = t - prev;
                            if frame_dt > 0.005 && frame_dt <= 3.0 {
                                smooth.ewma_frame_dt =
                                    smooth.ewma_frame_dt * 0.85 + frame_dt * 0.15;
                            }
                        }
                        if smooth.latest_frame_t.is_none_or(|prev| t > prev) {
                            smooth.last_frame_wall = now_wall;
                            if let Some(win_sim) = smooth.rate_window_sim {
                                let wall_span = now_wall
                                    .saturating_duration_since(smooth.rate_window_wall)
                                    .as_secs_f64();
                                if wall_span >= 0.75 {
                                    let sim_span = t - win_sim;
                                    if sim_span > 0.0 {
                                        let raw_rate = sim_span / wall_span;
                                        smooth.est_sim_rate = if (0.90..=1.10).contains(&raw_rate) {
                                            1.0
                                        } else {
                                            (smooth.est_sim_rate * 0.7 + raw_rate * 0.3)
                                                .clamp(0.25, 64.0)
                                        };
                                    }
                                    smooth.rate_window_wall = now_wall;
                                    smooth.rate_window_sim = Some(t);
                                }
                            } else {
                                smooth.rate_window_wall = now_wall;
                                smooth.rate_window_sim = Some(t);
                            }
                            smooth.latest_frame_t = Some(t);
                        }
                        if first_buffered_t.is_none() {
                            first_buffered_t = Some(t);
                        }
                        smooth.stream_time = t;
                    }
                    let t = smooth.stream_time;
                    smooth.lookahead.push_back((t, record));
                }
            }
        }

        // 2. Advance the smooth live playback clock with gentle PLL slew toward the adaptive
        //    jitter buffer target, freezing cleanly if the live host pauses.
        let dt_s = dt.as_secs_f64().min(0.25);
        let target_delay = (smooth.ewma_frame_dt * 1.5).clamp(LIVE_MIN_BUFFER_S, LIVE_MAX_BUFFER_S)
            * smooth.est_sim_rate;
        let wall_since_frame = now_wall
            .saturating_duration_since(smooth.last_frame_wall)
            .as_secs_f64();
        let stall_threshold = (smooth.ewma_frame_dt * 2.5).max(1.2);
        let stream_stalled = wall_since_frame > stall_threshold;

        if let Some(latest) = smooth.latest_frame_t {
            match &mut smooth.render_time {
                None => {
                    let first = first_buffered_t.unwrap_or(latest);
                    let start_t = if latest - first > 2.5 * smooth.est_sim_rate {
                        (latest - target_delay).max(first)
                    } else {
                        first
                    };
                    smooth.render_time = Some(start_t);
                }
                Some(rt) => {
                    let lead = latest - *rt;
                    if lead > target_delay + 2.5 * smooth.est_sim_rate || lead < -5.0 {
                        *rt = latest - target_delay;
                    } else if lead > 0.0 {
                        let err = (lead - target_delay) / smooth.est_sim_rate.max(0.25);
                        let slew = (1.0 + err * 0.65).clamp(0.75, 1.25);
                        *rt += dt_s * smooth.est_sim_rate * slew;
                        if stream_stalled {
                            *rt = rt.min(latest);
                        }
                    } else if !stream_stalled {
                        let max_rt = latest + LIVE_MAX_EXTRAP_S as f64 * smooth.est_sim_rate;
                        *rt = (*rt + dt_s * smooth.est_sim_rate).min(max_rt);
                    }
                }
            }
        }

        // 3. Apply every record whose timestamp is now due (`<= render_time`, plus `-inf` headers).
        let mut applied = 0;
        let cutoff = smooth.render_time.unwrap_or(f64::NEG_INFINITY);
        while let Some((t, _)) = smooth.lookahead.front() {
            if *t > cutoff {
                break;
            }
            if let Some((_, record)) = smooth.lookahead.pop_front() {
                self.world.apply_owned(&record);
                applied += 1;
            }
        }

        // 4. Sync smoother with authoritative world state, ingest newly arrived future records
        //    (after all due records have been applied so partial `T=` deltas resolve cleanly),
        //    and run the L1 hot evaluation loop.
        let new_start = prev_lookahead_len.saturating_sub(applied);
        if let Some(rt) = smooth.render_time {
            smooth.smoother.sync_world(
                &mut self.world,
                rt,
                smooth.lookahead.range(..new_start).map(|(t, rec)| (*t, rec)),
            );
            for (t, rec) in smooth.lookahead.range(new_start..) {
                if *t > rt {
                    smooth.smoother.ingest_lookahead(&self.world, *t, rec);
                }
            }
            let max_extrap_s = if stream_stalled {
                0.0
            } else {
                LIVE_MAX_EXTRAP_S
            };
            smooth.smoother.evaluate(&mut self.world, rt, max_extrap_s);
        }

        self.smooth = Some(smooth);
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

    #[test]
    fn smoothed_live_session_interpolates_between_streamed_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let payload = concat!(
                "XtraLib.Stream.0\nTacview.RealTimeTelemetry.0\nHost SmoothBMS\n\0",
                "FileType=text/acmi/tacview\n",
                "FileVersion=2.2\n",
                "0,ReferenceTime=2026-01-01T12:00:00Z,ReferenceLongitude=0,ReferenceLatitude=0\n",
                "#1.0\n",
                "a1,T=0|0|7620|0|0|0|500000|500000|90,Type=Air+FixedWing,CallSign=Viper11,Coalition=U.S.\n",
                "#2.0\n",
                "a1,T=||||||501000|500000|90\n",
            );
            sock.write_all(payload.as_bytes()).unwrap();

            let mut b = [0u8; 1];
            while sock.read(&mut b).unwrap_or(0) == 1 && b[0] != 0 {}
            std::thread::sleep(Duration::from_millis(150));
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
        session.enable_smoothing();

        let base = Instant::now();
        let deadline = base + Duration::from_secs(5);
        while Instant::now() < deadline {
            session.tick_at(Duration::ZERO, base);
            if session.world().entities().len() == 1 && session.status().lines_read >= 6 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        session.world_mut().clear_dirty();
        assert_eq!(session.world().entities().len(), 1);
        assert_eq!(session.world().display_kinematics()[0].pos[0], 500_000.0);

        // Advance smoothly into the [1.0 .. 2.0] interval: position moves strictly between 500_000 and 501_000.
        session.tick_at(Duration::from_millis(250), base + Duration::from_millis(250));
        session.world_mut().clear_dirty();
        let x = session.world().display_kinematics()[0].pos[0];
        assert!(
            x > 500_050.0 && x < 500_950.0,
            "expected smooth intermediate live x between 500000 and 501000, got {x}"
        );

        session.disconnect();
        server.join().unwrap();
    }
}
