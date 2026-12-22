use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let set = |name: &str| env::var(name).unwrap_or_default();
    // Imported DLLs come from System32 only: see `src/dll_search.rs`.
    if set("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    } else if set("PROFILE") == "release" && !set("RUSTC_LINKER").contains("lld") {
        panic!("Build releases inside rust-native, so that Cargo reads .cargo/config.toml");
    }
}
