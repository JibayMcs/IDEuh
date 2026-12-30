//! Ce que vaut l'analyse à un instant donné. Des compteurs à zéro ne disent que le projet est sain
//! que devant [`Health::Ready`].

use gpui::SharedString;
use ideuh_core::lsp_client::client::{ClientState, ClientStatus};
use ideuh_core::settings::AnalysisMode;
use ideuh_core::toolchain::{LANGUAGES, Language};

use super::install::Install;
use super::reason_text;

#[derive(Debug, Clone)]
pub enum Health {
    /// Analyse désactivée dans les réglages.
    Off,
    /// Préparation, installation ou démarrage en cours ; avec son avancement s'il est connu.
    Starting(Option<SharedString>),
    /// Un serveur prêt annonce un travail : ses diagnostics peuvent encore changer.
    Analyzing(SharedString),
    /// Le serveur du langage n'est pas installé.
    Missing(&'static Language),
    /// Installation ou serveur en échec.
    Failed {
        language: &'static Language,
        reason: Option<SharedString>,
        /// L'installation a échoué : le bandeau du fichier propose de recommencer.
        install: bool,
    },
    /// Aucun serveur ne tourne pour ce qui est demandé.
    Idle(Option<&'static Language>),
    /// Des serveurs sont prêts : leurs noms.
    Ready(Vec<String>),
}

/// `Language` du cœur ne se compare pas : son identifiant suffit.
impl PartialEq for Health {
    fn eq(&self, other: &Self) -> bool {
        let id = |language: &Option<&Language>| language.map(|language| language.id);
        match (self, other) {
            (Self::Off, Self::Off) => true,
            (Self::Starting(a), Self::Starting(b)) => a == b,
            (Self::Analyzing(a), Self::Analyzing(b)) => a == b,
            (Self::Missing(a), Self::Missing(b)) => a.id == b.id,
            (
                Self::Failed {
                    language,
                    reason,
                    install,
                },
                Self::Failed {
                    language: other,
                    reason: why,
                    install: installing,
                },
            ) => language.id == other.id && reason == why && install == installing,
            (Self::Idle(a), Self::Idle(b)) => id(a) == id(b),
            (Self::Ready(a), Self::Ready(b)) => a == b,
            _ => false,
        }
    }
}

/// Langage du fichier dont on parle.
pub(super) struct Subject<'a> {
    pub language: &'static Language,
    pub missing: bool,
    pub install: Option<&'a Install>,
}

/// `preparing` : les serveurs disponibles ne sont pas encore connus. `statuses` : ceux de tous les
/// langages, par identifiant.
pub(super) fn health<'a>(
    mode: AnalysisMode,
    preparing: bool,
    subject: Option<Subject>,
    statuses: impl Iterator<Item = (&'a str, &'a ClientStatus)>,
) -> Health {
    if mode == AnalysisMode::Off {
        return Health::Off;
    }
    if preparing {
        return Health::Starting(None);
    }
    let mut statuses: Vec<_> = statuses.collect();
    statuses.sort_by_key(|(id, _)| *id);
    let failed = |language, status: &ClientStatus| Health::Failed {
        language,
        reason: status.reason.as_ref().map(reason_text),
        install: false,
    };
    // Le langage du fichier l'emporte : un autre serveur prêt ne l'analyse pas.
    if let Some(subject) = subject {
        let language = subject.language;
        if let Some(install) = subject.install {
            return match &install.error {
                Some(error) => Health::Failed {
                    language,
                    reason: Some(error.clone()),
                    install: true,
                },
                None => Health::Starting(Some(install.text.clone())),
            };
        }
        if subject.missing {
            return Health::Missing(language);
        }
        match statuses.iter().find(|(id, _)| *id == language.id) {
            Some((_, status)) if status.state == ClientState::Error => {
                return failed(language, status);
            }
            Some((_, status)) if status.state == ClientState::Starting => {
                return Health::Starting(status.progress.clone().map(Into::into));
            }
            // Le serveur du fichier est prêt : les autres ne le concernent pas, même en échec.
            Some((id, status)) if status.state == ClientState::Ready => {
                return match &status.progress {
                    Some(progress) => Health::Analyzing(progress.clone().into()),
                    None => Health::Ready(vec![server_name(id, status)]),
                };
            }
            _ => return Health::Idle(Some(language)),
        }
    }
    let starting = statuses
        .iter()
        .find(|(_, status)| status.state == ClientState::Starting);
    if let Some((_, status)) = starting {
        return Health::Starting(status.progress.clone().map(Into::into));
    }
    let working = statuses
        .iter()
        .filter(|(_, status)| status.state == ClientState::Ready)
        .find_map(|(_, status)| status.progress.clone());
    if let Some(progress) = working {
        return Health::Analyzing(progress.into());
    }
    let broken = statuses.iter().find_map(|(id, status)| {
        let language = LANGUAGES.iter().find(|language| language.id == *id)?;
        (status.state == ClientState::Error).then(|| failed(language, status))
    });
    if let Some(broken) = broken {
        return broken;
    }
    let ready = statuses
        .iter()
        .filter(|(_, status)| status.state == ClientState::Ready);
    let servers: Vec<String> = ready.map(|(id, status)| server_name(id, status)).collect();
    match servers.is_empty() {
        true => Health::Idle(None),
        false => Health::Ready(servers),
    }
}

fn server_name(id: &str, status: &ClientStatus) -> String {
    status.server.clone().unwrap_or_else(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: ClientState) -> ClientStatus {
        ClientStatus {
            state,
            server: Some("factice".into()),
            managed: true,
            reason: None,
            progress: None,
        }
    }

    fn rust() -> &'static Language {
        LANGUAGES.iter().find(|l| l.id == "rust").unwrap()
    }

    fn of(subject: Option<bool>, found: &[(&str, ClientStatus)]) -> Health {
        let subject = subject.map(|missing| Subject {
            language: rust(),
            missing,
            install: None,
        });
        let found = found.iter().map(|(id, status)| (*id, status));
        health(AnalysisMode::OnDemand, false, subject, found)
    }

    #[test]
    fn only_a_ready_server_says_the_project_is_healthy() {
        let ready = Health::Ready(vec!["factice".into()]);
        assert_eq!(of(None, &[]), Health::Idle(None));
        assert_eq!(of(Some(false), &[]), Health::Idle(Some(rust())));
        assert_eq!(of(Some(true), &[]), Health::Missing(rust()));
        let other = [("php", status(ClientState::Ready))];
        assert_eq!(of(None, &other), ready);
        // Un autre serveur prêt n'analyse pas le fichier affiché.
        assert_eq!(of(Some(true), &other), Health::Missing(rust()));
        assert_eq!(of(Some(false), &other), Health::Idle(Some(rust())));
        let starting = [("rust", status(ClientState::Starting))];
        assert_eq!(of(Some(false), &starting), Health::Starting(None));
        let mut indexing = status(ClientState::Ready);
        indexing.progress = Some("3/9".into());
        let working = [("rust", indexing.clone())];
        assert_eq!(of(None, &working), Health::Analyzing("3/9".into()));
        assert_eq!(of(Some(false), &working), Health::Analyzing("3/9".into()));
        // Le travail d'un autre serveur ne concerne pas le fichier affiché.
        let elsewhere = [("php", indexing), ("rust", status(ClientState::Ready))];
        assert_eq!(of(Some(false), &elsewhere), ready);
        assert_eq!(of(None, &elsewhere), Health::Analyzing("3/9".into()));
        let error = [("rust", status(ClientState::Error))];
        assert!(matches!(of(Some(false), &error), Health::Failed { .. }));
        assert!(matches!(of(None, &error), Health::Failed { .. }));
        let asleep = [("rust", status(ClientState::Stopped))];
        assert_eq!(of(Some(false), &asleep), Health::Idle(Some(rust())));
        let ok = [("rust", status(ClientState::Ready))];
        assert_eq!(of(Some(false), &ok), ready);
    }

    /// Le serveur du fichier affiché est prêt : ni l'échec ni le démarrage d'un autre ne le
    /// remplacent, à la barre comme au bandeau.
    #[test]
    fn a_ready_server_for_the_file_hides_the_others() {
        let mut own = status(ClientState::Ready);
        own.server = Some("rust-analyzer".into());
        let expected = Health::Ready(vec!["rust-analyzer".into()]);
        for other in [
            ClientState::Error,
            ClientState::Starting,
            ClientState::Ready,
        ] {
            let found = [("php", status(other)), ("rust", own.clone())];
            assert_eq!(of(Some(false), &found), expected, "{other:?}");
        }
    }

    #[test]
    fn off_and_preparing_come_first() {
        let none = std::iter::empty;
        let off = health(AnalysisMode::Off, false, None, none());
        assert_eq!(off, Health::Off);
        let preparing = health(AnalysisMode::Auto, true, None, none());
        assert_eq!(preparing, Health::Starting(None));
    }
}
