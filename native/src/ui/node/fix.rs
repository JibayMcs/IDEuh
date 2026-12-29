//! Correction d'un nœud arrêté : choix par point de relecture, puis demande envoyée au cœur.
//! Comme `src/lib/nodeFix.ts`.

use ideuh_core::reviewer::Severity;
use ideuh_core::scheduler::FixRequest;

/// Pour chaque point : le corriger, l'écarter (avec une raison) ou le laisser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingChoice {
    Fix,
    Dismiss,
    Leave,
}

/// Bloquants et majeurs à corriger d'office ; mineurs et points à vérifier hors du dépôt laissés.
pub fn default_choice(severity: Severity) -> FindingChoice {
    match severity {
        Severity::Minor | Severity::External => FindingChoice::Leave,
        Severity::Blocker | Severity::Major => FindingChoice::Fix,
    }
}

/// Les indices sont ceux de la relecture (à partir de 0) ; l'interface numérote à partir de 1.
pub fn fix_request(choices: &[FindingChoice], reasons: &[String], instruction: &str) -> FixRequest {
    let picked = |wanted: FindingChoice| {
        let choices = choices.iter().enumerate();
        choices.filter_map(move |(i, c)| (*c == wanted).then_some(i))
    };
    let reason = |i: usize| reasons.get(i).map_or("", |r| r.trim()).to_string();
    FixRequest {
        findings: picked(FindingChoice::Fix).collect(),
        dismiss: picked(FindingChoice::Dismiss)
            .map(|i| (i, reason(i)))
            .collect(),
        instruction: instruction.trim().to_string(),
    }
}

/// Ce que fera le bouton : corriger (nœud de correction), seulement relancer, ou rien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixMode {
    Fix,
    Rerun,
    Nothing,
}

pub fn fix_mode(request: &FixRequest, has_report: bool) -> FixMode {
    if !request.findings.is_empty() || !request.instruction.is_empty() || has_report {
        FixMode::Fix
    } else if request.dismiss.is_empty() {
        FixMode::Nothing
    } else {
        FixMode::Rerun
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FindingChoice::{Dismiss, Fix, Leave};

    #[test]
    fn blocking_points_are_ticked() {
        let severities = [Severity::Blocker, Severity::Major, Severity::Minor];
        assert_eq!(severities.map(default_choice), [Fix, Fix, Leave]);
        assert_eq!(default_choice(Severity::External), Leave);
    }

    #[test]
    fn request_and_its_effect() {
        let reasons = ["", " hors du dépôt ", "", ""].map(String::from);
        let request = fix_request(&[Fix, Dismiss, Leave, Fix], &reasons, "  ");
        assert_eq!(request.findings, [0, 3]);
        assert_eq!(request.dismiss, [(1, "hors du dépôt".to_string())]);
        assert_eq!(request.instruction, "");
        assert_eq!(fix_mode(&request, false), FixMode::Fix);
        let only = fix_request(&[Dismiss], &["faux positif".into()], "");
        assert_eq!(fix_mode(&only, false), FixMode::Rerun);
        assert_eq!(
            fix_mode(&fix_request(&[Leave], &[], ""), false),
            FixMode::Nothing
        );
        // Vérification en échec : son rapport suffit à lancer une correction.
        assert_eq!(fix_mode(&fix_request(&[], &[], ""), true), FixMode::Fix);
    }
}
