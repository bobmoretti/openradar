fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // `intel_tex_2` 0.5.0 links its prebuilt `ispc_texcomp_astc` C++ static archive without
    // emitting `stdc++`, causing `undefined symbol: __gxx_personality_v0` under `rust-lld`
    // on Linux when texture conversion is enabled.
    #[cfg(feature = "convert")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-lib=stdc++");
    }
}
