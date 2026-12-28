//! Détection d'un agent qui tourne en rond : plusieurs tours consécutifs sans aucun changement
//! du worktree et avec une réponse quasi identique (« bloqué, lancez git commit hors du bac à
//! sable »). Le nœud passe alors `blocked`, en attente d'une décision, au lieu d'être relancé.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::Duration;

use crate::error::Result;

/// Similarité (Jaccard sur les mots) à partir de laquelle deux réponses sont « la même ».
const SIMILARITY: f64 = 0.85;

/// Empreinte de l'état du worktree : HEAD, `git status --porcelain`, diff non indexé et indexé.
pub(super) fn fingerprint(worktree: &Path) -> Result<u64> {
    let t = Duration::from_secs(60);
    let mut h = DefaultHasher::new();
    for args in [
        &["rev-parse", "HEAD"][..],
        &["status", "--porcelain"],
        &["diff"],
        &["diff", "--cached"],
    ] {
        // HEAD absent (dépôt sans commit) : empreinte vide, pas une erreur.
        crate::git_cli::git(worktree, args, t).unwrap_or_default().hash(&mut h);
    }
    Ok(h.finish())
}

/// Réponse sans espaces superflus, casse ni chiffres (durées, coûts, numéros de tour).
pub(super) fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_ascii_digit())
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Deux réponses identiques une fois normalisées, ou très proches (mots communs).
pub(super) fn similar(a: &str, b: &str) -> bool {
    let (a, b) = (normalize(a), normalize(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let words = |s: &str| s.split(' ').map(str::to_string).collect::<HashSet<_>>();
    let (wa, wb) = (words(&a), words(&b));
    let common = wa.intersection(&wb).count() as f64;
    common / wa.union(&wb).count() as f64 >= SIMILARITY
}

/// Compteur de tours « à vide » consécutifs d'un nœud.
#[derive(Debug, Default)]
pub(super) struct Stall {
    /// Empreinte du worktree à la fin du dernier tour.
    fp: Option<u64>,
    /// Réponse du dernier tour à vide.
    reply: Option<String>,
    count: u32,
}

impl Stall {
    /// Empreinte du worktree avant le prochain tour, si elle est connue.
    pub(super) fn before(&self) -> Option<u64> {
        self.fp
    }

    /// Note un tour terminé : worktree avant et après, réponse de l'agent. Renvoie le nombre de
    /// tours à vide consécutifs avec la même réponse ; repart de zéro dès que le worktree change.
    pub(super) fn observe(&mut self, before: Option<u64>, after: u64, reply: &str) -> u32 {
        let idle = before == Some(after);
        self.fp = Some(after);
        if !idle {
            self.reply = None;
            self.count = 0;
            return 0;
        }
        match &self.reply {
            Some(prev) if similar(prev, reply) => self.count += 1,
            _ => self.count = 1,
        }
        self.reply = Some(reply.to_string());
        self.count
    }

    pub(super) fn reply(&self) -> &str {
        self.reply.as_deref().unwrap_or_default()
    }
}

/// Message du nœud bloqué : cite la réponse répétée et demande une décision.
pub(super) fn message(turns: u32, reply: &str) -> String {
    let quote: String = reply.trim().chars().take(600).collect();
    format!(
        "L'agent tourne en rond : {turns} tours consécutifs sans aucun changement du worktree et \
         avec la même réponse :\n« {quote} »\n\nDécidez : donnez-lui une consigne, réinitialisez \
         le nœud (reset) ou passez-le (skip)."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalisation_ignore_espaces_casse_chiffres() {
        assert_eq!(
            normalize("  Bloqué,\n lancez  GIT commit 12 fois "),
            "bloqué, lancez git commit fois"
        );
        assert!(similar("Tour 3 : bloqué ($0.26)", "tour 4 :  BLOQUÉ ($0.31)"));
    }

    #[test]
    fn similarite() {
        let a = "bloqué lancez git commit no edit hors du bac à sable puis relancez le noeud merci";
        let b = "bloqué lancez git commit no edit hors du bac à sable puis relancez le noeud";
        assert!(similar(a, b));
        assert!(!similar(a, "j'ai terminé la fonctionnalité et ajouté les tests"));
        assert!(!similar("", ""));
    }

    #[test]
    fn compteur_et_remise_a_zero() {
        let mut s = Stall::default();
        // Premier tour : travail réel (pas de référence), puis deux tours à vide.
        assert_eq!(s.observe(None, 1, "bloqué"), 0);
        assert_eq!(s.observe(s.before(), 1, "Bloqué 1"), 1);
        assert_eq!(s.observe(s.before(), 1, "bloqué 2"), 2);
        // Le worktree change : le compteur repart de zéro.
        assert_eq!(s.observe(s.before(), 2, "bloqué"), 0);
        assert_eq!(s.observe(s.before(), 2, "bloqué"), 1);
        // Réponse différente : nouvelle série.
        assert_eq!(s.observe(s.before(), 2, "autre chose entièrement"), 1);
        assert_eq!(s.observe(s.before(), 2, "autre chose entièrement"), 2);
        assert_eq!(s.observe(s.before(), 2, "autre chose entièrement"), 3);
        assert_eq!(s.reply(), "autre chose entièrement");
    }

    #[test]
    fn message_cite_la_reponse() {
        let m = message(3, "bloqué, lancez git commit --no-edit");
        assert!(m.contains("3 tours") && m.contains("git commit --no-edit") && m.contains("skip"));
    }

    #[test]
    fn empreinte_du_worktree() {
        let dir = std::env::temp_dir().join(format!("ideuh-stall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |a: &[&str]| {
            let ok = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(a)
                .current_dir(&dir)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {a:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join("a"), "1").unwrap();
        git(&["add", "a"]);
        git(&["commit", "-qm", "init"]);
        let f0 = fingerprint(&dir).unwrap();
        assert_eq!(f0, fingerprint(&dir).unwrap());
        std::fs::write(dir.join("a"), "2").unwrap();
        let f1 = fingerprint(&dir).unwrap();
        assert_ne!(f0, f1);
        git(&["add", "a"]);
        let f2 = fingerprint(&dir).unwrap();
        assert_ne!(f1, f2);
        std::fs::write(dir.join("b"), "x").unwrap();
        assert_ne!(f2, fingerprint(&dir).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
