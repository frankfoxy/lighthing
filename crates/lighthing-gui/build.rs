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

fn read_git_short_sha(manifest_dir: &Path) -> (String, Option<PathBuf>) {
    let git_dir = manifest_dir.join("..").join("..").join(".git");
    let head_path = git_dir.join("HEAD");
    if head_path.is_file() {
        println!("cargo:rerun-if-changed={}", head_path.display());
    }
    let Ok(head_raw) = fs::read_to_string(&head_path) else {
        return (String::from("dev"), None);
    };
    let head = head_raw.trim();
    if let Some(rel_ref) = head.strip_prefix("ref: ") {
        let ref_path = git_dir.join(rel_ref.trim());
        let watched = if ref_path.is_file() {
            println!("cargo:rerun-if-changed={}", ref_path.display());
            Some(ref_path.clone())
        } else {
            None
        };
        if let Ok(sha) = fs::read_to_string(&ref_path) {
            let clean = sha.trim();
            if clean.len() >= 7 {
                return (clean[..7].to_string(), watched);
            }
        }
        if let Ok(packed) = fs::read_to_string(git_dir.join("packed-refs")) {
            for line in packed.lines() {
                if line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                if let Some((sha, name)) = line.split_once(' ') {
                    if name.trim() == rel_ref.trim() && sha.len() >= 7 {
                        return (sha[..7].to_string(), watched);
                    }
                }
            }
        }
    } else if head.len() >= 7 {
        return (head[..7].to_string(), None);
    }
    (String::from("dev"), None)
}

fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= b as u64;
        *hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
}

fn collect_dir_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    if !dir.is_dir() {
        return;
    }
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_dir_files(&p, ext, out);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            out.push(p);
        }
    }
}

fn compute_dev_app_version(manifest_dir: &Path, short_sha: &str) -> String {
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| String::from("0.0.0"));
    let Some((prefix, num_str)) = pkg_ver.rsplit_once("-dev") else {
        return pkg_ver;
    };
    let Ok(base_num) = num_str.parse::<u64>() else {
        return pkg_ver;
    };

    println!("cargo:rerun-if-env-changed=LIGHTHING_BUMP_DEV");
    let ws_root = manifest_dir.join("..").join("..");
    let mut tracked: Vec<(String, PathBuf)> = Vec::new();
    let mut raw_paths: Vec<PathBuf> = Vec::new();
    let root_toml = ws_root.join("Cargo.toml");
    if root_toml.is_file() {
        raw_paths.push(root_toml);
    }
    let self_build = manifest_dir.join("build.rs");
    if self_build.is_file() {
        raw_paths.push(self_build);
    }
    let crates_dir = ws_root.join("crates");
    if let Ok(rd) = fs::read_dir(&crates_dir) {
        println!("cargo:rerun-if-changed={}", crates_dir.display());
        for ent in rd.flatten() {
            let cdir = ent.path();
            if !cdir.is_dir() {
                continue;
            }
            let ctoml = cdir.join("Cargo.toml");
            if ctoml.is_file() {
                raw_paths.push(ctoml);
            }
            collect_dir_files(&cdir.join("src"), "rs", &mut raw_paths);
        }
    }
    collect_dir_files(&manifest_dir.join("locales"), "json", &mut raw_paths);

    for abs in raw_paths {
        let rel = abs
            .strip_prefix(&ws_root)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        tracked.push((rel, abs));
    }
    tracked.sort_by(|a, b| a.0.cmp(&b.0));
    tracked.dedup_by(|a, b| a.0 == b.0);

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    fnv1a_update(&mut hash, short_sha.as_bytes());
    fnv1a_update(&mut hash, &[0]);
    for (rel, abs) in &tracked {
        println!("cargo:rerun-if-changed={}", abs.display());
        fnv1a_update(&mut hash, rel.as_bytes());
        fnv1a_update(&mut hash, &[0]);
        if let Ok(bytes) = fs::read(abs) {
            fnv1a_update(&mut hash, &bytes);
        }
        fnv1a_update(&mut hash, &[0xFF]);
    }
    let fp = format!("{hash:016x}");

    let state_path = ws_root.join(".lighthing-dev-build");
    let mut stored_base = String::new();
    let mut stored_seq = 0u64;
    let mut stored_fp = String::new();
    let mut has_state = false;
    if let Ok(text) = fs::read_to_string(&state_path) {
        has_state = true;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("base=") {
                stored_base = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("seq=") {
                stored_seq = v.trim().parse::<u64>().unwrap_or(0);
            } else if let Some(v) = line.strip_prefix("fingerprint=") {
                stored_fp = v.trim().to_string();
            }
        }
    }

    let force_bump = env::var("LIGHTHING_BUMP_DEV").as_deref() == Ok("1");
    let mut need_write = !has_state;
    let seq = if !has_state || stored_base != prefix {
        need_write = true;
        base_num
    } else {
        let mut s = stored_seq.max(base_num);
        if stored_fp != fp || force_bump {
            s = s.saturating_add(1);
            need_write = true;
        } else if s != stored_seq {
            need_write = true;
        }
        s
    };

    if need_write {
        let body = format!("base={prefix}\nseq={seq}\nfingerprint={fp}\n");
        let tmp_path = ws_root.join(".lighthing-dev-build.tmp");
        if fs::write(&tmp_path, &body).is_ok() {
            if fs::rename(&tmp_path, &state_path).is_err() {
                let _ = fs::remove_file(&tmp_path);
                let _ = fs::write(&state_path, &body);
            }
        } else {
            let _ = fs::write(&state_path, &body);
        }
    }

    format!("{prefix}-dev{seq}")
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let (short_sha, _) = read_git_short_sha(&manifest_dir);
    let app_ver = compute_dev_app_version(&manifest_dir, &short_sha);
    println!("cargo:rustc-env=LIGHTHING_GIT_SHA={short_sha}");
    println!("cargo:rustc-env=LIGHTHING_APP_VERSION={app_ver}");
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
