//! Compiles the Slang shaders in shaders/ to SPIR-V in OUT_DIR. Needs `slangc`, from the Vulkan
//! SDK (found through VULKAN_SDK) or on PATH.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=shaders");
    println!("cargo:rerun-if-env-changed=VULKAN_SDK");
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let slangc = slangc();

    let mut shaders: Vec<PathBuf> = std::fs::read_dir("shaders")
        .expect("Failed to read shaders/")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "slang"))
        .collect();
    shaders.sort();
    for shader in shaders {
        let out = out_dir.join(shader.with_extension("spv").file_name().unwrap());
        let status = Command::new(&slangc)
            .arg(&shader)
            .args(["-target", "spirv", "-profile", "spirv_1_5"])
            .arg("-fvk-use-entrypoint-name")
            .arg("-o")
            .arg(&out)
            .status()
            .unwrap_or_else(|err| {
                panic!(
                    "Couldn't run {}: {err}. Install the Vulkan SDK (which includes slangc) and \
                     set VULKAN_SDK, or put slangc on PATH.",
                    slangc.display()
                )
            });
        assert!(status.success(), "slangc failed on {}", shader.display());
    }
}

fn slangc() -> PathBuf {
    let exe = format!("slangc{}", std::env::consts::EXE_SUFFIX);
    std::env::var_os("VULKAN_SDK")
        .map(PathBuf::from)
        .into_iter()
        .flat_map(|sdk| [sdk.join("Bin").join(&exe), sdk.join("bin").join(&exe)])
        .find(|path| Path::new(path).is_file())
        .unwrap_or_else(|| PathBuf::from(exe))
}
