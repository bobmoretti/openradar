//! Settings window generated from the configuration's JSON Schema.
//! Field types, ranges and descriptions determine the widgets for each setting.

use egui::Ui;
use serde_json::{Value, json};

use super::{Command, Status};
use crate::config::Config;
use crate::theater::{self, MapEntry};

const LABEL_WIDTH: f32 = 190.0;
const FIELD_WIDTH: f32 = 220.0;

#[derive(Default)]
pub struct Settings {
    pub open: bool,
    /// Error from the last edit or save.
    pub problem: Option<String>,
    /// Live search query filtering sections, fields, descriptions, choices, and values.
    search: String,
    /// Whether the reset confirmation dialog is open.
    confirming_reset: bool,
}

impl Settings {
    pub fn show(&mut self, ui: &mut Ui, status: &Status, commands: &mut Vec<Command>) {
        let mut open = self.open;
        egui::Window::new("Settings")
            .open(&mut open)
            .default_width(LABEL_WIDTH + FIELD_WIDTH + 60.0)
            .default_height(520.0)
            .show(ui.ctx(), |ui| self.contents(ui, status, commands));
        self.open = open;
    }

    fn contents(&mut self, ui: &mut Ui, status: &Status, commands: &mut Vec<Command>) {
        let schema = serde_json::to_value(Config::json_schema()).unwrap_or_default();
        let current = serde_json::to_value(status.config).unwrap_or_default();
        let defaults = serde_json::to_value(Config::default()).unwrap_or_default();
        let mut edited = current.clone();

        let root = resolve(&schema, &schema);
        let query = SearchQuery::parse(&self.search);
        let match_count = query
            .as_ref()
            .map(|q| count_root_matches(&schema, root, &edited, q));

        egui::Panel::top("settings search").show(ui, |ui| {
            self.search_bar(ui, match_count);
            ui.add_space(4.0);
        });

        egui::Panel::bottom("settings footer").show(ui, |ui| {
            ui.add_space(4.0);
            if let Some(problem) = &self.problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
            ui.horizontal(|ui| {
                if self.confirming_reset {
                    ui.label("Reset every setting to its default?");
                    if ui.button("Reset").clicked() {
                        commands.push(Command::SetConfig(Box::default()));
                        self.confirming_reset = false;
                        self.problem = None;
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirming_reset = false;
                    }
                } else if ui
                    .add_enabled(
                        *status.config != Config::default(),
                        egui::Button::new("Reset all"),
                    )
                    .clicked()
                {
                    self.confirming_reset = true;
                }
            });
            if let Some(path) = status.config_path {
                ui.weak(format!("Saved automatically to {}", path.display()));
            }
        });

        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let Some(sections) = edited.as_object_mut() else {
                    return;
                };
                if match_count == Some(0) {
                    ui.add_space(16.0);
                    ui.vertical_centered(|ui| {
                        ui.weak(format!("No settings match \"{}\".", self.search.trim()));
                        ui.add_space(6.0);
                        if ui.button("Clear search").clicked() {
                            self.search.clear();
                        }
                    });
                    return;
                }
                let maps = theater::catalog(
                    status.available_maps,
                    &status.config.map.current,
                    &status.config.maps,
                );
                let map_choice = egui::Id::NULL.with("map").with("current");
                let mut special = |ui: &mut Ui, id: egui::Id, value: &mut Value| {
                    id == map_choice && map_picker(ui, id, &maps, value)
                };
                for (name, value) in sections {
                    if value.as_object().is_some_and(|members| members.is_empty()) {
                        continue;
                    }
                    let section = property(&schema, root, name);
                    if let Some(q) = &query
                        && !section_matches(&schema, section, name, value, q)
                    {
                        continue;
                    }
                    let section_ctx = node_context(&schema, section, name, "");
                    let mut header = egui::CollapsingHeader::new(title(name))
                        .default_open(name == "map" || name == "camera");
                    if query.is_some() {
                        header = header.id_salt(("settings_search", name)).open(Some(true));
                    }
                    header.show(ui, |ui| {
                        if let Some(text) = description(&schema, section) {
                            ui.weak(text);
                        }
                        if name == "labels" {
                            ui.label("Edited visually in View -> Label Editor (L).");
                        } else {
                            let mut edit_ctx = EditContext {
                                root: &schema,
                                special: &mut special,
                                query: query.as_ref(),
                            };
                            edit(
                                ui,
                                &mut edit_ctx,
                                section,
                                value,
                                egui::Id::NULL.with(name),
                                &section_ctx,
                            );
                        }
                        if *value != defaults[name] && ui.small_button("Defaults").clicked() {
                            *value = defaults[name].clone();
                        }
                    });
                }
            });

        if edited != current {
            let checked = serde_json::from_value::<Config>(edited)
                .map_err(|err| err.to_string())
                .and_then(|config| config.check().map(|()| config));
            match checked {
                Ok(config) => {
                    self.problem = None;
                    commands.push(Command::SetConfig(Box::new(config)));
                }
                Err(problem) => self.problem = Some(problem),
            }
        }
    }

    fn search_bar(&mut self, ui: &mut Ui, match_count: Option<usize>) {
        let search_id = ui.make_persistent_id("settings_search_input");
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            ui.ctx().memory_mut(|m| m.request_focus(search_id));
        }

        ui.horizontal(|ui| {
            let has_query = !self.search.is_empty();
            let trailing_w = if has_query { 96.0 } else { 0.0 };
            let input_w = (ui.available_width() - trailing_w).max(160.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .id(search_id)
                    .desired_width(input_w)
                    .hint_text("Search settings, descriptions, hotkeys, values... (Ctrl+F)"),
            );
            if resp.has_focus()
                && has_query
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.search.clear();
            }
            if !has_query {
                return;
            }
            if let Some(count) = match_count {
                let label = if count == 1 {
                    "1 match".to_owned()
                } else {
                    format!("{count} matches")
                };
                ui.weak(label);
            }
            if ui
                .small_button("\u{00d7}")
                .on_hover_text("Clear search (Esc)")
                .clicked()
            {
                self.search.clear();
                ui.ctx().memory_mut(|m| m.request_focus(search_id));
            }
        });
    }
}

/// Multi-term case-insensitive search query (every whitespace-separated word must match).
struct SearchQuery {
    terms: Vec<String>,
}

impl SearchQuery {
    fn parse(raw: &str) -> Option<Self> {
        let terms: Vec<String> = raw
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect();
        (!terms.is_empty()).then_some(Self { terms })
    }

    fn matches(&self, haystack: &str) -> bool {
        let lower = haystack.to_ascii_lowercase();
        self.terms.iter().all(|term| lower.contains(term.as_str()))
    }
}

const LABELS_SEARCH_META: &str =
    "labels track labels label editor templates format 3x3 slots hover presets";

fn node_context(root: &Value, schema: &Value, name: &str, parent_ctx: &str) -> String {
    let mut ctx = String::with_capacity(parent_ctx.len() + name.len() + 64);
    if !parent_ctx.is_empty() {
        ctx.push_str(parent_ctx);
        ctx.push(' ');
    }
    ctx.push_str(name);
    ctx.push(' ');
    ctx.push_str(&title(name));
    if let Some(desc) = description(root, schema) {
        ctx.push(' ');
        ctx.push_str(desc);
    }
    ctx
}

fn leaf_haystack(
    root: &Value,
    schema: &Value,
    name: &str,
    value: &Value,
    parent_ctx: &str,
) -> String {
    let mut text = node_context(root, schema, name, parent_ctx);
    let resolved = resolve(root, schema);
    for option in choices(resolved) {
        text.push(' ');
        text.push_str(option);
    }
    match value {
        Value::String(s) => {
            text.push(' ');
            text.push_str(s);
        }
        Value::Array(items) => {
            for item in items.iter().filter_map(Value::as_str) {
                text.push(' ');
                text.push_str(item);
            }
        }
        Value::Number(n) => {
            text.push(' ');
            text.push_str(&n.to_string());
        }
        Value::Bool(b) => {
            text.push_str(if *b { " true enabled on" } else { " false disabled off" });
        }
        _ => {}
    }
    text
}

fn section_matches(
    root: &Value,
    schema: &Value,
    name: &str,
    value: &Value,
    query: &SearchQuery,
) -> bool {
    if name == "labels" {
        return query.matches(LABELS_SEARCH_META);
    }
    node_matches(root, schema, name, value, "", query)
}

fn node_matches(
    root: &Value,
    schema: &Value,
    name: &str,
    value: &Value,
    parent_ctx: &str,
    query: &SearchQuery,
) -> bool {
    let Some(members) = value.as_object() else {
        return query.matches(&leaf_haystack(root, schema, name, value, parent_ctx));
    };
    let ctx = node_context(root, schema, name, parent_ctx);
    members.iter().any(|(child_name, child_val)| {
        let child_schema = property(root, schema, child_name);
        node_matches(root, child_schema, child_name, child_val, &ctx, query)
    })
}

fn count_root_matches(root: &Value, root_schema: &Value, edited: &Value, query: &SearchQuery) -> usize {
    let Some(sections) = edited.as_object() else {
        return 0;
    };
    sections
        .iter()
        .filter(|(_, val)| !val.as_object().is_some_and(|m| m.is_empty()))
        .map(|(name, val)| {
            if name == "labels" {
                return usize::from(query.matches(LABELS_SEARCH_META));
            }
            let section_schema = property(root, root_schema, name);
            count_node_matches(root, section_schema, name, val, "", query)
        })
        .sum()
}

fn count_node_matches(
    root: &Value,
    schema: &Value,
    name: &str,
    value: &Value,
    parent_ctx: &str,
    query: &SearchQuery,
) -> usize {
    let Some(members) = value.as_object() else {
        return usize::from(query.matches(&leaf_haystack(root, schema, name, value, parent_ctx)));
    };
    let ctx = node_context(root, schema, name, parent_ctx);
    members
        .iter()
        .map(|(child_name, child_val)| {
            let child_schema = property(root, schema, child_name);
            count_node_matches(root, child_schema, child_name, child_val, &ctx, query)
        })
        .sum()
}

/// Resolves schema `$ref` references.
fn resolve<'a>(root: &'a Value, mut schema: &'a Value) -> &'a Value {
    while let Some(target) = schema.get("$ref").and_then(Value::as_str) {
        match root.pointer(target.trim_start_matches('#')) {
            Some(found) => schema = found,
            None => break,
        }
    }
    schema
}

/// The schema of `object`'s member `name`.
fn property<'a>(root: &'a Value, object: &'a Value, name: &str) -> &'a Value {
    let object = resolve(root, object);
    object
        .pointer(&format!("/properties/{name}"))
        .or_else(|| object.get("additionalProperties"))
        .unwrap_or(&Value::Null)
}

/// Returns the field description, falling back to the referenced type's description.
fn description<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a str> {
    schema
        .get("description")
        .or_else(|| resolve(root, schema).get("description"))
        .and_then(Value::as_str)
}

/// Returns string values allowed by `const` and `enum` schemas.
fn choices(schema: &Value) -> Vec<&str> {
    let variants = schema.get("oneOf").and_then(Value::as_array);
    std::iter::once(schema)
        .chain(variants.into_iter().flatten())
        .flat_map(|schema| {
            let single = schema.get("const").and_then(Value::as_str);
            let listed = schema.get("enum").and_then(Value::as_array);
            single
                .into_iter()
                .chain(listed.into_iter().flatten().filter_map(Value::as_str))
        })
        .collect()
}

/// `wheel_step_max` as "Wheel step max".
fn title(name: &str) -> String {
    let mut text = name.replace('_', " ");
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}

/// Custom widget callback. Returns false to use the default widget for the setting.
type Special<'a> = &'a mut dyn FnMut(&mut Ui, egui::Id, &mut Value) -> bool;

/// Displays available maps by name and updates the selected asset path.
fn map_picker(ui: &mut Ui, id: egui::Id, maps: &[MapEntry], value: &mut Value) -> bool {
    let Value::String(path) = value else {
        return false;
    };
    let current = maps.iter().find(|map| map.path == *path);
    egui::ComboBox::from_id_salt(id)
        .width(FIELD_WIDTH)
        .height(400.0)
        .selected_text(current.map_or(path.as_str(), |map| map.name.as_str()))
        .show_ui(ui, |ui| {
            super::menu::apply_menu_style(ui);
            for map in maps {
                let resp = super::menu::radio(ui, path, map.path.clone(), &map.name)
                    .on_hover_text(format!("{}\n{} km", map.path, map.size_km));
                if resp.clicked() {
                    ui.close();
                }
            }
        });
    true
}

struct EditContext<'a, 's> {
    root: &'a Value,
    special: Special<'s>,
    query: Option<&'a SearchQuery>,
}

/// Widgets for `value`, which `schema` describes. Objects recurse; everything else is one row.
fn edit(
    ui: &mut Ui,
    ctx: &mut EditContext<'_, '_>,
    schema: &Value,
    value: &mut Value,
    id: egui::Id,
    parent_ctx: &str,
) {
    let Some(members) = value.as_object_mut() else {
        return;
    };
    for (name, member) in members {
        let member_schema = property(ctx.root, schema, name);
        if let Some(q) = ctx.query
            && !node_matches(ctx.root, member_schema, name, member, parent_ctx, q)
        {
            continue;
        }
        let id = id.with(name);
        if member.is_object() {
            let child_ctx = node_context(ctx.root, member_schema, name, parent_ctx);
            let mut header = egui::CollapsingHeader::new(title(name)).id_salt(id);
            if ctx.query.is_some() {
                header = header.id_salt(("settings_search_sub", id)).open(Some(true));
            }
            header.show(ui, |ui| {
                if let Some(text) = description(ctx.root, member_schema) {
                    ui.weak(text);
                }
                edit(ui, ctx, member_schema, member, id, &child_ctx);
            });
            continue;
        }
        let desc = description(ctx.root, member_schema);
        ui.horizontal(|ui| {
            let size = egui::vec2(LABEL_WIDTH, ui.spacing().interact_size.y);
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| {
                ui.set_min_width(LABEL_WIDTH);
                let label = ui.label(title(name));
                if let Some(text) = desc {
                    label.on_hover_text(text);
                }
            });
            if !(ctx.special)(ui, id, member) {
                leaf(ui, resolve(ctx.root, member_schema), member, id);
            }
        });
        if ctx.query.is_some()
            && let Some(text) = desc
        {
            ui.label(egui::RichText::new(text).small().weak());
            ui.add_space(2.0);
        }
    }
}

fn leaf(ui: &mut Ui, schema: &Value, value: &mut Value, id: egui::Id) {
    let bound = |name: &str| schema.get(name).and_then(Value::as_f64);
    match value {
        Value::Bool(on) => {
            ui.checkbox(on, "");
        }
        Value::Number(number) => {
            let whole = number.is_u64() || number.is_i64();
            let mut x = number.as_f64().unwrap_or_default();
            let before = x;
            match (bound("minimum"), bound("maximum")) {
                (Some(min), Some(max)) => {
                    ui.spacing_mut().slider_width = FIELD_WIDTH - 60.0;
                    let slider = egui::Slider::new(&mut x, min..=max)
                        .logarithmic(min > 0.0 && max / min >= 100.0)
                        .clamping(egui::SliderClamping::Always);
                    ui.add(if whole { slider.integer() } else { slider });
                }
                (min, max) => {
                    let range = min.unwrap_or(f64::MIN)..=max.unwrap_or(f64::MAX);
                    ui.add(egui::DragValue::new(&mut x).range(range));
                }
            }
            if x != before {
                *value = if whole {
                    json!(x.round() as i64)
                } else {
                    json!(x)
                };
            }
        }
        Value::String(text) => {
            let options = choices(schema);
            let is_color = schema
                .get("pattern")
                .and_then(Value::as_str)
                .is_some_and(|pattern| pattern.starts_with("^#"));
            if !options.is_empty() {
                egui::ComboBox::from_id_salt(id)
                    .selected_text(text.as_str())
                    .show_ui(ui, |ui| {
                        super::menu::apply_menu_style(ui);
                        for option in options {
                            if super::menu::radio(ui, text, option.to_owned(), option).clicked() {
                                ui.close();
                            }
                        }
                    });
            } else if let Some(mut rgb) = is_color.then(|| parse_color(text)).flatten() {
                if ui.color_edit_button_srgb(&mut rgb).changed() {
                    *text = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
                }
            } else if let Some(new) = text_field(ui, id, text) {
                *text = new;
            }
        }
        Value::Array(items) if items.iter().all(Value::is_string) => {
            let joined = items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            if let Some(new) = text_field(ui, id, &joined) {
                *items = new
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(|item| json!(item))
                    .collect();
            }
        }
        // These types currently require editing the configuration file.
        other => {
            let text = if other.is_null() {
                "not set".to_owned()
            } else {
                other.to_string()
            };
            ui.weak(text);
        }
    }
}

fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    let channel = |i: usize| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok();
    Some([channel(0)?, channel(1)?, channel(2)?])
}

/// Commits text edits on Enter or focus loss to avoid applying incomplete values.
fn text_field(ui: &mut Ui, id: egui::Id, current: &str) -> Option<String> {
    let mut text = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_else(|| current.to_owned());
    let response = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(id.with("text"))
            .desired_width(FIELD_WIDTH),
    );
    if response.has_focus() {
        ui.data_mut(|data| data.insert_temp(id, text));
        return None;
    }
    ui.data_mut(|data| data.remove::<String>(id));
    (response.lost_focus() && text != current).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        serde_json::to_value(Config::json_schema()).unwrap()
    }

    #[test]
    fn config_survives_the_trip_through_json() {
        let mut config = Config::default();
        config.maps.insert(
            "maps/N.png".into(),
            crate::config::MapInfo {
                name: Some("Nevada".into()),
                ..Default::default()
            },
        );
        config.camera.wheel_step = 1.3;
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(serde_json::from_value::<Config>(value).unwrap(), config);
    }

    #[test]
    fn schema_tells_each_widget_what_it_needs() {
        let schema = schema();
        let root = resolve(&schema, &schema);

        let camera = property(&schema, root, "camera");
        let wheel_step = resolve(&schema, property(&schema, camera, "wheel_step"));
        assert_eq!(wheel_step["minimum"], 1.01);
        assert_eq!(wheel_step["maximum"], 4.0);
        assert!(description(&schema, property(&schema, camera, "wheel_step")).is_some());
        assert!(description(&schema, camera).is_some());

        let graphics = property(&schema, root, "graphics");
        let vsync = resolve(&schema, property(&schema, graphics, "vsync"));
        assert_eq!(choices(vsync), ["relaxed", "on", "off"]);

        let map = property(&schema, root, "map");
        let background = resolve(&schema, property(&schema, map, "background"));
        assert!(background["pattern"].as_str().unwrap().starts_with("^#"));

        let maps = property(&schema, root, "maps");
        let entry = property(&schema, maps, "maps/N.png");
        assert!(property(&schema, entry, "size_km").is_object());
    }

    #[test]
    fn an_untouched_window_changes_nothing() {
        let config = Config::default();
        let status = Status {
            config: &config,
            config_path: None,
            available_maps: &["maps/Korea.jpg".to_owned()],
            fps: 60.0,
            can_open_file: true,
            world_time: None,
            replay: None,
            live: None,
            active_coalitions: Vec::new(),
            has_annotations: false,
            selected: None,
            summary_pills: Vec::new(),
            hover_card: None,
            threat_links: None,
            gci_alerts: Vec::new(),
            gci_alerts_total: 0,
            alert_beacons: Vec::new(),
            cursor_readout: None,
            bullseye_hud: None,
            pixels_per_meter: 0.001,
            time_s: 0.0,
            mode_toast: None,
            borderless: false,
        };
        let ctx = egui::Context::default();
        let mut settings = Settings {
            open: true,
            ..Default::default()
        };
        let mut commands = Vec::new();
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                settings.show(ui, &status, &mut commands);
            });
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }
        assert!(commands.is_empty());
        assert_eq!(settings.problem, None);
    }

    #[test]
    fn titles_and_colors() {
        assert_eq!(title("wheel_step_max"), "Wheel step max");
        assert_eq!(parse_color("#3f3F50"), Some([0x3f, 0x3f, 0x50]));
        assert_eq!(parse_color("#3f3f5"), None);
        assert_eq!(parse_color("blue"), None);
    }

    #[test]
    fn search_matches_paths_descriptions_choices_and_values() {
        let schema = schema();
        let root = resolve(&schema, &schema);
        let value = serde_json::to_value(Config::default()).unwrap();

        let matches_section = |q: &str, section: &str| {
            let query = SearchQuery::parse(q).unwrap();
            let sec_schema = property(&schema, root, section);
            section_matches(&schema, sec_schema, section, &value[section], &query)
        };

        // Multi-word parent + leaf name match.
        assert!(matches_section("radar stroke", "radar"));
        assert!(!matches_section("radar stroke", "camera"));
        // Description match ("synchronization" is in graphics.vsync description).
        assert!(matches_section("synchronization", "graphics"));
        // Enum choice match ("sticky" is a BullseyeLabelMode variant).
        assert!(matches_section("sticky", "radar"));
        // Current value match ("KeyL" is the default toggle_label_editor keybinding).
        assert!(matches_section("KeyL", "keys"));
        // Labels section shortcut search.
        assert!(matches_section("label editor", "labels"));
        // Zero matches for unknown terms.
        let none = SearchQuery::parse("zzz_does_not_exist").unwrap();
        assert_eq!(count_root_matches(&schema, root, &value, &none), 0);
    }
}
