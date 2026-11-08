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

use orng_assets::{Asset, Progress, Store};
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
    let asset = pick(&store.manifest().assets, arg)?;
    let mut report = |p: Progress| {
        if let Progress::Downloading { path, bytes } = p {
            let size = bytes.map_or(String::new(), |b| format!(" ({:.1} MB)", b as f64 / 1e6));
            eprintln!("fetching {path}{size}...");
        }
    };
    store.object(asset, &mut report).map_err(|e| e.to_string())
}

/// The recording (`*.acmi`) whose path contains `query`, case-insensitively. Without a query
/// there must be exactly one recording.
fn pick<'a>(assets: &'a [Asset], query: Option<&str>) -> Result<&'a Asset, String> {
    let needle = query.unwrap_or("").to_lowercase();
    let matches: Vec<&Asset> = assets
        .iter()
        .filter(|a| a.path.ends_with(".acmi") && a.path.to_lowercase().contains(&needle))
        .collect();
    let list = |assets: &[&Asset]| {
        assets.iter().map(|a| format!("\n  {}", a.path)).collect::<String>()
    };
    match (matches.as_slice(), query) {
        ([one], _) => Ok(one),
        ([], Some(q)) => {
            let all: Vec<&Asset> = assets.iter().filter(|a| a.path.ends_with(".acmi")).collect();
            Err(format!("{q:?} is neither a file nor a recording in assets.toml; recordings:{}", list(&all)))
        }
        ([], None) => Err("assets.toml has no recordings; pass a file path".into()),
        (many, _) => Err(format!("several recordings match; pass part of a name:{}", list(many))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(path: &str) -> Asset {
        Asset {
            path: path.into(),
            sha256: String::new(),
            size: 0,
            texture: false,
        }
    }

    #[test]
    fn picks_recordings_by_substring() {
        let one = [asset("maps/korea.png"), asset("test/tacview/flight.zip.acmi")];
        assert_eq!(pick(&one, None).unwrap().path, "test/tacview/flight.zip.acmi");
        assert_eq!(pick(&one, Some("TACVIEW")).unwrap().path, "test/tacview/flight.zip.acmi");
        assert!(pick(&one, Some("korea")).unwrap_err().contains("flight.zip.acmi"), "not a recording");

        let two = [asset("test/a/one.acmi"), asset("test/b/two.zip.acmi")];
        let err = pick(&two, None).unwrap_err();
        assert!(err.contains("one.acmi") && err.contains("two.zip.acmi"), "{err}");
        assert_eq!(pick(&two, Some("two")).unwrap().path, "test/b/two.zip.acmi");

        assert!(pick(&[], None).unwrap_err().contains("no recordings"));
    }
}
