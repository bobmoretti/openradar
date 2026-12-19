//! Standalone Tacview Real-Time Telemetry (TRTT) server with the `orng-inspector` TUI.
//!
//! ```text
//! cargo run -p trtt-server                              # TUI + TRTT server on :42674
//! cargo run -p trtt-server -- mission.zip.acmi --speed 4
//! cargo run -p trtt-server -- --no-tui --password secret --loop
//! ```

mod server;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::{Duration, Instant},
};

use clap::Parser;
use orng_assets::{Progress, Store};
use orng_world::{DEFAULT_TRTT_PORT, Playback, Session};

use server::{LiveClock, ServerConfig, TrttServer};

const FRAME: Duration = Duration::from_micros(16_667);

#[derive(Parser)]
#[command(
    name = "trtt-server",
    about = "Standalone Tacview Real-Time Telemetry (TRTT) replay server with live inspector TUI"
)]
struct Cli {
    /// ACMI recording (.txt.acmi or .zip.acmi), or part of a recording's path in assets.toml.
    /// Defaults to the recording in assets.toml when omitted.
    recording: Option<String>,

    /// Interface address to bind (use 0.0.0.0 to accept LAN connections).
    #[arg(long, default_value = "127.0.0.1")]
    bind: String,

    /// TCP port to listen on (standard Tacview Real-Time Telemetry port is 42674).
    #[arg(short, long, default_value_t = DEFAULT_TRTT_PORT)]
    port: u16,

    /// Playback speed multiplier (1.0 = real time; 0 = unthrottled burst, implies --no-tui).
    #[arg(short, long, default_value_t = 1.0)]
    speed: f64,

    /// Fast-forward the recording to this simulation time (seconds) before pacing.
    #[arg(long, default_value_t = 0.0)]
    start_at: f64,

    /// Restart from the beginning of the recording when EOF is reached.
    #[arg(long = "loop")]
    loop_playback: bool,

    /// Optional TRTT password (verified with Tacview's CRC-64/WE UTF-16LE hash).
    #[arg(long, default_value = "")]
    password: String,

    /// Host banner sent to clients during the TRTT handshake.
    #[arg(long, default_value = "orng TRTT Test Server")]
    host_name: String,

    /// Drop each client socket after this many wall-clock seconds (for reconnect testing).
    #[arg(long)]
    disconnect_after: Option<f64>,

    /// Disable the interactive terminal inspector TUI and log connection events to stderr.
    #[arg(long)]
    no_tui: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if !cli.speed.is_finite() || cli.speed < 0.0 {
        eprintln!("trtt-server: --speed must be a finite number >= 0");
        return ExitCode::from(2);
    }
    if !cli.start_at.is_finite() || cli.start_at < 0.0 {
        eprintln!("trtt-server: --start-at must be a finite number >= 0");
        return ExitCode::from(2);
    }
    let disconnect_after = match cli.disconnect_after {
        Some(secs) if !secs.is_finite() || secs <= 0.0 => {
            eprintln!("trtt-server: --disconnect-after must be a finite number > 0");
            return ExitCode::from(2);
        }
        Some(secs) => Some(Duration::from_secs_f64(secs)),
        None => None,
    };

    let recording = match resolve_recording(cli.recording.as_deref()) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("trtt-server: {err}");
            return ExitCode::from(2);
        }
    };

    let bind_addr = format!("{}:{}", cli.bind, cli.port);
    if cli.no_tui || cli.speed == 0.0 {
        run_headless(&cli, recording, &bind_addr, disconnect_after)
    } else {
        run_tui(&cli, recording, &bind_addr, disconnect_after)
    }
}

fn run_tui(
    cli: &Cli,
    recording: PathBuf,
    bind_addr: &str,
    disconnect_after: Option<Duration>,
) -> ExitCode {
    let mut session = match Session::open(&recording) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("trtt-server: cannot open {}: {err}", recording.display());
            return ExitCode::FAILURE;
        }
    };
    session.set_speed(cli.speed);

    let clock = Arc::new(LiveClock::new());
    let server = match TrttServer::bind(
        bind_addr,
        ServerConfig {
            recording: recording.clone(),
            host_name: cli.host_name.clone(),
            password: cli.password.clone(),
            speed: cli.speed,
            start_at: cli.start_at,
            loop_playback: cli.loop_playback,
            disconnect_after,
            live_clock: Some(Arc::clone(&clock)),
            verbose: false,
        },
    ) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("trtt-server: failed to bind {bind_addr}: {err}");
            return ExitCode::FAILURE;
        }
    };
    let handle = match server.spawn_background() {
        Ok(h) => h,
        Err(err) => {
            eprintln!("trtt-server: failed to start server thread: {err}");
            return ExitCode::FAILURE;
        }
    };
    let addr = handle.addr();

    let mut inspector = match orng_inspector::spawn() {
        Ok(i) => i,
        Err(err) => {
            handle.shutdown();
            eprintln!("trtt-server: inspector: {err}");
            return ExitCode::FAILURE;
        }
    };

    let file_label = recording
        .file_name()
        .map_or_else(|| recording.display().to_string(), |n| n.to_string_lossy().into_owned());
    let auth_tag = if cli.password.is_empty() { "" } else { " [auth]" };
    let mut pending_start_seek = cli.start_at > 0.0;
    let mut last = Instant::now();

    loop {
        let now = Instant::now();
        let tick = session.tick(now - last);
        last = now;

        if pending_start_seek && session.seek(cli.start_at) {
            pending_start_seek = false;
        }

        let status = session.status();
        match status.playback {
            Playback::Playing | Playback::Paused => {
                clock.set_sim_time(status.sim_time);
                clock.set_ended(false);
            }
            Playback::Ended => {
                clock.set_sim_time(status.sim_time);
                if cli.loop_playback {
                    let speed = session.speed();
                    let paused = session.is_paused();
                    if let Ok(mut next) = Session::open(&recording) {
                        next.set_speed(speed);
                        next.set_paused(paused);
                        session = next;
                        pending_start_seek = cli.start_at > 0.0;
                        clock.restart();
                    }
                } else {
                    clock.set_ended(true);
                }
            }
            Playback::Starting | Playback::Failed(_) => {}
        }

        let clients = clock.connected_clients();
        let noun = if clients == 1 { "client" } else { "clients" };
        inspector.set_title(Some(format!(
            "TRTT {addr}{auth_tag} · {clients} {noun} · {file_label}"
        )));

        if !inspector.pump(&mut session, tick) {
            break;
        }
        session.world_mut().clear_dirty();
        let _ = session.world_mut().lock_edges();

        if let Some(rest) = FRAME.checked_sub(now.elapsed()) {
            std::thread::sleep(rest);
        }
    }

    handle.shutdown();
    match inspector.finish() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("trtt-server: inspector: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_headless(
    cli: &Cli,
    recording: PathBuf,
    bind_addr: &str,
    disconnect_after: Option<Duration>,
) -> ExitCode {
    if let Err(err) = orng_world::source::open(&recording) {
        eprintln!("trtt-server: cannot open {}: {err}", recording.display());
        return ExitCode::FAILURE;
    }

    let server = match TrttServer::bind(
        bind_addr,
        ServerConfig {
            recording: recording.clone(),
            host_name: cli.host_name.clone(),
            password: cli.password.clone(),
            speed: cli.speed,
            start_at: cli.start_at,
            loop_playback: cli.loop_playback,
            disconnect_after,
            live_clock: None,
            verbose: true,
        },
    ) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("trtt-server: failed to bind {bind_addr}: {err}");
            return ExitCode::FAILURE;
        }
    };

    let addr = server
        .local_addr()
        .map_or_else(|_| bind_addr.to_owned(), |a| a.to_string());
    let speed_desc = if cli.speed == 0.0 {
        "unthrottled".to_owned()
    } else {
        format!("{}x", cli.speed)
    };
    let auth_desc = if cli.password.is_empty() {
        "none"
    } else {
        "password required"
    };
    eprintln!("trtt-server listening on {addr} (headless)");
    eprintln!("  recording : {}", recording.display());
    eprintln!(
        "  playback  : {speed_desc}, start_at={}s, loop={}, auth={auth_desc}",
        cli.start_at, cli.loop_playback
    );
    eprintln!("  connect   : cargo run -- --connect {addr}");
    eprintln!("Press Ctrl+C to stop.");

    server.serve_forever();
    ExitCode::SUCCESS
}

/// Resolves a file on disk if `arg` names one, otherwise searches `assets.toml` (fetching if needed).
fn resolve_recording(arg: Option<&str>) -> Result<PathBuf, String> {
    if let Some(a) = arg
        && Path::new(a).is_file()
    {
        return Ok(a.into());
    }
    let store = Store::discover()
        .or_else(|_| Store::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")))
        .map_err(|e| e.to_string())?;
    let asset = store.manifest().search(arg, ".acmi").map_err(|e| match arg {
        Some(q) => format!("{q:?} isn't a file, and {e}"),
        None => e.to_string(),
    })?;
    let mut report = |p: Progress| {
        if let Progress::Downloading { path, bytes } = p {
            let size = bytes.map_or(String::new(), |b| format!(" ({:.1} MB)", b as f64 / 1e6));
            eprintln!("fetching {path}{size}...");
        }
    };
    store.object(asset, &mut report).map_err(|e| e.to_string())
}
