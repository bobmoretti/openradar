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

/// Resolves an ACMI recording: returns `query` directly if it names a file on disk, otherwise
/// searches `assets.toml` (falling back to `fallback_root` if run outside the repo) and fetches it.
pub fn resolve_recording(
    query: Option<&str>,
    fallback_root: impl Into<std::path::PathBuf>,
    on_progress: &mut dyn FnMut(Progress),
) -> std::result::Result<std::path::PathBuf, String> {
    if let Some(q) = query
        && std::path::Path::new(q).is_file()
    {
        return Ok(q.into());
    }
    let store = Store::discover()
        .or_else(|_| Store::open(fallback_root))
        .map_err(|e| e.to_string())?;
    let asset = store.manifest().search(query, ".acmi").map_err(|e| match query {
        Some(q) => format!("{q:?} isn't a file, and {e}"),
        None => e.to_string(),
    })?;
    store.object(asset, on_progress).map_err(|e| e.to_string())
}
