//! Window state persisted between runs in a separate file beside the configuration.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "state.toml";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowState>,
}

/// Saved window geometry, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    /// Window content size before maximization.
    pub size: [u32; 2],
    /// Window frame position before maximization.
    /// Unavailable on platforms that do not report window positions, such as Wayland.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[i32; 2]>,
    #[serde(default)]
    pub maximized: bool,
}

/// Returns the state file path beside `config`.
pub fn path_beside(config: &Path) -> PathBuf {
    config.with_file_name(FILE_NAME)
}

/// Reads saved state. Returns defaults if the file is missing, unreadable or invalid.
pub fn load(path: &Path) -> State {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return State::default(),
        Err(err) => {
            log::warn!("Can't read {}: {err}", path.display());
            return State::default();
        }
    };
    toml::from_str(&text).unwrap_or_else(|err| {
        log::warn!("Ignoring {}: {err}", path.display());
        State::default()
    })
}

pub fn save(path: &Path, state: &State) -> io::Result<()> {
    let text = toml::to_string(state).map_err(io::Error::other)?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let dir = std::env::temp_dir().join(format!("orng-state-{}", std::process::id()));
        let path = path_beside(&dir.join("config.toml"));
        assert_eq!(load(&path), State::default());

        let state = State {
            window: Some(WindowState {
                size: [1600, 900],
                position: Some([-1200, 40]),
                maximized: true,
            }),
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path), state);

        fs::write(&path, "window = 3").unwrap();
        assert_eq!(load(&path), State::default());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn position_is_optional() {
        let state: State = toml::from_str("[window]\nsize = [800, 600]").unwrap();
        let window = state.window.unwrap();
        assert_eq!((window.position, window.maximized), (None, false));
    }
}
