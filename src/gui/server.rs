//! Telemetry Server window for connecting to a live Tacview Real-Time Telemetry (TRTT) stream.

use egui::{Color32, DragValue, RichText, TextEdit, Ui};
use orng_world::{DEFAULT_TRTT_PORT, LiveState, LiveStatus};

use super::{Command, Status};
use crate::config::Server as ServerConfig;

#[derive(Default)]
pub struct ServerWindow {
    pub open: bool,
    synced: bool,
    last_config: Option<ServerConfig>,
    draft: ServerConfig,
    show_password: bool,
}

impl ServerWindow {
    pub fn show(&mut self, ui: &mut Ui, status: &Status, commands: &mut Vec<Command>) {
        if !self.open {
            self.synced = false;
            return;
        }

        let is_active = status
            .live
            .as_ref()
            .is_some_and(|live| live.state.is_active());

        // Sync draft from config on open or external config reload (unless actively editing).
        if !self.synced
            || (!is_active && self.last_config.as_ref() != Some(&status.config.server))
        {
            self.draft = status.config.server.clone();
            self.last_config = Some(status.config.server.clone());
            self.synced = true;
        }

        let mut open = self.open;
        let mut trigger_connect = false;

        egui::Window::new("Telemetry Server")
            .open(&mut open)
            .resizable(false)
            .default_width(340.0)
            .show(ui.ctx(), |ui| {
                ui.add_enabled_ui(!is_active, |ui| {
                    egui::Grid::new("server config grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Address");
                            let addr = ui.add(
                                TextEdit::singleline(&mut self.draft.address)
                                    .desired_width(210.0)
                                    .hint_text("localhost or IP"),
                            );
                            if addr.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                trigger_connect = true;
                            }
                            ui.end_row();

                            ui.label("Port");
                            ui.horizontal(|ui| {
                                ui.add(
                                    DragValue::new(&mut self.draft.port)
                                        .range(1..=65535)
                                        .speed(1),
                                );
                                if ui
                                    .small_button("Default")
                                    .on_hover_text(format!("Reset to {DEFAULT_TRTT_PORT}"))
                                    .clicked()
                                {
                                    self.draft.port = DEFAULT_TRTT_PORT;
                                }
                            });
                            ui.end_row();

                            ui.label("Password");
                            ui.horizontal(|ui| {
                                let pw = ui.add(
                                    TextEdit::singleline(&mut self.draft.password)
                                        .password(!self.show_password)
                                        .desired_width(155.0)
                                        .hint_text("optional"),
                                );
                                if pw.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    trigger_connect = true;
                                }
                                let toggle = if self.show_password { "Hide" } else { "Show" };
                                if ui.small_button(toggle).clicked() {
                                    self.show_password = !self.show_password;
                                }
                            });
                            ui.end_row();

                            ui.label("Client Name");
                            ui.add(
                                TextEdit::singleline(&mut self.draft.client_name)
                                    .desired_width(210.0)
                                    .hint_text("orng"),
                            );
                            ui.end_row();

                            ui.label("Retries");
                            ui.horizontal(|ui| {
                                ui.add(
                                    DragValue::new(&mut self.draft.retries)
                                        .range(0..=100)
                                        .speed(0.2),
                                );
                                ui.weak(if self.draft.retries == 0 {
                                    "(unlimited)"
                                } else {
                                    "(0 = unlimited)"
                                });
                            });
                            ui.end_row();

                            ui.label("");
                            ui.checkbox(&mut self.draft.autoconnect, "Autoconnect on startup");
                            ui.end_row();
                        });
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                // Live status summary row.
                let (label, detail, color) = live_status_summary(status.live);
                ui.horizontal(|ui| {
                    ui.label("Status:");
                    ui.label(RichText::new(label).strong().color(color));
                });
                if !detail.is_empty() {
                    ui.weak(detail);
                }
                if let Some(live) = status.live
                    && matches!(live.state, LiveState::Connected { .. })
                {
                    let kb = live.bytes_read as f64 / 1024.0;
                    let stats = if live.parse_errors > 0 {
                        format!(
                            "{} lines · {:.1} KB · {} parse errors",
                            live.lines_read, kb, live.parse_errors
                        )
                    } else {
                        format!("{} lines · {:.1} KB", live.lines_read, kb)
                    };
                    ui.weak(RichText::new(stats).monospace().size(11.0));
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let can_connect = !is_active && !self.draft.address.trim().is_empty();
                    if ui
                        .add_enabled(can_connect, egui::Button::new("Connect"))
                        .clicked()
                    {
                        trigger_connect = true;
                    }
                    let has_live = status.live.is_some();
                    if ui
                        .add_enabled(has_live, egui::Button::new("Disconnect"))
                        .clicked()
                    {
                        commands.push(Command::DisconnectLive);
                    }
                });
            });

        if trigger_connect && !is_active && !self.draft.address.trim().is_empty() {
            let mut server = self.draft.clone();
            server.address = server.address.trim().to_owned();
            if server.client_name.trim().is_empty() {
                server.client_name = "orng".into();
            } else {
                server.client_name = server.client_name.trim().to_owned();
            }
            if server != status.config.server {
                let mut next = status.config.clone();
                next.server = server.clone();
                commands.push(Command::SetConfig(Box::new(next)));
                self.last_config = Some(server.clone());
            }
            commands.push(Command::ConnectLive(server));
        }

        // Persist non-connection edits (e.g. toggling autoconnect) if changed when closing.
        if !open && self.open && !is_active {
            let mut server = self.draft.clone();
            server.address = server.address.trim().to_owned();
            if server.client_name.trim().is_empty() {
                server.client_name = "orng".into();
            }
            if !server.address.is_empty() && server != status.config.server {
                let mut next = status.config.clone();
                next.server = server;
                commands.push(Command::SetConfig(Box::new(next)));
            }
        }

        self.open = open;
    }
}

pub(super) fn live_status_summary(live: Option<&LiveStatus>) -> (&'static str, String, Color32) {
    let Some(live) = live else {
        return (
            "Disconnected",
            String::new(),
            Color32::from_rgb(0xb8, 0xc2, 0xd0),
        );
    };
    match &live.state {
        LiveState::Connecting { detail, .. } => (
            "Connecting",
            detail.clone(),
            Color32::from_rgb(0xf4, 0xd2, 0x48),
        ),
        LiveState::Connected {
            host_name,
            connected_at,
        } => {
            let secs = connected_at.elapsed().as_secs();
            let h = secs / 3600;
            let m = (secs % 3600) / 60;
            let s = secs % 60;
            (
                "Connected",
                format!("{host_name} ({}) · {h}h {m:02}m {s:02}s", live.endpoint),
                Color32::from_rgb(0x4a, 0xe0, 0x7a),
            )
        }
        LiveState::Disconnected(reason) => (
            "Disconnected",
            reason.clone(),
            Color32::from_rgb(0xb8, 0xc2, 0xd0),
        ),
        LiveState::Failed(err) => ("Failed", err.clone(), Color32::from_rgb(0xf2, 0x5c, 0x5c)),
    }
}
