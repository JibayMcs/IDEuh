//! Sous Windows, icône et informations de version de `ideuh-native.exe`. Pas de manifeste ici :
//! gpui embarque déjà le sien (Common Controls v6, DPI par écran, `asInvoker`), qui reprend celui de
//! `src-tauri/windows-app-manifest.xml` ; un second ferait échouer l'édition de liens.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let env = |name: &str| std::env::var(name).expect(name);
    let icon = PathBuf::from(env("CARGO_MANIFEST_DIR")).join("packaging/windows/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());

    let version = env("CARGO_PKG_VERSION");
    let numbers = format!(
        "{},{},{},0",
        env("CARGO_PKG_VERSION_MAJOR"),
        env("CARGO_PKG_VERSION_MINOR"),
        env("CARGO_PKG_VERSION_PATCH")
    );
    // L'icône porte le numéro 1 : c'est celui que gpui charge pour ses fenêtres.
    // 0x040904b0 : anglais (États-Unis), Unicode.
    let resource = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "jibaymcs"
      VALUE "FileDescription", "IDEuh"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "ideuh-native"
      VALUE "LegalCopyright", "MIT"
      VALUE "OriginalFilename", "ideuh.exe"
      VALUE "ProductName", "IDEuh"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        // Barres obliques : une barre inverse est un échappement dans un fichier .rc.
        icon = icon.display().to_string().replace('\\', "/"),
    );
    let file = PathBuf::from(env("OUT_DIR")).join("ideuh-native.rc");
    std::fs::write(&file, resource).expect("écriture de la ressource Windows");
    embed_resource::compile_for(&file, ["ideuh-native"], embed_resource::NONE)
        .manifest_required()
        .expect("compilation de la ressource Windows");
}
