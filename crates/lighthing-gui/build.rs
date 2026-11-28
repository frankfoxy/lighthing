use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn le16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn push_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, mem_flags: u16, data: &[u8]) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Type = ordinal
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Name = ordinal
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&mem_flags.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId (en-US)
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn append_ico_group(
    res: &mut Vec<u8>,
    ico_path: &Path,
    group_id: u16,
    next_icon_id: &mut u16,
) {
    let ico = fs::read(ico_path).expect("failed to read .ico asset");
    assert!(ico.len() >= 6, "invalid .ico file");
    let count = le16(&ico, 4) as usize;
    assert!(count > 0 && ico.len() >= 6 + count * 16, "truncated .ico header");

    let mut grp = Vec::with_capacity(6 + count * 14);
    grp.extend_from_slice(&ico[0..6]); // idReserved, idType=1, idCount

    for idx in 0..count {
        let ent = &ico[6 + idx * 16..6 + (idx + 1) * 16];
        let size_in_res = le32(ent, 8) as usize;
        let img_off = le32(ent, 12) as usize;
        let payload = &ico[img_off..img_off + size_in_res];
        let icon_id = *next_icon_id;
        *next_icon_id += 1;
        push_res_entry(res, 3 /* RT_ICON */, icon_id, 0x1010, payload);

        grp.extend_from_slice(&ent[0..12]);
        grp.extend_from_slice(&icon_id.to_le_bytes());
    }
    push_res_entry(res, 14 /* RT_GROUP_ICON */, group_id, 0x1030, &grp);
}

fn compile_icons_to_res(icos: &[(&Path, u16)], res_path: &Path) {
    let mut res = Vec::with_capacity(64 * 1024);
    // 32-byte null resource header at start of .res
    push_res_entry(&mut res, 0, 0, 0, &[]);
    let mut next_icon_id = 1u16;
    for &(ico_path, group_id) in icos {
        append_ico_group(&mut res, ico_path, group_id, &mut next_icon_id);
    }
    fs::write(res_path, res).expect("failed to write compiled icon .res");
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let manifest = manifest_dir.join("app.manifest");
    let assets = manifest_dir.join("assets");
    let ico_main = assets.join("lighthing.ico");
    let ico_mono_light = assets.join("lighthing_mono_light.ico");
    let ico_mono_dark = assets.join("lighthing_mono_dark.ico");

    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", ico_main.display());
    println!("cargo:rerun-if-changed={}", ico_mono_light.display());
    println!("cargo:rerun-if-changed={}", ico_mono_dark.display());

    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let res_path = out_dir.join("lighthing_icon.res");
        compile_icons_to_res(
            &[
                (ico_main.as_path(), 1),
                (ico_mono_light.as_path(), 2),
                (ico_mono_dark.as_path(), 3),
            ],
            &res_path,
        );
        println!("cargo:rustc-link-arg-bin=lighthing-gui={}", res_path.display());
        println!("cargo:rustc-link-arg-bin=lighthing-gui=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=lighthing-gui=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
