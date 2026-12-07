//! Windows resources for the apps' `.exe` files, from their build scripts:
//! the app icon, which Explorer, shortcuts and the taskbar show and which
//! GPUI gives each window (it loads icon resource 1), and the version
//! information Task Manager and the file's properties show.
//!
//! Resources are written as a `.res` file and handed to the linker, so no
//! resource compiler is needed. Off Windows (and with a non-MSVC linker) the
//! build script does nothing.

use std::path::{Path, PathBuf};

/// `RT_ICON`, `RT_GROUP_ICON` and `RT_VERSION`.
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
/// US English, Unicode: the language the strings are listed under.
const LANGUAGE: u16 = 0x0409;
const CODE_PAGE: u16 = 1200;

/// What an app's `.exe` says about itself.
pub struct AppInfo<'a> {
    /// The app's `.ico`, relative to the package (the build script's folder).
    pub icon: &'a str,
    /// Its name, such as "Filament Mail" (Task Manager's description).
    pub name: &'a str,
    /// The `.exe`'s file name, such as `filament-mail.exe`.
    pub file_name: &'a str,
}

/// For a build script: links `app`'s resources into the package's binaries
/// when building for Windows with MSVC.
pub fn embed(app: &AppInfo) {
    println!("cargo:rerun-if-changed={}", app.icon);
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" || var("CARGO_CFG_TARGET_ENV") != "msvc" {
        return;
    }
    let icon_path = PathBuf::from(var("CARGO_MANIFEST_DIR")).join(app.icon);
    let ico = std::fs::read(&icon_path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", icon_path.display()));
    let version = parse_version(&var("CARGO_PKG_VERSION"));
    let res =
        resources(&ico, app, version).unwrap_or_else(|e| panic!("{}: {e}", icon_path.display()));
    let out = Path::new(&var("OUT_DIR")).join("app.res");
    std::fs::write(&out, res).unwrap_or_else(|e| panic!("writing {}: {e}", out.display()));
    // `link.exe` and `lld-link` both take a `.res` file as an input.
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// `1.2.3` → `[1, 2, 3, 0]`; anything unreadable is 0.
fn parse_version(text: &str) -> [u16; 4] {
    let mut version = [0; 4];
    let numbers = text
        .split(['.', '-', '+'])
        .map(|part| part.parse().unwrap_or(0));
    for (slot, number) in version.iter_mut().zip(numbers.take(3)) {
        *slot = number;
    }
    version
}

/// The `.res` file: every image of `ico` as an icon, the group of them as
/// icon 1, and the version information.
pub fn resources(ico: &[u8], app: &AppInfo, version: [u16; 4]) -> Result<Vec<u8>, String> {
    let images = ico_images(ico)?;
    let mut res = Vec::new();
    // A `.res` file starts with an empty resource.
    push_resource(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend(0u16.to_le_bytes());
    group.extend(1u16.to_le_bytes());
    group.extend((images.len() as u16).to_le_bytes());
    for (i, image) in images.iter().enumerate() {
        let id = i as u16 + 1;
        push_resource(&mut res, RT_ICON, id, 0x1010, image.data);
        // The icon's directory entry, with its resource ID for its offset.
        group.extend(&image.entry[..12]);
        group.extend(id.to_le_bytes());
    }
    push_resource(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    push_resource(&mut res, RT_VERSION, 1, 0x0030, &version_info(app, version));
    Ok(res)
}

struct IcoImage<'a> {
    /// The image's 16-byte directory entry; its first 12 bytes (size,
    /// colours, planes, bits, length) carry over to the group.
    entry: &'a [u8],
    /// A PNG, or a BMP without its file header.
    data: &'a [u8],
}

fn ico_images(ico: &[u8]) -> Result<Vec<IcoImage<'_>>, String> {
    let u16_at = |at: usize| {
        ico.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |at: usize| {
        ico.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    if u16_at(0) != Some(0) || u16_at(2) != Some(1) {
        return Err("not an .ico file".to_string());
    }
    let count = u16_at(4).unwrap_or(0) as usize;
    if count == 0 {
        return Err("the .ico has no images".to_string());
    }
    (0..count)
        .map(|i| {
            let at = 6 + 16 * i;
            let entry = ico.get(at..at + 16).ok_or("the .ico is cut short")?;
            let (len, offset) = (u32_at(at + 8).unwrap_or(0), u32_at(at + 12).unwrap_or(0));
            let data = ico
                .get(offset..offset + len)
                .ok_or("an image runs past the end of the .ico")?;
            Ok(IcoImage { entry, data })
        })
        .collect()
}

/// Appends one resource, named and typed by number, to a `.res` file.
fn push_resource(res: &mut Vec<u8>, kind: u16, id: u16, memory_flags: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes()); // this header's size
    res.extend(
        [0xFFFF, kind, 0xFFFF, id]
            .iter()
            .flat_map(|w: &u16| w.to_le_bytes()),
    );
    res.extend(0u32.to_le_bytes()); // data version
    res.extend(memory_flags.to_le_bytes());
    res.extend(if kind == 0 { 0 } else { LANGUAGE }.to_le_bytes());
    res.extend(0u32.to_le_bytes()); // version
    res.extend(0u32.to_le_bytes()); // characteristics
    res.extend(data);
    pad4(res);
}

fn pad4(bytes: &mut Vec<u8>) {
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
}

fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// One block of version information: a key, a value (`text` counts its
/// length in characters, otherwise bytes) and child blocks.
fn block(key: &str, value: &[u8], text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0; 6];
    out.extend(utf16z(key));
    pad4(&mut out);
    out.extend(value);
    for child in children {
        pad4(&mut out);
        out.extend(child);
    }
    let value_len = if text { value.len() / 2 } else { value.len() };
    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out[2..4].copy_from_slice(&(value_len as u16).to_le_bytes());
    out[4..6].copy_from_slice(&u16::from(text).to_le_bytes());
    out
}

/// `VS_VERSIONINFO`, with the version numbers and the app's names.
fn version_info(app: &AppInfo, version: [u16; 4]) -> Vec<u8> {
    let [a, b, c, d] = version.map(u32::from);
    let (high, low) = ((a << 16) | b, (c << 16) | d);
    let fixed: Vec<u8> = [
        0xFEEF04BD, // signature
        0x0001_0000,
        high,
        low, // file version
        high,
        low,         // product version
        0x3F,        // flags mask
        0,           // flags
        0x0004_0004, // VOS_NT_WINDOWS32
        1,           // VFT_APP
        0,
        0,
        0, // subtype, date
    ]
    .iter()
    .flat_map(|n: &u32| n.to_le_bytes())
    .collect();
    let dotted = format!("{}.{}.{}", version[0], version[1], version[2]);
    let strings: Vec<Vec<u8>> = [
        ("FileDescription", app.name),
        ("ProductName", app.name),
        ("InternalName", app.name),
        ("OriginalFilename", app.file_name),
        ("FileVersion", &dotted),
        ("ProductVersion", &dotted),
    ]
    .iter()
    .map(|(key, value)| block(key, &utf16z(value), true, &[]))
    .collect();
    let table_key = format!("{LANGUAGE:04x}{CODE_PAGE:04x}");
    let string_info = block(
        "StringFileInfo",
        &[],
        true,
        &[block(&table_key, &[], true, &strings)],
    );
    let translation: Vec<u8> = [LANGUAGE, CODE_PAGE]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    let var_info = block(
        "VarFileInfo",
        &[],
        true,
        &[block("Translation", &translation, false, &[])],
    );
    block("VS_VERSION_INFO", &fixed, false, &[string_info, var_info])
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: AppInfo = AppInfo {
        icon: "icon.ico",
        name: "Filament Test",
        file_name: "filament-test.exe",
    };

    /// An .ico with two fake images of `len` bytes each.
    fn ico(lens: &[usize]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend([0, 0, 1, 0]);
        out.extend((lens.len() as u16).to_le_bytes());
        let mut offset = 6 + 16 * lens.len();
        for (i, len) in lens.iter().enumerate() {
            let side = 16 * (i as u8 + 1);
            out.extend([side, side, 0, 0, 1, 0, 32, 0]);
            out.extend((*len as u32).to_le_bytes());
            out.extend((offset as u32).to_le_bytes());
            offset += len;
        }
        for (i, len) in lens.iter().enumerate() {
            out.extend(std::iter::repeat_n(i as u8 + 0xA0, *len));
        }
        out
    }

    /// The resources in a `.res` file: (type, id, data).
    fn parse(res: &[u8]) -> Vec<(u16, u16, Vec<u8>)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < res.len() {
            let word = |o: usize| u16::from_le_bytes([res[at + o], res[at + o + 1]]);
            let len = u32::from_le_bytes(res[at..at + 4].try_into().unwrap()) as usize;
            let header = u32::from_le_bytes(res[at + 4..at + 8].try_into().unwrap()) as usize;
            assert_eq!(header, 32);
            assert_eq!((word(8), word(12)), (0xFFFF, 0xFFFF));
            out.push((word(10), word(14), res[at + 32..at + 32 + len].to_vec()));
            at += 32 + len.div_ceil(4) * 4;
        }
        out
    }

    #[test]
    fn icons_become_a_group_numbered_one() {
        let res = resources(&ico(&[5, 8]), &APP, [1, 2, 3, 0]).unwrap();
        let found = parse(&res);
        let kinds: Vec<(u16, u16)> = found.iter().map(|(k, id, _)| (*k, *id)).collect();
        assert_eq!(
            kinds,
            [
                (0, 0),
                (RT_ICON, 1),
                (RT_ICON, 2),
                (RT_GROUP_ICON, 1),
                (RT_VERSION, 1)
            ]
        );
        assert_eq!(found[1].2, vec![0xA0; 5]);
        assert_eq!(found[2].2, vec![0xA1; 8]);
        let group = &found[3].2;
        assert_eq!(&group[..6], &[0, 0, 1, 0, 2, 0]);
        // 14 bytes an image: the .ico entry's first 12, then the icon's ID.
        assert_eq!(group.len(), 6 + 14 * 2);
        assert_eq!(&group[6..8], &[16, 16]);
        assert_eq!(&group[14..18], &5u32.to_le_bytes());
        assert_eq!(&group[18..20], &1u16.to_le_bytes());
        assert_eq!(&group[20..22], &[32, 32]);
        assert_eq!(&group[32..34], &2u16.to_le_bytes());
    }

    #[test]
    fn version_info_names_the_app() {
        let res = resources(&ico(&[4]), &APP, [1, 2, 3, 0]).unwrap();
        let (_, _, info) = parse(&res).pop().unwrap();
        assert_eq!(u16::from_le_bytes([info[0], info[1]]) as usize, info.len());
        let text: Vec<u16> = info
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        // Keys and values, without the NULs and padding between them.
        let text = String::from_utf16_lossy(&text).replace('\0', "");
        for needle in [
            "VS_VERSION_INFO",
            "StringFileInfo",
            "040904b0",
            "FileDescriptionFilament Test",
            "OriginalFilenamefilament-test.exe",
            "FileVersion1.2.3",
            "VarFileInfo",
            "Translation",
        ] {
            assert!(text.contains(needle), "{needle:?} missing");
        }
        // The fixed part: signature, then file version 1.2.3.0.
        let fixed = info
            .windows(4)
            .position(|w| w == 0xFEEF04BDu32.to_le_bytes())
            .unwrap();
        assert_eq!(fixed % 4, 0);
        assert_eq!(
            &info[fixed + 8..fixed + 12],
            &((1u32 << 16) | 2).to_le_bytes()
        );
        assert_eq!(&info[fixed + 12..fixed + 16], &(3u32 << 16).to_le_bytes());
    }

    #[test]
    fn versions_and_bad_icons() {
        assert_eq!(parse_version("0.2.0"), [0, 2, 0, 0]);
        assert_eq!(parse_version("1.10.3-beta.1"), [1, 10, 3, 0]);
        assert_eq!(parse_version(""), [0, 0, 0, 0]);
        assert!(resources(b"not an icon", &APP, [0; 4]).is_err());
        assert!(resources(&[0, 0, 1, 0, 0, 0], &APP, [0; 4]).is_err());
        let mut cut = ico(&[10]);
        cut.truncate(cut.len() - 1);
        assert!(resources(&cut, &APP, [0; 4]).is_err());
    }
}
