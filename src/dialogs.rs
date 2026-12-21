//! Non-blocking native file pickers and dropped-file type classification.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use winit::event_loop::EventLoopProxy;

/// Spawns a native file-open dialog on a background thread, guarding against concurrent dialogs
/// via `open_flag` and delivering the picked path through `proxy`.
pub fn spawn_file_dialog<E: Send + 'static>(
    open_flag: &Arc<AtomicBool>,
    proxy: &EventLoopProxy<E>,
    title: &'static str,
    filter_name: &'static str,
    extensions: &'static [&'static str],
    map_event: fn(Option<PathBuf>) -> E,
) {
    if open_flag.swap(true, Ordering::AcqRel) {
        return;
    }
    let proxy = proxy.clone();
    let flag = Arc::clone(open_flag);
    std::thread::Builder::new()
        .name("file-dialog".into())
        .spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title(title)
                .add_filter(filter_name, extensions)
                .pick_file();
            flag.store(false, Ordering::Release);
            let _ = proxy.send_event(map_event(picked));
        })
        .expect("Failed to spawn file dialog thread");
}

/// Spawns a native file-save dialog on a background thread, guarding against concurrent dialogs
/// via `open_flag` and delivering the picked path through `proxy`.
pub fn spawn_save_dialog<E: Send + 'static>(
    open_flag: &Arc<AtomicBool>,
    proxy: &EventLoopProxy<E>,
    title: &'static str,
    default_name: &'static str,
    filter_name: &'static str,
    extensions: &'static [&'static str],
    map_event: fn(Option<PathBuf>) -> E,
) {
    if open_flag.swap(true, Ordering::AcqRel) {
        return;
    }
    let proxy = proxy.clone();
    let flag = Arc::clone(open_flag);
    std::thread::Builder::new()
        .name("file-dialog".into())
        .spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title(title)
                .set_file_name(default_name)
                .add_filter(filter_name, extensions)
                .save_file();
            flag.store(false, Ordering::Release);
            let _ = proxy.send_event(map_event(picked));
        })
        .expect("Failed to spawn save dialog thread");
}

pub fn is_acmi_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "acmi" | "zip" | "txt")
}

pub fn is_ini_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ini"))
}

pub fn is_map_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
                || ext.eq_ignore_ascii_case("ktx2")
        })
}
