//! Standalone Tacview Real-Time Telemetry (TRTT) server for testing live network clients.
//!
//! ```text
//! cargo trtt-server                              # serves the recording in assets.toml on :42674
//! cargo trtt-server mission.zip.acmi --speed 4   # 4x real-time playback
//! cargo trtt-server --password secret --loop     # authenticated looping stream
//! ```

mod server;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::Parser;
use orng_assets::{Progress, Store};
use orng_world::DEFAULT_TRTT_PORT;

use server::{ServerConfig, TrttServer};

#[derive(Parser)]
#[command(
    name = "trtt-server",
    about = "Standalone Tacview Real-Time Telemetry (TRTT) replay server for testing network clients"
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

    /// Playback speed multiplier (1.0 = real time, 0 = full-speed unthrottled burst).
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

    // Validate the recording opens cleanly before listening so path/zip errors surface immediately.
    if let Err(err) = orng_world::source::open(&recording) {
        eprintln!("trtt-server: cannot open {}: {err}", recording.display());
        return ExitCode::FAILURE;
    }

    let bind_addr = format!("{}:{}", cli.bind, cli.port);
    let config = ServerConfig {
        recording: recording.clone(),
        host_name: cli.host_name,
        password: cli.password.clone(),
        speed: cli.speed,
        start_at: cli.start_at,
        loop_playback: cli.loop_playback,
        disconnect_after,
        verbose: true,
    };

    let server = match TrttServer::bind(&bind_addr, config) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("trtt-server: failed to bind {bind_addr}: {err}");
            return ExitCode::FAILURE;
        }
    };

    let addr = server
        .local_addr()
        .map_or(bind_addr, |a| a.to_string());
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
    eprintln!("trtt-server listening on {addr}");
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
