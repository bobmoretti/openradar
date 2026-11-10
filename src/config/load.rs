//! Finding and reading the config file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::Config;

const FILE_NAME: &str = "config.toml";
const SCHEMA_FILE_NAME: &str = "config.schema.json";

/// What a new config file starts as: every setting at its default, with comments.
pub(super) const TEMPLATE: &str = include_str!("default.toml");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("{}: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("{}: {problem}", path.display())]
    Invalid { path: PathBuf, problem: String },
    #[error("can't write {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
}

/// Where the config file is, and whether the app looks after that place.
#[derive(Clone, Debug, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    /// False for a file named on the command line: it must already exist, and nothing is
    /// written next to it.
    managed: bool,
}

/// The config file to use: `cli` if given, else a `config.toml` next to the executable if
/// there is one (a portable install), else the one in the per-user config directory. `None`
/// when there is no per-user directory to fall back to.
pub fn locate(cli: Option<&Path>) -> Option<Location> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));
    let user_dir =
        directories::ProjectDirs::from("", "", "orng").map(|dirs| dirs.config_dir().to_owned());
    choose(cli, exe_dir.as_deref(), user_dir.as_deref())
}

fn choose(cli: Option<&Path>, exe_dir: Option<&Path>, user_dir: Option<&Path>) -> Option<Location> {
    if let Some(path) = cli {
        return Some(Location {
            path: path.to_owned(),
            managed: false,
        });
    }
    let portable = exe_dir
        .map(|dir| dir.join(FILE_NAME))
        .filter(|path| path.is_file());
    let path = portable.or_else(|| user_dir.map(|dir| dir.join(FILE_NAME)))?;
    Some(Location {
        path,
        managed: true,
    })
}

/// Reads the config at startup. In a place the app looks after, a missing file is created
/// from the template and the schema next to it is kept up to date.
pub fn open(location: &Location) -> Result<Config, Error> {
    let path = &location.path;
    if location.managed {
        if !path.exists() {
            match create(path) {
                Ok(()) => log::info!("Created {}", path.display()),
                Err(err) => {
                    log::warn!("Can't create {}: {err}", path.display());
                    return Ok(Config::default());
                }
            }
        }
        if let Err(err) = write_schema(&path.with_file_name(SCHEMA_FILE_NAME)) {
            log::debug!("Can't write the config schema: {err}");
        }
    }
    load(path)
}

/// Reads and checks the file at `path`. Settings it doesn't know are reported in the log and
/// otherwise ignored.
pub fn load(path: &Path) -> Result<Config, Error> {
    let text = fs::read_to_string(path).map_err(|source| Error::Read {
        path: path.to_owned(),
        source,
    })?;
    let (config, unknown) = parse(&text).map_err(|source| Error::Parse {
        path: path.to_owned(),
        source: Box::new(source),
    })?;
    for key in unknown {
        log::warn!("{}: unknown setting `{key}` ignored", path.display());
    }
    config.check().map_err(|problem| Error::Invalid {
        path: path.to_owned(),
        problem,
    })?;
    Ok(config)
}

/// The config in `text`, and the keys in it that aren't settings.
pub(super) fn parse(text: &str) -> Result<(Config, Vec<String>), toml::de::Error> {
    let mut unknown = Vec::new();
    let deserializer = toml::Deserializer::parse(text)?;
    let config = serde_ignored::deserialize(deserializer, |path| unknown.push(path.to_string()))?;
    Ok((config, unknown))
}

fn create(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, TEMPLATE)
}

fn write_schema(path: &Path) -> io::Result<()> {
    let mut schema = serde_json::to_string_pretty(&Config::json_schema())?;
    schema.push('\n');
    if fs::read_to_string(path).is_ok_and(|current| current == schema) {
        return Ok(());
    }
    fs::write(path, schema)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(text: &str) -> Result<Config, String> {
        let (config, _) = parse(text).map_err(|e| e.to_string())?;
        config.check()?;
        Ok(config)
    }

    #[test]
    fn template_is_the_defaults() {
        let (config, unknown) = parse(TEMPLATE).unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(unknown, Vec::<String>::new());
        config.check().unwrap();
    }

    #[test]
    fn defaults_round_trip() {
        let text = toml::to_string(&Config::default()).unwrap();
        assert_eq!(checked(&text).unwrap(), Config::default());
    }

    #[test]
    fn empty_file_is_the_defaults() {
        assert_eq!(checked("").unwrap(), Config::default());
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let config =
            checked("[camera]\nwheel_step = 1.5\n[maps.\"maps/N.png\"]\nsize_km = 512").unwrap();
        assert_eq!(config.camera.wheel_step, 1.5);
        assert_eq!(config.camera.zoom_tau, Config::default().camera.zoom_tau);
        assert_eq!(config.maps["maps/N.png"].size_km, Some(512.0));
        assert_eq!(config.maps["maps/N.png"].name, None);
    }

    #[test]
    fn unknown_keys_are_reported_not_fatal() {
        let (config, unknown) = parse("[camera]\nwheel_stepp = 2.0\n[radar]\nsize = 1").unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(unknown, ["camera.wheel_stepp", "radar"]);
    }

    #[test]
    fn bad_values_name_the_setting() {
        let err = checked("[camera]\nwheel_step = 0.5").unwrap_err();
        assert!(err.contains("camera.wheel_step"), "{err}");
        let err = checked("[camera.fly_to]\nmin_seconds = 3.0").unwrap_err();
        assert!(err.contains("camera.fly_to.min_seconds"), "{err}");
        let err = checked("[maps.\"maps/Korea.jpg\"]\nsize_km = 0").unwrap_err();
        assert!(err.contains("maps.\"maps/Korea.jpg\".size_km"), "{err}");
        let err = checked("[keys]\nfit_theater = [\"Hyper+Home\"]").unwrap_err();
        assert!(err.contains("modifier"), "{err}");
        let err = checked("[map]\nbackground = \"blue\"").unwrap_err();
        assert!(err.contains("color"), "{err}");
        let err = checked("[graphics]\nvsync = \"sometimes\"").unwrap_err();
        assert!(err.contains("relaxed"), "{err}");
    }

    #[test]
    fn schema_describes_settings_and_ranges() {
        let schema = serde_json::to_value(Config::json_schema()).unwrap();
        let camera = &schema["$defs"]["Camera"];
        assert_eq!(camera["additionalProperties"], false);
        let wheel_step = &camera["properties"]["wheel_step"];
        assert_eq!(wheel_step["minimum"], 1.01);
        assert!(
            wheel_step["description"]
                .as_str()
                .unwrap()
                .contains("notch")
        );
    }

    #[test]
    fn location_precedence() {
        let root = std::env::temp_dir().join(format!("orng-config-test-{}", std::process::id()));
        let (exe_dir, user_dir) = (root.join("exe"), root.join("user"));
        fs::create_dir_all(&exe_dir).unwrap();
        let choose = |cli: Option<&str>| {
            choose(cli.map(Path::new), Some(&exe_dir), Some(&user_dir)).map(|l| l.path)
        };

        assert_eq!(choose(None), Some(user_dir.join(FILE_NAME)));
        fs::write(exe_dir.join(FILE_NAME), "").unwrap();
        assert_eq!(choose(None), Some(exe_dir.join(FILE_NAME)));
        assert_eq!(choose(Some("mine.toml")), Some("mine.toml".into()));
        assert_eq!(super::choose(None, None, None), None);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn open_creates_the_file_and_schema() {
        let root = std::env::temp_dir().join(format!("orng-config-open-{}", std::process::id()));
        let location = choose(None, None, Some(&root)).unwrap();
        assert_eq!(open(&location).unwrap(), Config::default());
        assert_eq!(fs::read_to_string(&location.path).unwrap(), TEMPLATE);
        assert!(root.join(SCHEMA_FILE_NAME).is_file());

        let missing = choose(Some(&root.join("nope.toml")), None, None).unwrap();
        assert!(matches!(open(&missing), Err(Error::Read { .. })));
        assert!(!missing.path.exists());

        fs::remove_dir_all(&root).unwrap();
    }
}
