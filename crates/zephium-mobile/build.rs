fn main() {
    // `mobile`/`desktop` are set by tauri-build; declare them on every host so
    // the cfgs stay known when the app half is not compiled.
    println!("cargo::rustc-check-cfg=cfg(mobile)");
    println!("cargo::rustc-check-cfg=cfg(desktop)");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        tauri_build::build();
    }
}
