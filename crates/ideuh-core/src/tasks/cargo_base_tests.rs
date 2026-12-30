//! Amorçage des targets, avec un vrai Cargo sur un petit espace de travail dont la dépendance
//! externe est un dépôt Git local (aucun accès au réseau).

use std::collections::BTreeMap;

use super::*;
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::tasks::setup::{WorktreeConfig, ensure_prepared, save, worktree_env};

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commit(dir: &Path) {
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "T"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-q", "-m", "base"],
    ] {
        git(dir, args, LOCAL_TIMEOUT).unwrap();
    }
}

type Snapshot = BTreeMap<PathBuf, (std::time::SystemTime, Vec<u8>)>;

/// Fichiers ajoutés, retirés ou modifiés, avec ce qui a changé.
fn changes(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let files: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
    let change = |file: &PathBuf| {
        let what = match (before.get(file), after.get(file)) {
            (None, _) => "ajouté",
            (_, None) => "retiré",
            (Some(a), Some(b)) if a.1 != b.1 => "contenu",
            (Some(a), Some(b)) if a.0 != b.0 => "date",
            _ => return None,
        };
        Some(format!("{what} : {}", file.slash()))
    };
    files.into_iter().filter_map(change).collect()
}

/// Contenu et date de tous les fichiers d'un dossier.
fn snapshot(dir: &Path) -> Snapshot {
    let mut found = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                // Pas `e.metadata()` : sous Windows, elle vient du dossier, où la date d'un fichier
                // changée par un autre de ses liens n'est pas à jour.
                let at = std::fs::metadata(&path).unwrap().modified().unwrap();
                found.insert(path.clone(), (at, std::fs::read(&path).unwrap()));
            }
        }
    }
    found
}

struct Project {
    tmp: PathBuf,
    root: PathBuf,
    cfg: Tasks,
}

impl Project {
    /// `app` (avec script de build) dépend de `outil` (chemin, hors de l'espace de travail) et de
    /// `externe` (Git), dont le script de build écrit son `OUT_DIR` et la variable `EXTERNE`.
    fn new() -> Self {
        let tmp = std::env::temp_dir().join(format!("ideuh-base-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let tmp = tmp.canonical().unwrap();
        let (dep, root) = (tmp.join("externe"), tmp.join("projet"));
        let package = |name: &str, more: &str| {
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{more}")
        };
        write(dep.join("Cargo.toml"), &package("externe", ""));
        write(
            dep.join("build.rs"),
            r#"fn main() {
                println!("cargo:rerun-if-env-changed=EXTERNE");
                let out = std::env::var("OUT_DIR").unwrap();
                let value = std::env::var("EXTERNE").unwrap_or_default();
                std::fs::write(format!("{out}/dossier.txt"), &out).unwrap();
                std::fs::write(format!("{out}/genere.rs"), format!("pub const V: &str = {value:?};")).unwrap();
            }"#,
        );
        write(
            dep.join("src/lib.rs"),
            r#"include!(concat!(env!("OUT_DIR"), "/genere.rs"));"#,
        );
        commit(&dep);
        write(root.join(".gitignore"), "target/\n.ideuh/\n");
        write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\nexclude = [\"outil\"]\nresolver = \"2\"\n",
        );
        write(root.join("outil/Cargo.toml"), &package("outil", ""));
        write(root.join("outil/src/lib.rs"), "pub const O: &str = \"o1\";");
        let deps = format!(
            "[dependencies]\noutil = {{ path = \"../outil\" }}\nexterne = {{ git = \"{}\" }}\n",
            url::Url::from_directory_path(&dep)
                .unwrap()
                .as_str()
                .trim_end_matches('/')
        );
        write(root.join("app/Cargo.toml"), &package("app", &deps));
        write(root.join("app/build.rs"), "fn main() {}");
        write(
            root.join("app/src/main.rs"),
            r#"fn main() { println!("a1 {} [{}]", outil::O, externe::V); }"#,
        );
        let config = WorktreeConfig {
            env: BTreeMap::from([
                ("CARGO_HOME".into(), tmp.join("cargo").slash()),
                ("RUSTC_WRAPPER".into(), String::new()),
                // Le journal est relu : pas de couleurs, même si la machine les demande (CI).
                ("CARGO_TERM_COLOR".into(), "never".into()),
            ]),
            timeout: 60,
            ..Default::default()
        };
        save(&root, &config).unwrap();
        let project = Self {
            tmp,
            root,
            cfg: Tasks::default(),
        };
        let vars = WorktreeVars::new(&project.root, "racine", "racine", &project.root);
        Cargo::new(&project.root, worktree_env(&project.root, &project.cfg, &vars))
            .unwrap()
            .run(&["generate-lockfile"], QUERY_TIMEOUT)
            .unwrap();
        commit(&project.root);
        project
    }

    fn vars(&self, dir: &Path) -> WorktreeVars {
        WorktreeVars::new(dir, "t", "t", &self.root)
    }

    fn worktree(&self, name: &str) -> (PathBuf, Vec<String>) {
        let dir = super::super::worktrees_dir(&self.root).join(name);
        let args = ["worktree", "add", "-q", "-b", name, &dir.slash()];
        git(&self.root, &args, LOCAL_TIMEOUT).unwrap();
        (dir.clone(), self.prepare(&dir))
    }

    fn prepare(&self, dir: &Path) -> Vec<String> {
        ensure_prepared(&self.root, dir, dir, &self.vars(dir), &self.cfg).unwrap()
    }

    /// Lance `cargo run` comme le ferait l'agent : (sortie, journal de compilation).
    fn run(&self, dir: &Path, extra: &[(&str, &str)]) -> (String, String) {
        let mut env = worktree_env(&self.root, &self.cfg, &self.vars(dir));
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let cargo = Cargo::new(dir, env).unwrap();
        let out = Run::new("cargo run", BUILD_TIMEOUT)
            .exec(cargo.command(&cargo.program, &["run", "--locked"]))
            .unwrap();
        (out.stdout.trim().to_string(), out.stderr)
    }

    fn base(&self) -> PathBuf {
        self.root.join(".ideuh/target-base/racine")
    }
}

#[test]
fn seeded_worktrees_build_right_without_rebuilding_dependencies_nor_leaking() {
    let p = Project::new();
    let (a, notes) = p.worktree("a");
    assert!(notes.iter().any(|n| n.contains("liens physiques")), "{notes:?}");
    let (b, _) = p.worktree("b");
    let base = snapshot(&p.base());
    let names: Vec<String> = base.keys().map(|f| f.slash()).collect();
    assert!(names.iter().any(|n| n.contains("libexterne-") && n.ends_with(".rlib")));
    for local in [
        "/app-",
        "/libapp",
        "/outil-",
        "/liboutil",
        "/build/app/",
        "/build/outil/",
    ] {
        assert!(
            !names.iter().any(|n| n.contains(local)),
            "{local} dans la base : {names:?}"
        );
    }
    // Bibliothèques liées, le reste copié.
    let linked = |dir: &Path, end: &str| {
        let file = base
            .keys()
            .find(|f| f.slash().contains("externe") && f.slash().ends_with(end));
        let file = file.unwrap_or_else(|| panic!("{end} absent : {names:?}"));
        let twin = dir
            .join("target")
            .join(file.strip_prefix(p.base().join("target")).unwrap());
        same_file(file, &twin)
    };
    assert!(linked(&a, ".rlib") && linked(&b, ".rlib"));
    // `root-output` : son nom dans un target rangé par unité.
    let output = if names.iter().any(|n| n.ends_with("/output")) {
        "/output"
    } else {
        "/root-output"
    };
    for copied in [".d", "/invoked.timestamp", output, "/dossier.txt"] {
        assert!(!linked(&a, copied), "{copied}");
    }
    // Chemin absolu écrit par le script de build : celui du worktree.
    let written = snapshot(&a.join("target"));
    let (_, (_, text)) = written.iter().find(|(f, _)| f.ends_with("dossier.txt")).unwrap();
    assert!(Path::new(std::str::from_utf8(text).unwrap()).starts_with(a.join("target")));

    // Deux worktrees modifiés différemment : chacun son code, dépendances reprises.
    write(a.join("outil/src/lib.rs"), "pub const O: &str = \"o2\";");
    let main = std::fs::read_to_string(b.join("app/src/main.rs")).unwrap();
    write(b.join("app/src/main.rs"), &main.replace("a1", "b1"));
    let (out, log) = p.run(&a, &[]);
    assert_eq!(out, "a1 o2 []");
    assert!(
        log.contains("Compiling app") && !log.contains("Compiling externe"),
        "{log}"
    );
    let (out, log) = p.run(&b, &[]);
    assert_eq!(out, "b1 o1 []");
    assert!(!log.contains("Compiling externe"), "{log}");
    assert_eq!(changes(&base, &snapshot(&p.base())), [""; 0], "la base a changé");

    // Le pire cas : la dépendance elle-même est recompilée dans un worktree.
    let before = snapshot(&b.join("target"));
    let (out, log) = p.run(&a, &[("EXTERNE", "fuite")]);
    assert_eq!(out, "a1 o2 [fuite]");
    assert!(log.contains("Compiling externe"), "{log}");
    assert_eq!(changes(&base, &snapshot(&p.base())), [""; 0], "la base a changé");
    let after = snapshot(&b.join("target"));
    assert_eq!(changes(&before, &after), [""; 0], "l'autre worktree a changé");
    let (out, log) = p.run(&b, &[]);
    assert_eq!(out, "b1 o1 []");
    assert!(!log.contains("Compiling"), "{log}");

    // Même empreinte : base gardée. Profil changé : refaite ; réglage coupé : plus d'amorçage.
    let stamp = || std::fs::read_to_string(p.base().join(STAMP)).unwrap();
    let first = stamp();
    std::fs::remove_dir_all(b.join("target")).unwrap();
    assert!(!p.prepare(&b).is_empty(), "target supprimé : amorcé à nouveau");
    assert_eq!(stamp(), first);
    let manifest = std::fs::read_to_string(b.join("Cargo.toml")).unwrap();
    write(
        b.join("Cargo.toml"),
        &format!("{manifest}[profile.dev]\nopt-level = 1\n"),
    );
    std::fs::remove_dir_all(b.join("target")).unwrap();
    p.prepare(&b);
    assert_ne!(stamp(), first);
    let (out, log) = p.run(&b, &[]);
    assert_eq!(out, "b1 o1 []");
    assert!(!log.contains("Compiling externe"), "{log}");
    let off = Tasks {
        rust_target_base: false,
        ..Default::default()
    };
    std::fs::remove_dir_all(b.join("target")).unwrap();
    ensure_prepared(&p.root, &b, &b, &p.vars(&b), &off).unwrap();
    assert!(!b.join("target").exists());
    drop_if_disabled(&p.root, &off);
    assert!(!p.base().exists());
    crate::test_util::remove_dir(&p.tmp);
}

/// Deux noms du même fichier : une date posée par l'un se lit par l'autre.
fn same_file(a: &Path, b: &Path) -> bool {
    let at = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
    let before = at(a);
    let set = |p: &Path, t| File::options().append(true).open(p).unwrap().set_modified(t).unwrap();
    let own = at(b);
    set(b, before + Duration::from_secs(7));
    let same = at(a) != before;
    set(b, own);
    same
}

#[test]
fn only_files_replaced_by_cargo_are_linked() {
    for (file, expected) in [
        ("debug/deps/libx-0123456789abcdef.rlib", Take::Link),
        ("debug/deps/x-0123456789abcdef.d", Take::Copy),
        ("x86_64-pc-windows-gnu/debug/deps/libx.rmeta", Take::Link),
        ("debug/build/x-0123456789abcdef/build-script-build", Take::Link),
        ("debug/build/x-0123456789abcdef/output", Take::Copy),
        ("debug/build/x-0123456789abcdef/out/build_script_x", Take::Copy),
        ("debug/build/x-0123456789abcdef/out/libx.a", Take::Copy),
        ("debug/.fingerprint/x-0123456789abcdef/lib-x", Take::Copy),
        ("debug/.cargo-lock", Take::Copy),
        (
            "debug/build/x/0123456789abcdef/out/libx-0123456789abcdef.rlib",
            Take::Link,
        ),
        ("debug/build/x/0123456789abcdef/out/x-0123456789abcdef.d", Take::Copy),
        ("debug/build/x/0123456789abcdef/out/build_script_build", Take::Copy),
        ("debug/build/x/0123456789abcdef/out/libx.a", Take::Copy),
        ("debug/build/deps/0123456789abcdef/out/genere.rs", Take::Copy),
        ("debug/build/x/0123456789abcdef/run/root-output", Take::Copy),
        ("debug/build/x/0123456789abcdef/fingerprint/lib-x", Take::Copy),
        (".rustc_info.json", Take::Copy),
    ] {
        assert_eq!(take(Path::new(file), false), expected, "{file}");
    }
    assert!(belongs_to("app-0123456789abcdef.d", "app") && belongs_to("app.dll", "app"));
    assert!(!belongs_to("app-core-0123456789abcdef", "app") && !belongs_to("application.rlib", "app"));
}

#[test]
fn windows_paths_are_rewritten_in_every_spelling() {
    let tmp = std::env::temp_dir().join(format!("ideuh-chemins-{}", uuid::Uuid::new_v4()));
    let spellings = path_spellings(Path::new(r"C:\p\base"), Path::new(r"C:\p\wt"));
    write(tmp.join("texte"), r#"C:\p\base\out "C:\\p\\base\\out""#);
    rewrite_file(&tmp.join("texte"), &spellings).unwrap();
    let text = std::fs::read_to_string(tmp.join("texte")).unwrap();
    assert_eq!(text, r#"C:\p\wt\out "C:\\p\\wt\\out""#);
    // Un binaire reste intact.
    std::fs::write(tmp.join("binaire"), b"\0C:\\p\\base").unwrap();
    rewrite_file(&tmp.join("binaire"), &spellings).unwrap();
    assert_eq!(std::fs::read(tmp.join("binaire")).unwrap(), b"\0C:\\p\\base");
    crate::test_util::remove_dir(tmp);
}

#[test]
fn gates_name_the_cross_targets() {
    let tmp = std::env::temp_dir().join(format!("ideuh-cibles-{}", uuid::Uuid::new_v4()));
    let gate = |c: &str| crate::gates::Gate::new("g", c, "");
    let gates = [
        gate("cargo clippy --quiet && cargo clippy --target x86_64-pc-windows-gnu -- -D warnings"),
        gate("cargo test --target=wasm32-unknown-unknown --target $CIBLE --target-dir x-y"),
        gate("make --target a-b"),
    ];
    std::fs::create_dir_all(&tmp).unwrap();
    crate::gates::save(&tmp, &gates).unwrap();
    let found: Vec<String> = cross_targets(&tmp).into_iter().collect();
    assert_eq!(found, ["wasm32-unknown-unknown", "x86_64-pc-windows-gnu"]);
    crate::test_util::remove_dir(tmp);
}
