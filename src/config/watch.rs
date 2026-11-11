//! Reloads the config file when it changes on disk.

use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use notify::Watcher as _;

use super::{Config, load::load};

/// Debounce interval for editor saves that use multiple writes or renames.
const SETTLE: Duration = Duration::from_millis(150);

/// Keeps the file watcher active until dropped.
pub struct Watcher {
    _watcher: notify::RecommendedWatcher,
}

/// Calls `on_change` on a background thread after reloading the file at `path`.
/// Logs and ignores invalid configurations, retaining the last valid configuration.
pub fn watch(
    path: PathBuf,
    on_change: impl Fn(Config) + Send + 'static,
) -> notify::Result<Watcher> {
    let file_name = path.file_name().map(ToOwned::to_owned);
    let (changed, changes) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !event.kind.is_access()
            && event
                .paths
                .iter()
                .any(|p| p.file_name() == file_name.as_deref())
        {
            let _ = changed.send(());
        }
    })?;
    // Saving by rename replaces the file, which would end a watch on the file itself.
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    watcher.watch(
        dir.unwrap_or(".".as_ref()),
        notify::RecursiveMode::NonRecursive,
    )?;

    thread::Builder::new()
        .name("config watcher".into())
        .spawn(move || {
            while changes.recv().is_ok() {
                while changes.recv_timeout(SETTLE).is_ok() {}
                match load(&path) {
                    Ok(config) => on_change(config),
                    Err(err) => log::error!("{err}\nKeeping the current settings."),
                }
            }
        })?;
    Ok(Watcher { _watcher: watcher })
}
