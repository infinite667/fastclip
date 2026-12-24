// Embeds the icon, version details and manifest.
fn main() {
    println!("cargo:rerun-if-changed=assets");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("fastclip.res.o");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let tool = if cfg!(windows) { "windres" } else { "x86_64-w64-mingw32-windres" };
        let ok = std::process::Command::new(tool).args(["-I", "assets", "assets/fastclip.rc", "-O", "coff", "-o"]).arg(&out).status();
        assert!(ok.is_ok_and(|s| s.success()), "windres failed");
        println!("cargo:rustc-link-arg-bins={}", out.display());
    }
}
