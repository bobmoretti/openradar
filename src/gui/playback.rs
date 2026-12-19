//! Bottom status bar: mission clock, entity count, and replay playback controls.

use egui::{Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use orng_world::{LiveState, Playback, TimelineEvent, TimelineEventKind};

use super::{Command, ReplayStatus, Status, server::ServerWindow};

const SPEED_STEPS: &[f64] = &[0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0];
const LAUNCH_TICK_COLOR: Color32 = Color32::from_rgb(0xf2, 0xb2, 0x38);
const KILL_TICK_COLOR: Color32 = Color32::from_rgb(0xef, 0x53, 0x50);
const PLAYED_FILL_COLOR: Color32 = Color32::from_rgb(0x4a, 0x9e, 0xff);
const RAIL_BG_COLOR: Color32 = Color32::from_rgba_unmultiplied_const(160, 178, 204, 48);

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

    // Slim replay timeline scrubber strip docked just above the bottom status bar.
    if let Some(replay) = &status.replay {
        let reference_time = status
            .world_time
            .as_ref()
            .map_or("", |wt| wt.reference_time);
        show_timeline_bar(ui, replay, reference_time, commands);
    }
}

fn show_timeline_bar(
    ui: &mut Ui,
    replay: &ReplayStatus,
    reference_time: &str,
    commands: &mut Vec<Command>,
) {
    let frame = egui::Frame::side_top_panel(ui.style())
        .inner_margin(egui::Margin::symmetric(10, 3));
    egui::Panel::bottom("timeline bar").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            let st = &replay.status;
            let start = st.start_time.unwrap_or(0.0);
            let end = st.end_time.unwrap_or(st.sim_time);
            let span = (end - start).max(0.0);
            let can_scrub = st.indexed && span > 1e-3;

            let cur_label = format_elapsed(st.sim_time);
            let end_label = if st.indexed {
                format_elapsed(end)
            } else if let Some(scanned) = st.end_time {
                format!("{}...", format_elapsed(scanned))
            } else {
                "--:--".to_owned()
            };

            ui.label(RichText::new(cur_label).monospace().small())
                .on_hover_text("Current replay time ([ / ] ±10s, Shift+[ / Shift+] ±60s)");

            // Reserve space on the right for the total duration timestamp.
            let right_reserve = ui
                .painter()
                .layout_no_wrap(
                    end_label.clone(),
                    egui::TextStyle::Small.resolve(ui.style()),
                    Color32::WHITE,
                )
                .size()
                .x
                + 14.0;
            let track_w = (ui.available_width() - right_reserve).max(60.0);
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(track_w, 20.0), Sense::click_and_drag());

            let painter = ui.painter();
            let rail_h = 5.0;
            let rail_rect = Rect::from_min_max(
                Pos2::new(rect.left() + 6.0, rect.center().y - rail_h * 0.5),
                Pos2::new(rect.right() - 6.0, rect.center().y + rail_h * 0.5),
            );
            let rail_w = rail_rect.width().max(1.0);

            // Base rail.
            painter.rect_filled(rail_rect, CornerRadius::same(3), RAIL_BG_COLOR);

            if !st.indexed {
                // Subtle scanning hint while background indexing finishes.
                painter.text(
                    rail_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Indexing timeline...",
                    egui::FontId::proportional(10.5),
                    Color32::from_rgb(0xa8, 0xb8, 0xcc),
                );
            } else if can_scrub {
                let frac = ((st.sim_time - start) / span).clamp(0.0, 1.0) as f32;
                let thumb_x = rail_rect.left() + frac * rail_w;

                // Played portion fill.
                let filled = Rect::from_min_max(
                    rail_rect.min,
                    Pos2::new(thumb_x, rail_rect.max.y),
                );
                painter.rect_filled(filled, CornerRadius::same(3), PLAYED_FILL_COLOR);

                // Combat event ticks: draw launches (amber) first, then kills (red) on top.
                draw_event_ticks(
                    painter,
                    rail_rect,
                    replay.events,
                    start,
                    span,
                    TimelineEventKind::Launch,
                    LAUNCH_TICK_COLOR,
                    4.5,
                    1.4,
                );
                draw_event_ticks(
                    painter,
                    rail_rect,
                    replay.events,
                    start,
                    span,
                    TimelineEventKind::Kill,
                    KILL_TICK_COLOR,
                    6.5,
                    1.8,
                );

                // Hover hairline and interactive seeking.
                let pointer_x = response
                    .hover_pos()
                    .or_else(|| response.interact_pointer_pos())
                    .map(|p| p.x.clamp(rail_rect.left(), rail_rect.right()));

                if let Some(hx) = pointer_x
                    && (response.hovered() || response.dragged())
                {
                    painter.line_segment(
                        [
                            Pos2::new(hx, rect.top() + 2.0),
                            Pos2::new(hx, rect.bottom() - 2.0),
                        ],
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(235, 242, 255, 130)),
                    );
                }

                // Playhead thumb.
                let thumb_r = if response.dragged() || response.hovered() {
                    6.5
                } else {
                    5.2
                };
                let thumb_center = Pos2::new(thumb_x, rail_rect.center().y);
                painter.circle_filled(
                    thumb_center,
                    thumb_r + 1.2,
                    Color32::from_rgba_unmultiplied(12, 16, 22, 220),
                );
                painter.circle_filled(thumb_center, thumb_r, Color32::from_rgb(0xe8, 0xf2, 0xff));
                painter.circle_stroke(
                    thumb_center,
                    thumb_r,
                    Stroke::new(1.4, PLAYED_FILL_COLOR),
                );

                // Pointer interaction: live preview while dragging, direct jump on click.
                if let Some(px) = response.interact_pointer_pos() {
                    let target_frac = ((px.x - rail_rect.left()) / rail_w).clamp(0.0, 1.0) as f64;
                    let target_time = start + target_frac * span;
                    if response.dragged() {
                        if (target_time - st.sim_time).abs() >= 0.05 || response.drag_started() {
                            commands.push(Command::SeekReplay {
                                time: target_time,
                                preview: true,
                            });
                        }
                    } else if response.clicked() {
                        commands.push(Command::SeekReplay {
                            time: target_time,
                            preview: false,
                        });
                    }
                }
                if response.drag_stopped() {
                    commands.push(Command::EndScrubReplay);
                }

                // Rich hover tooltip with timestamp + nearby launches/kills.
                if let Some(hx) = pointer_x
                    && (response.hovered() || response.dragged())
                {
                    let hover_frac = ((hx - rail_rect.left()) / rail_w).clamp(0.0, 1.0) as f64;
                    let hover_time = start + hover_frac * span;
                    let window_s = (span * 0.012).clamp(3.0, 20.0);
                    let nearby = nearby_events(replay.events, hover_time, window_s, 6);
                    response.on_hover_ui_at_pointer(|ui| {
                        let elapsed = format_elapsed(hover_time);
                        if let Some(utc) = format_utc_clock(reference_time, hover_time) {
                            ui.label(
                                RichText::new(format!("{utc}  (+{elapsed})"))
                                    .monospace()
                                    .strong(),
                            );
                        } else {
                            ui.label(RichText::new(elapsed).monospace().strong());
                        }
                        if !nearby.events.is_empty() {
                            ui.separator();
                            for ev in &nearby.events {
                                let (dot, color) = match ev.kind {
                                    TimelineEventKind::Launch => ("▲", LAUNCH_TICK_COLOR),
                                    TimelineEventKind::Kill => ("✖", KILL_TICK_COLOR),
                                };
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(dot).color(color).small());
                                    ui.label(
                                        RichText::new(format!(
                                            "{}  {}",
                                            format_elapsed(ev.time),
                                            ev.label
                                        ))
                                        .small(),
                                    );
                                });
                            }
                            if nearby.overflow > 0 {
                                ui.weak(
                                    RichText::new(format!("+{} more events", nearby.overflow))
                                        .small(),
                                );
                            }
                        }
                    });
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(RichText::new(end_label).monospace().small())
                    .on_hover_text("Total recording duration ([ / ] ±10s, Shift+[ / Shift+] ±60s)");
            });
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_event_ticks(
    painter: &egui::Painter,
    rail_rect: Rect,
    events: &[TimelineEvent],
    start: f64,
    span: f64,
    kind: TimelineEventKind,
    color: Color32,
    half_height: f32,
    width: f32,
) {
    let rail_w = rail_rect.width().max(1.0);
    let cy = rail_rect.center().y;
    let mut last_x = f32::NEG_INFINITY;
    for ev in events {
        if ev.kind != kind {
            continue;
        }
        let frac = ((ev.time - start) / span).clamp(0.0, 1.0) as f32;
        let x = rail_rect.left() + frac * rail_w;
        // Coalesce densely overlapping ticks (< 1.5px apart) to keep the rail crisp.
        if x - last_x < 1.5 {
            continue;
        }
        last_x = x;
        painter.line_segment(
            [Pos2::new(x, cy - half_height), Pos2::new(x, cy + half_height)],
            Stroke::new(width, color),
        );
    }
}

struct NearbyEvents<'a> {
    events: Vec<&'a TimelineEvent>,
    overflow: usize,
}

fn nearby_events<'a>(
    events: &'a [TimelineEvent],
    center_time: f64,
    half_window: f64,
    max_shown: usize,
) -> NearbyEvents<'a> {
    let lo = center_time - half_window;
    let hi = center_time + half_window;
    let start_idx = events.partition_point(|e| e.time < lo);
    let mut matches: Vec<&TimelineEvent> = events[start_idx..]
        .iter()
        .take_while(|e| e.time <= hi)
        .collect();
    // Prioritize kills first, then closest to the hovered timestamp.
    matches.sort_by(|a, b| {
        let a_kill = a.kind == TimelineEventKind::Kill;
        let b_kill = b.kind == TimelineEventKind::Kill;
        b_kill
            .cmp(&a_kill)
            .then_with(|| {
                (a.time - center_time)
                    .abs()
                    .total_cmp(&(b.time - center_time).abs())
            })
    });
    let total = matches.len();
    matches.truncate(max_shown);
    // Display chronologically inside the tooltip.
    matches.sort_by(|a, b| a.time.total_cmp(&b.time));
    NearbyEvents {
        overflow: total.saturating_sub(matches.len()),
        events: matches,
    }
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

    #[test]
    fn nearby_events_prioritizes_kills_and_reports_overflow() {
        let events = vec![
            TimelineEvent {
                time: 99.0,
                kind: TimelineEventKind::Launch,
                label: "Launch: AIM-120C".into(),
            },
            TimelineEvent {
                time: 100.0,
                kind: TimelineEventKind::Launch,
                label: "Launch: R-77".into(),
            },
            TimelineEvent {
                time: 101.0,
                kind: TimelineEventKind::Kill,
                label: "Destroyed: MiG-29S".into(),
            },
            TimelineEvent {
                time: 150.0,
                kind: TimelineEventKind::Kill,
                label: "Destroyed: Far".into(),
            },
        ];
        let res = nearby_events(&events, 100.0, 5.0, 2);
        assert_eq!(res.overflow, 1);
        assert_eq!(res.events.len(), 2);
        assert!(res.events.iter().any(|e| e.kind == TimelineEventKind::Kill));
        assert!(res.events[0].time <= res.events[1].time);
    }
}
