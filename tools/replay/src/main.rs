//! Plays an ACMI recording headlessly with the inspector TUI.
//!
//! ```text
//! cargo replay                 the only recording in assets.toml
//! cargo replay tacview         a recording in assets.toml whose path contains "tacview"
//! cargo replay some/file.acmi  any file on disk
//! ```
//!
//! Recordings from assets.toml are downloaded on first use.

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use orng_assets::{Progress, Store};
use orng_world::Session;

const FRAME: Duration = Duration::from_micros(16_667);

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    let path = match resolve(arg.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("replay: {e}");
            return ExitCode::from(2);
        }
    };
    let mut session = match Session::open(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let mut inspector = match orng_inspector::spawn() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("inspector: {e}");
            return ExitCode::FAILURE;
        }
    };

    // This thread owns the session: tick, serve the inspector, then consume the change tracking
    // (a renderer would do that in the graphical app).
    let mut last = Instant::now();
    loop {
        let now = Instant::now();
        let tick = session.tick(now - last);
        last = now;
        if !inspector.pump(&mut session, tick) {
            break;
        }
        session.world_mut().clear_dirty();
        let _ = session.world_mut().lock_edges();
        if let Some(rest) = FRAME.checked_sub(now.elapsed()) {
            std::thread::sleep(rest);
        }
    }

    match inspector.finish() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("inspector: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A file on disk if `arg` names one, otherwise a recording from assets.toml (fetched if needed).
fn resolve(arg: Option<&str>) -> Result<PathBuf, String> {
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
