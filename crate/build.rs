fn main() {
    println!("cargo:rerun-if-changed=src/win_enc/nvenc_seh.c");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        cc::Build::new()
            .file("src/win_enc/nvenc_seh.c")
            .warnings(true)
            .compile("kuku_nvenc_seh");
    }
}
