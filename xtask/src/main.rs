//! Project tasks. Run with `cargo xtask <command>`.

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use orng_assets::{Asset, Progress, Store, normalize_path, texture};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};

const USAGE: &str = "\
usage: cargo xtask <command>

  assets                     download every asset and prepare textures
  assets verify              re-hash cached assets, dropping corrupt ones
  assets add <file> [--as <path>] [--texture]
                             upload a file and add it to assets.toml; <path> defaults to the
                             file's path under assets-local/
  assets upload-derived      upload generated textures missing from the derived bucket (CI)
  dist                       build a player release into target/dist/

Uploads read ORNG_R2_ENDPOINT, ORNG_R2_ACCESS_KEY_ID and ORNG_R2_SECRET_ACCESS_KEY (plus optional
ORNG_R2_ORIGINALS_BUCKET / ORNG_R2_DERIVED_BUCKET) from the environment or a .env file.";

fn main() -> Result<()> {
    // Existing environment variables take precedence over .env values.
    dotenvy::dotenv().ok();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["assets"] | ["assets", "sync"] => sync(),
        ["assets", "verify"] => verify(),
        ["assets", "add", rest @ ..] => add(rest),
        ["assets", "upload-derived"] => upload_derived(),
        ["dist"] => dist(),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

fn report(progress: Progress) {
    match progress {
        Progress::Downloading {
            path,
            bytes: Some(bytes),
        } => eprintln!("  fetch    {path} ({:.1} MB)", bytes as f64 / 1e6),
        Progress::Downloading { path, bytes: None } => eprintln!("  fetch    {path} (texture)"),
        Progress::Converting { path } => eprintln!("  convert  {path}"),
    }
}

fn sync() -> Result<()> {
    let store = Store::discover()?;
    store.sync(&mut report)?;
    eprintln!("assets up to date ({} files)", store.manifest().assets.len());
    Ok(())
}

fn verify() -> Result<()> {
    let store = Store::discover()?;
    let problems = store.verify()?;
    for p in &problems {
        eprintln!("  {p}");
    }
    if problems.is_empty() {
        eprintln!("all {} cached assets verified", store.manifest().assets.len());
        Ok(())
    } else {
        bail!("{} problem(s); run `cargo xtask assets` to refetch", problems.len())
    }
}

fn add(args: &[&str]) -> Result<()> {
    let mut file = None;
    let mut logical = None;
    let mut is_texture = false;
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--as" => logical = Some(*it.next().context("--as needs a path")?),
            "--texture" => is_texture = true,
            _ if file.is_none() && !arg.starts_with("--") => file = Some(PathBuf::from(arg)),
            _ => bail!("unexpected argument {arg:?}\n\n{USAGE}"),
        }
    }
    let file = file.context(USAGE)?;
    let file = fs::canonicalize(&file).with_context(|| format!("{}", file.display()))?;

    let store = Store::discover()?;
    let logical = match logical {
        Some(p) => p.to_owned(),
        None => {
            let local = fs::canonicalize(store.root().join("assets-local")).ok();
            local
                .and_then(|l| file.strip_prefix(l).ok().map(|p| p.to_string_lossy().into_owned()))
                .context("file isn't under assets-local/; pass --as <path>")?
        }
    };
    let logical = normalize_path(&logical).with_context(|| format!("bad asset path {logical:?}"))?;

    let (sha256, size) = store.import(&file)?;
    let asset = Asset {
        path: logical,
        sha256,
        size,
        texture: is_texture,
    };

    let remote = store.manifest().remote.originals_url().ok();
    if remote.as_deref().is_some_and(|base| exists(&format!("{base}/{}", asset.sha256))) {
        eprintln!("  {} already uploaded", asset.sha256);
    } else {
        let (bucket, creds) = r2_bucket("ORNG_R2_ORIGINALS_BUCKET", "orng-assets")?;
        eprintln!("  upload   {} ({:.1} MB)", asset.path, size as f64 / 1e6);
        put(&bucket, &creds, &asset.sha256, &store.object_path(&asset.sha256))?;
    }

    let mut manifest = store.manifest().clone();
    manifest.upsert(asset.clone());
    let manifest_path = store.root().join(orng_assets::MANIFEST_FILE);
    fs::write(&manifest_path, manifest.to_toml())
        .with_context(|| format!("{}", manifest_path.display()))?;

    if asset.texture {
        Store::open(store.root())?.derived(&asset, &mut report)?;
    }
    eprintln!("added {} to assets.toml", asset.path);
    if store.local_override(&asset.path).is_some() {
        eprintln!("assets-local/{} still overrides it; delete it when done", asset.path);
    }
    Ok(())
}

fn upload_derived() -> Result<()> {
    let store = Store::discover()?;
    store.sync(&mut report)?;
    let remote = store.manifest().remote.derived_url().ok();
    let mut target = None;
    let mut uploaded = 0;
    for asset in store.manifest().assets.iter().filter(|a| a.texture) {
        let key = texture::derived_key(&asset.sha256);
        if remote.as_deref().is_some_and(|base| exists(&format!("{base}/{key}"))) {
            continue;
        }
        if target.is_none() {
            target = Some(r2_bucket("ORNG_R2_DERIVED_BUCKET", "orng-derived")?);
        }
        let (bucket, creds) = target.as_ref().unwrap();
        eprintln!("  upload   {} -> {key}", asset.path);
        put(bucket, creds, &key, &store.derived_path(&key))?;
        uploaded += 1;
    }
    eprintln!("uploaded {uploaded} derived texture(s)");
    Ok(())
}

fn dist() -> Result<()> {
    let store = Store::discover()?;
    let root = store.root().to_owned();
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .current_dir(&root)
        .args(["build", "--release", "--package", "orng", "--no-default-features"])
        .status()?;
    if !status.success() {
        bail!("cargo build failed");
    }
    store.sync(&mut report)?;

    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let name = format!("orng-{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let out = target_dir.join("dist").join(&name);
    if out.exists() {
        fs::remove_dir_all(&out).with_context(|| format!("{}", out.display()))?;
    }
    fs::create_dir_all(out.join("assets"))?;

    let exe = format!("orng{}", std::env::consts::EXE_SUFFIX);
    fs::copy(target_dir.join("release").join(&exe), out.join(&exe))?;
    for asset in store.manifest().assets.iter().filter(|a| !a.is_test_fixture()) {
        let (src, dest) = if asset.texture {
            (store.derived(asset, &mut report)?, texture::bundled_name(&asset.path))
        } else {
            (store.object(asset, &mut report)?, asset.path.clone())
        };
        let dest = out.join("assets").join(dest);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(&src, &dest).with_context(|| format!("{}", dest.display()))?;
    }

    let zip_path = out.with_extension("zip");
    zip_dir(&out, &name, &exe, &zip_path)?;
    eprintln!("wrote {}", zip_path.display());
    Ok(())
}

fn zip_dir(dir: &Path, prefix: &str, exe: &str, dest: &Path) -> Result<()> {
    use zip::{CompressionMethod, write::SimpleFileOptions};

    let mut zip = zip::ZipWriter::new(File::create(dest)?);
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d)? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let rel = path.strip_prefix(dir)?.to_string_lossy().replace('\\', "/");
            // Textures are already zstd-supercompressed; deflating them again gains little.
            let method = if rel.ends_with(".ktx2") {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            };
            let mode = if rel == exe { 0o755 } else { 0o644 };
            let options = SimpleFileOptions::default()
                .compression_method(method)
                .unix_permissions(mode);
            zip.start_file(format!("{prefix}/{rel}"), options)?;
            zip.write_all(&fs::read(&path)?)?;
        }
    }
    zip.finish()?;
    Ok(())
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} isn't set (environment or .env)"))
}

fn r2_bucket(bucket_env: &str, default_bucket: &str) -> Result<(Bucket, Credentials)> {
    let endpoint = env("ORNG_R2_ENDPOINT")?
        .parse()
        .context("ORNG_R2_ENDPOINT isn't a URL")?;
    let name = std::env::var(bucket_env).unwrap_or_else(|_| default_bucket.into());
    let bucket = Bucket::new(endpoint, UrlStyle::Path, name, "auto")?;
    let creds = Credentials::new(env("ORNG_R2_ACCESS_KEY_ID")?, env("ORNG_R2_SECRET_ACCESS_KEY")?);
    Ok((bucket, creds))
}

fn put(bucket: &Bucket, creds: &Credentials, key: &str, file: &Path) -> Result<()> {
    let url = bucket.put_object(Some(creds), key).sign(Duration::from_secs(3600));
    let body = File::open(file).with_context(|| format!("{}", file.display()))?;
    ureq::put(url.as_str())
        .send(body)
        .with_context(|| format!("upload {key} to bucket {}", bucket.name()))?;
    Ok(())
}

/// Returns whether a public HEAD request succeeds.
/// Treats any request failure as a missing object, causing an upload attempt.
fn exists(url: &str) -> bool {
    ureq::head(url).call().is_ok()
}
