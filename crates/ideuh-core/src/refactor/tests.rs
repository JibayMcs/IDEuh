//! Tests de la construction du plan et de l'application atomique. La corbeille est factice.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use super::apply::{Env, apply_in, undo_in};
use super::plan::{EditPreview, preview_edit, target_path, word_edits};
use super::{Applied, Buffers, Key, NoBuffers, OpenDocument, Plan, TextualRename, Undone};
use crate::error::Result;
use crate::lsp_client::position::{Position, Range, Text, TextEdit, apply_edits};
use crate::lsp_client::types::{FileEdit, WorkspaceEdit};

fn edit(line: u32, start: u32, end: u32, new_text: &str) -> TextEdit {
    TextEdit {
        range: Range::new(Position::new(line, start), Position::new(line, end)),
        new_text: new_text.into(),
    }
}

fn edits(path: &Path, edits: Vec<TextEdit>) -> FileEdit {
    FileEdit::Edit {
        path: path.to_path_buf(),
        version: None,
        edits,
    }
}

fn create(path: PathBuf) -> FileEdit {
    FileEdit::Create {
        path,
        overwrite: false,
        ignore_if_exists: false,
    }
}

fn rename(from: PathBuf, to: PathBuf) -> FileEdit {
    FileEdit::Rename {
        from,
        to,
        overwrite: false,
        ignore_if_exists: false,
    }
}

fn delete(path: PathBuf) -> FileEdit {
    FileEdit::Delete {
        path,
        recursive: true,
        ignore_if_missing: false,
    }
}

fn plan(steps: Vec<FileEdit>) -> Plan {
    Plan::from_workspace_edit(WorkspaceEdit { steps }, "Renommer")
}

// ---------------------------------------------------------------------------
// Plans
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn convertit_une_edition_lsp_dans_l_ordre() {
    use crate::lsp_client::position::Encoding;
    use crate::lsp_client::types::Texts;
    use serde_json::json;

    let range = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } });
    let text = |new: &str| json!([{ "range": range, "newText": new }]);
    let texts = Texts {
        encoding: Encoding::Utf16,
        by_path: HashMap::new(),
    };
    let edit = texts.workspace_edit(&json!({ "documentChanges": [
        { "textDocument": { "uri": "file:///p/a%20b.ts" }, "edits": text("x") },
        { "kind": "create", "uri": "file:///p/neuf.ts" },
        { "textDocument": { "uri": "file:///p/neuf.ts", "version": null }, "edits": text("export {}") },
        { "textDocument": { "uri": "file:///p/vide.ts" }, "edits": [] },
        { "kind": "rename", "oldUri": "file:///p/old.ts", "newUri": "file:///p/new.ts" },
        { "kind": "delete", "uri": "file:///p/vieux.ts" },
    ] }));
    let plan = Plan::from_workspace_edit(edit, "Renommer");
    let kinds: Vec<&str> = plan
        .steps
        .iter()
        .map(|s| match s {
            FileEdit::Edit { .. } => "edit",
            FileEdit::Create { .. } => "create",
            FileEdit::Rename { .. } => "rename",
            FileEdit::Delete { .. } => "delete",
        })
        .collect();
    assert_eq!(kinds, ["edit", "create", "edit", "rename", "delete"]);
    let paths = ["/p/a b.ts", "/p/neuf.ts", "/p/old.ts", "/p/new.ts", "/p/vieux.ts"];
    assert_eq!(plan.touched_paths(), paths.map(PathBuf::from));
    let a = Path::new("/p/a b.ts");
    assert!(!plan.only_edits(a));
    let changes = json!({ "changes": { "file:///p/a%20b.ts": text("x") } });
    assert!(Plan::from_workspace_edit(texts.workspace_edit(&changes), "").only_edits(a));
}

#[test]
fn garde_seulement_les_changements_coches() {
    let a = Path::new("/p/a.ts");
    let plan = plan(vec![
        edits(a, vec![edit(0, 0, 1, "x"), edit(2, 0, 1, "y")]),
        rename("/p/old.ts".into(), "/p/new.ts".into()),
    ]);
    assert_eq!(
        plan.all_keys().into_iter().collect::<Vec<_>>(),
        [Key::edit(0, 0), Key::edit(0, 1), Key::step(1)]
    );
    let selected = plan.select(&[Key::edit(0, 1)].into());
    assert_eq!(selected.steps, [edits(a, vec![edit(2, 0, 1, "y")])]);
    assert_eq!(selected.title, plan.title);
}

#[test]
fn applique_des_editions_et_prepare_leur_apercu() {
    let text = Text::new("fn main() {\n    let total = compte(1);\n}\n");
    let e = edit(1, 16, 22, "somme");
    assert_eq!(
        apply_edits(&text, std::slice::from_ref(&e)).unwrap(),
        "fn main() {\n    let total = somme(1);\n}\n"
    );
    assert_eq!(
        preview_edit(&text, &e),
        EditPreview {
            line: 2,
            before: "let total = compte(1);".into(),
            after: "let total = somme(1);".into()
        }
    );
    // Ligne longue, avec des accents : recentrée sur le changement.
    let long = format!("{}mot{}", "é".repeat(200), "à".repeat(200));
    let p = preview_edit(&Text::new(long.clone()), &edit(0, 400, 403, "nom"));
    assert!(p.before.starts_with('…') && p.before.contains("mot"));
    assert!(p.after.contains("nom"));
    assert_eq!(p.before.chars().count(), 161);
    // Aperçus d'un plan, par étape.
    let a = Path::new("/p/a.rs");
    let previews =
        plan(vec![create("/p/b.rs".into()), edits(a, vec![e])]).previews(|_| Some(text.as_str().to_string()));
    assert_eq!(previews.keys().copied().collect::<Vec<_>>(), [1]);
    assert_eq!(previews[&1][0].line, 2);
}

#[test]
fn deduit_le_chemin_cible_d_un_renommage() {
    let path = Path::new("/p/src/a.ts");
    assert_eq!(target_path(path, "b.ts"), Path::new("/p/src/b.ts"));
    assert_eq!(target_path(path, "lib/b.ts"), Path::new("/p/src/lib/b.ts"));
    assert_eq!(target_path(path, "../b.ts"), Path::new("/p/b.ts"));
}

#[test]
fn trouve_les_occurrences_d_un_mot_entier() {
    let text = "var vie = 3\r\nfunc perdre():\n\tvie -= 1 # vies, vie_max, $vie, évie\n";
    let found: Vec<_> = word_edits(text, "vie", "sante")
        .iter()
        .map(|e| (e.range.start.line, e.range.start.column))
        .collect();
    assert_eq!(found, [(0, 4), (2, 1)]);
}

#[test]
fn renommage_textuel_fichier_courant_en_premier_et_documents_ouverts_prioritaires() {
    let tmp = Temp::new();
    tmp.write("a.gd", "vie\n");
    tmp.write("b.gd", "vie vies\n");
    tmp.write("c.gd", "vie\n");
    tmp.write("notes.txt", "vie\n");
    let current = tmp.path("b.gd");
    let open = |name: &str, text: &str, same_language| OpenDocument {
        path: tmp.path(name),
        text: text.into(),
        same_language,
    };
    let textual = TextualRename {
        title: "vie vers sante".into(),
        word: "vie",
        new_name: "sante",
        current: &current,
        include: "*.gd".into(),
        // c.gd n'a plus l'occurrence dans l'éditeur ; le texte d'un autre langage est ignoré.
        open: vec![open("c.gd", "rien", true), open("autre.md", "vie", false)],
    };
    let (plan, truncated) = textual.plan(&tmp.0).unwrap();
    assert!(plan.textual && !truncated);
    assert_eq!(plan.touched_paths(), [current.clone(), tmp.path("a.gd")]);
}

// ---------------------------------------------------------------------------
// Application
// ---------------------------------------------------------------------------

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ideuh-refactor-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap()
    }

    /// Tout l'arbre, fichiers cachés compris : rien ne doit traîner.
    fn tree(&self) -> BTreeMap<String, Option<String>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Option<String>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                if path.is_dir() {
                    out.insert(name, None);
                    walk(root, &path, out);
                } else {
                    out.insert(name, Some(std::fs::read_to_string(path).unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.0, &self.0, &mut out);
        out
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        crate::test_util::remove_dir(&self.0);
    }
}

#[derive(Default)]
struct Editor {
    open: HashMap<PathBuf, String>,
    closed: Vec<PathBuf>,
}

impl Buffers for Editor {
    fn text(&self, path: &Path) -> Option<String> {
        self.open.get(path).cloned()
    }

    fn set_text(&mut self, path: &Path, text: &str) -> Result<()> {
        self.open.insert(path.to_path_buf(), text.into());
        Ok(())
    }

    fn renamed(&mut self, from: &Path, to: &Path) {
        if let Some(text) = self.open.remove(from) {
            self.open.insert(to.to_path_buf(), text);
        }
    }

    fn closed(&mut self, path: &Path) {
        self.open.remove(path);
        self.closed.push(path.to_path_buf());
    }
}

/// Ce qui est parti à la corbeille : (chemin, contenu s'il s'agit d'un fichier).
#[derive(Default)]
struct Bin(RefCell<Vec<(PathBuf, Option<String>)>>);

fn with_env<T>(bin: &Bin, buffers: &mut dyn Buffers, run: impl FnOnce(&mut Env) -> T) -> T {
    let resolve = |path: &Path| Ok(path.to_path_buf());
    let trash = |path: &Path| {
        bin.0
            .borrow_mut()
            .push((path.to_path_buf(), std::fs::read_to_string(path).ok()));
        if path.is_dir() {
            std::fs::remove_dir_all(path)?;
        } else {
            std::fs::remove_file(path)?;
        }
        Ok(())
    };
    run(&mut Env {
        resolve: &resolve,
        trash: &trash,
        buffers,
    })
}

fn run(plan: &Plan, bin: &Bin, buffers: &mut dyn Buffers) -> Result<Applied> {
    with_env(bin, buffers, |env| apply_in(plan, env))
}

fn undo(applied: &Applied, bin: &Bin, buffers: &mut dyn Buffers) -> Result<Undone> {
    with_env(bin, buffers, |env| undo_in(applied, env))
}

/// Un projet et un plan qui touche à tout : édition, création (avec dossiers), renommage,
/// suppression d'un fichier et d'un dossier.
fn scenario() -> (Temp, Plan) {
    let tmp = Temp::new();
    let a = tmp.write("src/a.rs", "été a;\n");
    let old = tmp.write("src/old.rs", "old\n");
    let gone = tmp.write("src/gone.rs", "gone\n");
    tmp.write("vieux/x/y.rs", "y\n");
    let new = tmp.path("lib/neuf/c.rs");
    let steps = vec![
        edits(&a, vec![edit(0, 6, 7, "b")]),
        create(new.clone()),
        edits(&new, vec![edit(0, 0, 0, "mod c;\n")]),
        rename(old, tmp.path("src/deep/new.rs")),
        delete(gone),
        delete(tmp.path("vieux")),
    ];
    (tmp, plan(steps))
}

#[test]
fn applique_tout_le_plan_puis_l_annule() {
    let (tmp, plan) = scenario();
    let before = tmp.tree();
    let bin = Bin::default();
    let applied = run(&plan, &bin, &mut NoBuffers).unwrap();

    assert_eq!(tmp.read("src/a.rs"), "été b;\n");
    assert_eq!(tmp.read("lib/neuf/c.rs"), "mod c;\n");
    assert_eq!(tmp.read("src/deep/new.rs"), "old\n");
    assert!(!tmp.path("src/old.rs").exists() && !tmp.path("src/gone.rs").exists());
    assert!(!tmp.path("vieux").exists());
    assert!(applied.kept.is_empty() && applied.lost.is_empty());
    assert_eq!(applied.renames, [(tmp.path("src/old.rs"), tmp.path("src/deep/new.rs"))]);
    assert!(tmp.tree().keys().all(|k| !k.contains(".ideuh-")), "{:?}", tmp.tree());
    // À la corbeille, depuis leur place d'origine.
    let trashed: Vec<_> = bin.0.borrow().iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(trashed, [tmp.path("src/gone.rs"), tmp.path("vieux")]);

    undo(&applied, &bin, &mut NoBuffers).unwrap();
    assert_eq!(tmp.tree(), before);
}

#[test]
fn rien_n_est_ecrit_si_une_etape_echoue() {
    let (tmp, mut plan) = scenario();
    let before = tmp.tree();
    let bin = Bin::default();
    // La dernière étape vise un fichier absent.
    plan.steps.push(edits(&tmp.path("absent.rs"), vec![edit(0, 0, 0, "x")]));
    let error = run(&plan, &bin, &mut NoBuffers).unwrap_err().to_string();
    assert!(error.contains("rien n'a été modifié"), "{error}");
    assert_eq!(tmp.tree(), before);
    assert!(bin.0.borrow().is_empty(), "rien à la corbeille");
}

#[test]
fn chaque_cause_d_echec_laisse_le_projet_intact() {
    let tmp = Temp::new();
    let a = tmp.write("a.txt", "abcdef\n");
    tmp.write("b.txt", "b\n");
    tmp.write("dir/f", "f\n");
    std::fs::write(tmp.path("bin.dat"), [0u8, 1, 2]).unwrap();
    let locked = tmp.write("locked.txt", "l\n");
    let mut permissions = std::fs::metadata(&locked).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&locked, permissions.clone()).unwrap();
    let snapshot = |tmp: &Temp| {
        let binary = std::fs::read(tmp.path("bin.dat")).unwrap();
        let files: Vec<_> = ["a.txt", "b.txt", "dir/f", "locked.txt"].map(|f| tmp.read(f)).into();
        (binary, files, std::fs::read_dir(&tmp.0).unwrap().count())
    };
    let before = snapshot(&tmp);

    let failures = [
        edits(&tmp.path("b.txt"), vec![edit(0, 0, 1, "x"), edit(0, 0, 1, "y")]),
        edits(&tmp.path("bin.dat"), vec![edit(0, 0, 0, "x")]),
        edits(&locked, vec![edit(0, 0, 1, "x")]),
        create(tmp.path("b.txt")),
        // Un fichier là où il faudrait un dossier.
        create(tmp.path("b.txt/c.txt")),
        rename(tmp.path("b.txt"), tmp.path("dir/f")),
        rename(tmp.path("absent"), tmp.path("c")),
        delete(tmp.path("absent")),
        FileEdit::Delete {
            path: tmp.path("dir"),
            recursive: false,
            ignore_if_missing: false,
        },
    ];
    for failure in failures {
        let plan = plan(vec![edits(&a, vec![edit(0, 0, 3, "xyz")]), failure.clone()]);
        assert!(run(&plan, &Bin::default(), &mut NoBuffers).is_err(), "{failure:?}");
        assert_eq!(snapshot(&tmp), before, "{failure:?}");
    }

    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&locked, permissions).unwrap();
}

#[test]
fn les_options_du_protocole_sont_suivies() {
    let tmp = Temp::new();
    let a = tmp.write("a", "a\n");
    let b = tmp.write("b", "b\n");
    let before = tmp.tree();
    let skip = plan(vec![
        FileEdit::Create {
            path: a.clone(),
            overwrite: false,
            ignore_if_exists: true,
        },
        FileEdit::Rename {
            from: a.clone(),
            to: b.clone(),
            overwrite: false,
            ignore_if_exists: true,
        },
        FileEdit::Delete {
            path: tmp.path("absent"),
            recursive: false,
            ignore_if_missing: true,
        },
    ]);
    run(&skip, &Bin::default(), &mut NoBuffers).unwrap();
    assert_eq!(tmp.tree(), before);

    let overwrite = plan(vec![
        FileEdit::Rename {
            from: a.clone(),
            to: b.clone(),
            overwrite: true,
            ignore_if_exists: false,
        },
        FileEdit::Create {
            path: b.clone(),
            overwrite: true,
            ignore_if_exists: false,
        },
    ]);
    let bin = Bin::default();
    let applied = run(&overwrite, &bin, &mut NoBuffers).unwrap();
    assert_eq!(tmp.read("b"), "");
    assert!(!a.exists());
    assert_eq!(bin.0.borrow()[0].1.as_deref(), Some("b\n"));
    undo(&applied, &bin, &mut NoBuffers).unwrap();
    assert_eq!(tmp.tree(), before);
}

#[test]
fn suppression_suivie_du_renommage_de_son_dossier() {
    let tmp = Temp::new();
    let x = tmp.write("d/x", "x\n");
    tmp.write("d/y", "y\n");
    let before = tmp.tree();
    let plan = plan(vec![delete(x), rename(tmp.path("d"), tmp.path("e"))]);
    let bin = Bin::default();
    let applied = run(&plan, &bin, &mut NoBuffers).unwrap();
    assert_eq!(tmp.tree().keys().collect::<Vec<_>>(), ["e", "e/y"]);
    assert_eq!(bin.0.borrow()[0].1.as_deref(), Some("x\n"));
    undo(&applied, &bin, &mut NoBuffers).unwrap();
    assert_eq!(tmp.tree(), before);
}

#[test]
fn les_documents_ouverts_sont_modifies_dans_l_editeur() {
    let tmp = Temp::new();
    let a = tmp.write("a", "disque\n");
    let b = tmp.write("b", "b\n");
    let mut editor = Editor::default();
    editor.open.insert(a.clone(), "non enregistré\n".into());
    editor.open.insert(b.clone(), "b modifié\n".into());
    let opened = editor.open.clone();
    let moved = tmp.path("c");
    let steps = vec![
        edits(&a, vec![edit(0, 0, 3, "NON")]),
        rename(a.clone(), moved.clone()),
        delete(b.clone()),
    ];

    // Échec : le document retrouve son texte et son nom, aucun n'est fermé.
    let mut failing = steps.clone();
    failing.push(delete(tmp.path("absent")));
    assert!(run(&plan(failing), &Bin::default(), &mut editor).is_err());
    assert_eq!(editor.open, opened);
    assert!(editor.closed.is_empty());

    let bin = Bin::default();
    let applied = run(&plan(steps), &bin, &mut editor).unwrap();
    assert_eq!(editor.open[&moved], "NON enregistré\n");
    assert_eq!(std::fs::read_to_string(&moved).unwrap(), "disque\n", "à enregistrer");
    assert_eq!(editor.closed, std::slice::from_ref(&b));

    undo(&applied, &bin, &mut editor).unwrap();
    assert_eq!(editor.open[&a], "non enregistré\n");
    // Le document supprimé revient avec son texte non enregistré.
    assert_eq!(tmp.read("b"), "b modifié\n");
}

#[test]
fn l_annulation_refuse_d_ecraser_une_modification() {
    let tmp = Temp::new();
    let a = tmp.write("a", "un\n");
    let b = tmp.write("b", "deux\n");
    let plan = plan(vec![
        edits(&a, vec![edit(0, 0, 2, "UN")]),
        edits(&b, vec![edit(0, 0, 4, "DEUX")]),
    ]);
    let bin = Bin::default();
    let applied = run(&plan, &bin, &mut NoBuffers).unwrap();
    // `a` est annulé en dernier : `b` l'est d'abord, puis remis quand `a` refuse.
    tmp.write("a", "à moi\n");
    assert!(undo(&applied, &bin, &mut NoBuffers).is_err());
    assert_eq!((tmp.read("a"), tmp.read("b")), ("à moi\n".into(), "DEUX\n".into()));
    tmp.write("a", "UN\n");
    undo(&applied, &bin, &mut NoBuffers).unwrap();
    assert_eq!((tmp.read("a"), tmp.read("b")), ("un\n".into(), "deux\n".into()));
}

#[cfg(unix)]
#[test]
fn les_droits_et_les_liens_sont_conserves() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Temp::new();
    let script = tmp.write("run.sh", "echo\n");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let link = tmp.path("lien");
    std::os::unix::fs::symlink("run.sh", &link).unwrap();
    let mode = || std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;

    let bin = Bin::default();
    let edited = run(
        &plan(vec![edits(&link, vec![edit(0, 0, 4, "true")])]),
        &bin,
        &mut NoBuffers,
    )
    .unwrap();
    assert!(link.is_symlink(), "le lien n'est pas remplacé par un fichier");
    assert_eq!(mode(), 0o755);
    undo(&edited, &bin, &mut NoBuffers).unwrap();

    let removed = run(
        &plan(vec![delete(link.clone()), delete(script.clone())]),
        &bin,
        &mut NoBuffers,
    )
    .unwrap();
    undo(&removed, &bin, &mut NoBuffers).unwrap();
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("run.sh"));
    assert_eq!(mode(), 0o755);
}

#[test]
fn le_coeur_refuse_les_chemins_hors_du_projet_sans_rien_ecrire() {
    let tmp = Temp::new();
    let inside = tmp.write("projet/a", "a\n");
    let outside = tmp.write("dehors/b", "b\n");
    let (core, _) = crate::core::testing::core_in(&tmp.path("app"));
    crate::tabs::open_folder(&core, Some(&tmp.path("projet"))).unwrap();
    let both = plan(vec![
        edits(&inside, vec![edit(0, 0, 1, "x")]),
        edits(&outside, vec![edit(0, 0, 1, "x")]),
    ]);
    assert!(super::apply(&core, &both, &mut NoBuffers).is_err());
    assert_eq!(
        (tmp.read("projet/a"), tmp.read("dehors/b")),
        ("a\n".into(), "b\n".into())
    );
    assert!(super::undo(&core, &mut NoBuffers).unwrap().is_none());

    let one = plan(vec![edits(&inside, vec![edit(0, 0, 1, "x")])]);
    super::apply(&core, &one, &mut NoBuffers).unwrap();
    assert_eq!(tmp.read("projet/a"), "x\n");
    assert!(super::undo(&core, &mut NoBuffers).unwrap().is_some());
    assert_eq!(tmp.read("projet/a"), "a\n");
}
