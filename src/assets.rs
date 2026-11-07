//! Where the app finds its binary assets.
//!
//! Dev builds (`dev-assets` feature, on by default) use the checkout's `assets.toml`, fetching
//! anything missing at startup. Player builds made by `cargo xtask dist` read the `assets/`
//! folder next to the executable, with textures already converted to `<path>.ktx2`.

// Nothing loads assets yet.
#![allow(dead_code)]

use std::path::PathBuf;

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

    pub fn texture(&self, name: &str) -> PathBuf {
        self.0
            .texture(name)
            .unwrap_or_else(|e| panic!("texture {name}: {e}"))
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
    pub fn texture(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.ktx2"))
    }
}
