//! Asset lookup for development and release builds.
//!
//! Dev builds (`dev-assets` feature, on by default) use the checkout's `assets.toml`, fetching
//! anything missing at startup. Release builds made by `cargo xtask dist` read the `assets/`
//! folder next to the executable, with textures already converted to `<path>.ktx2`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

#[cfg(feature = "dev-assets")]
pub struct Assets(orng_assets::Store);

#[cfg(feature = "dev-assets")]
impl Assets {
    pub fn init() -> Self {
        let fail = |e: orng_assets::Error| -> ! {
            panic!("assets: {e}\nrun `cargo xtask assets` for details")
        };
        let store =
            orng_assets::Store::open(env!("CARGO_MANIFEST_DIR")).unwrap_or_else(|e| fail(e));
        if !store.is_current() {
            log::info!("assets out of date; fetching");
            store
                .sync(&mut |p| match p {
                    orng_assets::Progress::Downloading { path, .. } => log::info!("fetch {path}"),
                    orng_assets::Progress::Converting { path } => log::info!("convert {path}"),
                })
                .unwrap_or_else(|e| fail(e));
        }
        Self(store)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0
            .get(name)
            .unwrap_or_else(|e| panic!("asset {name}: {e}"))
    }

    pub fn texture(&self, name: &str) -> Result<PathBuf, String> {
        let local = Path::new(name);
        if local.is_file() {
            return Ok(local.to_path_buf());
        }
        self.0.texture(name).map_err(|e| e.to_string())
    }

    /// Returns the asset paths of available theater maps.
    pub fn maps(&self) -> Vec<String> {
        let assets = &self.0.manifest().assets;
        assets
            .iter()
            .filter(|asset| asset.texture && asset.path.starts_with("maps/"))
            .map(|asset| asset.path.clone())
            .collect()
    }

    /// An ACMI recording: `query` if it's a file, otherwise the recording in `assets.toml` whose
    /// path contains it (or the only recording, without a query).
    pub fn recording(&self, query: Option<&str>) -> Result<PathBuf, String> {
        if let Some(q) = query
            && Path::new(q).is_file()
        {
            return Ok(q.into());
        }
        let asset = self.0.manifest().search(query, ".acmi").map_err(|e| match query {
            Some(q) => format!("{q:?} isn't a file, and {e}"),
            None => e.to_string(),
        })?;
        self.0.get(&asset.path).map_err(|e| e.to_string())
    }
}

#[cfg(not(feature = "dev-assets"))]
pub struct Assets(PathBuf);

#[cfg(not(feature = "dev-assets"))]
impl Assets {
    pub fn init() -> Self {
        let exe = std::env::current_exe().expect("can't locate the executable");
        Self(
            exe.parent()
                .expect("executable has a parent directory")
                .join("assets"),
        )
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Must match `orng_assets::texture::bundled_name`.
    pub fn texture(&self, name: &str) -> Result<PathBuf, String> {
        let local = Path::new(name);
        if local.is_file() {
            return Ok(local.to_path_buf());
        }
        let path = self.0.join(format!("{name}.ktx2"));
        if path.is_file() {
            Ok(path)
        } else {
            Err(format!("{} not found", path.display()))
        }
    }

    /// Returns the asset paths of available theater maps.
    pub fn maps(&self) -> Vec<String> {
        let Ok(dir) = std::fs::read_dir(self.0.join("maps")) else {
            return Vec::new();
        };
        dir.filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter_map(|file| Some(format!("maps/{}", file.strip_suffix(".ktx2")?)))
            .collect()
    }

    /// Release builds accept local recording files only.
    pub fn recording(&self, query: Option<&str>) -> Result<PathBuf, String> {
        match query {
            Some(q) if Path::new(q).is_file() => Ok(q.into()),
            Some(q) => Err(format!("{q:?} isn't a file")),
            None => Err("pass the recording to play".into()),
        }
    }
}
