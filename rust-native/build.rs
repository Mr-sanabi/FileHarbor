//! Puts the manifest, version and icon into the executable and restricts its DLL search.
//! LLD and the MSVC linker both read `.res` files, so this needs no resource compiler.

use std::path::Path;
use std::{env, fs};

const MANIFEST: &str = "assets/app/FileHarbor.manifest";
const ICON: &str = "assets/app/FileHarbor.ico";

fn main() {
    for file in ["build.rs", MANIFEST, ICON] {
        println!("cargo:rerun-if-changed={file}");
    }
    let set = |name: &str| env::var(name).unwrap_or_default();
    // Imported DLLs come from System32 only: see `src/dll_search.rs`.
    if set("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    } else if !set("RUSTC_LINKER").contains("lld") {
        panic!("Run Cargo inside rust-native, so that it reads .cargo/config.toml");
    } else {
        // The same sources give the same file.
        println!("cargo:rustc-link-arg-bins=--no-insert-timestamp");
    }
    let resources = Path::new(&set("OUT_DIR")).join("FileHarbor.res");
    fs::write(&resources, compile()).expect("a writable OUT_DIR");
    println!("cargo:rustc-link-arg-bins={}", resources.display());
}

fn compile() -> Vec<u8> {
    let mut out = Vec::new();
    resource(&mut out, 0, 0, &[]); // Every .res file starts with an empty resource.
    let icon = fs::read(ICON).expect("the app icon");
    let count = u16::from_le_bytes([icon[4], icon[5]]);
    let mut group = icon[..6].to_vec();
    for index in 0..count {
        let entry = &icon[6 + 16 * usize::from(index)..][..16];
        let field = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
        resource(&mut out, 3, index + 1, &icon[field(12)..][..field(8)]); // RT_ICON
        group.extend_from_slice(&entry[..12]);
        group.extend_from_slice(&(index + 1).to_le_bytes());
    }
    resource(&mut out, 14, 1, &group); // RT_GROUP_ICON
    resource(&mut out, 16, 1, &version()); // RT_VERSION
    resource(&mut out, 24, 1, &fs::read(MANIFEST).expect("the manifest")); // RT_MANIFEST
    out
}

fn resource(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    let language: u16 = if kind == 0 { 0 } else { 0x0409 };
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for id in [kind, name] {
        out.extend(0xffffu16.to_le_bytes());
        out.extend(id.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(language.to_le_bytes());
    out.extend([0; 8]);
    out.extend(data);
    align(out);
}

fn align(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// One block of a `VS_VERSIONINFO` tree. `length` counts words for text, bytes otherwise.
fn block(key: &str, text: bool, length: usize, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend((length as u16).to_le_bytes());
    out.extend(u16::from(text).to_le_bytes());
    out.extend(utf16(key));
    align(&mut out);
    out.extend(value);
    for child in children {
        align(&mut out);
        out.extend(child);
    }
    let size = (out.len() as u16).to_le_bytes();
    out[..2].copy_from_slice(&size);
    out
}

fn version() -> Vec<u8> {
    let version = env::var("CARGO_PKG_VERSION").expect("Cargo sets the version");
    let part = |name: &str| -> u32 { env::var(name).unwrap().parse().unwrap() };
    let high = part("CARGO_PKG_VERSION_MAJOR") << 16 | part("CARGO_PKG_VERSION_MINOR");
    let low = part("CARGO_PKG_VERSION_PATCH") << 16;
    let fixed: Vec<u8> = [
        0xfeef_04bd, // signature
        0x0001_0000, // structure version
        high,
        low,
        high,
        low,
        0x3f,        // valid flags
        0,           // flags
        0x0004_0004, // Windows NT
        1,           // application
        0,
        0,
        0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let strings = [
        ("FileDescription", "FileHarbor"), // The name in the administrator prompt.
        ("FileVersion", &version),
        ("InternalName", "FileHarbor"),
        ("OriginalFilename", "FileHarbor.exe"),
        ("ProductName", "FileHarbor"),
        ("ProductVersion", &version),
    ]
    .map(|(key, value)| {
        let value = utf16(value);
        block(key, true, value.len() / 2, &value, &[])
    });
    let table = block("040904b0", true, 0, &[], &strings);
    let translation = block("Translation", false, 4, &[9, 4, 0xb0, 4], &[]);
    let children = [
        block("StringFileInfo", true, 0, &[], &[table]),
        block("VarFileInfo", true, 0, &[], &[translation]),
    ];
    block("VS_VERSION_INFO", false, fixed.len(), &fixed, &children)
}
