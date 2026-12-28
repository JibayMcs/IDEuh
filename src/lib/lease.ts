/* @refresh reload */
// Bail du projet (src-tauri/src/lease.rs) : quand une autre instance le tient, l'orchestrateur
// est en lecture seule ici (bandeau et actions désactivées).
import { createEffect, createRoot, createSignal, on } from "solid-js";
import { api, type LeaseHolder } from "./api";
import { listen } from "./events";
import { t } from "./i18n";
import { state } from "./store";

const [leaseHolder, setLeaseHolder] = createSignal<LeaseHolder | null>(null);
export { leaseHolder };

/** Le projet est-il piloté par une autre instance ? */
export const readOnly = () => leaseHolder() !== null;

/** Texte du bandeau : qui tient le bail (PID inconnu tant que son fichier n'est pas écrit). */
export function leaseMessage(holder: LeaseHolder) {
  const app = holder.app || "IDEuh";
  return holder.pid
    ? t("orchestrator.lease.banner", { app, pid: holder.pid })
    : t("orchestrator.lease.bannerUnknown", { app });
}

async function refreshLease(root: string) {
  try {
    const holder = await api.projectLease(root);
    if (state.project?.root === root) setLeaseHolder(holder);
  } catch {
    // Projet pas encore connu du cœur : le prochain `lease:changed` renseignera.
  }
}

createRoot(() =>
  createEffect(
    on(
      () => state.project?.root,
      (root) => {
        setLeaseHolder(null);
        if (root) void refreshLease(root);
      },
    ),
  ),
);

listen<LeaseHolder | null>("lease:changed", ({ payload }) => setLeaseHolder(payload));
