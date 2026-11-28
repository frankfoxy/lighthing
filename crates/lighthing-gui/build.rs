use std::env;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("app.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=lighthing-gui=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=lighthing-gui=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
