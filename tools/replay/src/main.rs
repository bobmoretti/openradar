//! Plays an ACMI recording headlessly with the inspector TUI.
//!
//! `cargo run -p replay -- path/to/recording.zip.acmi`

use std::{
    process::ExitCode,
    time::{Duration, Instant},
};

use orng_world::Session;

const FRAME: Duration = Duration::from_micros(16_667);

fn main() -> ExitCode {
    let Some(path) = std::env::args_os().nth(1) else {
        eprintln!("usage: replay <recording.acmi | recording.zip.acmi>");
        return ExitCode::from(2);
    };
    let mut session = match Session::open(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{}: {e}", path.to_string_lossy());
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
