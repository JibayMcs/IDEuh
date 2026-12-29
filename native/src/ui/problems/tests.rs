//! Ordre et filtres de la liste, sans affichage.

use super::*;

fn item(severity: Severity, line: u32) -> Item {
    Item {
        severity,
        message: "message".into(),
        origin: "".into(),
        target: (line, 1).into(),
    }
}

#[test]
fn files_with_errors_come_first() {
    let files = vec![
        (
            PathBuf::from("a.rs"),
            vec![item(Severity::Warning, 2), item(Severity::Hint, 1)],
        ),
        (PathBuf::from("b.rs"), vec![item(Severity::Info, 1)]),
        (
            PathBuf::from("c.rs"),
            vec![
                item(Severity::Warning, 1),
                item(Severity::Error, 9),
                item(Severity::Error, 3),
            ],
        ),
    ];
    let shown = |filters| {
        let groups = groups(files.clone(), filters);
        let line = |group: &FileGroup| {
            let lines = group.items.iter().map(Item::line).collect::<Vec<_>>();
            (group.path.to_string_lossy().into_owned(), lines)
        };
        groups.iter().map(line).collect::<Vec<_>>()
    };
    let file = |name: &str, lines: &[u32]| (name.to_string(), lines.to_vec());
    let mut filters = Filters::default();
    assert_eq!(
        shown(filters),
        [file("c.rs", &[3, 9, 1]), file("a.rs", &[2])]
    );
    // Un fichier qui a des erreurs reste devant, même quand elles sont masquées.
    filters.errors = false;
    filters.infos = true;
    let expected = [
        file("c.rs", &[1]),
        file("a.rs", &[2, 1]),
        file("b.rs", &[1]),
    ];
    assert_eq!(shown(filters), expected);
}
