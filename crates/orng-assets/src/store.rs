use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use sha2::{Digest, Sha256};

use crate::{
    Asset, Error, MANIFEST_FILE, Manifest, Result,
    error::IoContext,
    hash::{hex, sha256_file, sha256_hex},
    texture,
};

const CACHE_DIR: &str = ".assets";
const LOCAL_DIR: &str = "assets-local";

/// Reported while [`Store::sync`] (or a lookup that has to fetch) does slow work.
#[derive(Debug, Clone, Copy)]
pub enum Progress<'a> {
    Downloading { path: &'a str, bytes: Option<u64> },
    Converting { path: &'a str },
}

type ProgressFn<'p> = dyn FnMut(Progress<'_>) + 'p;

/// The asset manifest of one checkout plus its local cache.
pub struct Store {
    root: PathBuf,
    manifest: Manifest,
    manifest_hash: String,
    agent: ureq::Agent,
}

enum Expect<'a> {
    Hash { sha256: &'a str, size: u64 },
    Ktx2,
}

impl Store {
    /// Opens the checkout whose `assets.toml` is in `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        let (manifest, bytes) = Manifest::load(&root.join(MANIFEST_FILE))?;
        Ok(Self {
            root,
            manifest,
            manifest_hash: sha256_hex(&bytes),
            agent: ureq::Agent::new_with_defaults(),
        })
    }

    /// Opens the nearest checkout at or above the current directory.
    pub fn discover() -> Result<Self> {
        let cwd = std::env::current_dir().at(".")?;
        match cwd.ancestors().find(|d| d.join(MANIFEST_FILE).is_file()) {
            Some(root) => Self::open(root),
            None => Err(Error::ManifestNotFound(cwd)),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn object_path(&self, sha256: &str) -> PathBuf {
        let fanout = sha256.get(..2).unwrap_or("__");
        self.root
            .join(CACHE_DIR)
            .join("objects")
            .join(fanout)
            .join(sha256)
    }

    pub fn derived_path(&self, key: &str) -> PathBuf {
        self.root
            .join(CACHE_DIR)
            .join("derived")
            .join(format!("{key}.ktx2"))
    }

    fn stamp_path(&self) -> PathBuf {
        self.root.join(CACHE_DIR).join("stamp")
    }

    /// `assets-local/<path>`, if it exists.
    pub fn local_override(&self, path: &str) -> Option<PathBuf> {
        let p = self.root.join(LOCAL_DIR).join(path);
        p.is_file().then_some(p)
    }

    fn asset(&self, path: &str) -> Result<&Asset> {
        self.manifest
            .find(path)
            .ok_or_else(|| Error::UnknownAsset(path.to_owned()))
    }

    /// File for a logical path: the local override, else the cached object (fetched if missing).
    pub fn get(&self, path: &str) -> Result<PathBuf> {
        if let Some(p) = self.local_override(path) {
            return Ok(p);
        }
        self.object(self.asset(path)?, &mut |_| {})
    }

    /// KTX2 texture for a logical path. A local override is converted on the spot; otherwise the
    /// derived cache, then the derived bucket, then local conversion are tried in turn.
    pub fn texture(&self, path: &str) -> Result<PathBuf> {
        if let Some(src) = self.local_override(path) {
            let (sha256, _) = sha256_file(&src)?;
            let dest = self.derived_path(&texture::derived_key(&sha256));
            if !dest.is_file() {
                convert_into(path, &src, &dest)?;
            }
            return Ok(dest);
        }
        let asset = self.asset(path)?;
        if !asset.texture {
            return Err(Error::NotATexture(path.to_owned()));
        }
        self.derived(asset, &mut |_| {})
    }

    /// The cached object for a manifest entry, downloading it if missing.
    pub fn object(&self, asset: &Asset, progress: &mut ProgressFn) -> Result<PathBuf> {
        let dest = self.object_path(&asset.sha256);
        if has_size(&dest, asset.size) {
            return Ok(dest);
        }
        progress(Progress::Downloading {
            path: &asset.path,
            bytes: Some(asset.size),
        });
        let url = format!("{}/{}", self.manifest.remote.originals_url()?, asset.sha256);
        self.download(
            &url,
            &dest,
            Expect::Hash {
                sha256: &asset.sha256,
                size: asset.size,
            },
        )?;
        Ok(dest)
    }

    /// The generated texture for a manifest entry (ignores local overrides).
    pub fn derived(&self, asset: &Asset, progress: &mut ProgressFn) -> Result<PathBuf> {
        let key = texture::derived_key(&asset.sha256);
        let dest = self.derived_path(&key);
        if dest.is_file() {
            return Ok(dest);
        }
        if let Ok(base) = self.manifest.remote.derived_url() {
            progress(Progress::Downloading {
                path: &asset.path,
                bytes: None,
            });
            match self.download(&format!("{base}/{key}"), &dest, Expect::Ktx2) {
                Ok(()) => return Ok(dest),
                Err(e) => log::debug!("{}: not in derived bucket ({e}); converting", asset.path),
            }
        }
        let src = self.object(asset, progress)?;
        progress(Progress::Converting { path: &asset.path });
        convert_into(&asset.path, &src, &dest)?;
        Ok(dest)
    }

    /// True if the last [`sync`](Self::sync) was for this exact manifest and every file it
    /// produced is still present. Cheap: compares the stamp and file sizes, doesn't re-hash.
    pub fn is_current(&self) -> bool {
        let stamp = fs::read_to_string(self.stamp_path()).unwrap_or_default();
        stamp.trim() == self.manifest_hash
            && self.manifest.assets.iter().all(|a| {
                has_size(&self.object_path(&a.sha256), a.size)
                    && (!a.texture
                        || self
                            .derived_path(&texture::derived_key(&a.sha256))
                            .is_file())
            })
    }

    /// Fetches every asset and prepares every texture, then records the stamp.
    pub fn sync(&self, progress: &mut ProgressFn) -> Result<()> {
        for asset in &self.manifest.assets {
            self.object(asset, progress)?;
        }
        for asset in self.manifest.assets.iter().filter(|a| a.texture) {
            self.derived(asset, progress)?;
        }
        let stamp = self.stamp_path();
        write_atomic(&stamp, self.manifest_hash.as_bytes())
    }

    /// Re-hashes every cached object. Corrupt ones are deleted so the next sync refetches them.
    /// Returns a description of each problem found.
    pub fn verify(&self) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        for asset in &self.manifest.assets {
            let path = self.object_path(&asset.sha256);
            if !path.is_file() {
                problems.push(format!("{}: not downloaded", asset.path));
                continue;
            }
            let (sha256, size) = sha256_file(&path)?;
            if sha256 != asset.sha256 || size != asset.size {
                problems.push(format!("{}: corrupt cache entry, removed", asset.path));
                fs::remove_file(&path).at(&path)?;
            }
        }
        Ok(problems)
    }

    /// Copies a file into the cache under its hash, returning (sha256, size).
    pub fn import(&self, src: &Path) -> Result<(String, u64)> {
        let (sha256, size) = sha256_file(src)?;
        let dest = self.object_path(&sha256);
        if !has_size(&dest, size) {
            let bytes = fs::read(src).at(src)?;
            write_atomic(&dest, &bytes)?;
        }
        Ok((sha256, size))
    }

    fn download(&self, url: &str, dest: &Path, expect: Expect) -> Result<()> {
        let download_err = |source| Error::Download {
            url: url.to_owned(),
            source,
        };
        let response = self.agent.get(url).call().map_err(download_err)?;
        let mut reader = response
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .reader();

        let tmp = temp_path(dest);
        if let Some(dir) = tmp.parent() {
            fs::create_dir_all(dir).at(dir)?;
        }
        let result = (|| {
            let mut file = File::create(&tmp).at(&tmp)?;
            let mut hasher = Sha256::new();
            let mut head: Vec<u8> = Vec::with_capacity(12);
            let mut size = 0u64;
            let mut buf = vec![0; 1 << 16];
            loop {
                let n = reader.read(&mut buf).at(&tmp)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                if head.len() < 12 {
                    head.extend(buf[..n].iter().take(12 - head.len()));
                }
                file.write_all(&buf[..n]).at(&tmp)?;
                size += n as u64;
            }
            let mismatch = |expected: String, actual: String| Error::Mismatch {
                url: url.to_owned(),
                expected,
                actual,
            };
            match expect {
                Expect::Hash { sha256, size: want } => {
                    let got = hex(&hasher.finalize());
                    if size != want || got != sha256 {
                        return Err(mismatch(
                            format!("sha256 {sha256}, {want} bytes"),
                            format!("sha256 {got}, {size} bytes"),
                        ));
                    }
                }
                Expect::Ktx2 => {
                    if head != texture::KTX2_MAGIC {
                        return Err(mismatch("a KTX2 file".into(), "something else".into()));
                    }
                }
            }
            file.sync_all().at(&tmp)?;
            Ok(())
        })();
        match result {
            Ok(()) => fs::rename(&tmp, dest).at(dest),
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                Err(e)
            }
        }
    }
}

fn has_size(path: &Path, size: u64) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
}

/// A per-call temp name next to `dest`, so parallel tests fetching the same file don't collide.
fn temp_path(dest: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!("{name}.{}.{n}.part", std::process::id()))
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = temp_path(dest);
    if let Some(dir) = tmp.parent() {
        fs::create_dir_all(dir).at(dir)?;
    }
    fs::write(&tmp, bytes).at(&tmp)?;
    fs::rename(&tmp, dest).at(dest)
}

#[cfg(feature = "convert")]
fn convert_into(_path: &str, src: &Path, dest: &Path) -> Result<()> {
    let input = fs::read(src).at(src)?;
    let ktx2 = texture::convert(&input).map_err(|message| Error::Convert {
        path: src.to_owned(),
        message,
    })?;
    write_atomic(dest, &ktx2)
}

#[cfg(not(feature = "convert"))]
fn convert_into(path: &str, _src: &Path, _dest: &Path) -> Result<()> {
    Err(Error::CannotConvert(path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("orng-assets-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn import_then_get_and_stamp() {
        let root = temp_root("import");
        fs::write(root.join(MANIFEST_FILE), "[remote]\n").unwrap();
        let src = root.join("hello.bin");
        fs::write(&src, b"hello").unwrap();

        let store = Store::open(&root).unwrap();
        let (sha256, size) = store.import(&src).unwrap();
        let mut manifest = store.manifest().clone();
        manifest.upsert(Asset {
            path: "test/hello.bin".into(),
            sha256: sha256.clone(),
            size,
            texture: false,
        });
        fs::write(root.join(MANIFEST_FILE), manifest.to_toml()).unwrap();

        let store = Store::open(&root).unwrap();
        assert!(!store.is_current());
        // Already cached, so no remote is needed.
        store.sync(&mut |_| panic!("nothing to fetch")).unwrap();
        assert!(store.is_current());
        assert_eq!(
            fs::read(store.get("test/hello.bin").unwrap()).unwrap(),
            b"hello"
        );
        assert!(store.verify().unwrap().is_empty());

        // Local override wins.
        let local = root.join(LOCAL_DIR).join("test/hello.bin");
        fs::create_dir_all(local.parent().unwrap()).unwrap();
        fs::write(&local, b"wip").unwrap();
        assert_eq!(store.get("test/hello.bin").unwrap(), local);

        // Missing object without a remote is a clear error, not a panic.
        fs::remove_file(store.object_path(&sha256)).unwrap();
        fs::remove_file(&local).unwrap();
        assert!(!store.is_current());
        assert!(matches!(
            store.get("test/hello.bin"),
            Err(Error::NoRemote(..))
        ));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unknown_asset() {
        let root = temp_root("unknown");
        fs::write(root.join(MANIFEST_FILE), "[remote]\n").unwrap();
        let store = Store::open(&root).unwrap();
        assert!(matches!(store.get("nope"), Err(Error::UnknownAsset(_))));
        fs::remove_dir_all(&root).unwrap();
    }
}
