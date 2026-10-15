fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Sous Windows, le manifeste (Common Controls v6, dont dépendent les boîtes de dialogue)
        // est embarqué dans tous les binaires, tests compris : sans lui, ceux-ci ne démarrent
        // pas (STATUS_ENTRYPOINT_NOT_FOUND).
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("windows-app-manifest.xml");
        println!("cargo:rerun-if-changed=windows-app-manifest.xml");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        let windows = tauri_build::WindowsAttributes::new_without_app_manifest();
        tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows)).expect("tauri-build");
        return;
    }
    tauri_build::build()
}
