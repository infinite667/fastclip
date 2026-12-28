// Embeds the icon, version details and manifest.
fn main() {
    println!("cargo:rerun-if-changed=assets");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // The version is written down in Cargo.toml only.
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    for name in ["fastclip.rc", "fastclip.manifest"] {
        let text = std::fs::read_to_string(format!("assets/{name}")).unwrap();
        std::fs::write(dir.join(name), text.replace("@VERSION@", &version).replace("@COMMAS@", &version.replace('.', ","))).unwrap();
    }
    let out = dir.join("fastclip.res.o");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let tool = if cfg!(windows) { "windres" } else { "x86_64-w64-mingw32-windres" };
        let ok = std::process::Command::new(tool).arg("-I").arg(&dir).args(["-I", "assets"]).arg(dir.join("fastclip.rc")).args(["-O", "coff", "-o"]).arg(&out).status();
        assert!(ok.is_ok_and(|s| s.success()), "windres failed");
        println!("cargo:rustc-link-arg-bins={}", out.display());
    }
}
