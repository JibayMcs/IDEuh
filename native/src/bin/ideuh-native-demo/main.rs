//! Outil de développement, hors du produit : prépare un projet de démonstration isolé pour revoir
//! l'interface et refaire les mêmes captures. Aucun fournisseur externe n'est appelé. Usage dans
//! `native/README.md`.

mod graphs;
mod project;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use ideuh_core::lease::{Acquired, Lease};

const USAGE: &str = "usage : ideuh-native-demo [--etats] <dossier neuf>\n        \
                     ideuh-native-demo --lecture-seule <projet>";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let text: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let text: Vec<&str> = text.iter().map(AsRef::as_ref).collect();
    let path = args.last().map(PathBuf::from).unwrap_or_default();
    let done = match text[..] {
        ["--lecture-seule", _] => hold(&path),
        ["--etats", dir] if !dir.starts_with('-') => prepare(&path, true),
        [dir] if !dir.starts_with('-') => prepare(&path, false),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn prepare(base: &Path, states: bool) -> Result<()> {
    let demo = project::prepare(base, states)?;
    println!("Projet prêt : {}\n", demo.root.display());
    println!("Pour l'ouvrir dans une instance à part, depuis native/ :\n");
    for (name, dir) in &demo.env {
        println!("{name}='{}' \\", dir.display());
    }
    // Claude Code, lancé avec un autre dossier de données, s'y mettrait à jour.
    println!("DISABLE_AUTOUPDATER=1 \\");
    println!("cargo run -- '{}'", demo.root.display());
    Ok(())
}

/// Tient le bail du projet : l'application qui l'ouvre est alors en lecture seule.
fn hold(root: &Path) -> Result<()> {
    if !root.join(ideuh_core::tasks::STATE_DIR).is_dir() {
        bail!("{} n'est pas un projet d'IDEuh", root.display());
    }
    let _lease = match Lease::try_acquire(root, "ideuh-native-demo")? {
        Acquired::Mine(lease) => lease,
        Acquired::Held(holder) => bail!("{}", holder.refusal()),
    };
    println!("Projet en lecture seule. Entrée pour le rendre.");
    std::io::stdin().read_line(&mut String::new())?;
    Ok(())
}
