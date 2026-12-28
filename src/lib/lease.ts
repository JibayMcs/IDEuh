/* @refresh reload */
// Bail du projet (crates/ideuh-core/src/lease.rs) : quand une autre instance le tient, l'orchestrateur
// est en lecture seule ici (bandeau et actions désactivées).
import { createEffect, createRoot, createSignal, on } from "solid-js";
import { api, type LeaseHolder } from "./api";
import { listen } from "./events";
import { t } from "./i18n";
import { state } from "./store";

const [leaseHolder, setLeaseHolder] = createSignal<LeaseHolder | null>(null);
export { leaseHolder };
/** Raison pour laquelle le bail n'a pas pu être pris (erreur autre que « déjà pris »), sinon null. */
const [leaseWarning, setLeaseWarning] = createSignal<string | null>(null);
export { leaseWarning };

/** Le projet est-il piloté par une autre instance ? */
export const readOnly = () => leaseHolder() !== null;

/** Texte du bandeau : qui tient le bail (PID inconnu tant que son fichier n'est pas écrit). */
export function leaseMessage(holder: LeaseHolder) {
  const app = holder.app || "IDEuh";
  return holder.pid
    ? t("orchestrator.lease.banner", { app, pid: holder.pid })
    : t("orchestrator.lease.bannerUnknown", { app });
}

/** Texte de l'avertissement : le projet n'est protégé contre aucune autre instance. */
export function leaseWarningMessage(detail: string) {
  return t("orchestrator.lease.warning", { detail });
}

async function refreshLease(root: string) {
  try {
    const holder = await api.projectLease(root);
    if (state.project?.root === root) setLeaseHolder(holder);
  } catch {
    // Projet pas encore connu du cœur : le prochain `lease:changed` renseignera.
  }
}

async function refreshWarning(root: string) {
  try {
    const warning = await api.projectLeaseWarning(root);
    if (state.project?.root === root) setLeaseWarning(warning);
  } catch {
    // Projet pas encore connu du cœur : le prochain `lease:warning` renseignera.
  }
}

createRoot(() =>
  createEffect(
    on(
      () => state.project?.root,
      (root) => {
        setLeaseHolder(null);
        setLeaseWarning(null);
        if (root) {
          void refreshLease(root);
          void refreshWarning(root);
        }
      },
    ),
  ),
);

listen<LeaseHolder | null>("lease:changed", ({ payload }) => setLeaseHolder(payload));
listen<string | null>("lease:warning", ({ payload }) => setLeaseWarning(payload));
