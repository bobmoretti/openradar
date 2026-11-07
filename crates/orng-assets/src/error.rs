use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("couldn't find assets.toml in {0} or any parent directory")]
    ManifestNotFound(PathBuf),

    #[error("{path}: invalid manifest: {source}")]
    Manifest {
        path: PathBuf,
        source: toml::de::Error,
    },

    #[error("asset {0:?} isn't listed in assets.toml")]
    UnknownAsset(String),

    #[error("asset {0:?} isn't marked `texture = true` in assets.toml")]
    NotATexture(String),

    #[error("download {url}: {source}")]
    Download { url: String, source: ureq::Error },

    #[error("download {url}: expected {expected}, got {actual}")]
    Mismatch {
        url: String,
        expected: String,
        actual: String,
    },

    #[error("remote {0:?} in assets.toml isn't set (or override it with {1})")]
    NoRemote(&'static str, &'static str),

    #[error(
        "texture {0:?} isn't in the derived bucket and this build can't convert it \
         (enable the orng-assets `convert` feature)"
    )]
    CannotConvert(String),

    #[error("convert {path}: {message}")]
    Convert { path: PathBuf, message: String },
}

pub(crate) trait IoContext<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T> {
        self.map_err(|source| Error::Io {
            path: path.into(),
            source,
        })
    }
}
