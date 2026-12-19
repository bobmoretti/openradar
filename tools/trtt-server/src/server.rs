//! Standalone Tacview Real-Time Telemetry (`XtraLib.Stream.0` / `Tacview.RealTimeTelemetry.0`)
//! server that parses an ACMI recording via [`orng_acmi`] + [`orng_world::source`] and streams it
//! over TCP with real-time pacing, password auth, start-time fast-forward, looping, and optional
//! fault-injection disconnects.

use std::{
    io::{self, BufWriter, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use orng_acmi::{Lines, Record, parse_line};
use orng_world::live::tacview_password_hash;

const HANDSHAKE_MAX_BYTES: usize = 4096;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const ACCEPT_POLL: Duration = Duration::from_millis(50);
const CLOCK_POLL: Duration = Duration::from_millis(16);

/// Shared simulation clock driven by a host [`orng_world::Session`] (e.g. the `orng-inspector`
/// TUI) so every connected TRTT client stays in lockstep with pause, speed changes, and late-join
/// fast-forward catchup.
#[derive(Debug)]
pub struct LiveClock {
    sim_time_bits: AtomicU64,
    generation: AtomicU64,
    connected_clients: AtomicU64,
    ended: AtomicBool,
}

impl Default for LiveClock {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveClock {
    pub fn new() -> Self {
        Self {
            sim_time_bits: AtomicU64::new(f64::NEG_INFINITY.to_bits()),
            generation: AtomicU64::new(0),
            connected_clients: AtomicU64::new(0),
            ended: AtomicBool::new(false),
        }
    }

    pub fn set_sim_time(&self, sim_time: f64) {
        self.sim_time_bits.store(sim_time.to_bits(), Ordering::Release);
    }

    pub fn sim_time(&self) -> f64 {
        f64::from_bits(self.sim_time_bits.load(Ordering::Acquire))
    }

    pub fn set_ended(&self, ended: bool) {
        self.ended.store(ended, Ordering::Release);
    }

    pub fn is_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Signals connected clients that the host restarted the recording from the beginning.
    pub fn restart(&self) {
        self.ended.store(false, Ordering::Release);
        self.sim_time_bits
            .store(f64::NEG_INFINITY.to_bits(), Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn connected_clients(&self) -> u64 {
        self.connected_clients.load(Ordering::Acquire)
    }
}

struct ClientGuard<'a> {
    clock: Option<&'a LiveClock>,
}

impl<'a> ClientGuard<'a> {
    fn new(clock: Option<&'a LiveClock>) -> Self {
        if let Some(c) = clock {
            c.connected_clients.fetch_add(1, Ordering::AcqRel);
        }
        Self { clock }
    }
}

impl Drop for ClientGuard<'_> {
    fn drop(&mut self) {
        if let Some(c) = self.clock {
            c.connected_clients.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub recording: PathBuf,
    pub host_name: String,
    pub password: String,
    /// Playback speed multiplier (`1.0` = real time, `0.0` = unthrottled burst) when `live_clock`
    /// is `None`.
    pub speed: f64,
    /// Fast-forward recording without sleeping until this simulation time (seconds) when
    /// `live_clock` is `None`.
    pub start_at: f64,
    /// Restart from the beginning of the recording on EOF.
    pub loop_playback: bool,
    /// Optional wall-clock limit after which each client socket is dropped (reconnect testing).
    pub disconnect_after: Option<Duration>,
    /// Optional host simulation clock for lockstep broadcasting (e.g. driven by `orng-inspector`).
    pub live_clock: Option<Arc<LiveClock>>,
    /// Print connection and stream events to stderr.
    pub verbose: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHandshake {
    pub client_name: String,
    pub password_hash: String,
}

/// Parses a `\0`-terminated TRTT client handshake.
pub fn parse_client_handshake(raw: &str) -> Result<ClientHandshake, String> {
    let mut lines = raw.lines();
    let proto_low = lines.next().unwrap_or_default().trim();
    let proto_high = lines.next().unwrap_or_default().trim();
    if proto_low != "XtraLib.Stream.0" || proto_high != "Tacview.RealTimeTelemetry.0" {
        return Err(format!(
            "unexpected client handshake header: {proto_low:?} / {proto_high:?}"
        ));
    }
    let client_name = lines.next().unwrap_or("unknown").trim();
    let password_hash = lines.next().unwrap_or("0").trim();
    Ok(ClientHandshake {
        client_name: if client_name.is_empty() {
            "unknown".to_owned()
        } else {
            client_name.to_owned()
        },
        password_hash: password_hash.to_owned(),
    })
}

pub fn build_server_handshake(host_name: &str) -> Vec<u8> {
    let name = if host_name.trim().is_empty() {
        "orng TRTT Server"
    } else {
        host_name.trim()
    };
    format!("XtraLib.Stream.0\nTacview.RealTimeTelemetry.0\n{name}\n\0").into_bytes()
}

pub fn verify_password(expected_password: &str, client_hash: &str) -> bool {
    if expected_password.is_empty() {
        return true;
    }
    let expected_hash = tacview_password_hash(expected_password);
    client_hash.trim().eq_ignore_ascii_case(&expected_hash)
}

/// Bound TRTT server ready to accept clients in the foreground or on a background thread.
pub struct TrttServer {
    listener: TcpListener,
    config: Arc<ServerConfig>,
    stop: Arc<AtomicBool>,
    next_client_id: Arc<AtomicU64>,
}

/// Handle to a background [`TrttServer`] (useful for integration tests).
#[allow(dead_code)]
pub struct ServerHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[allow(dead_code)]
impl ServerHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl TrttServer {
    pub fn bind(addr: &str, config: ServerConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            config: Arc::new(config),
            stop: Arc::new(AtomicBool::new(false)),
            next_client_id: Arc::new(AtomicU64::new(1)),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Runs the accept loop on the current thread until stopped.
    pub fn serve_forever(self) {
        accept_loop(self.listener, self.config, self.stop, self.next_client_id);
    }

    /// Spawns the accept loop on a background thread (stops cleanly when handle is dropped).
    #[allow(dead_code)]
    pub fn spawn_background(self) -> io::Result<ServerHandle> {
        let addr = self.listener.local_addr()?;
        let stop = Arc::clone(&self.stop);
        let worker_stop = Arc::clone(&self.stop);
        let thread = std::thread::Builder::new()
            .name("trtt-server".into())
            .spawn(move || accept_loop(self.listener, self.config, worker_stop, self.next_client_id))?;
        Ok(ServerHandle {
            addr,
            stop,
            thread: Some(thread),
        })
    }
}

fn accept_loop(
    listener: TcpListener,
    config: Arc<ServerConfig>,
    stop: Arc<AtomicBool>,
    next_client_id: Arc<AtomicU64>,
) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, peer)) => {
                let id = next_client_id.fetch_add(1, Ordering::Relaxed);
                let cfg = Arc::clone(&config);
                let stop_flag = Arc::clone(&stop);
                let _ = std::thread::Builder::new()
                    .name(format!("trtt-client-{id}"))
                    .spawn(move || handle_client(id, stream, peer, &cfg, &stop_flag));
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL);
            }
            Err(err) => {
                if config.verbose {
                    eprintln!("[server] accept error: {err}");
                }
                std::thread::sleep(ACCEPT_POLL);
            }
        }
    }
}

fn handle_client(
    id: u64,
    mut stream: TcpStream,
    peer: SocketAddr,
    config: &ServerConfig,
    stop: &AtomicBool,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));

    let client = match perform_server_handshake(&mut stream, config) {
        Ok(c) => c,
        Err(err) => {
            if config.verbose {
                eprintln!("[#{id} {peer}] handshake rejected: {err}");
            }
            return;
        }
    };

    let _guard = ClientGuard::new(config.live_clock.as_deref());

    if config.verbose {
        eprintln!(
            "[#{id} {peer}] connected (client={:?}, speed={}x, start_at={}s)",
            client.client_name, config.speed, config.start_at
        );
    }

    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let started = Instant::now();
    let mut writer = BufWriter::with_capacity(1 << 15, stream);
    let mut pass = 0u64;

    loop {
        pass += 1;
        let expected_gen = config
            .live_clock
            .as_deref()
            .map_or(0, LiveClock::generation);
        match stream_recording_once(&mut writer, config, stop, started, expected_gen) {
            Ok(StreamEnd::Eof { frames, lines }) => {
                if config.verbose {
                    eprintln!(
                        "[#{id} {peer}] pass {pass} finished ({frames} frames, {lines} lines)"
                    );
                }
                if let Some(clock) = config.live_clock.as_deref() {
                    if !config.loop_playback {
                        break;
                    }
                    // Wait for the host TUI session to restart before streaming the next pass.
                    if !wait_for_generation_change(clock, expected_gen, stop, config.disconnect_after.map(|d| started + d)) {
                        break;
                    }
                    continue;
                }
                if !config.loop_playback || stop.load(Ordering::Acquire) {
                    break;
                }
                if !sleep_cancelable(Duration::from_millis(100), stop, None) {
                    break;
                }
            }
            Ok(StreamEnd::Restart) => continue,
            Ok(StreamEnd::Stopped(reason)) => {
                if config.verbose {
                    eprintln!("[#{id} {peer}] stopped ({reason})");
                }
                break;
            }
            Err(err) => {
                if config.verbose {
                    eprintln!("[#{id} {peer}] disconnected ({err})");
                }
                break;
            }
        }
    }
}

fn perform_server_handshake(
    stream: &mut TcpStream,
    config: &ServerConfig,
) -> Result<ClientHandshake, String> {
    let server_msg = build_server_handshake(&config.host_name);
    stream
        .write_all(&server_msg)
        .and_then(|()| stream.flush())
        .map_err(|e| format!("sending server handshake: {e}"))?;

    let mut raw = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => return Err("client closed connection during handshake".into()),
            Ok(_) => {
                if byte[0] == 0 {
                    break;
                }
                if raw.len() >= HANDSHAKE_MAX_BYTES {
                    return Err("client handshake exceeded 4 KB without terminator".into());
                }
                raw.push(byte[0]);
            }
            Err(err) => return Err(format!("reading client handshake: {err}")),
        }
    }

    let text = String::from_utf8_lossy(&raw);
    let client = parse_client_handshake(&text)?;
    if !verify_password(&config.password, &client.password_hash) {
        return Err(format!("invalid password hash from {:?}", client.client_name));
    }
    Ok(client)
}

enum StreamEnd {
    Eof { frames: u64, lines: u64 },
    Restart,
    Stopped(&'static str),
}

enum WaitOutcome {
    Ready,
    Restart,
    Stopped(&'static str),
}

fn stream_recording_once(
    writer: &mut BufWriter<TcpStream>,
    config: &ServerConfig,
    stop: &AtomicBool,
    session_start: Instant,
    expected_gen: u64,
) -> io::Result<StreamEnd> {
    let reader = orng_world::source::open(&config.recording)?;
    let mut lines = Lines::new(reader);

    let deadline = config.disconnect_after.map(|d| session_start + d);
    let mut pace_origin: Option<(Instant, f64)> = None;
    let mut frame_count = 0u64;
    let mut line_count = 0u64;

    while let Some(raw_line) = lines.next_line()? {
        if stop.load(Ordering::Acquire) {
            return Ok(StreamEnd::Stopped("server shutting down"));
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Ok(StreamEnd::Stopped("disconnect-after timer reached"));
        }

        let line = if line_count == 0 {
            raw_line.trim_start_matches('\u{feff}')
        } else {
            raw_line
        };
        if line.is_empty() {
            continue;
        }

        if let Ok(Some(Record::Frame(sim_time))) = parse_line(line) {
            // Flush the completed previous frame before sleeping for the next timestamp.
            writer.flush()?;
            frame_count += 1;

            if let Some(clock) = config.live_clock.as_deref() {
                match wait_for_live_clock(clock, sim_time, expected_gen, stop, deadline) {
                    WaitOutcome::Ready => {}
                    WaitOutcome::Restart => return Ok(StreamEnd::Restart),
                    WaitOutcome::Stopped(reason) => return Ok(StreamEnd::Stopped(reason)),
                }
            } else if config.speed > 0.0 && sim_time >= config.start_at {
                let (wall0, sim0) = *pace_origin.get_or_insert_with(|| (Instant::now(), sim_time));
                let delta_sim = (sim_time - sim0).max(0.0);
                let target_wall = wall0 + Duration::from_secs_f64(delta_sim / config.speed);
                if let Some(wait) = target_wall.checked_duration_since(Instant::now())
                    && !sleep_cancelable(wait, stop, deadline)
                {
                    let reason = if stop.load(Ordering::Acquire) {
                        "server shutting down"
                    } else {
                        "disconnect-after timer reached"
                    };
                    return Ok(StreamEnd::Stopped(reason));
                }
            }
        }

        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
        line_count += 1;
    }

    writer.flush()?;
    Ok(StreamEnd::Eof {
        frames: frame_count,
        lines: line_count,
    })
}

fn wait_for_live_clock(
    clock: &LiveClock,
    target_sim: f64,
    expected_gen: u64,
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> WaitOutcome {
    loop {
        if stop.load(Ordering::Acquire) {
            return WaitOutcome::Stopped("server shutting down");
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return WaitOutcome::Stopped("disconnect-after timer reached");
        }
        if clock.generation() != expected_gen {
            return WaitOutcome::Restart;
        }
        if clock.sim_time() >= target_sim || clock.is_ended() {
            return WaitOutcome::Ready;
        }
        std::thread::sleep(CLOCK_POLL);
    }
}

fn wait_for_generation_change(
    clock: &LiveClock,
    expected_gen: u64,
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> bool {
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return false;
        }
        if clock.generation() != expected_gen {
            return true;
        }
        std::thread::sleep(CLOCK_POLL);
    }
}

fn sleep_cancelable(duration: Duration, stop: &AtomicBool, deadline: Option<Instant>) -> bool {
    let target = Instant::now() + duration;
    let end = deadline.map_or(target, |d| target.min(d));
    while Instant::now() < end {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let rem = end.saturating_duration_since(Instant::now());
        std::thread::sleep(rem.min(Duration::from_millis(50)));
    }
    if stop.load(Ordering::Acquire) {
        return false;
    }
    deadline.is_none_or(|d| Instant::now() < d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use orng_world::{LiveConfig, LiveSession, LiveState};

    fn write_temp_acmi(name: &str, body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("orng-trtt-server-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn streams_acmi_file_to_live_session_with_password_auth() {
        let acmi = concat!(
            "\u{feff}FileType=text/acmi/tacview\n",
            "FileVersion=2.2\n",
            "0,ReferenceTime=2026-06-01T08:00:00Z,ReferenceLongitude=0,ReferenceLatitude=0\n",
            "#0.0\n",
            "1a,T=0|0|7000|0|0|0|100000|200000|90,Type=Air+FixedWing,CallSign=Viper11,Coalition=U.S.\n",
            "#1.0\n",
            "1a,T=||||||101500|200000|90\n",
        );
        let path = write_temp_acmi("auth.txt.acmi", acmi);

        let server = TrttServer::bind(
            "127.0.0.1:0",
            ServerConfig {
                recording: path.clone(),
                host_name: "Test BMS Host".into(),
                password: "falcon-secret".into(),
                speed: 0.0,
                start_at: 0.0,
                loop_playback: false,
                disconnect_after: None,
                live_clock: None,
                verbose: false,
            },
        )
        .unwrap()
        .spawn_background()
        .unwrap();

        let port = server.addr().port();

        // 1. Valid password receives full world state.
        let mut session = LiveSession::connect(LiveConfig {
            host: "127.0.0.1".into(),
            port,
            password: "falcon-secret".into(),
            client_name: "orng-test".into(),
            max_retries: 1,
            retry_delay: Duration::from_millis(50),
            connect_timeout: Duration::from_secs(2),
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            session.tick();
            if session.world().entities().len() == 1
                && session.world().entities().kinematics()[0].pos[0] == 101_500.0
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(session.world().entities().len(), 1);
        assert_eq!(
            session.world().entities().kinematics()[0].pos,
            [101_500.0, 200_000.0]
        );
        session.disconnect();

        // 2. Wrong password is rejected cleanly without receiving entities.
        let mut bad = LiveSession::connect(LiveConfig {
            host: "127.0.0.1".into(),
            port,
            password: "wrong-password".into(),
            client_name: "orng-bad".into(),
            max_retries: 1,
            retry_delay: Duration::from_millis(50),
            connect_timeout: Duration::from_secs(2),
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            bad.tick();
            if matches!(
                bad.status().state,
                LiveState::Disconnected(_) | LiveState::Failed(_)
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(bad.world().entities().len(), 0);
        bad.disconnect();

        server.shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn start_at_fast_forwards_initial_frames_then_paces() {
        let acmi = concat!(
            "FileType=text/acmi/tacview\n",
            "FileVersion=2.2\n",
            "0,ReferenceTime=2026-06-01T08:00:00Z\n",
            "#0.0\n",
            "10,T=0|0|5000|0|0|0|1000|2000|0,Type=Air+FixedWing,CallSign=Ghost1\n",
            "#10.0\n",
            "10,T=||||||5000|2000|0\n",
            "#10.05\n",
            "10,T=||||||5100|2000|0\n",
        );
        let path = write_temp_acmi("fast_forward.txt.acmi", acmi);

        let server = TrttServer::bind(
            "127.0.0.1:0",
            ServerConfig {
                recording: path.clone(),
                host_name: "FastForward Test".into(),
                password: String::new(),
                speed: 1.0,
                start_at: 10.0,
                loop_playback: false,
                disconnect_after: None,
                live_clock: None,
                verbose: false,
            },
        )
        .unwrap()
        .spawn_background()
        .unwrap();

        let started = Instant::now();
        let mut session = LiveSession::connect(LiveConfig {
            host: "127.0.0.1".into(),
            port: server.addr().port(),
            password: String::new(),
            client_name: "orng-ff".into(),
            max_retries: 1,
            retry_delay: Duration::from_millis(50),
            connect_timeout: Duration::from_secs(2),
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            session.tick();
            if session.world().entities().len() == 1
                && session.world().entities().kinematics()[0].pos[0] == 5100.0
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        // Reaching t=10.05 should take ~50ms (NOT 10 seconds!).
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(session.world().entities().kinematics()[0].pos[0], 5100.0);

        session.disconnect();
        server.shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn live_clock_tracks_host_timeline_and_catches_up_late_joiners() {
        let acmi = concat!(
            "FileType=text/acmi/tacview\n",
            "FileVersion=2.2\n",
            "0,ReferenceTime=2026-06-01T08:00:00Z\n",
            "#0.0\n",
            "20,T=0|0|5000|0|0|0|1000|2000|0,Type=Air+FixedWing,CallSign=Eagle1\n",
            "#10.0\n",
            "20,T=||||||5000|2000|0\n",
            "#20.0\n",
            "20,T=||||||9000|2000|0\n",
        );
        let path = write_temp_acmi("live_clock.txt.acmi", acmi);
        let clock = Arc::new(LiveClock::new());
        // Host starts mid-mission at t=10.0s (paused).
        clock.set_sim_time(10.0);

        let server = TrttServer::bind(
            "127.0.0.1:0",
            ServerConfig {
                recording: path.clone(),
                host_name: "TUI Live Host".into(),
                password: String::new(),
                speed: 1.0,
                start_at: 0.0,
                loop_playback: false,
                disconnect_after: None,
                live_clock: Some(Arc::clone(&clock)),
                verbose: false,
            },
        )
        .unwrap()
        .spawn_background()
        .unwrap();

        let mut session = LiveSession::connect(LiveConfig {
            host: "127.0.0.1".into(),
            port: server.addr().port(),
            password: String::new(),
            client_name: "orng-late".into(),
            max_retries: 1,
            retry_delay: Duration::from_millis(50),
            connect_timeout: Duration::from_secs(2),
        })
        .unwrap();

        // Client immediately catches up to t=10.0 (pos=5000) and stops before t=20.0 (pos=9000).
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            session.tick();
            if session.world().entities().len() == 1
                && session.world().entities().kinematics()[0].pos[0] == 5000.0
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(clock.connected_clients(), 1);
        assert_eq!(session.world().entities().kinematics()[0].pos[0], 5000.0);

        // Briefly verify t=20.0 is NOT sent while the host clock is paused at 10.0.
        std::thread::sleep(Duration::from_millis(60));
        session.tick();
        assert_eq!(session.world().entities().kinematics()[0].pos[0], 5000.0);

        // Advance host clock to 20.0 -> client receives pos=9000 immediately.
        clock.set_sim_time(20.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            session.tick();
            if session.world().entities().kinematics()[0].pos[0] == 9000.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(session.world().entities().kinematics()[0].pos[0], 9000.0);

        session.disconnect();
        server.shutdown();
        let _ = std::fs::remove_file(path);
    }
}
