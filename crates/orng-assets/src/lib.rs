//! Binary assets that live outside the source repository.
//!
//! `assets.toml` records asset paths, SHA-256 hashes and file sizes.
//! Source files are downloaded from a public bucket and cached in `.assets/`.
//! Converted BC7 KTX2 textures are cached in `.assets/derived/` and a second bucket,
//! keyed by [`texture::derived_key`].
//!
//! Lookup priority:
//!
//! 1. Local override at `assets-local/<path>`.
//! 2. Cached object named by its hash.
//! 3. Download from the source bucket.
//!

mod error;
mod hash;
mod manifest;
mod store;
pub mod texture;

pub use error::{Error, Result};
pub use hash::{sha256_file, sha256_hex};
pub use manifest::{Asset, MANIFEST_FILE, Manifest, Remote, SearchError, normalize_path};
pub use store::{Progress, Store};

/// Path to an asset for use in tests, downloading it if needed.
///
/// Finds the repo by walking up from the current directory to `assets.toml`, so it works from
/// any crate in the workspace.
///
/// # Panics
/// If the manifest can't be found or the asset can't be fetched; the message says why.
pub fn fixture(path: &str) -> std::path::PathBuf {
    let store = Store::discover().unwrap_or_else(|e| panic!("test fixture {path}: {e}"));
    store
        .get(path)
        .unwrap_or_else(|e| panic!("test fixture {path}: {e}"))
}
