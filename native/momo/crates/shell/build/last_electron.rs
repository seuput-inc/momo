pub fn emit(_file: &str) {
    // Momo starts directly on Tauri 2 at v0.1.0 with no legacy Electron rollback target.
    println!("cargo:rustc-env=MOMO_LAST_ELECTRON_TAG=");
}
