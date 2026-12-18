//! Bottom status bar: mission clock, entity count, and replay playback controls.

use egui::{Color32, RichText, Ui};
use orng_world::{LiveState, Playback};

use super::{Command, Status, server::ServerWindow};

const SPEED_STEPS: &[f64] = &[0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0];

pub fn show(
    ui: &mut Ui,
    status: &Status,
    server: &mut ServerWindow,
    commands: &mut Vec<Command>,
) {
    egui::Panel::bottom("status bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            // Left: active session badge (live telemetry or replay) and controls.
            if let Some(live) = status.live {
                let (badge, color, info) = match &live.state {
                    LiveState::Connecting { detail, .. } => (
                        "CONNECTING",
                        Color32::from_rgb(0xf4, 0xd2, 0x48),
                        detail.clone(),
                    ),
                    LiveState::Connected {
                        host_name,
                        connected_at,
                    } => {
                        let uptime = format_elapsed(connected_at.elapsed().as_secs_f64());
                        (
                            "LIVE",
                            Color32::from_rgb(0x4a, 0xe0, 0x7a),
                            format!("{} · {host_name} · {uptime}", live.endpoint),
                        )
                    }
                    LiveState::Disconnected(reason) => (
                        "DISCONNECTED",
                        Color32::from_rgb(0xa0, 0xa8, 0xb8),
                        format!("{} · {reason}", live.endpoint),
                    ),
                    LiveState::Failed(err) => (
                        "FAILED",
                        Color32::from_rgb(0xf0, 0x62, 0x62),
                        format!("{} · {err}", live.endpoint),
                    ),
                };
                ui.label(RichText::new(badge).strong().color(color));
                ui.separator();
                ui.label(info);
                ui.separator();
                if ui.button("Server...").clicked() {
                    server.open = true;
                }
                if ui.button("Disconnect").clicked() {
                    commands.push(Command::DisconnectLive);
                }
            } else if let Some(replay) = &status.replay {
                let (badge, color) = playback_badge(&replay.status.playback);
                ui.label(RichText::new(badge).strong().color(color));
                ui.separator();
                ui.label(replay.name);
                if let Playback::Failed(err) = &replay.status.playback {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }

                ui.separator();
                let paused = matches!(replay.status.playback, Playback::Paused);
                let ended = matches!(
                    replay.status.playback,
                    Playback::Ended | Playback::Failed(_)
                );
                let pause_label = if paused { "Play" } else { "Pause" };
                let pause_btn = ui
                    .add_enabled(!ended, egui::Button::new(pause_label))
                    .on_hover_text("Pause or resume playback (Space)");
                if pause_btn.clicked() {
                    commands.push(Command::TogglePause);
                }

                if ui
                    .add_enabled(
                        replay.status.speed > SPEED_STEPS[0],
                        egui::Button::new("-"),
                    )
                    .on_hover_text("Slower")
                    .clicked()
                {
                    commands.push(Command::SetPlaybackSpeed(step_speed(
                        replay.status.speed,
                        -1,
                    )));
                }

                egui::ComboBox::from_id_salt("playback speed")
                    .width(56.0)
                    .selected_text(format_speed(replay.status.speed))
                    .show_ui(ui, |ui| {
                        super::menu::apply_menu_style(ui);
                        for &speed in SPEED_STEPS {
                            let selected = (replay.status.speed - speed).abs() < 1e-6;
                            if super::menu::radio_row(ui, selected, &format_speed(speed)).clicked()
                            {
                                commands.push(Command::SetPlaybackSpeed(speed));
                                ui.close();
                            }
                        }
                    });

                if ui
                    .add_enabled(
                        replay.status.speed < *SPEED_STEPS.last().unwrap(),
                        egui::Button::new("+"),
                    )
                    .on_hover_text("Faster")
                    .clicked()
                {
                    commands.push(Command::SetPlaybackSpeed(step_speed(
                        replay.status.speed,
                        1,
                    )));
                }

                if ui
                    .button("Restart")
                    .on_hover_text("Restart recording from the beginning")
                    .clicked()
                {
                    commands.push(Command::RestartReplay);
                }
            } else {
                ui.weak("No session active");
                if ui.button("Connect Live...").clicked() {
                    server.open = true;
                }
                if ui
                    .add_enabled(status.can_open_file, egui::Button::new("Open Recording..."))
                    .clicked()
                {
                    commands.push(Command::OpenRecordingDialog);
                }
            }

            // Right: mission UTC clock and track count (shown for any active world, replay or live).
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(world) = &status.world_time {
                    ui.weak(format!("{} tracks", world.entity_count));
                    ui.separator();
                    let elapsed = format_elapsed(world.sim_time);
                    if let Some(utc) = format_utc_clock(world.reference_time, world.sim_time) {
                        ui.label(RichText::new(utc).monospace().strong())
                            .on_hover_text(format!("Elapsed: +{elapsed}"));
                        ui.weak(RichText::new(format!("+{elapsed}")).monospace());
                    } else {
                        ui.label(RichText::new(elapsed).monospace().strong());
                    }
                }
            });
        });
    });
}

fn playback_badge(playback: &Playback) -> (&'static str, Color32) {
    match playback {
        Playback::Starting => ("STARTING", Color32::from_rgb(0x88, 0xb8, 0xf0)),
        Playback::Playing => ("REPLAY", Color32::from_rgb(0x62, 0xd4, 0x86)),
        Playback::Paused => ("PAUSED", Color32::from_rgb(0xf0, 0xc2, 0x4c)),
        Playback::Ended => ("ENDED", Color32::from_rgb(0xa0, 0xa8, 0xb8)),
        Playback::Failed(_) => ("ERROR", Color32::from_rgb(0xf0, 0x62, 0x62)),
    }
}

fn format_speed(speed: f64) -> String {
    if (speed - speed.round()).abs() < 1e-6 {
        format!("{}x", speed.round() as i64)
    } else {
        format!("{speed}x")
    }
}

/// Steps to the next lower (`dir < 0`) or higher (`dir > 0`) preset speed.
pub(crate) fn step_speed(current: f64, dir: i32) -> f64 {
    if dir < 0 {
        SPEED_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&s| s < current - 1e-6)
            .unwrap_or(SPEED_STEPS[0])
    } else {
        SPEED_STEPS
            .iter()
            .copied()
            .find(|&s| s > current + 1e-6)
            .unwrap_or(*SPEED_STEPS.last().unwrap())
    }
}

/// Formats `reference_time + sim_time` as `HH:MM:SSZ` when `reference_time` is an ISO-8601 UTC
/// timestamp (`YYYY-MM-DDTHH:MM:SS(.frac)Z`).
pub(crate) fn format_utc_clock(reference_time: &str, sim_time: f64) -> Option<String> {
    let base_secs = parse_iso_utc_tod(reference_time)?;
    let sim = if sim_time.is_finite() { sim_time } else { 0.0 };
    let total = (base_secs + sim).floor() as i64;
    let tod = total.rem_euclid(86_400);
    let h = tod / 3600;
    let m = (tod % 3600) / 60;
    let s = tod % 60;
    Some(format!("{h:02}:{m:02}:{s:02}Z"))
}

fn parse_iso_utc_tod(iso: &str) -> Option<f64> {
    let (_, time) = iso.split_once('T')?;
    let time = time.strip_suffix('Z').unwrap_or(time);
    let mut parts = time.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(0.0..24.0).contains(&h) || !(0.0..60.0).contains(&m) || s < 0.0 {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + s)
}

/// Formats elapsed recording seconds as `MM:SS` or `H:MM:SS`.
pub(crate) fn format_elapsed(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as u64
    } else {
        0
    };
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_clock_adds_sim_time_and_wraps_midnight() {
        assert_eq!(
            format_utc_clock("2024-09-16T19:09:36Z", 0.0).as_deref(),
            Some("19:09:36Z")
        );
        assert_eq!(
            format_utc_clock("2024-09-16T23:59:50Z", 15.8).as_deref(),
            Some("00:00:05Z")
        );
        assert_eq!(
            format_utc_clock("2024-09-16T01:02:03.5Z", 0.6).as_deref(),
            Some("01:02:04Z")
        );
        assert_eq!(format_utc_clock("", 10.0), None);
        assert_eq!(format_utc_clock("not-a-timestamp", 10.0), None);
    }

    #[test]
    fn elapsed_formatting() {
        assert_eq!(format_elapsed(0.0), "00:00");
        assert_eq!(format_elapsed(-5.0), "00:00");
        assert_eq!(format_elapsed(65.9), "01:05");
        assert_eq!(format_elapsed(3661.0), "1:01:01");
    }

    #[test]
    fn speed_stepping() {
        assert_eq!(step_speed(1.0, 1), 2.0);
        assert_eq!(step_speed(1.0, -1), 0.5);
        assert_eq!(step_speed(0.25, -1), 0.25);
        assert_eq!(step_speed(64.0, 1), 64.0);
        assert_eq!(step_speed(3.0, 1), 4.0);
        assert_eq!(step_speed(3.0, -1), 2.0);
    }
}
