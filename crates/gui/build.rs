//! Gives `ScannerCraft.exe` its icon and version details (Explorer, taskbar, Task Manager).
//!
//! Writes a Windows resource file (`.res`) from `packaging/windows/ScannerCraft.ico` and the
//! package version, and passes it to the MSVC linker, which reads that format directly. No
//! resource compiler and no extra crate are needed. Other targets need nothing here: macOS
//! and Linux take the icon from the app bundle and the desktop entry.

use std::path::{Path, PathBuf};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const EN_US: u16 = 0x0409;
const UTF16: u16 = 0x04B0;

fn main() {
    let ico = Path::new("../../packaging/windows/ScannerCraft.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", ico.display());
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" || var("CARGO_CFG_TARGET_ENV") != "msvc" {
        return;
    }
    let mut res = Vec::new();
    entry(&mut res, 0, 0, 0, &[]); // every .res file starts with an empty entry
    icon(&mut res, &std::fs::read(ico).expect("reading the app icon"));
    entry(&mut res, RT_VERSION, 1, EN_US, &version_info());
    let out = PathBuf::from(var("OUT_DIR")).join("ScannerCraft.res");
    std::fs::write(&out, res).expect("writing the resource file");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

fn pad4(b: &mut Vec<u8>) {
    b.resize(b.len().next_multiple_of(4), 0);
}

fn words(b: &mut Vec<u8>, w: &[u16]) {
    b.extend(w.iter().flat_map(|v| v.to_le_bytes()));
}

fn dwords(b: &mut Vec<u8>, d: &[u32]) {
    b.extend(d.iter().flat_map(|v| v.to_le_bytes()));
}

/// One resource: a 32-byte header with numeric type and name, then the padded data.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, lang: u16, data: &[u8]) {
    dwords(out, &[data.len() as u32, 32]);
    words(out, &[0xFFFF, kind, 0xFFFF, name]);
    dwords(out, &[0]); // data version
    words(out, &[if kind == 0 { 0 } else { 0x1030 }, lang]); // memory flags, language
    dwords(out, &[0, 0]); // version, characteristics
    out.extend_from_slice(data);
    pad4(out);
}

/// The pictures of an `.ico` file, and the group entry that lists them. The group's records
/// are the file's directory records with the 4-byte offset replaced by a 2-byte resource id.
fn icon(out: &mut Vec<u8>, ico: &[u8]) {
    let u16_at = |i: usize| u16::from_le_bytes([ico[i], ico[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([ico[i], ico[i + 1], ico[i + 2], ico[i + 3]]);
    assert_eq!((u16_at(0), u16_at(2)), (0, 1), "not an .ico file");
    let mut group = ico[..6].to_vec();
    for i in 0..u16_at(4) {
        let e = 6 + 16 * usize::from(i);
        let (size, offset) = (u32_at(e + 8) as usize, u32_at(e + 12) as usize);
        entry(out, RT_ICON, i + 1, EN_US, &ico[offset..offset + size]);
        group.extend_from_slice(&ico[e..e + 12]);
        words(&mut group, &[i + 1]);
    }
    entry(out, RT_GROUP_ICON, 1, EN_US, &group);
}

/// One node of the version tree: length, value length, type, name, value, children.
fn node(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let value_len = if text { value.len() / 2 } else { value.len() };
    let mut b = Vec::new();
    words(&mut b, &[0, value_len as u16, u16::from(text)]);
    words(&mut b, &key.encode_utf16().chain([0]).collect::<Vec<_>>());
    pad4(&mut b);
    b.extend_from_slice(value);
    for c in children {
        pad4(&mut b);
        b.extend_from_slice(c);
    }
    let len = (b.len() as u16).to_le_bytes();
    b[..2].copy_from_slice(&len);
    b
}

fn version_info() -> Vec<u8> {
    let part = |k: &str| -> u32 {
        let v = std::env::var(format!("CARGO_PKG_VERSION_{k}")).unwrap_or_default();
        v.parse().unwrap_or(0)
    };
    let (high, low) = (part("MAJOR") << 16 | part("MINOR"), part("PATCH") << 16);
    let mut fixed = Vec::new();
    dwords(
        &mut fixed,
        &[
            0xFEEF_04BD, // signature
            0x0001_0000, // structure version
            high,        // file version
            low,
            high, // product version
            low,
            0x3F,        // valid flags
            0,           // flags
            0x0004_0004, // Windows NT
            1,           // an application
            0,
            0,
            0,
        ],
    );
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let text = |key: &str, value: &str| {
        let mut v = Vec::new();
        words(&mut v, &value.encode_utf16().chain([0]).collect::<Vec<_>>());
        node(key, true, &v, &[])
    };
    let table = node(
        &format!("{EN_US:04X}{UTF16:04X}"),
        true,
        &[],
        &[
            text("CompanyName", "ScannerCraft contributors"),
            text("FileDescription", "ScannerCraft"),
            text("FileVersion", &version),
            text("InternalName", "ScannerCraft"),
            text("LegalCopyright", "© 2026 the ScannerCraft contributors"),
            text("OriginalFilename", "ScannerCraft.exe"),
            text("ProductName", "ScannerCraft"),
            text("ProductVersion", &version),
        ],
    );
    let mut translation = Vec::new();
    words(&mut translation, &[EN_US, UTF16]);
    node(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[
            node("StringFileInfo", true, &[], &[table]),
            node(
                "VarFileInfo",
                true,
                &[],
                &[node("Translation", false, &translation, &[])],
            ),
        ],
    )
}
