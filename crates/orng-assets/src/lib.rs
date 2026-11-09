//! Binary assets that live outside the source repository.
//!
//! Asset metadata stored at `assets.toml` in the repo root (logical path, sha256 and file size).
//! Data is backed by a public storage bucket. They are cached locally in `.assets/`. Textures are
//!  converted to BC7 KTX2; those conversions are stored in `.assets/derived/` (and in a second bucket
//! for CI/deployment). They are keyed by [`texture::derived_key`].
//!
//! Lookup priority:
//!     1.`assets-local/<path>` (uncommitted work in progress)
//!     2. the hash-named object in the cache
//!     3. download if missing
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
