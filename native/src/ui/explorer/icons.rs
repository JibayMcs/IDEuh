//! Icône d'un fichier ou d'un dossier selon son nom : les icônes « expUI » de JetBrains (licence
//! Apache 2.0, `assets/icons/files/NOTICE.md`), et les mêmes correspondances que la version Tauri
//! (`src/lib/fileIcons.ts`).

/// Préfixe des chemins d'icônes pour l'`AssetSource` de l'application.
const PREFIX: &str = "file-icons/";

macro_rules! embed {
    ($($name:literal),+ $(,)?) => {
        /// Les SVG embarqués, triés par nom (recherche dichotomique).
        const ICONS: &[(&str, &str, &[u8])] = &[$((
            $name,
            concat!("file-icons/", $name, ".svg"),
            include_bytes!(concat!("../../../assets/icons/files/", $name, ".svg")),
        )),+];
    };
}

embed!(
    "Csharp",
    "Csharp_dark",
    "archive",
    "archive_dark",
    "binaryData",
    "binaryData_dark",
    "c",
    "c_dark",
    "config",
    "config_dark",
    "cpp",
    "cpp_dark",
    "css",
    "css_dark",
    "csv",
    "csv_dark",
    "docker",
    "docker_dark",
    "editorConfig",
    "editorConfig_dark",
    "excludeRoot",
    "excludeRoot_dark",
    "folder",
    "folderGithub",
    "folderGithub_dark",
    "folder_dark",
    "font",
    "font_dark",
    "gitignore",
    "go",
    "go_dark",
    "godot",
    "godot_dark",
    "gradle",
    "gradle_dark",
    "graphql",
    "graphql_dark",
    "groovy",
    "groovy_dark",
    "h",
    "h_dark",
    "html",
    "html_dark",
    "http",
    "ignored",
    "ignored_dark",
    "image",
    "image_dark",
    "java",
    "javaClass",
    "javaClass_dark",
    "javaScript",
    "javaScript_dark",
    "java_dark",
    "json",
    "jsonSchema",
    "jsonSchema_dark",
    "json_dark",
    "jupyter",
    "jupyter_dark",
    "kotlin",
    "kotlin_dark",
    "libraryFolder",
    "libraryFolder_dark",
    "logFolder",
    "logFolder_dark",
    "manifest",
    "manifest_dark",
    "markdown",
    "markdown_dark",
    "microsoftWindows",
    "microsoftWindows_dark",
    "patch",
    "patch_dark",
    "perl",
    "perl_dark",
    "php",
    "php_dark",
    "properties",
    "properties_dark",
    "python",
    "python_dark",
    "react",
    "regexp",
    "regexp_dark",
    "resourcesRoot",
    "resourcesRoot_dark",
    "rst",
    "rst_dark",
    "ruby",
    "ruby_dark",
    "rust",
    "rust_dark",
    "scala",
    "scala_dark",
    "shell",
    "shell_dark",
    "sourceMap",
    "sourceMap_dark",
    "sourceRoot",
    "sourceRoot_dark",
    "sql",
    "sql_dark",
    "swiftLang",
    "swiftLang_dark",
    "terraform",
    "terraform_dark",
    "testRoot",
    "testRoot_dark",
    "text",
    "text_dark",
    "toml",
    "toml_dark",
    "typeScript",
    "typeScript_dark",
    "unknown",
    "unknown_dark",
    "vue",
    "webFolder",
    "webFolder_dark",
    "xhtml",
    "xhtml_dark",
    "xml",
    "xml_dark",
    "yaml",
    "yaml_dark",
);

fn find(name: &str) -> Option<(&'static str, &'static [u8])> {
    let at = ICONS.binary_search_by(|(n, _, _)| (*n).cmp(name)).ok()?;
    Some((ICONS[at].1, ICONS[at].2))
}

/// Contenu de l'icône désignée par un chemin de [`asset_path`].
pub fn load(path: &str) -> Option<&'static [u8]> {
    let name = path.strip_prefix(PREFIX)?.strip_suffix(".svg")?;
    find(name).map(|(_, bytes)| bytes)
}

/// Noms de fichiers reconnus tels quels (en minuscules).
const BY_NAME: &[(&str, &str)] = &[
    ("dockerfile", "docker"),
    ("docker-compose.yml", "docker"),
    ("docker-compose.yaml", "docker"),
    ("compose.yml", "docker"),
    ("compose.yaml", "docker"),
    (".dockerignore", "docker"),
    (".gitignore", "gitignore"),
    (".gitattributes", "gitignore"),
    (".gitmodules", "gitignore"),
    (".npmignore", "gitignore"),
    (".editorconfig", "editorConfig"),
    ("cargo.toml", "rust"),
    ("cargo.lock", "rust"),
    ("build.gradle", "gradle"),
    ("settings.gradle", "gradle"),
    ("build.gradle.kts", "gradle"),
    ("settings.gradle.kts", "gradle"),
    ("gradlew", "shell"),
    ("makefile", "config"),
    ("license", "text"),
    ("license.md", "text"),
    (".env", "properties"),
    ("project.godot", "godot"),
];

/// Suffixes composés, testés avant l'extension simple.
const BY_SUFFIX: &[(&str, &str)] = &[
    (".d.ts", "typeScript"),
    (".schema.json", "jsonSchema"),
    (".min.js", "javaScript"),
    (".js.map", "sourceMap"),
    (".css.map", "sourceMap"),
];

const BY_EXT: &[(&str, &str)] = &[
    ("ts", "typeScript"),
    ("mts", "typeScript"),
    ("cts", "typeScript"),
    ("tsx", "react"),
    ("jsx", "react"),
    ("js", "javaScript"),
    ("mjs", "javaScript"),
    ("cjs", "javaScript"),
    ("json", "json"),
    ("jsonc", "json"),
    ("json5", "json"),
    ("css", "css"),
    ("scss", "css"),
    ("sass", "css"),
    ("less", "css"),
    ("html", "html"),
    ("htm", "html"),
    ("xhtml", "xhtml"),
    ("md", "markdown"),
    ("markdown", "markdown"),
    ("mdx", "markdown"),
    ("yml", "yaml"),
    ("yaml", "yaml"),
    ("toml", "toml"),
    ("xml", "xml"),
    ("xsd", "xml"),
    ("plist", "xml"),
    ("txt", "text"),
    ("log", "text"),
    ("png", "image"),
    ("jpg", "image"),
    ("jpeg", "image"),
    ("gif", "image"),
    ("webp", "image"),
    ("bmp", "image"),
    ("ico", "image"),
    ("svg", "image"),
    ("avif", "image"),
    ("zip", "archive"),
    ("tar", "archive"),
    ("gz", "archive"),
    ("tgz", "archive"),
    ("bz2", "archive"),
    ("xz", "archive"),
    ("7z", "archive"),
    ("rar", "archive"),
    ("jar", "archive"),
    ("war", "archive"),
    ("sh", "shell"),
    ("bash", "shell"),
    ("zsh", "shell"),
    ("fish", "shell"),
    ("bat", "microsoftWindows"),
    ("cmd", "microsoftWindows"),
    ("ps1", "microsoftWindows"),
    ("java", "java"),
    ("class", "javaClass"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("cs", "Csharp"),
    ("csx", "Csharp"),
    ("gd", "godot"),
    ("tscn", "godot"),
    ("tres", "godot"),
    ("gdshader", "godot"),
    ("gdextension", "godot"),
    ("csproj", "xml"),
    ("sln", "config"),
    ("c", "c"),
    ("h", "h"),
    ("cpp", "cpp"),
    ("cc", "cpp"),
    ("cxx", "cpp"),
    ("hpp", "cpp"),
    ("hh", "cpp"),
    ("rs", "rust"),
    ("py", "python"),
    ("pyi", "python"),
    ("go", "go"),
    ("rb", "ruby"),
    ("php", "php"),
    ("scala", "scala"),
    ("sc", "scala"),
    ("swift", "swiftLang"),
    ("pl", "perl"),
    ("pm", "perl"),
    ("groovy", "groovy"),
    ("gradle", "gradle"),
    ("vue", "vue"),
    ("sql", "sql"),
    ("csv", "csv"),
    ("tsv", "csv"),
    ("properties", "properties"),
    ("ini", "properties"),
    ("env", "properties"),
    ("conf", "config"),
    ("cfg", "config"),
    ("ttf", "font"),
    ("otf", "font"),
    ("woff", "font"),
    ("woff2", "font"),
    ("graphql", "graphql"),
    ("gql", "graphql"),
    ("http", "http"),
    ("rest", "http"),
    ("ipynb", "jupyter"),
    ("patch", "patch"),
    ("diff", "patch"),
    ("tf", "terraform"),
    ("tfvars", "terraform"),
    ("map", "sourceMap"),
    ("rst", "rst"),
    ("regexp", "regexp"),
    ("bin", "binaryData"),
    ("exe", "binaryData"),
    ("dll", "binaryData"),
    ("so", "binaryData"),
    ("o", "binaryData"),
    ("a", "binaryData"),
    ("wasm", "binaryData"),
    ("mf", "manifest"),
];

/// Dossiers mis en avant comme dans JetBrains (racine des sources, tests…).
const FOLDERS: &[(&str, &str)] = &[
    ("src", "sourceRoot"),
    ("test", "testRoot"),
    ("tests", "testRoot"),
    ("__tests__", "testRoot"),
    ("spec", "testRoot"),
    ("resources", "resourcesRoot"),
    (".github", "folderGithub"),
    ("log", "logFolder"),
    ("logs", "logFolder"),
];

fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn icon_name(name: &str, is_dir: bool, ignored: bool) -> &'static str {
    let lower = name.to_lowercase();
    if is_dir {
        return if ignored {
            "excludeRoot"
        } else {
            lookup(FOLDERS, &lower).unwrap_or("folder")
        };
    }
    if let Some(icon) = lookup(BY_NAME, &lower) {
        return icon;
    }
    if lower.starts_with(".env.") {
        return "properties";
    }
    if lower.starts_with("dockerfile") {
        return "docker";
    }
    if let Some((_, icon)) = BY_SUFFIX.iter().find(|(s, _)| lower.ends_with(s)) {
        return icon;
    }
    match lower.rfind('.') {
        Some(dot) if dot > 0 => lookup(BY_EXT, &lower[dot + 1..]).unwrap_or("unknown"),
        _ => "text",
    }
}

/// Chemin de l'icône : variante sombre en thème sombre si elle existe, sinon la claire.
pub fn asset_path(name: &str, is_dir: bool, ignored: bool, dark: bool) -> &'static str {
    let icon = icon_name(name, is_dir, ignored);
    let dark_icon = dark.then(|| find(&format!("{icon}_dark"))).flatten();
    dark_icon
        .or_else(|| find(icon))
        .or_else(|| find("unknown"))
        .map_or("", |(path, _)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mapped_icon_is_embedded() {
        assert!(ICONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let mapped = [BY_NAME, BY_SUFFIX, BY_EXT, FOLDERS].concat();
        let fixed = [
            "folder",
            "excludeRoot",
            "properties",
            "docker",
            "unknown",
            "text",
        ];
        for icon in mapped.iter().map(|(_, icon)| *icon).chain(fixed) {
            assert!(find(icon).is_some(), "{icon}");
        }
        for (_, path, bytes) in ICONS {
            assert_eq!(load(path), Some(*bytes), "{path}");
        }
    }

    #[test]
    fn icons_follow_the_name_and_the_theme() {
        let path = |name| asset_path(name, false, false, false);
        assert_eq!(path("main.rs"), "file-icons/rust.svg");
        assert_eq!(path("Cargo.TOML"), "file-icons/rust.svg");
        assert_eq!(path("index.d.ts"), "file-icons/typeScript.svg");
        assert_eq!(path(".env.local"), "file-icons/properties.svg");
        assert_eq!(path("LISEZMOI"), "file-icons/text.svg");
        assert_eq!(path("a.xyz"), "file-icons/unknown.svg");
        assert_eq!(
            asset_path("main.rs", false, false, true),
            "file-icons/rust_dark.svg"
        );
        assert_eq!(
            asset_path("src", true, false, false),
            "file-icons/sourceRoot.svg"
        );
        assert_eq!(
            asset_path("target", true, true, false),
            "file-icons/excludeRoot.svg"
        );
        // Pas de variante sombre : la claire.
        assert_eq!(
            asset_path("a.vue", false, false, true),
            "file-icons/vue.svg"
        );
    }
}
