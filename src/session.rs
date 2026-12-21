//! Active telemetry session wrapper unifying ACMI file replays and live Tacview TRTT streams.

use std::path::Path;
use std::time::Instant;

use orng_world::{LiveConfig, LiveSession, Playback, Session, World};

use crate::{assets, config};

/// Active battlefield telemetry source: either a local ACMI file replay or a live TRTT stream.
pub enum ActiveSession {
    Replay(Box<Replay>),
    Live(Box<LiveSession>),
}

impl ActiveSession {
    pub fn world(&self) -> &World {
        match self {
            Self::Replay(r) => r.session.world(),
            Self::Live(l) => l.world(),
        }
    }

    pub fn world_mut(&mut self) -> &mut World {
        match self {
            Self::Replay(r) => r.session.world_mut(),
            Self::Live(l) => l.world_mut(),
        }
    }

    pub fn as_replay(&self) -> Option<&Replay> {
        match self {
            Self::Replay(r) => Some(r),
            Self::Live(_) => None,
        }
    }

    pub fn as_replay_mut(&mut self) -> Option<&mut Replay> {
        match self {
            Self::Replay(r) => Some(r),
            Self::Live(_) => None,
        }
    }

    pub fn as_live(&self) -> Option<&LiveSession> {
        match self {
            Self::Live(l) => Some(l),
            Self::Replay(_) => None,
        }
    }

    /// Advances the active session; returns `false` if an attached terminal inspector asked to quit.
    pub fn tick(&mut self) -> bool {
        match self {
            Self::Replay(r) => r.tick(),
            Self::Live(l) => {
                l.tick();
                l.world_mut().clear_dirty();
                true
            }
        }
    }
}

pub struct Replay {
    pub name: String,
    pub session: Session,
    pub inspector: Option<orng_inspector::Host>,
    pub last_tick: Instant,
    pub ended: bool,
    /// Pre-drag pause state while the user is actively scrubbing the timeline thumb.
    pub scrub_was_paused: Option<bool>,
}

impl Replay {
    pub fn new(path: &Path, mut session: Session, inspector: Option<orng_inspector::Host>) -> Self {
        session.enable_smoothing();
        Self {
            name: recording_display_name(path),
            session,
            inspector,
            last_tick: Instant::now(),
            ended: false,
            scrub_was_paused: None,
        }
    }

    /// Returns false when the inspector asks to quit.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let stats = self.session.tick(now - self.last_tick);
        self.last_tick = now;
        let keep_running = match &mut self.inspector {
            Some(inspector) => inspector.pump(&mut self.session, stats),
            None => true,
        };
        if !self.ended {
            match self.session.status().playback {
                Playback::Ended => {
                    log::info!("Replay finished");
                    self.ended = true;
                }
                Playback::Failed(err) => {
                    log::error!("Replay failed: {err}");
                    self.ended = true;
                }
                _ => (),
            }
        }
        // Clear dirty tracking after both the smoother and optional inspector have consumed it.
        self.session.world_mut().clear_dirty();
        keep_running
    }

    /// Seeks to `time` (seconds). When `preview` is true, remembers and pauses playback until
    /// [`Self::end_scrub`] is called. Returns `true` if the seek landed.
    pub fn seek(&mut self, time: f64, preview: bool) -> bool {
        if preview && self.scrub_was_paused.is_none() {
            self.scrub_was_paused = Some(self.session.is_paused());
            self.session.set_paused(true);
        }
        if !self.session.seek(time) {
            return false;
        }
        self.ended = false;
        self.last_tick = Instant::now();
        true
    }

    /// Restores the pre-drag pause state after the user releases the timeline scrubber thumb.
    pub fn end_scrub(&mut self) {
        let Some(was_paused) = self.scrub_was_paused.take() else {
            return;
        };
        self.session.set_paused(was_paused);
        self.last_tick = Instant::now();
    }
}

pub fn live_config_from_server(server: &config::Server) -> LiveConfig {
    LiveConfig {
        host: server.address.clone(),
        port: server.port,
        password: server.password.clone(),
        client_name: server.client_name.clone(),
        max_retries: server.retries,
        ..LiveConfig::default()
    }
}

/// Applies a CLI `--connect` spec (`""`, `"host"`, `"host:port"`, or `"[::1]:port"`) onto `server`.
pub fn apply_connect_spec(server: &mut config::Server, spec: &str) -> Result<(), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err(format!("missing closing ']' in {trimmed:?}"));
        };
        if host.is_empty() {
            return Err("empty host address".into());
        }
        server.address = host.to_owned();
        if let Some(port_str) = after.strip_prefix(':') {
            server.port = parse_port(port_str)?;
        } else if !after.is_empty() {
            return Err(format!("unexpected suffix {after:?} after ']'"));
        }
        return Ok(());
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
    {
        if host.trim().is_empty() {
            return Err("empty host address".into());
        }
        server.port = parse_port(port_str)?;
        server.address = host.trim().to_owned();
        return Ok(());
    }
    server.address = trimmed.to_owned();
    Ok(())
}

fn parse_port(port_str: &str) -> Result<u16, String> {
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("invalid port {port_str:?}"))?;
    if port == 0 {
        return Err("port must be 1..=65535".into());
    }
    Ok(port)
}

pub fn start_replay(assets: &assets::Assets, query: &str, inspector: bool) -> Result<Replay, String> {
    let path = assets.recording(Some(query).filter(|q| !q.is_empty()))?;
    let session = Session::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    log::info!("Replaying {}", path.display());
    let inspector = inspector
        .then(orng_inspector::spawn)
        .transpose()
        .map_err(|e| format!("inspector: {e}"))?;
    Ok(Replay::new(&path, session, inspector))
}

pub fn recording_display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_spec_parses_host_and_optional_port() {
        let mut s = config::Server::default();
        apply_connect_spec(&mut s, "").unwrap();
        assert_eq!(s.address, "localhost");
        assert_eq!(s.port, 42674);

        apply_connect_spec(&mut s, "192.168.1.50").unwrap();
        assert_eq!(s.address, "192.168.1.50");
        assert_eq!(s.port, 42674);

        apply_connect_spec(&mut s, "bms.example.com:50000").unwrap();
        assert_eq!(s.address, "bms.example.com");
        assert_eq!(s.port, 50000);

        apply_connect_spec(&mut s, "[::1]:42675").unwrap();
        assert_eq!(s.address, "::1");
        assert_eq!(s.port, 42675);

        assert!(apply_connect_spec(&mut s, "host:0").is_err());
        assert!(apply_connect_spec(&mut s, "host:notaport").is_err());
    }
}
