//! Saves configuration changes while preserving TOML comments and formatting.

use std::fs;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, TableLike};

use super::Config;
use super::load::Error;
use super::template::default_template;

/// Updates the file at `path` to hold `config`. Only the settings whose values differ from
/// what the file already says are touched, so comments, ordering and settings left at
/// their defaults stay as the user wrote them. A missing file starts from the template.
pub fn save(path: &Path, config: &Config) -> Result<(), Error> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => default_template().to_owned(),
        Err(source) => {
            return Err(Error::Read {
                path: path.to_owned(),
                source,
            });
        }
    };
    let text = merged(&existing, config).map_err(|problem| Error::Invalid {
        path: path.to_owned(),
        problem,
    })?;

    // Write a temporary file in the same directory, then rename it over the destination.
    let write = |source| Error::Write {
        path: path.to_owned(),
        source,
    };
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(write)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    fs::write(&tmp, text).map_err(write)?;
    fs::rename(&tmp, path).map_err(write)
}

/// `existing` with the settings that differ from `config` rewritten.
fn merged(existing: &str, config: &Config) -> Result<String, String> {
    let mut doc: DocumentMut = existing
        .parse()
        .map_err(|err| format!("not saved, the file has a syntax error: {err}"))?;
    // Compare parsed settings. If deserialization fails, treat every setting as changed.
    let old = super::load::parse(existing)
        .ok()
        .map(|(config, _)| document(&config));
    let new = document(config);
    merge(
        doc.as_table_mut(),
        new.as_table(),
        old.as_ref().map(|old| old.as_table() as &dyn TableLike),
    );
    let mut out = doc.to_string();
    if existing.contains("\r\n") {
        out = out.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Ok(out)
}

fn document(config: &Config) -> DocumentMut {
    toml::to_string(config)
        .expect("a config always serializes")
        .parse()
        .expect("serialized TOML always parses")
}

fn merge(doc: &mut dyn TableLike, new: &dyn TableLike, old: Option<&dyn TableLike>) {
    for (key, new_item) in new.iter() {
        let old_item = old.and_then(|old| old.get(key));
        if let Some(new_table) = new_item.as_table_like() {
            let old_table = old_item.and_then(Item::as_table_like);
            let unchanged = old_item.is_some_and(|old| same(old, new_item));
            if doc.get(key).and_then(Item::as_table_like).is_none() {
                if unchanged {
                    continue;
                }
                doc.insert(key, Item::Table(Table::new()));
            }
            if let Some(doc_table) = doc.get_mut(key).and_then(Item::as_table_like_mut) {
                merge(doc_table, new_table, old_table);
            }
            continue;
        }
        if old_item.is_some_and(|old| same(old, new_item)) {
            continue;
        }
        let Some(new_value) = new_item.as_value() else {
            continue;
        };
        match doc.get_mut(key).and_then(Item::as_value_mut) {
            Some(value) => {
                // Keep a trailing comment on the line.
                let decor = value.decor().clone();
                *value = new_value.clone();
                *value.decor_mut() = decor;
            }
            None => {
                doc.insert(key, new_item.clone());
            }
        }
    }
    // Remove cleared optional settings and deleted entries.
    if let Some(old) = old {
        for (key, _) in old.iter() {
            if !new.contains_key(key) {
                doc.remove(key);
            }
        }
    }
}

/// Compares tables recursively and values without surrounding whitespace or comments.
fn same(a: &Item, b: &Item) -> bool {
    match (a.as_table_like(), b.as_table_like()) {
        (Some(a), Some(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, item)| b.get(key).is_some_and(|other| same(item, other)))
        }
        (None, None) => match (a.as_value(), b.as_value()) {
            (Some(a), Some(b)) => {
                a.clone().decorated("", "").to_string() == b.clone().decorated("", "").to_string()
            }
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MapInfo;
    use crate::config::load::parse;

    fn loaded(text: &str) -> Config {
        parse(text).unwrap().0
    }

    #[test]
    fn unchanged_config_leaves_the_file_alone() {
        let template = default_template();
        assert_eq!(merged(template, &Config::default()).unwrap(), template);
        let crlf_template = template.replace('\n', "\r\n");
        assert_eq!(
            merged(&crlf_template, &Config::default()).unwrap(),
            crlf_template
        );
        let sparse = "# mine\n[camera]\nwheel_step = 1.5 # snappy\n";
        assert_eq!(merged(sparse, &loaded(sparse)).unwrap(), sparse);
        assert_eq!(merged("", &Config::default()).unwrap(), "");
    }

    #[test]
    fn changed_settings_keep_their_comments() {
        let text = "# mine\n[camera]\n# how far a notch goes\nwheel_step = 1.5 # snappy\nzoom_tau = 0.05\n";
        let mut config = loaded(text);
        config.camera.wheel_step = 1.3;
        let saved = merged(text, &config).unwrap();
        assert_eq!(
            saved,
            "# mine\n[camera]\n# how far a notch goes\nwheel_step = 1.3 # snappy\nzoom_tau = 0.05\n"
        );
        assert_eq!(loaded(&saved), config);
    }

    #[test]
    fn new_settings_are_added_where_they_belong() {
        let text = "[camera]\nwheel_step = 1.5\n";
        let mut config = loaded(text);
        config.camera.zoom_tau = 0.05;
        config.camera.fling.tau = 0.3;
        config.map.current = "maps/other.png".into();
        config.maps.insert(
            "maps/N.png".into(),
            MapInfo {
                name: Some("Nevada".into()),
                ..Default::default()
            },
        );
        let saved = merged(text, &config).unwrap();
        assert_eq!(loaded(&saved), config);
        assert!(
            saved.starts_with("[camera]\nwheel_step = 1.5\nzoom_tau = 0.05\n"),
            "{saved}"
        );
        assert!(
            !saved.contains("key_pan_speed"),
            "defaults stay out: {saved}"
        );
    }

    #[test]
    fn cleared_and_removed_settings_go_away() {
        let text = "[maps.\"maps/A.png\"]\nname = \"A\"\nsize_km = 512.0\n[maps.\"maps/B.png\"]\nname = \"B\"\n";
        let mut config = loaded(text);
        config.maps.get_mut("maps/A.png").unwrap().size_km = None;
        config.maps.remove("maps/B.png");
        let saved = merged(text, &config).unwrap();
        assert_eq!(loaded(&saved), config);
        assert!(!saved.contains("size_km"), "{saved}");
        assert!(!saved.contains("B.png"), "{saved}");
    }

    #[test]
    fn a_file_that_does_not_parse_is_not_overwritten() {
        assert!(merged("this is [not toml", &Config::default()).is_err());
    }

    #[test]
    fn a_file_with_bad_values_gets_them_replaced() {
        let text = "[camera]\nwheel_step = \"fast\"\n";
        let saved = merged(text, &Config::default()).unwrap();
        assert_eq!(loaded(&saved), Config::default());
    }

    #[test]
    fn save_creates_and_replaces_the_file() {
        let dir = std::env::temp_dir().join(format!("orng-config-save-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut config = Config::default();
        config.camera.wheel_step = 1.4;
        save(&path, &config).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("#:schema"), "starts from the template");
        assert_eq!(loaded(&text), config);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temp file left");
        fs::remove_dir_all(&dir).unwrap();
    }
}
