//! Pile des fils d'arrière-plan.
//!
//! gpui crée ses fils sans préciser de taille : 2 Mio, que le calcul des plis de gpui-component
//! (récursif) dépasse sur un fichier de quelques milliers de lignes dont l'analyse est en erreur.
//! La bibliothèque standard lit `RUST_MIN_STACK` au premier fil qu'elle crée et garde la valeur :
//! on la pose, on crée ce fil, puis on la retire pour que les terminaux et les autres processus
//! lancés n'en héritent pas.

const VARIABLE: &str = "RUST_MIN_STACK";
/// 64 Mio d'espace réservé par fil ; seules les pages touchées occupent de la mémoire.
const SIZE: &str = "67108864";

/// Agrandit la pile des fils créés ensuite. À appeler en tout début de `main`, avant tout autre fil.
/// Un `RUST_MIN_STACK` déjà défini est respecté.
pub fn enlarge_threads() {
    if std::env::var_os(VARIABLE).is_some() {
        return;
    }
    // SÉCURITÉ : aucun autre fil n'existe encore, personne ne lit l'environnement pendant ce temps.
    unsafe { std::env::set_var(VARIABLE, SIZE) };
    let first = std::thread::Builder::new().spawn(|| {});
    if let Ok(thread) = first {
        let _ = thread.join();
    }
    // SÉCURITÉ : le seul autre fil est terminé.
    unsafe { std::env::remove_var(VARIABLE) };
}
